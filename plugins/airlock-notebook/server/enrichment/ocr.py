"""OCR page triage, Windows Tesseract auto-detection, Tier 1 PyMuPDF OCR, and checkpointed indexing queue."""

from __future__ import annotations

import os
import re
import sqlite3
import unicodedata
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Literal, Sequence

PageOcrClass = Literal["digital", "tier1_ocr", "blank_skip"]

_WS_RE = re.compile(r"\s+")

DEFAULT_WINDOWS_TESSDATA_DIRS: tuple[str, ...] = (
    r"C:\Program Files\Tesseract-OCR\tessdata",
    r"C:\Program Files (x86)\Tesseract-OCR\tessdata",
)

DEFAULT_POSIX_TESSDATA_DIRS: tuple[str, ...] = (
    "/usr/share/tesseract-ocr/5/tessdata",
    "/usr/share/tesseract-ocr/4.00/tessdata",
    "/usr/share/tessdata",
    "/opt/homebrew/share/tessdata",
    "/usr/local/share/tessdata",
)


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


class TesseractUnavailableError(RuntimeError):
    """Raised when Tier 1 OCR is requested with `raise_on_missing=True` and Tesseract is unavailable."""


@dataclass(frozen=True)
class TessdataDetection:
    """Result of probing host paths for Tesseract `tessdata` language models."""

    found: bool
    tessdata_dir: str | None
    available_languages: tuple[str, ...]
    missing_languages: tuple[str, ...]
    resolved_language_arg: str | None


@dataclass(frozen=True)
class OcrPageResult:
    """Structured result from running Tier 1 OCR on a single PDF page."""

    ok: bool
    text: str
    language: str
    dpi: int
    tessdata_dir: str | None = None
    error: str | None = None


def _unknown_char_ratio(non_ws_text: str) -> float:
    if not non_ws_text:
        return 0.0
    bad = 0
    for ch in non_ws_text:
        code = ord(ch)
        if ch == "\ufffd" or code < 32:
            bad += 1
            continue
        cat = unicodedata.category(ch)
        if cat in ("Cn", "Co", "Cc"):
            bad += 1
    return bad / len(non_ws_text)


def classify_page_for_ocr(
    text: str,
    img_coverage: float,
    *,
    char_threshold: int = 120,
    img_coverage_threshold: float = 0.35,
    unk_ratio_threshold: float = 0.05,
) -> PageOcrClass:
    """Classify a PDF page as `'digital'`, `'tier1_ocr'`, or `'blank_skip'`.

    Rules:
    - `'blank_skip'`: zero visible text and image coverage below `img_coverage_threshold`
      (empty separator or blank verso page).
    - `'tier1_ocr'`:
      1. Visible characters below `char_threshold` AND image coverage >= `img_coverage_threshold`
         (scanned page or rasterized slide/figure).
      2. Visible characters >= 1 AND unknown/garbled character ratio >= `unk_ratio_threshold`
         (broken ToUnicode CMap / corrupted PDF font encoding).
    - `'digital'`: clean digital text layer (including short title/divider pages with low image coverage).
    """
    cov = max(0.0, min(1.0, float(img_coverage)))
    compact = _WS_RE.sub("", text or "")
    char_count = len(compact)

    if char_count == 0:
        return "tier1_ocr" if cov >= img_coverage_threshold else "blank_skip"

    unk_ratio = _unknown_char_ratio(compact)
    if unk_ratio >= unk_ratio_threshold:
        return "tier1_ocr"

    if char_count < char_threshold and cov >= img_coverage_threshold:
        return "tier1_ocr"

    return "digital"


