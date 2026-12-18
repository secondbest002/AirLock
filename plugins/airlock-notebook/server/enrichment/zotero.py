"""Zotero bibliography ingestion (Local API, SQLite shadow copy, CSV/BibTeX) and 4-stage document matching."""

from __future__ import annotations

import csv
import difflib
import json
import re
import shutil
import sqlite3
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path, PurePosixPath
from typing import Any, Callable, Sequence

from http_safety import MAX_HTTP_BYTES, UnsafeUrlError, safe_http_request

_DOI_RE = re.compile(r"\b(10\.\d{4,9}/[-._;()/:A-Za-z0-9]+)\b", re.IGNORECASE)
_YEAR_RE = re.compile(r"\b(19\d{2}|20\d{2})\b")
_NON_ALNUM_RE = re.compile(r"[^a-z0-9]+")
_HTML_TAG_RE = re.compile(r"<[^>]+>")


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _normalize_doi(raw: str | None) -> str | None:
    if not raw:
        return None
    cleaned = raw.strip()
    cleaned = re.sub(r"^https?://(?:dx\.)?doi\.org/", "", cleaned, flags=re.IGNORECASE)
    cleaned = re.sub(r"^doi:\s*", "", cleaned, flags=re.IGNORECASE)
    cleaned = cleaned.rstrip(".,;)]}")
    m = _DOI_RE.search(cleaned)
    return m.group(1).lower().rstrip(".,;)]}") if m else None


def _normalize_path(raw: str) -> str:
    return raw.strip().replace("\\", "/").lower()


def _posix_path(raw: str) -> PurePosixPath:
    return PurePosixPath(raw.strip().replace("\\", "/"))


def _normalize_text(raw: str | None) -> str:
    if not raw:
        return ""
    stripped = _HTML_TAG_RE.sub(" ", raw)
    return _NON_ALNUM_RE.sub(" ", stripped.lower()).strip()


def _extract_year(raw: Any) -> int | None:
    if raw is None:
        return None
    if isinstance(raw, int) and 1800 <= raw <= 2100:
        return raw
    m = _YEAR_RE.search(str(raw))
    return int(m.group(1)) if m else None


@dataclass
class BibEntry:
    """Normalized bibliographic record from Zotero Local API, SQLite, CSV, or BibTeX."""

    title: str
    authors: list[str] = field(default_factory=list)
    year: int | None = None
    citekey: str | None = None
    zotero_key: str | None = None
    item_type: str | None = None
    doi: str | None = None
    url: str | None = None
    container_title: str | None = None
    volume: str | None = None
    issue: str | None = None
    pages: str | None = None
    publisher: str | None = None
    apa_citation: str | None = None
    apa_bib: str | None = None
    attachment_paths: list[str] = field(default_factory=list)
    source_kind: str = "unknown"
    raw: dict[str, Any] = field(default_factory=dict)


def ensure_bibliography_schema(conn: sqlite3.Connection) -> None:
    """Create `bibliography` and `document_bibliography_links` tables if missing."""
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS bibliography (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            citekey TEXT,
            zotero_key TEXT UNIQUE,
            item_type TEXT,
            title TEXT NOT NULL,
            authors_json TEXT NOT NULL DEFAULT '[]',
            year INTEGER,
            doi TEXT,
            url TEXT,
            container_title TEXT,
            volume TEXT,
            issue TEXT,
            pages TEXT,
            publisher TEXT,
            apa_citation TEXT,
            apa_bib TEXT,
            attachment_paths_json TEXT NOT NULL DEFAULT '[]',
            source_kind TEXT NOT NULL,
            raw_json TEXT,
            updated_at TEXT NOT NULL
        )
        """
    )
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_bibliography_doi ON bibliography (doi)"
    )
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_bibliography_citekey ON bibliography (citekey)"
    )
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_bibliography_year ON bibliography (year)"
    )

    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS document_bibliography_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL,
            bib_id INTEGER NOT NULL,
            match_stage TEXT NOT NULL,
            confidence REAL NOT NULL,
            match_evidence TEXT,
            linked_at TEXT NOT NULL,
            UNIQUE(doc_id, bib_id),
            FOREIGN KEY(bib_id) REFERENCES bibliography(id) ON DELETE CASCADE
        )
        """
    )
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_doc_bib_links_doc_id ON document_bibliography_links (doc_id)"
    )
    conn.commit()


