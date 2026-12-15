"""Incremental 2-phase provenance-aware indexer for AirLock Notebook (NotebookAir)."""

from __future__ import annotations

import csv
import gc
import hashlib
import json
import os
import re
import sqlite3
import threading
import time
from collections import deque
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable

from db import connect_db, get_db_path, normalize_section_heading
from workspace_resolver import resolve_jailed_path

_fitz_module: Any = None
_docx_module: Any = None
_PDF_GC_INTERVAL_PAGES = 20


def _get_fitz() -> Any:
    """Lazily import PyMuPDF (`fitz`) on first PDF access to keep MCP startup RSS low."""
    global _fitz_module
    if _fitz_module is None:
        import fitz as _fitz  # PyMuPDF

        _fitz_module = _fitz
    return _fitz_module


def _get_docx() -> Any:
    """Lazily import `python-docx` on first DOCX access to keep MCP startup RSS low."""
    global _docx_module
    if _docx_module is None:
        import docx as _docx

        _docx_module = _docx
    return _docx_module

SUPPORTED_EXTS = frozenset({".pdf", ".docx", ".md", ".txt", ".csv"})
SKIP_DIRS = frozenset(
    {
        ".airlock",
        ".git",
        ".hg",
        ".svn",
        "node_modules",
        "__pycache__",
        ".venv",
        "venv",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".idea",
        ".vscode",
    }
)
_GITMODULES_PATH_RE = re.compile(r"^\s*path\s*=\s*(.+?)\s*$", re.MULTILINE)
LOW_TEXT_CHAR_THRESHOLD = 80
CHUNK_MAX_CHARS = 1200
CHUNK_OVERLAP_CHARS = 150
LOGICAL_PAGE_CHARS = 3000

CAPTION_RE = re.compile(
    r"^\s*((?:Figure|Fig\.?|Gambar|Gbr\.?|Table|Tabel|Tbl\.?)\s+\d+(?:\.\d+)*)\s*[:.\-–]?\s*(.+)$",
    re.IGNORECASE | re.MULTILINE,
)
MD_HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*$")
ACADEMIC_HEADING_RE = re.compile(
    r"^\s*(?:BAB\s+[IVX1-5]+\b.*|Abstrak|Abstract|Pendahuluan|Introduction|"
    r"Tinjauan\s+Pustaka|Literature\s+Review|Metodologi|Metode\s+Penelitian|Methodology|Methods|"
    r"Hasil\s+dan\s+Pembahasan|Results(?:\s+and\s+Discussion)?|Kesimpulan|Simpulan|Conclusion|"
    r"Daftar\s+Pustaka|References|Bibliography|Lampiran|Appendix)\s*$",
    re.IGNORECASE,
)
REF_SPLIT_RE = re.compile(r"^\s*(?:Daftar\s+Pustaka|Referensi|References|Bibliography)\s*$", re.IGNORECASE)
YEAR_RE = re.compile(r"\b(19\d{2}|20\d{2})\b")
DOI_RE = re.compile(r"\b(10\.\d{4,9}/[-._;()/:A-Za-z0-9]+)\b", re.IGNORECASE)

_BG_LOCK = threading.Lock()
_BG_THREADS: dict[str, threading.Thread] = {}
_BG_STATUS: dict[str, dict[str, Any]] = {}


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _win_long_path(path: Path | str) -> str:
    """Apply Windows extended-length path prefix when needed to bypass 260-char MAX_PATH."""
    raw = str(path)
    if os.name != "nt":
        return raw
    if raw.startswith("\\\\?\\"):
        return raw
    if len(raw) < 240:
        return raw
    if raw.startswith("\\\\"):
        return "\\\\?\\UNC\\" + raw.lstrip("\\")
    return "\\\\?\\" + raw


def _norm_path_key(raw: str) -> str:
    cleaned = raw
    if os.name == "nt":
        if cleaned.startswith("\\\\?\\UNC\\"):
            cleaned = "\\\\" + cleaned[8:]
        elif cleaned.startswith("\\\\?\\"):
            cleaned = cleaned[4:]
    return os.path.normcase(cleaned)


def _streaming_sha256(path: Path, chunk_size: int = 65536) -> str:
    h = hashlib.sha256()
    with open(_win_long_path(path), "rb") as f:
        while True:
            buf = f.read(chunk_size)
            if not buf:
                break
            h.update(buf)
    return h.hexdigest()


_WORKTREE_DOT_DIRS = frozenset({".worktrees", ".git-worktrees", ".wt"})


def _should_skip_entry(name: str, is_dir: bool) -> bool:
    if is_dir:
        if name in _WORKTREE_DOT_DIRS:
            return False
        return name in SKIP_DIRS or name.startswith(".")
    if name.startswith("~$"):
        return True
    return False