def _candidate_tessdata_dirs(
    extra_search_dirs: Sequence[str | Path] | None = None,
    *,
    env: dict[str, str] | None = None,
) -> list[Path]:
    env_map = env if env is not None else dict(os.environ)
    candidates: list[Path] = []

    if extra_search_dirs:
        for d in extra_search_dirs:
            candidates.append(Path(d))

    env_prefix = env_map.get("TESSDATA_PREFIX", "").strip()
    if env_prefix:
        p = Path(env_prefix)
        candidates.append(p)
        if p.name.lower() != "tessdata":
            candidates.append(p / "tessdata")

    local_app_data = env_map.get("LOCALAPPDATA", "").strip()
    if local_app_data:
        candidates.append(Path(local_app_data) / "Programs" / "Tesseract-OCR" / "tessdata")

    for raw in DEFAULT_WINDOWS_TESSDATA_DIRS:
        candidates.append(Path(raw))
    for raw in DEFAULT_POSIX_TESSDATA_DIRS:
        candidates.append(Path(raw))

    seen: set[str] = set()
    deduped: list[Path] = []
    for path in candidates:
        key = str(path).lower()
        if key not in seen:
            seen.add(key)
            deduped.append(path)
    return deduped


def detect_tessdata(
    languages: Sequence[str] = ("ind", "eng"),
    *,
    extra_search_dirs: Sequence[str | Path] | None = None,
    env: dict[str, str] | None = None,
) -> TessdataDetection:
    """Auto-detect `TESSDATA_PREFIX` and verify `.traineddata` language availability."""
    requested = [lang.strip() for lang in languages if lang and lang.strip()]
    best_match: TessdataDetection | None = None

    for candidate in _candidate_tessdata_dirs(extra_search_dirs=extra_search_dirs, env=env):
        if not candidate.is_dir():
            continue
        available = tuple(
            lang for lang in requested if (candidate / f"{lang}.traineddata").is_file()
        )
        missing = tuple(lang for lang in requested if lang not in available)
        if available:
            detection = TessdataDetection(
                found=True,
                tessdata_dir=str(candidate),
                available_languages=available,
                missing_languages=missing,
                resolved_language_arg="+".join(available),
            )
            if not missing:
                return detection
            if best_match is None or len(available) > len(best_match.available_languages):
                best_match = detection

    if best_match is not None:
        return best_match

    return TessdataDetection(
        found=False,
        tessdata_dir=None,
        available_languages=(),
        missing_languages=tuple(requested),
        resolved_language_arg=None,
    )


def run_tier1_ocr_page(
    page: Any,
    *,
    language: str = "ind+eng",
    dpi: int = 200,
    full: bool = True,
    tessdata_dir: str | Path | None = None,
    raise_on_missing: bool = False,
) -> OcrPageResult:
    """Run Tier 1 OCR on a PyMuPDF `fitz.Page` via `page.get_textpage_ocr(...)`.

    Gracefully returns `OcrPageResult(ok=False, error=...)` if Tesseract or its
    `tessdata` models are not installed on the host (unless `raise_on_missing=True`).
    """
    requested_langs = tuple(part.strip() for part in language.split("+") if part.strip()) or ("eng",)
    extra_dirs = [tessdata_dir] if tessdata_dir is not None else None
    detection = detect_tessdata(languages=requested_langs, extra_search_dirs=extra_dirs)

    if not detection.found or not detection.tessdata_dir or not detection.resolved_language_arg:
        msg = (
            "Tesseract OCR tessdata not found on host "
            f"(searched for {', '.join(requested_langs)}.traineddata). "
            r"Install Tesseract OCR (e.g. `winget install UB-Mannheim.TesseractOCR`) "
            r"and ensure `C:\Program Files\Tesseract-OCR\tessdata` contains `ind.traineddata` and `eng.traineddata`."
        )
        if raise_on_missing:
            raise TesseractUnavailableError(msg)
        return OcrPageResult(
            ok=False,
            text="",
            language=language,
            dpi=dpi,
            tessdata_dir=None,
            error=msg,
        )

    prev_tessdata = os.environ.get("TESSDATA_PREFIX")
    try:
        os.environ["TESSDATA_PREFIX"] = detection.tessdata_dir
        if not hasattr(page, "get_textpage_ocr"):
            raise AttributeError("Provided page object does not implement get_textpage_ocr()")

        textpage = page.get_textpage_ocr(
            language=detection.resolved_language_arg,
            dpi=int(dpi),
            full=bool(full),
        )
        if hasattr(page, "get_text"):
            extracted = page.get_text("text", textpage=textpage)
        elif hasattr(textpage, "extractText"):
            extracted = textpage.extractText()
        else:
            extracted = str(textpage)

        return OcrPageResult(
            ok=True,
            text=extracted or "",
            language=detection.resolved_language_arg,
            dpi=int(dpi),
            tessdata_dir=detection.tessdata_dir,
            error=None,
        )
    except Exception as exc:
        msg = f"Tier 1 OCR failed ({type(exc).__name__}): {exc}"
        if raise_on_missing:
            raise TesseractUnavailableError(msg) from exc
        return OcrPageResult(
            ok=False,
            text="",
            language=detection.resolved_language_arg,
            dpi=int(dpi),
            tessdata_dir=detection.tessdata_dir,
            error=msg,
        )
    finally:
        if prev_tessdata is None:
            os.environ.pop("TESSDATA_PREFIX", None)
        else:
            os.environ["TESSDATA_PREFIX"] = prev_tessdata


