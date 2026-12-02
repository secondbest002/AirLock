"""Incremental 2-phase document indexer for AirLock Notebook."""

from __future__ import annotations

import csv
import hashlib
import os
import re
import sqlite3
import threading
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import docx
import fitz  # PyMuPDF

from db import connect_db, get_db_path
from workspace_resolver import resolve_jailed_path

SUPPORTED_EXTS = frozenset({".pdf", ".docx", ".md", ".txt", ".csv"})
SKIP_DIRS = frozenset({".airlock", ".git", "node_modules", "__pycache__", ".venv", "venv", ".pytest_cache"})
LOW_TEXT_CHAR_THRESHOLD = 80
CHUNK_MAX_CHARS = 1200
CHUNK_OVERLAP_CHARS = 150
LOGICAL_PAGE_CHARS = 3000

CAPTION_RE = re.compile(
    r"^\s*((?:Figure|Fig\.?|Gambar|Gbr\.?|Table|Tabel|Tbl\.?)\s+\d+(?:\.\d+)*)\s*[:.\-–]?\s*(.+)$",
    re.IGNORECASE | re.MULTILINE,
)
MD_HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*$")
YEAR_RE = re.compile(r"\b(19\d{2}|20\d{2})\b")

_BG_LOCK = threading.Lock()
_BG_THREADS: dict[str, threading.Thread] = {}
_BG_STATUS: dict[str, dict[str, Any]] = {}


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _streaming_sha256(path: Path, chunk_size: int = 65536) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            buf = f.read(chunk_size)
            if not buf:
                break
            h.update(buf)
    return h.hexdigest()


def _should_skip_entry(name: str, is_dir: bool) -> bool:
    if is_dir:
        return name in SKIP_DIRS or name.startswith(".")
    if name.startswith("~$"):
        return True
    return False


def discover_files(workspace_root: Path) -> list[tuple[Path, os.stat_result]]:
    """Walk workspace_root, skipping excluded dirs, ~$* lock files, and 0-byte files.

    Returns list of (Path, stat_result) sorted ascending by size_bytes.
    """
    root = Path(workspace_root).resolve()
    found: list[tuple[Path, os.stat_result]] = []

    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        dirnames[:] = [d for d in dirnames if not _should_skip_entry(d, is_dir=True)]
        for fname in filenames:
            if _should_skip_entry(fname, is_dir=False):
                continue
            fpath = Path(dirpath) / fname
            if fpath.suffix.lower() not in SUPPORTED_EXTS:
                continue
            if fpath.is_symlink():
                try:
                    resolved = fpath.resolve()
                    if not resolved.is_relative_to(root):
                        continue
                except OSError:
                    continue
            try:
                st = fpath.stat()
            except OSError:
                continue
            if st.st_size <= 0:
                continue
            found.append((fpath, st))

    found.sort(key=lambda item: (item[1].st_size, str(item[0])))
    return found