def _discover_git_child_trees(dir_path: Path, workspace_root: Path) -> list[Path]:
    """Discover jailed git worktrees and submodule directories rooted inside `workspace_root`."""
    root = workspace_root.resolve()
    discovered: list[Path] = []
    git_dirs: list[Path] = []

    dot_git = dir_path / ".git"
    # If dir_path is the workspace root and resides inside a parent git repo, also inspect
    # the nearest ancestor .git so linked worktrees placed inside workspace_root are discovered.
    candidate_dot_gits: list[tuple[Path, Path]] = [(dir_path, dot_git)]
    if dir_path == root and not dot_git.exists():
        for anc in dir_path.parents:
            anc_git = anc / ".git"
            if anc_git.exists():
                candidate_dot_gits.append((anc, anc_git))
                break

    try:
        for base_dir, cand_git in candidate_dot_gits:
            if cand_git.is_dir():
                resolved_main = cand_git.resolve()
                if resolved_main not in git_dirs:
                    git_dirs.append(resolved_main)
            elif cand_git.is_file():
                raw_txt = cand_git.read_text(encoding="utf-8", errors="replace")
                for line in raw_txt.splitlines():
                    if line.lower().startswith("gitdir:"):
                        raw_gd = line.split(":", 1)[1].strip()
                        if raw_gd:
                            gd_path = Path(raw_gd).expanduser()
                            if not gd_path.is_absolute():
                                gd_path = base_dir / gd_path
                            resolved_gd = gd_path.resolve()
                            if resolved_gd.is_dir():
                                if resolved_gd not in git_dirs:
                                    git_dirs.append(resolved_gd)
                                commondir_file = resolved_gd / "commondir"
                                if commondir_file.is_file():
                                    raw_cd = commondir_file.read_text(encoding="utf-8", errors="replace").strip()
                                    if raw_cd:
                                        cd_path = Path(raw_cd).expanduser()
                                        if not cd_path.is_absolute():
                                            cd_path = resolved_gd / cd_path
                                        resolved_cd = cd_path.resolve()
                                        if resolved_cd.is_dir() and resolved_cd not in git_dirs:
                                            git_dirs.append(resolved_cd)
                        break
    except OSError:
        pass

    for gd in git_dirs:
        worktrees_dir = gd / "worktrees"
        try:
            if not worktrees_dir.is_dir():
                continue
            with os.scandir(worktrees_dir) as wt_entries:
                for wt_entry in sorted(wt_entries, key=lambda e: e.name.lower()):
                    if not wt_entry.is_dir(follow_symlinks=True):
                        continue
                    gitdir_file = Path(wt_entry.path) / "gitdir"
                    if not gitdir_file.is_file():
                        continue
                    raw_target = gitdir_file.read_text(encoding="utf-8", errors="replace").strip()
                    if not raw_target:
                        continue
                    target_p = Path(raw_target).expanduser()
                    if not target_p.is_absolute():
                        target_p = gitdir_file.parent / target_p
                    wt_git = target_p.resolve()
                    wt_root = wt_git.parent if wt_git.name == ".git" else wt_git
                    if wt_root.is_dir() and wt_root.is_relative_to(root):
                        discovered.append(wt_root)
        except OSError:
            continue

    gitmodules_file = dir_path / ".gitmodules"
    try:
        if gitmodules_file.is_file():
            gm_text = gitmodules_file.read_text(encoding="utf-8", errors="replace")
            for match in _GITMODULES_PATH_RE.finditer(gm_text):
                raw_sub = match.group(1).strip().strip('"').strip("'")
                if not raw_sub:
                    continue
                sub_root = (dir_path / raw_sub).resolve()
                if sub_root.is_dir() and sub_root.is_relative_to(root):
                    discovered.append(sub_root)
    except OSError:
        pass

    return discovered


def discover_files_with_diagnostics(
    workspace_root: Path,
) -> tuple[list[tuple[Path, os.stat_result]], dict[str, Any]]:
    """Walk workspace_root recursively and return (files, discovery_diagnostics)."""
    root = Path(workspace_root).resolve()
    found: list[tuple[Path, os.stat_result]] = []
    queue: deque[Path] = deque([root])
    visited_dirs: set[Path] = set()
    seen_files: set[Path] = set()
    skipped_unsupported_ext: dict[str, int] = {}
    skipped_os_errors: list[dict[str, str]] = []
    skipped_outside_jail = 0
    skipped_hidden_dirs = 0

    def _record_os_error(target: Path | str, exc: OSError) -> None:
        if len(skipped_os_errors) < 30:
            skipped_os_errors.append({"path": str(target), "reason": str(exc)})

    while queue:
        current = queue.popleft()
        try:
            resolved_dir = current.resolve()
        except OSError as exc:
            _record_os_error(current, exc)
            continue
        if not resolved_dir.is_dir():
            continue
        if not resolved_dir.is_relative_to(root):
            skipped_outside_jail += 1
            continue
        if resolved_dir != root and resolved_dir.name in SKIP_DIRS:
            continue
        if resolved_dir in visited_dirs:
            continue
        visited_dirs.add(resolved_dir)

        for git_child in _discover_git_child_trees(resolved_dir, root):
            if git_child not in visited_dirs:
                queue.append(git_child)

        try:
            with os.scandir(_win_long_path(resolved_dir)) as it:
                entries = sorted(it, key=lambda e: e.name.lower())
        except OSError as exc:
            _record_os_error(resolved_dir, exc)
            continue

        for entry in entries:
            entry_path = resolved_dir / entry.name
            try:
                is_dir = entry.is_dir(follow_symlinks=True)
            except OSError as exc:
                _record_os_error(entry_path, exc)
                continue
            if is_dir:
                if _should_skip_entry(entry.name, is_dir=True):
                    if entry.name.startswith(".") and entry.name not in SKIP_DIRS:
                        skipped_hidden_dirs += 1
                    continue
                try:
                    child_real = entry_path.resolve()
                except OSError as exc:
                    _record_os_error(entry_path, exc)
                    continue
                if not child_real.is_relative_to(root):
                    skipped_outside_jail += 1
                    continue
                if child_real in visited_dirs:
                    continue
                queue.append(child_real)
                continue

            if _should_skip_entry(entry.name, is_dir=False):
                continue
            fpath = entry_path
            ext = fpath.suffix.lower()
            if ext not in SUPPORTED_EXTS:
                if ext:
                    skipped_unsupported_ext[ext] = skipped_unsupported_ext.get(ext, 0) + 1
                continue
            try:
                real_file = fpath.resolve()
                if not real_file.is_relative_to(root):
                    skipped_outside_jail += 1
                    continue
                if real_file in seen_files:
                    continue
                st = os.stat(_win_long_path(real_file))
            except OSError as exc:
                _record_os_error(fpath, exc)
                continue
            if st.st_size <= 0:
                continue
            seen_files.add(real_file)
            found.append((real_file, st))

    found.sort(key=lambda item: (item[1].st_size, str(item[0])))
    top_unsupported = dict(
        sorted(skipped_unsupported_ext.items(), key=lambda kv: (-kv[1], kv[0]))[:12]
    )
    diagnostics = {
        "skipped_unsupported_ext": top_unsupported,
        "skipped_os_errors": skipped_os_errors,
        "skipped_outside_jail": skipped_outside_jail,
        "skipped_hidden_dirs": skipped_hidden_dirs,
    }
    return found, diagnostics