def upsert_bibliography_entries(
    conn: sqlite3.Connection,
    entries: Sequence[BibEntry],
) -> list[int]:
    """Insert or update bibliography entries and return their database IDs."""
    ensure_bibliography_schema(conn)
    now = _utc_now()
    ids: list[int] = []

    for entry in entries:
        norm_doi = _normalize_doi(entry.doi)
        existing_id: int | None = None
        if entry.zotero_key:
            row = conn.execute(
                "SELECT id FROM bibliography WHERE zotero_key = ?",
                (entry.zotero_key,),
            ).fetchone()
            if row:
                existing_id = int(row[0])
        if existing_id is None and norm_doi:
            row = conn.execute(
                "SELECT id FROM bibliography WHERE lower(doi) = ?",
                (norm_doi,),
            ).fetchone()
            if row:
                existing_id = int(row[0])
        if existing_id is None and entry.citekey:
            row = conn.execute(
                "SELECT id FROM bibliography WHERE citekey = ?",
                (entry.citekey,),
            ).fetchone()
            if row:
                existing_id = int(row[0])

        params = (
            entry.citekey,
            entry.zotero_key,
            entry.item_type,
            entry.title.strip() or "(Untitled)",
            json.dumps(entry.authors, ensure_ascii=False),
            entry.year,
            norm_doi,
            entry.url,
            entry.container_title,
            entry.volume,
            entry.issue,
            entry.pages,
            entry.publisher,
            entry.apa_citation,
            entry.apa_bib,
            json.dumps(entry.attachment_paths, ensure_ascii=False),
            entry.source_kind,
            json.dumps(entry.raw, ensure_ascii=False) if entry.raw else None,
            now,
        )

        if existing_id is not None:
            conn.execute(
                """
                UPDATE bibliography
                SET citekey = COALESCE(?, citekey),
                    zotero_key = COALESCE(?, zotero_key),
                    item_type = COALESCE(?, item_type),
                    title = ?,
                    authors_json = ?,
                    year = COALESCE(?, year),
                    doi = COALESCE(?, doi),
                    url = COALESCE(?, url),
                    container_title = COALESCE(?, container_title),
                    volume = COALESCE(?, volume),
                    issue = COALESCE(?, issue),
                    pages = COALESCE(?, pages),
                    publisher = COALESCE(?, publisher),
                    apa_citation = COALESCE(?, apa_citation),
                    apa_bib = COALESCE(?, apa_bib),
                    attachment_paths_json = ?,
                    source_kind = ?,
                    raw_json = COALESCE(?, raw_json),
                    updated_at = ?
                WHERE id = ?
                """,
                (*params, existing_id),
            )
            ids.append(existing_id)
        else:
            cur = conn.execute(
                """
                INSERT INTO bibliography (
                    citekey, zotero_key, item_type, title, authors_json, year,
                    doi, url, container_title, volume, issue, pages, publisher,
                    apa_citation, apa_bib, attachment_paths_json, source_kind,
                    raw_json, updated_at
                )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                params,
            )
            assert cur.lastrowid is not None
            ids.append(int(cur.lastrowid))

    conn.commit()
    return ids


# ---------------------------------------------------------------------------
# Source 1: Zotero Local API (Zotero 7+)
# ---------------------------------------------------------------------------


def _format_zotero_creators(creators: Any) -> list[str]:
    if not isinstance(creators, list):
        return []
    out: list[str] = []
    for c in creators:
        if not isinstance(c, dict):
            continue
        if c.get("name"):
            out.append(str(c["name"]).strip())
        else:
            last = str(c.get("lastName", "")).strip()
            first = str(c.get("firstName", "")).strip()
            if last and first:
                out.append(f"{last}, {first}")
            elif last:
                out.append(last)
            elif first:
                out.append(first)
    return out


def _extract_citekey_from_extra(extra: str | None) -> str | None:
    if not extra:
        return None
    m = re.search(r"Citation Key:\s*([^\s\r\n]+)", extra, flags=re.IGNORECASE)
    return m.group(1).strip() if m else None


def fetch_zotero_local_api(
    base_url: str = "http://127.0.0.1:23119/api",
    *,
    limit: int = 100,
    user_id: int = 0,
    timeout: float = 10.0,
    transport: Callable[[str, dict[str, str]], tuple[list[dict[str, Any]], dict[str, str]]] | None = None,
) -> list[BibEntry]:
    """Fetch items from Zotero 7 Local API (`Zotero-API-Version: 3`, APA bib/citation)."""
    base = base_url.rstrip("/")
    page_size = max(1, int(limit))
    headers = {
        "Zotero-API-Version": "3",
        "Accept": "application/json",
    }

    raw_items: list[dict[str, Any]] = []
    start = 0

    while True:
        qs = urllib.parse.urlencode(
            {
                "format": "json",
                "include": "data,bib,citation",
                "style": "apa",
                "limit": page_size,
                "start": start,
            }
        )
        url = f"{base}/users/{user_id}/items?{qs}"

        if transport is not None:
            batch, resp_headers = transport(url, headers)
        else:
            try:
                body, resp_headers = safe_http_request(
                    url,
                    headers=headers,
                    method="GET",
                    timeout=timeout,
                    max_bytes=MAX_HTTP_BYTES,
                    allow_loopback_http=True,
                )
                batch = json.loads(body.decode("utf-8"))
            except (urllib.error.URLError, UnsafeUrlError, ValueError) as exc:
                raise RuntimeError(f"Failed to connect to Zotero Local API at {url}: {exc}") from exc

        if not batch:
            break
        raw_items.extend(batch)
        start += len(batch)

        total_header = resp_headers.get("total-results") or resp_headers.get("Total-Results")
        if total_header is not None and start >= int(total_header):
            break
        if len(batch) < page_size:
            break

    # Collect child attachments keyed by parentItem
    attachments_by_parent: dict[str, list[str]] = {}
    for item in raw_items:
        data = item.get("data", {})
        if data.get("itemType") == "attachment":
            parent = data.get("parentItem")
            path = data.get("path") or data.get("filename")
            if parent and path:
                attachments_by_parent.setdefault(str(parent), []).append(str(path))

    entries: list[BibEntry] = []
    for item in raw_items:
        data = item.get("data", {})
        item_type = data.get("itemType")
        if item_type in ("attachment", "note", "annotation"):
            continue
        key = str(item.get("key") or data.get("key") or "").strip() or None
        title = str(data.get("title") or "").strip()
        if not title:
            continue
        extra = data.get("extra")
        citekey = data.get("citationKey") or _extract_citekey_from_extra(extra)
        entries.append(
            BibEntry(
                title=title,
                authors=_format_zotero_creators(data.get("creators")),
                year=_extract_year(data.get("date")),
                citekey=citekey,
                zotero_key=key,
                item_type=item_type,
                doi=_normalize_doi(data.get("DOI")),
                url=data.get("url") or None,
                container_title=data.get("publicationTitle") or data.get("bookTitle") or None,
                volume=data.get("volume") or None,
                issue=data.get("issue") or None,
                pages=data.get("pages") or None,
                publisher=data.get("publisher") or None,
                apa_citation=item.get("citation") or None,
                apa_bib=item.get("bib") or None,
                attachment_paths=attachments_by_parent.get(key or "", []),
                source_kind="zotero_local_api",
                raw=data,
            )
        )

    return entries


# ---------------------------------------------------------------------------
# Source 2: Zotero SQLite Shadow Copy
# ---------------------------------------------------------------------------


def _resolve_zotero_attachment_path(raw_path: str, data_dir: Path, attach_key: str | None) -> str:
    cleaned = raw_path.strip()
    if cleaned.startswith("storage:"):
        rel_name = cleaned[len("storage:") :].lstrip("/\\")
        if attach_key:
            return str(data_dir / "storage" / attach_key / rel_name)
        return str(data_dir / "storage" / rel_name)
    return cleaned


def read_zotero_sqlite_shadow_copy(
    data_dir: str | Path,
    snapshot_dir: str | Path,
) -> list[BibEntry]:
    """Copy `zotero.sqlite` (+ `-wal`, `-shm`) to `snapshot_dir` and read via `?mode=ro`."""
    src_dir = Path(data_dir)
    dst_dir = Path(snapshot_dir)
    src_db = src_dir / "zotero.sqlite"
    if not src_db.is_file():
        raise FileNotFoundError(f"Zotero database not found: {src_db}")

    dst_dir.mkdir(parents=True, exist_ok=True)
    dst_db = dst_dir / "zotero.sqlite"
    shutil.copy2(src_db, dst_db)
    for suffix in ("-wal", "-shm"):
        sidecar = src_dir / f"zotero.sqlite{suffix}"
        if sidecar.is_file():
            shutil.copy2(sidecar, dst_dir / f"zotero.sqlite{suffix}")

    uri = f"file:{dst_db.resolve().as_posix()}?mode=ro"
    conn = sqlite3.connect(uri, uri=True)
    try:
        # Load items excluding attachments/notes/deleted
        item_rows = conn.execute(
            """
            SELECT i.itemID, i.key, it.typeName
            FROM items i
            JOIN itemTypes it ON i.itemTypeID = it.itemTypeID
            WHERE it.typeName NOT IN ('attachment', 'note', 'annotation')
              AND i.itemID NOT IN (SELECT itemID FROM deletedItems)
            """
        ).fetchall()

        # Load fields per itemID
        field_rows = conn.execute(
            """
            SELECT id.itemID, f.fieldName, v.value
            FROM itemData id
            JOIN fields f ON id.fieldID = f.fieldID
            JOIN itemDataValues v ON id.valueID = v.valueID
            """
        ).fetchall()
        fields_by_item: dict[int, dict[str, str]] = {}
        for item_id, fname, fval in field_rows:
            fields_by_item.setdefault(int(item_id), {})[str(fname)] = str(fval)

        # Load creators per itemID
        creator_rows = conn.execute(
            """
            SELECT ic.itemID, c.firstName, c.lastName
            FROM itemCreators ic
            JOIN creators c ON ic.creatorID = c.creatorID
            ORDER BY ic.itemID, ic.orderIndex
            """
        ).fetchall()
        creators_by_item: dict[int, list[str]] = {}
        for item_id, first, last in creator_rows:
            first_s = (first or "").strip()
            last_s = (last or "").strip()
            name = f"{last_s}, {first_s}" if (last_s and first_s) else (last_s or first_s)
            if name:
                creators_by_item.setdefault(int(item_id), []).append(name)

        # Load attachments per parentItemID
        attach_rows = conn.execute(
            """
            SELECT ia.parentItemID, i.key, ia.path
            FROM itemAttachments ia
            JOIN items i ON ia.itemID = i.itemID
            WHERE ia.parentItemID IS NOT NULL AND ia.path IS NOT NULL
            """
        ).fetchall()
        attachments_by_item: dict[int, list[str]] = {}
        for parent_id, attach_key, raw_path in attach_rows:
            resolved = _resolve_zotero_attachment_path(str(raw_path), src_dir, str(attach_key))
            attachments_by_item.setdefault(int(parent_id), []).append(resolved)

        entries: list[BibEntry] = []
        for item_id, zkey, item_type in item_rows:
            fmap = fields_by_item.get(int(item_id), {})
            title = fmap.get("title", "").strip()
            if not title:
                continue
            entries.append(
                BibEntry(
                    title=title,
                    authors=creators_by_item.get(int(item_id), []),
                    year=_extract_year(fmap.get("date")),
                    citekey=_extract_citekey_from_extra(fmap.get("extra")),
                    zotero_key=str(zkey),
                    item_type=str(item_type),
                    doi=_normalize_doi(fmap.get("DOI")),
                    url=fmap.get("url") or None,
                    container_title=fmap.get("publicationTitle") or fmap.get("bookTitle") or None,
                    volume=fmap.get("volume") or None,
                    issue=fmap.get("issue") or None,
                    pages=fmap.get("pages") or None,
                    publisher=fmap.get("publisher") or None,
                    attachment_paths=attachments_by_item.get(int(item_id), []),
                    source_kind="zotero_sqlite",
                    raw=fmap,
                )
            )
        return entries
    finally:
        conn.close()


# ---------------------------------------------------------------------------
# Source 3: Zotero CSV & BibTeX Parsers
# ---------------------------------------------------------------------------


def parse_zotero_csv(csv_path: str | Path) -> list[BibEntry]:
    """Parse a Zotero CSV export using stdlib `csv.DictReader`."""
    path = Path(csv_path)
    entries: list[BibEntry] = []
    with path.open("r", encoding="utf-8-sig", newline="") as fh:
        reader = csv.DictReader(fh)
        for row in reader:
            title = (row.get("Title") or "").strip()
            if not title:
                continue
            raw_authors = (row.get("Author") or "").strip()
            authors = [a.strip() for a in raw_authors.split(";") if a.strip()]
            raw_files = (row.get("File Attachments") or "").strip()
            attach_paths = [p.strip() for p in raw_files.split(";") if p.strip()]
            extra = row.get("Extra")
            citekey = (row.get("Citation Key") or "").strip() or _extract_citekey_from_extra(extra)

            entries.append(
                BibEntry(
                    title=title,
                    authors=authors,
                    year=_extract_year(row.get("Publication Year") or row.get("Date")),
                    citekey=citekey,
                    zotero_key=(row.get("Key") or "").strip() or None,
                    item_type=(row.get("Item Type") or "").strip() or None,
                    doi=_normalize_doi(row.get("DOI")),
                    url=(row.get("Url") or "").strip() or None,
                    container_title=(row.get("Publication Title") or "").strip() or None,
                    volume=(row.get("Volume") or "").strip() or None,
                    issue=(row.get("Issue") or "").strip() or None,
                    pages=(row.get("Pages") or "").strip() or None,
                    publisher=(row.get("Publisher") or "").strip() or None,
                    attachment_paths=attach_paths,
                    source_kind="zotero_csv",
                    raw={k: v for k, v in row.items() if v},
                )
            )
    return entries


def _clean_bibtex_value(val: str) -> str:
    cleaned = val.strip()
    if (cleaned.startswith("{") and cleaned.endswith("}")) or (
        cleaned.startswith('"') and cleaned.endswith('"')
    ):
        cleaned = cleaned[1:-1]
    cleaned = cleaned.replace("{", "").replace("}", "")
    return re.sub(r"\s+", " ", cleaned).strip()


def _parse_bibtex_file_paths(raw_file_field: str | None) -> list[str]:
    if not raw_file_field:
        return []
    paths: list[str] = []
    for part in raw_file_field.split(";"):
        item = part.strip()
        if not item:
            continue
        # Zotero BibTeX format: "Description:C\:/path/to/file.pdf:application/pdf"
        unescaped = item.replace(r"\:", ":")
        # Match Windows drive path or POSIX path inside colon-separated segments
        m_win = re.search(r"([A-Za-z]:[/\\][^:]+?\.[A-Za-z0-9]{2,5})", unescaped)
        if m_win:
            paths.append(m_win.group(1).strip())
            continue
        segments = item.split(":")
        if len(segments) >= 2 and segments[1].strip():
            paths.append(segments[1].strip())
        else:
            paths.append(item)
    return paths


def _regex_parse_bibtex(text: str) -> list[dict[str, str]]:
    """Brace-aware fallback BibTeX parser with zero third-party dependencies."""
    records: list[dict[str, str]] = []
    entry_start_re = re.compile(r"@([A-Za-z]+)\s*\{\s*([^,\s]+)\s*,", re.MULTILINE)
    pos = 0
    length = len(text)

    while pos < length:
        m = entry_start_re.search(text, pos)
        if not m:
            break
        entry_type = m.group(1).lower()
        citekey = m.group(2).strip()
        body_start = m.end()

        # Find matching closing brace for the entry
        depth = 1
        idx = body_start
        while idx < length and depth > 0:
            ch = text[idx]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            idx += 1

        body = text[body_start : idx - 1]
        pos = idx
        if entry_type in ("comment", "preamble", "string"):
            continue

        rec: dict[str, str] = {"ENTRYTYPE": entry_type, "ID": citekey}
        fpos = 0
        blen = len(body)
        while fpos < blen:
            fm = re.match(r"[\s,]*([A-Za-z_][A-Za-z0-9_-]*)\s*=\s*", body[fpos:])
            if not fm:
                break
            field_name = fm.group(1).lower()
            fpos += fm.end()
            if fpos >= blen:
                break

            if body[fpos] == "{":
                fdepth = 1
                vstart = fpos + 1
                fpos += 1
                while fpos < blen and fdepth > 0:
                    if body[fpos] == "{":
                        fdepth += 1
                    elif body[fpos] == "}":
                        fdepth -= 1
                    fpos += 1
                raw_val = body[vstart : fpos - 1]
            elif body[fpos] == '"':
                vstart = fpos + 1
                fpos += 1
                while fpos < blen:
                    if body[fpos] == '"' and body[fpos - 1] != "\\":
                        break
                    fpos += 1
                raw_val = body[vstart:fpos]
                fpos += 1
            else:
                vstart = fpos
                while fpos < blen and body[fpos] not in ",\r\n}":
                    fpos += 1
                raw_val = body[vstart:fpos]

            rec[field_name] = _clean_bibtex_value(raw_val)

        records.append(rec)

    return records


def parse_bibtex_file(bib_path: str | Path, *, force_fallback: bool = False) -> list[BibEntry]:
    """Parse a `.bib` file using optional `bibtexparser` with automatic regex/brace fallback."""
    path = Path(bib_path)
    raw_text = path.read_text(encoding="utf-8-sig")

    raw_records: list[dict[str, str]] | None = None
    if not force_fallback:
        try:
            import bibtexparser  # type: ignore[import-not-found]

            if hasattr(bibtexparser, "loads"):
                db = bibtexparser.loads(raw_text)
                if hasattr(db, "entries") and isinstance(db.entries, list):
                    raw_records = [
                        {k.lower() if k not in ("ID", "ENTRYTYPE") else k: str(v) for k, v in e.items()}
                        for e in db.entries
                    ]
        except Exception:
            raw_records = None

    if raw_records is None:
        raw_records = _regex_parse_bibtex(raw_text)

    entries: list[BibEntry] = []
    for rec in raw_records:
        title = _clean_bibtex_value(rec.get("title", ""))
        if not title:
            continue
        raw_author = rec.get("author", "")
        authors = [a.strip() for a in re.split(r"\s+and\s+", raw_author) if a.strip()]
        entries.append(
            BibEntry(
                title=title,
                authors=authors,
                year=_extract_year(rec.get("year") or rec.get("date")),
                citekey=rec.get("ID") or None,
                zotero_key=None,
                item_type=rec.get("ENTRYTYPE") or None,
                doi=_normalize_doi(rec.get("doi")),
                url=rec.get("url") or None,
                container_title=rec.get("journal") or rec.get("booktitle") or None,
                volume=rec.get("volume") or None,
                issue=rec.get("number") or None,
                pages=rec.get("pages") or None,
                publisher=rec.get("publisher") or None,
                attachment_paths=_parse_bibtex_file_paths(rec.get("file")),
                source_kind="bibtex",
                raw=rec,
            )
        )
    return entries


# ---------------------------------------------------------------------------
# 4-Stage Matching Waterfall: Documents <-> Bibliography
# ---------------------------------------------------------------------------


def _table_exists(conn: sqlite3.Connection, table_name: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        (table_name,),
    ).fetchone()
    return row is not None


def _table_columns(conn: sqlite3.Connection, table_name: str) -> set[str]:
    return {r[1] for r in conn.execute(f"PRAGMA table_info({table_name})").fetchall()}


def _load_documents_for_linking(conn: sqlite3.Connection) -> list[dict[str, Any]]:
    if not _table_exists(conn, "documents"):
        return []
    cols = _table_columns(conn, "documents")
    path_col = "file_path" if "file_path" in cols else ("path" if "path" in cols else None)
    title_col = "title" if "title" in cols else ("filename" if "filename" in cols else None)
    if path_col is None and title_col is None:
        return []

    select_parts = ["id"]
    if path_col:
        select_parts.append(f"{path_col} AS doc_path")
    if title_col:
        select_parts.append(f"{title_col} AS doc_title")

    rows = conn.execute(f"SELECT {', '.join(select_parts)} FROM documents").fetchall()
    docs: list[dict[str, Any]] = []
    for row in rows:
        rec = dict(zip([p.split(" AS ")[-1] for p in select_parts], row))
        doc_path = str(rec.get("doc_path") or "")
        doc_title = str(rec.get("doc_title") or "")
        stem = _posix_path(doc_path).stem if doc_path else _posix_path(doc_title).stem
        docs.append(
            {
                "id": int(rec["id"]),
                "file_path": doc_path,
                "filename": _posix_path(doc_path).name if doc_path else doc_title,
                "stem": stem,
                "title": doc_title or stem,
            }
        )
    return docs


def _load_first_two_pages_text(conn: sqlite3.Connection, doc_id: int) -> str:
    if _table_exists(conn, "pages"):
        cols = _table_columns(conn, "pages")
        pcol = "page_num" if "page_num" in cols else ("page" if "page" in cols else None)
        tcol = "text" if "text" in cols else ("content" if "content" in cols else None)
        if pcol and tcol:
            rows = conn.execute(
                f"SELECT {tcol} FROM pages WHERE doc_id = ? AND {pcol} <= 2 ORDER BY {pcol} ASC",
                (doc_id,),
            ).fetchall()
            if rows:
                return "\n".join(str(r[0] or "") for r in rows)

    if _table_exists(conn, "chunks"):
        cols = _table_columns(conn, "chunks")
        pcol = "page_num" if "page_num" in cols else ("page_start" if "page_start" in cols else None)
        tcol = "text" if "text" in cols else ("content" if "content" in cols else None)
        if pcol and tcol:
            rows = conn.execute(
                f"SELECT {tcol} FROM chunks WHERE doc_id = ? AND {pcol} <= 2 ORDER BY {pcol} ASC, id ASC",
                (doc_id,),
            ).fetchall()
            if rows:
                return "\n".join(str(r[0] or "") for r in rows)

    return ""


def _surname(author: str) -> str:
    if "," in author:
        return _normalize_text(author.split(",", 1)[0])
    parts = _normalize_text(author).split()
    return parts[-1] if parts else ""


def _fuzzy_score(doc_text: str, bib: dict[str, Any]) -> float:
    norm_doc = _normalize_text(doc_text)
    norm_title = _normalize_text(bib["title"])
    if not norm_doc or not norm_title:
        return 0.0

    # Title similarity (sequence ratio + token overlap)
    doc_tokens = set(norm_doc.split())
    title_tokens = set(norm_title.split())
    if not title_tokens:
        return 0.0

    token_recall = len(doc_tokens & title_tokens) / len(title_tokens)
    seq_ratio = difflib.SequenceMatcher(None, norm_title, norm_doc[: max(len(norm_title) * 2, 180)]).ratio()
    base = 0.65 * token_recall + 0.35 * seq_ratio

    # Author surname & year bonuses
    author_bonus = 0.0
    for a in bib["authors"]:
        sn = _surname(a)
        if sn and len(sn) >= 3 and sn in doc_tokens:
            author_bonus = 0.12
            break

    year_bonus = 0.0
    if bib["year"] and str(bib["year"]) in doc_tokens:
        year_bonus = 0.08

    raw_score = base + author_bonus + year_bonus
    # Map strong fuzzy matches into the [0.75, 0.89] band
    if raw_score < 0.72:
        return 0.0
    mapped = 0.75 + min(0.14, (raw_score - 0.72) * 0.5)
    return round(min(0.89, max(0.75, mapped)), 4)


def link_documents_to_bibliography(conn: sqlite3.Connection) -> list[dict[str, Any]]:
    """Run the 4-stage matching waterfall between `documents` and `bibliography`.

    Stages:
    1. `exact_attachment_path` (confidence 1.0)
    2. `doi_first_2_pages` (confidence 0.99)
    3. `normalized_filename` (confidence 0.90)
    4. `fuzzy_title_author_year` (confidence 0.75-0.89)
    """
    ensure_bibliography_schema(conn)
    docs = _load_documents_for_linking(conn)
    if not docs:
        return []

    bib_rows = conn.execute(
        """
        SELECT id, citekey, title, authors_json, year, doi, attachment_paths_json
        FROM bibliography
        """
    ).fetchall()
    if not bib_rows:
        return []

    bibs: list[dict[str, Any]] = []
    path_index: dict[str, int] = {}
    doi_index: dict[str, int] = {}
    filename_index: dict[str, int] = {}

    for row in bib_rows:
        bib_id = int(row[0])
        citekey = row[1]
        title = str(row[2] or "")
        authors = json.loads(row[3] or "[]")
        year = row[4]
        doi = _normalize_doi(row[5])
        attach_paths = json.loads(row[6] or "[]")

        bib_obj = {
            "id": bib_id,
            "citekey": citekey,
            "title": title,
            "authors": authors,
            "year": year,
            "doi": doi,
            "attachment_paths": attach_paths,
        }
        bibs.append(bib_obj)

        for ap in attach_paths:
            norm_ap = _normalize_path(ap)
            path_index[norm_ap] = bib_id
            stem_norm = _normalize_text(_posix_path(ap).stem)
            if stem_norm:
                filename_index[stem_norm] = bib_id

        if doi:
            doi_index[doi] = bib_id
        if citekey:
            ck_norm = _normalize_text(citekey)
            if ck_norm:
                filename_index[ck_norm] = bib_id

    now = _utc_now()
    links: list[dict[str, Any]] = []

    for doc in docs:
        doc_id = doc["id"]
        norm_doc_path = _normalize_path(doc["file_path"])
        norm_doc_stem = _normalize_text(doc["stem"])
        first_pages = _load_first_two_pages_text(conn, doc_id)

        matched_bib_id: int | None = None
        stage: str | None = None
        confidence = 0.0
        evidence = ""

        # Stage 1: Exact attachment path (1.0)
        if norm_doc_path and norm_doc_path in path_index:
            matched_bib_id = path_index[norm_doc_path]
            stage = "exact_attachment_path"
            confidence = 1.0
            evidence = doc["file_path"]

        # Stage 2: DOI regex in first 2 pages (0.99)
        if matched_bib_id is None and first_pages:
            for m in _DOI_RE.finditer(first_pages):
                cand_doi = _normalize_doi(m.group(1))
                if cand_doi and cand_doi in doi_index:
                    matched_bib_id = doi_index[cand_doi]
                    stage = "doi_first_2_pages"
                    confidence = 0.99
                    evidence = cand_doi
                    break

        # Stage 3: Normalized filename (0.90)
        if matched_bib_id is None and norm_doc_stem:
            if norm_doc_stem in filename_index:
                matched_bib_id = filename_index[norm_doc_stem]
                stage = "normalized_filename"
                confidence = 0.90
                evidence = doc["stem"]

        # Stage 4: Fuzzy title + author/year (0.75-0.89)
        if matched_bib_id is None:
            probe_text = f"{doc['title']} {doc['stem']} {first_pages[:600]}"
            best_score = 0.0
            best_bib_id: int | None = None
            for bib in bibs:
                sc = _fuzzy_score(probe_text, bib)
                if sc > best_score:
                    best_score = sc
                    best_bib_id = bib["id"]
            if best_bib_id is not None and best_score >= 0.75:
                matched_bib_id = best_bib_id
                stage = "fuzzy_title_author_year"
                confidence = best_score
                evidence = doc["title"]

        if matched_bib_id is not None and stage is not None:
            conn.execute(
                """
                INSERT INTO document_bibliography_links (
                    doc_id, bib_id, match_stage, confidence, match_evidence, linked_at
                )
                VALUES (?, ?, ?, ?, ?, ?)
                ON CONFLICT(doc_id, bib_id) DO UPDATE SET
                    match_stage = excluded.match_stage,
                    confidence = excluded.confidence,
                    match_evidence = excluded.match_evidence,
                    linked_at = excluded.linked_at
                """,
                (doc_id, matched_bib_id, stage, confidence, evidence, now),
            )
            links.append(
                {
                    "doc_id": doc_id,
                    "bib_id": matched_bib_id,
                    "match_stage": stage,
                    "confidence": confidence,
                    "match_evidence": evidence,
                }
            )

    conn.commit()
    return links