def _chunk_text(text: str, max_chars: int = CHUNK_MAX_CHARS, overlap: int = CHUNK_OVERLAP_CHARS) -> list[str]:
    clean = text.strip()
    if not clean:
        return []
    if len(clean) <= max_chars:
        return [clean]

    chunks: list[str] = []
    start = 0
    n = len(clean)
    while start < n:
        end = min(n, start + max_chars)
        if end < n:
            split_at = clean.rfind("\n", start + max_chars // 2, end)
            if split_at == -1:
                split_at = clean.rfind(" ", start + max_chars // 2, end)
            if split_at > start:
                end = split_at
        piece = clean[start:end].strip()
        if piece:
            chunks.append(piece)
        if end >= n:
            break
        start = max(end - overlap, start + 1)
    return chunks


def _extract_captions(text: str, page_num: int) -> list[tuple[int, str, str, str]]:
    """Return list of (page_num, kind, label, caption)."""
    results: list[tuple[int, str, str, str]] = []
    for match in CAPTION_RE.finditer(text):
        label = match.group(1).strip()
        caption = match.group(0).strip()
        lower_label = label.lower()
        kind = "table" if (lower_label.startswith("table") or lower_label.startswith("tabel") or lower_label.startswith("tbl")) else "figure"
        results.append((page_num, kind, label, caption[:400]))
    return results


def _parse_pdf(path: Path) -> dict[str, Any]:
    pages: list[dict[str, Any]] = []
    outlines: list[tuple[int, str, int]] = []
    figures: list[tuple[int, str, str, str]] = []
    title = ""
    author = ""

    with fitz.open(str(path)) as doc:
        meta = doc.metadata or {}
        title = str(meta.get("title") or "").strip()
        author = str(meta.get("author") or "").strip()

        for level, toc_title, toc_page in doc.get_toc(simple=True):
            clean_title = str(toc_title or "").strip()
            if clean_title:
                outlines.append((int(level), clean_title, max(1, int(toc_page))))

        for idx, page in enumerate(doc, start=1):
            text = page.get_text("text") or ""
            stripped = text.strip()
            char_count = len(stripped)
            low_text = 1 if char_count < LOW_TEXT_CHAR_THRESHOLD else 0
            pages.append(
                {
                    "page_num": idx,
                    "text": text,
                    "char_count": char_count,
                    "low_text": low_text,
                    "ocr_status": "needed" if low_text else "none",
                }
            )
            figures.extend(_extract_captions(text, idx))

    return {
        "title": title or path.stem,
        "author": author,
        "pages": pages,
        "outlines": outlines,
        "figures": figures,
    }


def _paginate_blocks(blocks: list[tuple[str, str]], page_chars: int = LOGICAL_PAGE_CHARS) -> tuple[list[dict[str, Any]], list[tuple[int, str, int]]]:
    """Group (heading, text_block) items into logical pages and record outline page numbers."""
    pages: list[dict[str, Any]] = []
    outlines: list[tuple[int, str, int]] = []
    current_lines: list[str] = []
    current_len = 0
    page_num = 1

    for kind_or_level, content in blocks:
        if kind_or_level.startswith("H") and kind_or_level[1:].isdigit():
            level = int(kind_or_level[1:])
            if current_len >= page_chars:
                joined = "\n".join(current_lines)
                pages.append(
                    {
                        "page_num": page_num,
                        "text": joined,
                        "char_count": len(joined.strip()),
                        "low_text": 0,
                        "ocr_status": "none",
                    }
                )
                page_num += 1
                current_lines = []
                current_len = 0
            outlines.append((level, content.strip(), page_num))
            current_lines.append(content)
            current_len += len(content) + 1
        else:
            current_lines.append(content)
            current_len += len(content) + 1
            if current_len >= page_chars:
                joined = "\n".join(current_lines)
                pages.append(
                    {
                        "page_num": page_num,
                        "text": joined,
                        "char_count": len(joined.strip()),
                        "low_text": 0,
                        "ocr_status": "none",
                    }
                )
                page_num += 1
                current_lines = []
                current_len = 0

    if current_lines or not pages:
        joined = "\n".join(current_lines)
        pages.append(
            {
                "page_num": page_num,
                "text": joined,
                "char_count": len(joined.strip()),
                "low_text": 0,
                "ocr_status": "none",
            }
        )

    return pages, outlines


def _parse_docx(path: Path) -> dict[str, Any]:
    doc = docx.Document(str(path))
    blocks: list[tuple[str, str]] = []
    figures: list[tuple[int, str, str, str]] = []

    for para in doc.paragraphs:
        text = (para.text or "").strip()
        if not text:
            continue
        style_name = str(para.style.name if para.style else "").strip()
        m = re.match(r"Heading\s*(\d+)", style_name, re.IGNORECASE)
        if m:
            blocks.append((f"H{m.group(1)}", text))
        else:
            blocks.append(("P", text))

    for table in doc.tables:
        rows_txt: list[str] = []
        for row in table.rows:
            cells = [cell.text.strip().replace("\n", " ") for cell in row.cells]
            rows_txt.append(" | ".join(cells))
        if rows_txt:
            blocks.append(("P", "\n".join(rows_txt)))

    pages, outlines = _paginate_blocks(blocks)
    for pg in pages:
        figures.extend(_extract_captions(pg["text"], pg["page_num"]))

    core_title = str(doc.core_properties.title or "").strip() if doc.core_properties else ""
    core_author = str(doc.core_properties.author or "").strip() if doc.core_properties else ""
    return {
        "title": core_title or path.stem,
        "author": core_author,
        "pages": pages,
        "outlines": outlines,
        "figures": figures,
    }


def _parse_text_or_md(path: Path) -> dict[str, Any]:
    raw = path.read_text(encoding="utf-8", errors="replace")
    blocks: list[tuple[str, str]] = []
    is_md = path.suffix.lower() == ".md"
    for line in raw.splitlines():
        if is_md:
            m = MD_HEADING_RE.match(line)
            if m:
                blocks.append((f"H{len(m.group(1))}", m.group(2).strip()))
                continue
        blocks.append(("P", line))

    pages, outlines = _paginate_blocks(blocks)
    figures: list[tuple[int, str, str, str]] = []
    for pg in pages:
        figures.extend(_extract_captions(pg["text"], pg["page_num"]))
    title = outlines[0][1] if outlines else path.stem
    return {
        "title": title,
        "author": "",
        "pages": pages,
        "outlines": outlines,
        "figures": figures,
    }


def _parse_csv(path: Path) -> dict[str, Any]:
    raw = path.read_text(encoding="utf-8-sig", errors="replace")
    reader = csv.DictReader(raw.splitlines())
    fieldnames = list(reader.fieldnames or [])
    rows = list(reader)

    lines: list[str] = []
    if fieldnames:
        lines.append(" | ".join(fieldnames))
    zotero_records: list[dict[str, Any]] = []

    has_zotero_cols = "File Attachments" in fieldnames and ("Title" in fieldnames or "Author" in fieldnames)
    for row in rows:
        lines.append(" | ".join(str(row.get(col) or "").strip() for col in fieldnames))
        if has_zotero_cols:
            attachments_raw = str(row.get("File Attachments") or "").strip()
            if attachments_raw:
                basenames = []
                for part in attachments_raw.split(";"):
                    cleaned = part.strip().strip('"').strip("'")
                    if cleaned:
                        basenames.append(Path(cleaned.replace("\\", "/")).name)
                year_val = None
                yr_match = YEAR_RE.search(str(row.get("Publication Year") or row.get("Date") or ""))
                if yr_match:
                    year_val = int(yr_match.group(1))
                zotero_records.append(
                    {
                        "basenames": basenames,
                        "title": str(row.get("Title") or "").strip(),
                        "author": str(row.get("Author") or "").strip(),
                        "year": year_val,
                        "doi": str(row.get("DOI") or "").strip(),
                        "key": str(row.get("Key") or "").strip(),
                    }
                )

    blocks = [("P", line) for line in lines]
    pages, outlines = _paginate_blocks(blocks)
    return {
        "title": path.stem,
        "author": "",
        "pages": pages,
        "outlines": outlines,
        "figures": [],
        "zotero_records": zotero_records,
    }


def _apply_zotero_csv_enrichment(conn: sqlite3.Connection, zotero_records: list[dict[str, Any]]) -> int:
    updated = 0
    for rec in zotero_records:
        for bname in rec.get("basenames", []):
            if not bname:
                continue
            cur = conn.execute(
                """
                UPDATE documents
                SET
                    title = CASE WHEN ? != '' THEN ? ELSE title END,
                    author = CASE WHEN ? != '' THEN ? ELSE author END,
                    year = COALESCE(?, year),
                    doi = CASE WHEN ? != '' THEN ? ELSE doi END,
                    zotero_item_key = CASE WHEN ? != '' THEN ? ELSE zotero_item_key END
                WHERE LOWER(filename) = LOWER(?)
                """,
                (
                    rec["title"],
                    rec["title"],
                    rec["author"],
                    rec["author"],
                    rec["year"],
                    rec["doi"],
                    rec["doi"],
                    rec["key"],
                    rec["key"],
                    bname,
                ),
            )
            updated += cur.rowcount
    return updated


def _parse_document(path: Path) -> dict[str, Any]:
    ext = path.suffix.lower()
    if ext == ".pdf":
        return _parse_pdf(path)
    if ext == ".docx":
        return _parse_docx(path)
    if ext in (".md", ".txt"):
        return _parse_text_or_md(path)
    if ext == ".csv":
        return _parse_csv(path)
    raise ValueError(f"Unsupported extension: {ext}")


def _index_single_file(
    conn: sqlite3.Connection,
    workspace_root: Path,
    fpath: Path,
    st: os.stat_result,
    *,
    force: bool = False,
    defer_zotero_records: list[dict[str, Any]] | None = None,
) -> tuple[str, int]:
    """Index or skip a single file in 1 transaction. Returns (action, zotero_enriched_count)."""
    abs_str = str(fpath.resolve())
    rel_str = fpath.resolve().relative_to(workspace_root.resolve()).as_posix()
    existing = conn.execute(
        "SELECT id, size_bytes, mtime_ns, sha256 FROM documents WHERE file_path = ?",
        (abs_str,),
    ).fetchone()

    # Phase 1: fast (size_bytes, mtime_ns) check
    if not force and existing is not None:
        if int(existing["size_bytes"]) == st.st_size and int(existing["mtime_ns"]) == st.st_mtime_ns:
            return ("skipped", 0)

    # Phase 2: streaming SHA-256 check
    sha256 = _streaming_sha256(fpath)
    if not force and existing is not None and str(existing["sha256"]) == sha256:
        with conn:
            conn.execute(
                "UPDATE documents SET size_bytes = ?, mtime_ns = ?, indexed_at = ? WHERE id = ?",
                (st.st_size, st.st_mtime_ns, _utc_now(), int(existing["id"])),
            )
        return ("skipped", 0)

    parsed = _parse_document(fpath)
    pages: list[dict[str, Any]] = parsed["pages"]
    outlines: list[tuple[int, str, int]] = parsed["outlines"]
    figures: list[tuple[int, str, str, str]] = parsed["figures"]
    word_count = sum(len(pg["text"].split()) for pg in pages)

    # Build page -> nearest heading map
    heading_by_page: dict[int, str] = {}
    for _, htitle, hpage in outlines:
        heading_by_page.setdefault(hpage, htitle)

    with conn:
        if existing is not None:
            doc_id = int(existing["id"])
            conn.execute("DELETE FROM pages WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM chunks WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM outlines WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM figures WHERE doc_id = ?", (doc_id,))
            conn.execute(
                """
                UPDATE documents
                SET rel_path = ?, filename = ?, ext = ?, title = ?, author = ?,
                    size_bytes = ?, mtime_ns = ?, sha256 = ?, page_count = ?, word_count = ?,
                    status = 'indexed', indexed_at = ?
                WHERE id = ?
                """,
                (
                    rel_str,
                    fpath.name,
                    fpath.suffix.lower(),
                    parsed["title"],
                    parsed["author"],
                    st.st_size,
                    st.st_mtime_ns,
                    sha256,
                    len(pages),
                    word_count,
                    _utc_now(),
                    doc_id,
                ),
            )
        else:
            cur = conn.execute(
                """
                INSERT INTO documents (
                    file_path, rel_path, filename, ext, title, author,
                    size_bytes, mtime_ns, sha256, page_count, word_count, status, indexed_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'indexed', ?)
                """,
                (
                    abs_str,
                    rel_str,
                    fpath.name,
                    fpath.suffix.lower(),
                    parsed["title"],
                    parsed["author"],
                    st.st_size,
                    st.st_mtime_ns,
                    sha256,
                    len(pages),
                    word_count,
                    _utc_now(),
                ),
            )
            doc_id = int(cur.lastrowid)

        for pg in pages:
            conn.execute(
                """
                INSERT INTO pages (doc_id, page_num, text, char_count, low_text, ocr_status)
                VALUES (?, ?, ?, ?, ?, ?)
                """,
                (doc_id, pg["page_num"], pg["text"], pg["char_count"], pg["low_text"], pg["ocr_status"]),
            )
            page_heading = heading_by_page.get(pg["page_num"], "")
            for c_idx, chunk_txt in enumerate(_chunk_text(pg["text"])):
                conn.execute(
                    """
                    INSERT INTO chunks (doc_id, page_num, chunk_index, heading, filename, text, char_count)
                    VALUES (?, ?, ?, ?, ?, ?, ?)
                    """,
                    (doc_id, pg["page_num"], c_idx, page_heading, fpath.name, chunk_txt, len(chunk_txt)),
                )

        for seq, (level, htitle, hpage) in enumerate(outlines):
            conn.execute(
                "INSERT INTO outlines (doc_id, level, title, page_num, seq) VALUES (?, ?, ?, ?, ?)",
                (doc_id, level, htitle, hpage, seq),
            )

        for fpage, fkind, flabel, fcaption in figures:
            conn.execute(
                "INSERT INTO figures (doc_id, page_num, kind, label, caption) VALUES (?, ?, ?, ?, ?)",
                (doc_id, fpage, fkind, flabel, fcaption),
            )

        zotero_enriched = 0
        if parsed.get("zotero_records"):
            if defer_zotero_records is not None:
                defer_zotero_records.extend(parsed["zotero_records"])
            else:
                zotero_enriched = _apply_zotero_csv_enrichment(conn, parsed["zotero_records"])

    return ("indexed", zotero_enriched)


def _prune_deleted(conn: sqlite3.Connection, live_paths: set[str]) -> int:
    rows = conn.execute("SELECT id, file_path FROM documents").fetchall()
    to_delete = [int(r["id"]) for r in rows if r["file_path"] not in live_paths]
    if not to_delete:
        return 0
    with conn:
        placeholders = ",".join("?" for _ in to_delete)
        conn.execute(f"DELETE FROM documents WHERE id IN ({placeholders})", to_delete)
    return len(to_delete)


def get_sync_status(workspace_root: Path) -> dict[str, Any]:
    root = Path(workspace_root).resolve()
    db_path = get_db_path(root)
    conn = connect_db(db_path)
    try:
        doc_count = conn.execute("SELECT COUNT(*) FROM documents").fetchone()[0]
        page_count = conn.execute("SELECT COUNT(*) FROM pages").fetchone()[0]
        chunk_count = conn.execute("SELECT COUNT(*) FROM chunks").fetchone()[0]
        outline_count = conn.execute("SELECT COUNT(*) FROM outlines").fetchone()[0]
        figure_count = conn.execute("SELECT COUNT(*) FROM figures").fetchone()[0]
        low_text_pages = conn.execute("SELECT COUNT(*) FROM pages WHERE low_text = 1").fetchone()[0]
        meta_row = conn.execute("SELECT value FROM sync_meta WHERE key = 'last_sync_at'").fetchone()
        last_sync_at = meta_row[0] if meta_row else None
    finally:
        conn.close()

    with _BG_LOCK:
        th = _BG_THREADS.get(str(root))
        bg_running = bool(th is not None and th.is_alive())
        last_bg = _BG_STATUS.get(str(root))

    return {
        "mode": "status",
        "workspace_root": str(root),
        "db_path": str(db_path),
        "total_documents": int(doc_count),
        "total_pages": int(page_count),
        "total_chunks": int(chunk_count),
        "total_outlines": int(outline_count),
        "total_figures": int(figure_count),
        "low_text_pages": int(low_text_pages),
        "last_sync_at": last_sync_at,
        "background_running": bg_running,
        "last_background_result": last_bg,
    }


def sync_workspace(
    workspace_root: Path,
    *,
    mode: str = "incremental",
    max_seconds: float = 20.0,
    file_path: str | None = None,
) -> dict[str, Any]:
    """Run workspace indexing in incremental, background, status, or reindex_file mode."""
    root = Path(workspace_root).resolve()

    if mode == "status":
        return get_sync_status(root)

    if mode == "reindex_file":
        if not file_path:
            raise ValueError("file_path is required when mode='reindex_file'")
        target = resolve_jailed_path(root, file_path)
        if not target.is_file():
            raise FileNotFoundError(f"File not found: {target}")
        if target.suffix.lower() not in SUPPORTED_EXTS:
            raise ValueError(f"Unsupported file extension: {target.suffix}")
        st = target.stat()
        if st.st_size <= 0:
            raise ValueError(f"Cannot index zero-byte file: {target.name}")
        conn = connect_db(get_db_path(root))
        try:
            action, zotero_enriched = _index_single_file(conn, root, target, st, force=True)
            with conn:
                conn.execute(
                    "INSERT OR REPLACE INTO sync_meta (key, value, updated_at) VALUES ('last_sync_at', ?, ?)",
                    (_utc_now(), _utc_now()),
                )
        finally:
            conn.close()
        return {
            "mode": "reindex_file",
            "status": "completed",
            "file": target.relative_to(root).as_posix(),
            "action": action,
            "zotero_enriched": zotero_enriched,
        }

    if mode == "background":
        key = str(root)
        with _BG_LOCK:
            existing_th = _BG_THREADS.get(key)
            if existing_th is not None and existing_th.is_alive():
                return {
                    "mode": "background",
                    "status": "already_running",
                    "workspace_root": key,
                }

            def _worker() -> None:
                res = sync_workspace(root, mode="incremental", max_seconds=max_seconds)
                with _BG_LOCK:
                    _BG_STATUS[key] = res

            th = threading.Thread(target=_worker, name=f"notebook-sync-{root.name}", daemon=True)
            _BG_THREADS[key] = th
            th.start()

        return {
            "mode": "background",
            "status": "started",
            "workspace_root": key,
        }

    if mode != "incremental":
        raise ValueError(f"Unsupported sync mode: {mode}")

    t0 = time.monotonic()
    files = discover_files(root)
    live_paths = {str(p.resolve()) for p, _ in files}

    conn = connect_db(get_db_path(root))
    indexed = 0
    skipped = 0
    errors: list[dict[str, str]] = []
    zotero_enriched_total = 0
    remaining = 0

    try:
        deleted = _prune_deleted(conn, live_paths)
        deferred_zotero: list[dict[str, Any]] = []
        for idx, (fpath, st) in enumerate(files):
            if idx > 0 and max_seconds > 0 and (time.monotonic() - t0) >= max_seconds:
                remaining = len(files) - idx
                break
            try:
                action, z_cnt = _index_single_file(
                    conn,
                    root,
                    fpath,
                    st,
                    force=False,
                    defer_zotero_records=deferred_zotero,
                )
                if action == "indexed":
                    indexed += 1
                else:
                    skipped += 1
                zotero_enriched_total += z_cnt
            except Exception as exc:
                errors.append({"file": fpath.name, "error": str(exc)})

        if deferred_zotero:
            with conn:
                zotero_enriched_total += _apply_zotero_csv_enrichment(conn, deferred_zotero)

        with conn:
            conn.execute(
                "INSERT OR REPLACE INTO sync_meta (key, value, updated_at) VALUES ('last_sync_at', ?, ?)",
                (_utc_now(), _utc_now()),
            )
    finally:
        conn.close()

    elapsed = round(time.monotonic() - t0, 4)
    return {
        "mode": "incremental",
        "status": "partial" if remaining > 0 else "completed",
        "indexed": indexed,
        "skipped": skipped,
        "deleted": deleted,
        "remaining": remaining,
        "zotero_enriched": zotero_enriched_total,
        "errors": errors,
        "elapsed_secs": elapsed,
    }