def discover_files(workspace_root: Path) -> list[tuple[Path, os.stat_result]]:
    """Walk workspace_root recursively, including jailed child trees, git worktrees, and submodules."""
    files, _ = discover_files_with_diagnostics(workspace_root)
    return files


def _chunk_text_with_spans(
    text: str,
    max_chars: int = CHUNK_MAX_CHARS,
    overlap: int = CHUNK_OVERLAP_CHARS,
) -> list[tuple[str, int, int]]:
    """Split text into overlapping chunks and preserve [char_start, char_end] offsets."""
    stripped_leading = len(text) - len(text.lstrip())
    clean = text.strip()
    if not clean:
        return []
    if len(clean) <= max_chars:
        return [(clean, stripped_leading, stripped_leading + len(clean))]

    chunks: list[tuple[str, int, int]] = []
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
        raw_slice = clean[start:end]
        left_trim = len(raw_slice) - len(raw_slice.lstrip())
        piece = raw_slice.strip()
        if piece:
            abs_start = stripped_leading + start + left_trim
            chunks.append((piece, abs_start, abs_start + len(piece)))
        if end >= n:
            break
        start = max(end - overlap, start + 1)
    return chunks


def _chunk_text(
    text: str, max_chars: int = CHUNK_MAX_CHARS, overlap: int = CHUNK_OVERLAP_CHARS
) -> list[str]:
    return [piece for piece, _, _ in _chunk_text_with_spans(text, max_chars=max_chars, overlap=overlap)]


def _extract_captions(text: str, page_num: int) -> list[tuple[int, str, str, str]]:
    """Return list of (page_num, kind, label, caption)."""
    results: list[tuple[int, str, str, str]] = []
    for match in CAPTION_RE.finditer(text):
        label = match.group(1).strip()
        caption = match.group(0).strip()
        lower_label = label.lower()
        kind = (
            "table"
            if (lower_label.startswith("table") or lower_label.startswith("tabel") or lower_label.startswith("tbl"))
            else "figure"
        )
        results.append((page_num, kind, label, caption[:400]))
    return results


def _sort_blocks_reading_order(
    raw_blocks: list[tuple[float, float, float, float, str]],
    page_width: float,
    page_height: float,
) -> list[tuple[list[float], str]]:
    """Sort PDF blocks in deterministic reading order with 2-column splitting heuristic."""
    pw = max(1.0, float(page_width))
    ph = max(1.0, float(page_height))

    norm_blocks: list[tuple[float, float, float, float, str]] = []
    for x0, y0, x1, y1, txt in raw_blocks:
        clean = txt.strip()
        if not clean:
            continue
        nx0 = max(0.0, min(1.0, x0 / pw))
        ny0 = max(0.0, min(1.0, y0 / ph))
        nx1 = max(nx0, min(1.0, x1 / pw))
        ny1 = max(ny0, min(1.0, y1 / ph))
        norm_blocks.append((nx0, ny0, nx1, ny1, clean))

    if not norm_blocks:
        return []

    left_col = [b for b in norm_blocks if b[2] <= 0.54 and (b[2] - b[0]) < 0.52]
    right_col = [b for b in norm_blocks if b[0] >= 0.46 and (b[2] - b[0]) < 0.52]

    is_two_column = len(left_col) >= 2 and len(right_col) >= 2
    if not is_two_column:
        ordered = sorted(norm_blocks, key=lambda b: (round(b[1], 3), round(b[0], 3)))
    else:
        col_top = min(b[1] for b in (left_col + right_col))
        col_bottom = max(b[3] for b in (left_col + right_col))
        top_span = []
        left = []
        right = []
        bottom_span = []
        for b in norm_blocks:
            nx0, ny0, nx1, ny1, _ = b
            width = nx1 - nx0
            if width >= 0.52:
                if ny1 <= col_top + 0.05:
                    top_span.append(b)
                elif ny0 >= col_bottom - 0.05:
                    bottom_span.append(b)
                else:
                    top_span.append(b)
            elif nx1 <= 0.54:
                left.append(b)
            elif nx0 >= 0.46:
                right.append(b)
            else:
                top_span.append(b)
        top_span.sort(key=lambda b: (b[1], b[0]))
        left.sort(key=lambda b: (b[1], b[0]))
        right.sort(key=lambda b: (b[1], b[0]))
        bottom_span.sort(key=lambda b: (b[1], b[0]))
        ordered = top_span + left + right + bottom_span

    return [([round(b[0], 4), round(b[1], 4), round(b[2], 4), round(b[3], 4)], b[4]) for b in ordered]