# ---------------------------------------------------------------------------
# Persistent `indexing_queue` table + 10-page checkpoint helpers
# ---------------------------------------------------------------------------


def ensure_indexing_queue_schema(conn: sqlite3.Connection) -> None:
    """Create persistent `indexing_queue` table and index if missing."""
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS indexing_queue (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL UNIQUE,
            file_path TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'running', 'completed', 'failed')),
            total_pages INTEGER NOT NULL DEFAULT 0,
            last_checkpoint_page INTEGER NOT NULL DEFAULT 0,
            checkpoint_interval INTEGER NOT NULL DEFAULT 10,
            attempts INTEGER NOT NULL DEFAULT 0,
            error_message TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            started_at TEXT,
            completed_at TEXT
        )
        """
    )
    conn.execute(
        """
        CREATE INDEX IF NOT EXISTS idx_indexing_queue_status_updated
        ON indexing_queue (status, updated_at)
        """
    )
    conn.commit()


def _row_to_job_dict(row: sqlite3.Row | tuple[Any, ...] | None) -> dict[str, Any] | None:
    if row is None:
        return None
    keys = (
        "id",
        "doc_id",
        "file_path",
        "status",
        "total_pages",
        "last_checkpoint_page",
        "checkpoint_interval",
        "attempts",
        "error_message",
        "created_at",
        "updated_at",
        "started_at",
        "completed_at",
    )
    return dict(zip(keys, row))


_JOB_SELECT = """
    SELECT id, doc_id, file_path, status, total_pages, last_checkpoint_page,
           checkpoint_interval, attempts, error_message, created_at, updated_at,
           started_at, completed_at
    FROM indexing_queue