def _try_ocr_page_fallback(page: Any) -> tuple[str, str]:
    """Attempt optional local OCR without triggering network downloads."""
    try:
        from rapidocr_onnxruntime import RapidOCR  # type: ignore[import-not-found]

        pix = page.get_pixmap(dpi=180, alpha=False)
        engine = RapidOCR()
        result, _ = engine(pix.tobytes("png"))
        if result:
            lines = [str(item[1]).strip() for item in result if len(item) >= 2 and str(item[1]).strip()]
            if lines:
                return ("\n".join(lines), "rapidocr")
    except Exception:
        pass

    try:
        from enrichment.ocr import run_tier1_ocr_page  # type: ignore

        ocr_res = run_tier1_ocr_page(page, language="ind+eng", dpi=200, raise_on_missing=False)
        if ocr_res.ok and ocr_res.text.strip():
            return (ocr_res.text, "tesseract")
    except Exception:
        pass

    return ("", "needed")


def _build_page_text_and_spans(
    sorted_blocks: list[tuple[list[float], str]],
) -> tuple[str, list[dict[str, Any]]]:
    parts: list[str] = []
    spans: list[dict[str, Any]] = []
    cursor = 0
    for idx, (bbox, blk_text) in enumerate(sorted_blocks):
        if idx > 0:
            parts.append("\n\n")
            cursor += 2
        start = cursor
        parts.append(blk_text)
        cursor += len(blk_text)
        spans.append({"char_start": start, "char_end": cursor, "bbox": bbox})
    return ("".join(parts), spans)


def _union_bbox_for_span(
    block_spans: list[dict[str, Any]],
    char_start: int,
    char_end: int,
) -> list[float]:
    matched = [
        b["bbox"]
        for b in block_spans
        if b["char_end"] > char_start and b["char_start"] < char_end
    ]
    if not matched:
        return [0.0, 0.0, 1.0, 1.0] if block_spans else []
    x0 = min(b[0] for b in matched)
    y0 = min(b[1] for b in matched)
    x1 = max(b[2] for b in matched)
    y1 = max(b[3] for b in matched)
    return [round(x0, 4), round(y0, 4), round(x1, 4), round(y1, 4)]


def _parse_pdf(
    path: Path,
    *,
    ocr_fallback: bool = False,
    parser_tier: str = "lite",
) -> dict[str, Any]:
    pages: list[dict[str, Any]] = []
    outlines: list[tuple[int, str, int]] = []
    figures: list[tuple[int, str, str, str]] = []
    title = ""
    author = ""
    effective_tier = "lite"

    if parser_tier == "docling":
        try:
            from docling.document_converter import DocumentConverter  # type: ignore[import-not-found]

            converter = DocumentConverter()
            conv_res = converter.convert(str(path))
            md_text = conv_res.document.export_to_markdown()
            if md_text and md_text.strip():
                effective_tier = "docling"
        except Exception:
            effective_tier = "lite"

    fitz_mod = _get_fitz()
    with fitz_mod.open(_win_long_path(path)) as doc:
        meta = doc.metadata or {}
        title = str(meta.get("title") or "").strip()
        author = str(meta.get("author") or "").strip()

        for level, toc_title, toc_page in doc.get_toc(simple=True):
            clean_title = str(toc_title or "").strip()
            if clean_title:
                outlines.append((int(level), clean_title, max(1, int(toc_page))))

        for idx, page in enumerate(doc, start=1):
            raw_blocks_raw = page.get_text("blocks") or []
            text_blocks = [
                (float(b[0]), float(b[1]), float(b[2]), float(b[3]), str(b[4]))
                for b in raw_blocks_raw
                if len(b) >= 7 and int(b[6]) == 0 and str(b[4]).strip()
            ]
            sorted_blocks = _sort_blocks_reading_order(
                text_blocks,
                page.rect.width,
                page.rect.height,
            )
            if sorted_blocks:
                text, block_spans = _build_page_text_and_spans(sorted_blocks)
            else:
                text = page.get_text("text") or ""
                block_spans = [{"char_start": 0, "char_end": len(text), "bbox": [0.0, 0.0, 1.0, 1.0]}] if text.strip() else []

            stripped = text.strip()
            char_count = len(stripped)
            low_text = 1 if char_count < LOW_TEXT_CHAR_THRESHOLD else 0
            ocr_status = "needed" if low_text else "none"

            if low_text and ocr_fallback:
                ocr_txt, ocr_mode = _try_ocr_page_fallback(page)
                if ocr_txt.strip():
                    text = ocr_txt
                    char_count = len(text.strip())
                    low_text = 1 if char_count < LOW_TEXT_CHAR_THRESHOLD else 0
                    ocr_status = ocr_mode
                    block_spans = [{"char_start": 0, "char_end": len(text), "bbox": [0.0, 0.0, 1.0, 1.0]}]

            pages.append(
                {
                    "page_num": idx,
                    "text": text,
                    "char_count": char_count,
                    "low_text": low_text,
                    "ocr_status": ocr_status,
                    "block_spans": block_spans,
                }
            )
            figures.extend(_extract_captions(text, idx))
            raw_blocks_raw = None
            text_blocks = None
            sorted_blocks = None
            page = None
            if idx % _PDF_GC_INTERVAL_PAGES == 0:
                try:
                    fitz_mod.TOOLS.store_shrink(100)
                except Exception:
                    pass
                gc.collect()

    if len(pages) >= _PDF_GC_INTERVAL_PAGES:
        gc.collect()

    return {
        "title": title or path.stem,
        "author": author,
        "pages": pages,
        "outlines": outlines,
        "figures": figures,
        "parser_tier": effective_tier,
    }


def _paginate_blocks(
    blocks: list[tuple[str, str]],
    page_chars: int = LOGICAL_PAGE_CHARS,
) -> tuple[list[dict[str, Any]], list[tuple[int, str, int]]]:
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
                        "block_spans": [],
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
                        "block_spans": [],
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
                "block_spans": [],
            }
        )

    return pages, outlines


def _parse_docx(path: Path) -> dict[str, Any]:
    d = _get_docx().Document(_win_long_path(path))
    blocks: list[tuple[str, str]] = []
    figures: list[tuple[int, str, str, str]] = []

    for para in d.paragraphs:
        text = (para.text or "").strip()
        if not text:
            continue
        style_name = str(para.style.name if para.style else "").strip()
        m = re.match(r"Heading\s*(\d+)", style_name, re.IGNORECASE)
        if m:
            blocks.append((f"H{m.group(1)}", text))
        else:
            blocks.append(("P", text))

    for table in d.tables:
        rows_txt: list[str] = []
        for row in table.rows:
            cells = [cell.text.strip().replace("\n", " ") for cell in row.cells]
            rows_txt.append(" | ".join(cells))
        if rows_txt:
            blocks.append(("P", "\n".join(rows_txt)))

    pages, outlines = _paginate_blocks(blocks)
    for pg in pages:
        figures.extend(_extract_captions(pg["text"], pg["page_num"]))

    core_title = str(d.core_properties.title or "").strip() if d.core_properties else ""
    core_author = str(d.core_properties.author or "").strip() if d.core_properties else ""
    return {
        "title": core_title or path.stem,
        "author": core_author,
        "pages": pages,
        "outlines": outlines,
        "figures": figures,
        "parser_tier": "lite",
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
        "parser_tier": "lite",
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
        "parser_tier": "lite",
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


def _parse_document(
    path: Path,
    *,
    ocr_fallback: bool = False,
    parser_tier: str = "lite",
) -> dict[str, Any]:
    ext = path.suffix.lower()
    if ext == ".pdf":
        return _parse_pdf(path, ocr_fallback=ocr_fallback, parser_tier=parser_tier)
    if ext == ".docx":
        return _parse_docx(path)
    if ext in (".md", ".txt"):
        return _parse_text_or_md(path)
    if ext == ".csv":
        return _parse_csv(path)
    raise ValueError(f"Unsupported extension: {ext}")


def _derive_bibtex_key(existing: str, author: str, stem: str) -> str:
    if existing and existing.strip():
        return existing.strip()
    base = re.sub(r"[^A-Za-z0-9_]+", "_", (stem or author or "doc")).strip("_")
    return (base[:48] or "doc").lower()


def _split_body_and_references(
    page_text: str,
    *,
    already_in_refs: bool,
) -> tuple[str, list[str], bool]:
    """Separate body text from bibliography lines under Daftar Pustaka / References headings."""
    lines = page_text.splitlines()
    body_lines: list[str] = []
    ref_lines: list[str] = []
    in_refs = already_in_refs

    for raw in lines:
        stripped = raw.strip()
        heading_candidate = stripped.lstrip("#").strip() if stripped.startswith("#") else stripped
        if REF_SPLIT_RE.match(heading_candidate):
            in_refs = True
            continue
        if in_refs and re.match(r"^(?:Lampiran|Appendix)\b", heading_candidate, re.IGNORECASE):
            in_refs = False
        if in_refs:
            if stripped:
                ref_lines.append(stripped)
        else:
            body_lines.append(raw)

    return ("\n".join(body_lines), ref_lines, in_refs)


def _index_single_file(
    conn: sqlite3.Connection,
    workspace_root: Path,
    fpath: Path,
    st: os.stat_result,
    *,
    force: bool = False,
    defer_zotero_records: list[dict[str, Any]] | None = None,
    ocr_fallback: bool = False,
    parser_tier: str = "lite",
) -> tuple[str, int]:
    """Index or skip a single file in 1 transaction. Returns (action, zotero_enriched_count)."""
    abs_str = str(fpath.resolve())
    rel_str = fpath.resolve().relative_to(workspace_root.resolve()).as_posix()
    existing = conn.execute(
        "SELECT id, size_bytes, mtime_ns, sha256, citekey FROM documents WHERE file_path = ?",
        (abs_str,),
    ).fetchone()

    if not force and existing is not None:
        if int(existing["size_bytes"]) == st.st_size and int(existing["mtime_ns"]) == st.st_mtime_ns:
            return ("skipped", 0)

    sha256 = _streaming_sha256(fpath)
    if not force and existing is not None and str(existing["sha256"]) == sha256:
        with conn:
            conn.execute(
                "UPDATE documents SET size_bytes = ?, mtime_ns = ?, indexed_at = ? WHERE id = ?",
                (st.st_size, st.st_mtime_ns, _utc_now(), int(existing["id"])),
            )
        return ("skipped", 0)

    parsed = _parse_document(fpath, ocr_fallback=ocr_fallback, parser_tier=parser_tier)
    pages: list[dict[str, Any]] = parsed["pages"]
    outlines: list[tuple[int, str, int]] = parsed["outlines"]
    figures: list[tuple[int, str, str, str]] = parsed["figures"]
    effective_tier = str(parsed.get("parser_tier") or "lite")
    word_count = sum(len(pg["text"].split()) for pg in pages)

    heading_by_page: dict[int, str] = {}
    for _, htitle, hpage in outlines:
        heading_by_page.setdefault(hpage, htitle)

    existing_citekey = str(existing["citekey"] or "") if existing is not None else ""
    bibtex_key = _derive_bibtex_key(existing_citekey, parsed["author"], fpath.stem)

    with conn:
        if existing is not None:
            doc_id = int(existing["id"])
            conn.execute("DELETE FROM pages WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM chunks WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM outlines WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM figures WHERE doc_id = ?", (doc_id,))
            conn.execute("DELETE FROM doc_references WHERE doc_id = ?", (doc_id,))
            conn.execute(
                """
                UPDATE documents
                SET rel_path = ?, filename = ?, ext = ?, title = ?, author = ?,
                    citekey = CASE WHEN citekey != '' THEN citekey ELSE ? END,
                    size_bytes = ?, mtime_ns = ?, sha256 = ?, page_count = ?, word_count = ?,
                    parser_tier = ?, status = 'indexed', indexed_at = ?
                WHERE id = ?
                """,
                (
                    rel_str,
                    fpath.name,
                    fpath.suffix.lower(),
                    parsed["title"],
                    parsed["author"],
                    bibtex_key,
                    st.st_size,
                    st.st_mtime_ns,
                    sha256,
                    len(pages),
                    word_count,
                    effective_tier,
                    _utc_now(),
                    doc_id,
                ),
            )
        else:
            cur = conn.execute(
                """
                INSERT INTO documents (
                    file_path, rel_path, filename, ext, title, author, citekey,
                    size_bytes, mtime_ns, sha256, page_count, word_count, parser_tier, status, indexed_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'indexed', ?)
                """,
                (
                    abs_str,
                    rel_str,
                    fpath.name,
                    fpath.suffix.lower(),
                    parsed["title"],
                    parsed["author"],
                    bibtex_key,
                    st.st_size,
                    st.st_mtime_ns,
                    sha256,
                    len(pages),
                    word_count,
                    effective_tier,
                    _utc_now(),
                ),
            )
            assert cur.lastrowid is not None
            doc_id = int(cur.lastrowid)

        active_heading = ""
        in_references = False

        for pg in pages:
            pg_num = int(pg["page_num"])
            conn.execute(
                """
                INSERT INTO pages (doc_id, page_num, text, char_count, low_text, ocr_status)
                VALUES (?, ?, ?, ?, ?, ?)
                """,
                (doc_id, pg_num, pg["text"], pg["char_count"], pg["low_text"], pg["ocr_status"]),
            )

            if pg_num in heading_by_page:
                active_heading = heading_by_page[pg_num]
            else:
                for line in pg["text"].splitlines()[:12]:
                    cand = line.strip().lstrip("#").strip()
                    if ACADEMIC_HEADING_RE.match(cand):
                        active_heading = cand
                        break

            section_path = normalize_section_heading(active_heading)
            body_text, ref_entries, in_references = _split_body_and_references(
                pg["text"],
                already_in_refs=in_references or section_path == "references",
            )

            for ref_line in ref_entries:
                doi_m = DOI_RE.search(ref_line)
                yr_m = YEAR_RE.search(ref_line)
                conn.execute(
                    "INSERT INTO doc_references (doc_id, page_no, raw_entry, doi, year) VALUES (?, ?, ?, ?, ?)",
                    (
                        doc_id,
                        pg_num,
                        ref_line[:800],
                        doi_m.group(1).rstrip(".,;)]}") if doi_m else "",
                        int(yr_m.group(1)) if yr_m else None,
                    ),
                )

            block_spans = pg.get("block_spans") or []
            chunk_section = "references" if (in_references and not body_text.strip()) else section_path
            for c_idx, (chunk_txt, char_start, char_end) in enumerate(_chunk_text_with_spans(body_text)):
                breadcrumb = f"[{bibtex_key} | {chunk_section} | hal. {pg_num}]"
                stored_text = f"{breadcrumb}\n{chunk_txt}"
                bbox = _union_bbox_for_span(block_spans, char_start, char_end)
                cur_chunk = conn.execute(
                    """
                    INSERT INTO chunks (doc_id, page_num, chunk_index, heading, filename, text, char_count)
                    VALUES (?, ?, ?, ?, ?, ?, ?)
                    """,
                    (doc_id, pg_num, c_idx, active_heading, fpath.name, stored_text, len(stored_text)),
                )
                assert cur_chunk.lastrowid is not None
                chunk_id = int(cur_chunk.lastrowid)
                chunk_hash = hashlib.sha256(chunk_txt.encode("utf-8")).hexdigest()[:16]
                conn.execute(
                    """
                    INSERT INTO chunk_provenance (
                        chunk_id, doc_id, bibtex_key, section_path, page_no,
                        bbox_json, char_start, char_end, sha256
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        chunk_id,
                        doc_id,
                        bibtex_key,
                        chunk_section,
                        pg_num,
                        json.dumps(bbox),
                        char_start,
                        char_end,
                        chunk_hash,
                    ),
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
    live_norm = {_norm_path_key(p) for p in live_paths}
    rows = conn.execute("SELECT id, file_path FROM documents").fetchall()
    to_delete = [int(r["id"]) for r in rows if _norm_path_key(str(r["file_path"])) not in live_norm]
    if not to_delete:
        return 0
    with conn:
        placeholders = ",".join("?" for _ in to_delete)
        conn.execute(f"DELETE FROM documents WHERE id IN ({placeholders})", to_delete)
    return len(to_delete)


def extract_pdf_annotations(pdf_path: Path) -> list[dict[str, Any]]:
    """Extract highlights, notes, and underlines from a PDF with normalized bbox coordinates."""
    path = Path(pdf_path).resolve()
    if not path.is_file() or path.suffix.lower() != ".pdf":
        return []
    out: list[dict[str, Any]] = []
    with _get_fitz().open(_win_long_path(path)) as doc:
        for page_idx, page in enumerate(doc, start=1):
            pw = max(1.0, float(page.rect.width))
            ph = max(1.0, float(page.rect.height))
            annots = page.annots()
            if not annots:
                continue
            for annot in annots:
                rect = annot.rect
                bbox_norm = [
                    round(max(0.0, min(1.0, rect.x0 / pw)), 4),
                    round(max(0.0, min(1.0, rect.y0 / ph)), 4),
                    round(max(0.0, min(1.0, rect.x1 / pw)), 4),
                    round(max(0.0, min(1.0, rect.y1 / ph)), 4),
                ]
                info = annot.info or {}
                highlighted = ""
                try:
                    highlighted = page.get_text("text", clip=rect).strip()
                except Exception:
                    highlighted = ""
                kind_tuple = annot.type or (0, "unknown")
                kind_name = str(kind_tuple[1] if len(kind_tuple) > 1 else kind_tuple[0])
                content = str(info.get("content") or "").strip()
                if not content and not highlighted:
                    continue
                out.append(
                    {
                        "page_num": page_idx,
                        "kind": kind_name,
                        "author": str(info.get("title") or "").strip(),
                        "content": content,
                        "highlighted_text": highlighted,
                        "bbox_norm": bbox_norm,
                    }
                )
    return out


def list_indexed_documents(workspace_root: Path) -> list[dict[str, Any]]:
    """Return indexed documents with parser tier and retraction metadata."""
    root = Path(workspace_root).resolve()
    conn = connect_db(get_db_path(root))
    try:
        rows = conn.execute(
            """
            SELECT id, filename, rel_path, title, author, year, doi, citekey,
                   page_count, word_count, parser_tier, retraction_status,
                   retraction_note, indexed_at
            FROM documents
            ORDER BY id ASC
            """
        ).fetchall()
        return [dict(r) for r in rows]
    finally:
        conn.close()


def list_indexed_documents_paginated(
    workspace_root: Path,
    *,
    limit: int | None = None,
    offset: int = 0,
    query: str | None = None,
    folder: str | None = None,
    compact: bool = False,
) -> dict[str, Any]:
    """Return paginated indexed documents with total count and optional compact projection."""
    root = Path(workspace_root).resolve()
    safe_offset = max(0, int(offset or 0))
    safe_limit = max(1, min(500, int(limit))) if limit is not None and int(limit) > 0 else None

    clauses: list[str] = []
    params: list[Any] = []
    if query and str(query).strip():
        like_q = f"%{str(query).strip().lower()}%"
        clauses.append(
            "(LOWER(filename) LIKE ? OR LOWER(title) LIKE ? OR LOWER(author) LIKE ? "
            "OR LOWER(rel_path) LIKE ? OR LOWER(citekey) LIKE ?)"
        )
        params.extend([like_q, like_q, like_q, like_q, like_q])
    if folder and str(folder).strip():
        clean_folder = str(folder).strip().replace("\\", "/").strip("/")
        if clean_folder:
            clauses.append("LOWER(rel_path) LIKE ?")
            params.append(f"{clean_folder.lower()}/%")

    where_sql = f"WHERE {' AND '.join(clauses)}" if clauses else ""
    conn = connect_db(get_db_path(root))
    try:
        total = int(conn.execute(f"SELECT COUNT(*) FROM documents {where_sql}", params).fetchone()[0])
        sql = (
            "SELECT id, filename, rel_path, title, author, year, doi, citekey, "
            "page_count, word_count, parser_tier, retraction_status, "
            f"retraction_note, indexed_at FROM documents {where_sql} ORDER BY id ASC"
        )
        query_params = list(params)
        if safe_limit is not None:
            sql += " LIMIT ? OFFSET ?"
            query_params.extend([safe_limit, safe_offset])
        elif safe_offset > 0:
            sql += " LIMIT -1 OFFSET ?"
            query_params.append(safe_offset)

        rows = conn.execute(sql, query_params).fetchall()
        docs: list[dict[str, Any]] = []
        for r in rows:
            item = dict(r)
            if compact:
                item = {k: v for k, v in item.items() if v not in ("", None)}
            docs.append(item)
    finally:
        conn.close()

    next_offset = safe_offset + len(docs)
    has_more = next_offset < total
    return {
        "mode": "list_docs",
        "workspace_root": str(root),
        "total": total,
        "count": len(docs),
        "offset": safe_offset,
        "limit": safe_limit,
        "has_more": has_more,
        "next_offset": next_offset if has_more else None,
        "documents": docs,
    }


def get_sync_status(workspace_root: Path) -> dict[str, Any]:
    root = Path(workspace_root).resolve()
    db_path = get_db_path(root)
    conn = connect_db(db_path)
    try:
        doc_count = conn.execute("SELECT COUNT(*) FROM documents").fetchone()[0]
        page_count = conn.execute("SELECT COUNT(*) FROM pages").fetchone()[0]
        chunk_count = conn.execute("SELECT COUNT(*) FROM chunks").fetchone()[0]
        prov_count = conn.execute("SELECT COUNT(*) FROM chunk_provenance").fetchone()[0]
        ref_count = conn.execute("SELECT COUNT(*) FROM doc_references").fetchone()[0]
        outline_count = conn.execute("SELECT COUNT(*) FROM outlines").fetchone()[0]
        figure_count = conn.execute("SELECT COUNT(*) FROM figures").fetchone()[0]
        low_text_pages = conn.execute("SELECT COUNT(*) FROM pages WHERE low_text = 1").fetchone()[0]
        retracted_docs = conn.execute(
            "SELECT COUNT(*) FROM documents WHERE retraction_status = 'retracted'"
        ).fetchone()[0]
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
        "total_provenance": int(prov_count),
        "total_doc_references": int(ref_count),
        "total_outlines": int(outline_count),
        "total_figures": int(figure_count),
        "low_text_pages": int(low_text_pages),
        "retracted_documents": int(retracted_docs),
        "last_sync_at": last_sync_at,
        "background_running": bg_running,
        "last_background_result": last_bg,
    }


def sync_workspace(
    workspace_root: Path,
    *,
    mode: str = "incremental",
    max_seconds: float = 0.0,
    file_path: str | None = None,
    ocr_fallback: bool = False,
    parser_tier: str = "lite",
    limit: int | None = None,
    offset: int = 0,
    query: str | None = None,
    folder: str | None = None,
    compact: bool = False,
    cancel_event: threading.Event | None = None,
    progress_cb: Callable[[float, str], None] | None = None,
) -> dict[str, Any]:
    """Run workspace indexing in incremental, local_pdf, background, status, list_docs, or reindex_file mode."""
    root = Path(workspace_root).resolve()

    if mode == "status":
        return get_sync_status(root)

    if mode == "list_docs":
        return list_indexed_documents_paginated(
            root,
            limit=limit,
            offset=offset,
            query=query,
            folder=folder,
            compact=compact,
        )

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
            action, zotero_enriched = _index_single_file(
                conn,
                root,
                target,
                st,
                force=True,
                ocr_fallback=ocr_fallback,
                parser_tier=parser_tier,
            )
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
                res = sync_workspace(
                    root,
                    mode="incremental",
                    max_seconds=max_seconds,
                    ocr_fallback=ocr_fallback,
                    parser_tier=parser_tier,
                )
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

    if mode not in ("incremental", "local_pdf"):
        raise ValueError(f"Unsupported sync mode: {mode}")

    t0 = time.monotonic()
    files, discovery_diag = discover_files_with_diagnostics(root)
    live_paths = {str(p.resolve()) for p, _ in files}

    rel_parents: set[str] = set()
    max_depth = 0
    for p, _ in files:
        rel = p.resolve().relative_to(root)
        depth = max(0, len(rel.parts) - 1)
        if depth > max_depth:
            max_depth = depth
        if depth > 0:
            rel_parents.add(rel.parent.as_posix())

    conn = connect_db(get_db_path(root))
    indexed = 0
    skipped = 0
    errors: list[dict[str, str]] = []
    zotero_enriched_total = 0
    remaining = 0

    try:
        deleted = _prune_deleted(conn, live_paths)
        deferred_zotero: list[dict[str, Any]] = []
        total_files = len(files)
        last_prog_ts = t0
        for idx, (fpath, st) in enumerate(files):
            if cancel_event is not None and cancel_event.is_set():
                remaining = total_files - idx
                break
            if idx > 0 and max_seconds > 0 and (time.monotonic() - t0) >= max_seconds:
                remaining = total_files - idx
                break
            rel_lbl = fpath.resolve().relative_to(root).as_posix()
            try:
                action, z_cnt = _index_single_file(
                    conn,
                    root,
                    fpath,
                    st,
                    force=False,
                    defer_zotero_records=deferred_zotero,
                    ocr_fallback=ocr_fallback,
                    parser_tier=parser_tier,
                )
                if action == "indexed":
                    indexed += 1
                else:
                    skipped += 1
                zotero_enriched_total += z_cnt
            except Exception as exc:
                errors.append({"file": rel_lbl, "error": str(exc)})

            if progress_cb is not None and total_files > 0:
                now_ts = time.monotonic()
                is_final = (idx + 1) == total_files
                step = 1 if total_files <= 25 else 5
                if is_final or (idx + 1) % step == 0 or (now_ts - last_prog_ts) >= 0.25:
                    last_prog_ts = now_ts
                    progress_cb(
                        (idx + 1) / total_files,
                        f"Syncing {idx + 1}/{total_files}: {rel_lbl}",
                    )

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
        "mode": mode,
        "status": "partial" if remaining > 0 else "completed",
        "discovered": len(files),
        "subdirectories": len(rel_parents),
        "max_depth": max_depth,
        "indexed": indexed,
        "skipped": skipped,
        "deleted": deleted,
        "remaining": remaining,
        "zotero_enriched": zotero_enriched_total,
        "errors": errors,
        "skipped_unsupported_ext": discovery_diag["skipped_unsupported_ext"],
        "skipped_os_errors": discovery_diag["skipped_os_errors"],
        "skipped_outside_jail": discovery_diag["skipped_outside_jail"],
        "skipped_hidden_dirs": discovery_diag["skipped_hidden_dirs"],
        "elapsed_secs": elapsed,
    }