"""


def enqueue_doc(
    conn: sqlite3.Connection,
    doc_id: int,
    file_path: str,
    *,
    total_pages: int = 0,
    checkpoint_interval: int = 10,
) -> dict[str, Any]:
    """Insert or reset a document job in `indexing_queue`."""
    ensure_indexing_queue_schema(conn)
    now = _utc_now()
    conn.execute(
        """
        INSERT INTO indexing_queue (
            doc_id, file_path, status, total_pages, last_checkpoint_page,
            checkpoint_interval, attempts, error_message, created_at, updated_at
        )
        VALUES (?, ?, 'pending', ?, 0, ?, 0, NULL, ?, ?)
        ON CONFLICT(doc_id) DO UPDATE SET
            file_path = excluded.file_path,
            status = 'pending',
            total_pages = excluded.total_pages,
            last_checkpoint_page = 0,
            checkpoint_interval = excluded.checkpoint_interval,
            error_message = NULL,
            updated_at = excluded.updated_at,
            completed_at = NULL
        """,
        (int(doc_id), file_path, int(total_pages), max(1, int(checkpoint_interval)), now, now),
    )
    conn.commit()
    row = conn.execute(f"{_JOB_SELECT} WHERE doc_id = ?", (int(doc_id),)).fetchone()
    job = _row_to_job_dict(row)
    assert job is not None
    return job


def claim_next_job(conn: sqlite3.Connection) -> dict[str, Any] | None:
    """Atomically claim the next `'pending'` job and transition it to `'running'`."""
    ensure_indexing_queue_schema(conn)
    row = conn.execute(
        f"{_JOB_SELECT} WHERE status = 'pending' ORDER BY id ASC LIMIT 1"
    ).fetchone()
    if row is None:
        return None

    job_id = int(row[0])
    now = _utc_now()
    conn.execute(
        """
        UPDATE indexing_queue
        SET status = 'running',
            attempts = attempts + 1,
            started_at = COALESCE(started_at, ?),
            updated_at = ?,
            error_message = NULL
        WHERE id = ? AND status = 'pending'
        """,
        (now, now, job_id),
    )
    conn.commit()
    updated = conn.execute(f"{_JOB_SELECT} WHERE id = ?", (job_id,)).fetchone()
    return _row_to_job_dict(updated)


def update_checkpoint(
    conn: sqlite3.Connection,
    job_id: int,
    page_num: int,
    *,
    force: bool = False,
) -> bool:
    """Persist `last_checkpoint_page` every `checkpoint_interval` (default 10) pages.

    Returns True if a checkpoint write was persisted, False if skipped between intervals.
    """
    row = conn.execute(
        "SELECT total_pages, last_checkpoint_page, checkpoint_interval FROM indexing_queue WHERE id = ?",
        (int(job_id),),
    ).fetchone()
    if row is None:
        raise KeyError(f"indexing_queue job {job_id} not found")

    total_pages, last_cp, interval = int(row[0]), int(row[1]), max(1, int(row[2]))
    target_page = int(page_num)
    if target_page <= last_cp and not force:
        return False

    should_flush = (
        force
        or (target_page % interval == 0)
        or (total_pages > 0 and target_page >= total_pages)
    )
    if not should_flush:
        return False

    conn.execute(
        """
        UPDATE indexing_queue
        SET last_checkpoint_page = ?,
            updated_at = ?
        WHERE id = ?
        """,
        (target_page, _utc_now(), int(job_id)),
    )
    conn.commit()
    return True


def complete_job(
    conn: sqlite3.Connection,
    job_id: int,
    *,
    final_page: int | None = None,
) -> dict[str, Any]:
    """Mark a job as `'completed'` and record final checkpoint page."""
    now = _utc_now()
    if final_page is not None:
        conn.execute(
            """
            UPDATE indexing_queue
            SET status = 'completed',
                last_checkpoint_page = ?,
                error_message = NULL,
                completed_at = ?,
                updated_at = ?
            WHERE id = ?
            """,
            (int(final_page), now, now, int(job_id)),
        )
    else:
        conn.execute(
            """
            UPDATE indexing_queue
            SET status = 'completed',
                last_checkpoint_page = CASE
                    WHEN total_pages > last_checkpoint_page THEN total_pages
                    ELSE last_checkpoint_page
                END,
                error_message = NULL,
                completed_at = ?,
                updated_at = ?
            WHERE id = ?
            """,
            (now, now, int(job_id)),
        )
    conn.commit()
    row = conn.execute(f"{_JOB_SELECT} WHERE id = ?", (int(job_id),)).fetchone()
    job = _row_to_job_dict(row)
    if job is None:
        raise KeyError(f"indexing_queue job {job_id} not found")
    return job


def fail_job(
    conn: sqlite3.Connection,
    job_id: int,
    error_message: str,
    *,
    retryable: bool = False,
) -> dict[str, Any]:
    """Mark a job `'failed'` (or back to `'pending'` if `retryable=True`) preserving its last checkpoint."""
    next_status = "pending" if retryable else "failed"
    now = _utc_now()
    conn.execute(
        """
        UPDATE indexing_queue
        SET status = ?,
            error_message = ?,
            updated_at = ?
        WHERE id = ?
        """,
        (next_status, str(error_message), now, int(job_id)),
    )
    conn.commit()
    row = conn.execute(f"{_JOB_SELECT} WHERE id = ?", (int(job_id),)).fetchone()
    job = _row_to_job_dict(row)
    if job is None:
        raise KeyError(f"indexing_queue job {job_id} not found")
    return job
