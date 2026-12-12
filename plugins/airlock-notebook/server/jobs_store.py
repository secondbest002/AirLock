"""Background job manager with 12s soft ceiling and <300-token research_state.json."""

from __future__ import annotations

import csv
import json
import os
import threading
import uuid
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable

from db import connect_db, get_db_path

SOFT_CEILING_SECS = 12.0
DEFAULT_POLL_AFTER_SECS = 3

_LOCK = threading.Lock()
_CANCEL_EVENTS: dict[str, threading.Event] = {}


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def _upsert_job_row(
    workspace_root: Path,
    job_id: str,
    kind: str,
    status: str,
    *,
    progress: float = 0.0,
    message: str = "",
    result: dict[str, Any] | None = None,
    error: str | None = None,
) -> None:
    now = _utc_now()
    conn = connect_db(get_db_path(workspace_root))
    try:
        with conn:
            existing = conn.execute(
                "SELECT created_at FROM notebook_jobs WHERE job_id = ?",
                (job_id,),
            ).fetchone()
            created_at = str(existing["created_at"]) if existing is not None else now
            conn.execute(
                """
                INSERT INTO notebook_jobs (
                    job_id, kind, status, progress, message, result_json, error, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(job_id) DO UPDATE SET
                    status = excluded.status,
                    progress = excluded.progress,
                    message = excluded.message,
                    result_json = excluded.result_json,
                    error = excluded.error,
                    updated_at = excluded.updated_at
                """,
                (
                    job_id,
                    kind,
                    status,
                    round(max(0.0, min(1.0, float(progress))), 4),
                    message[:400],
                    json.dumps(result, ensure_ascii=False) if result is not None else None,
                    error[:600] if error else None,
                    created_at,
                    now,
                ),
            )
    finally:
        conn.close()


def run_with_ceiling(
    workspace_root: Path,
    kind: str,
    worker_fn: Callable[[threading.Event, Callable[[float, str], None]], dict[str, Any]],
    *,
    ceiling_secs: float = SOFT_CEILING_SECS,
    force_async: bool = False,
    on_complete: Callable[[], None] | None = None,
) -> dict[str, Any]:
    """Run work inside a background thread, promoting seamlessly to an async job after ceiling_secs."""
    root = Path(workspace_root).resolve()
    job_id = f"nbjob_{uuid.uuid4().hex[:10]}"
    cancel_event = threading.Event()
    outcome: dict[str, Any] = {}

    with _LOCK:
        _CANCEL_EVENTS[job_id] = cancel_event

    _upsert_job_row(root, job_id, kind, "working", progress=0.05, message=f"Running {kind}")

    def _progress(pct: float, msg: str = "") -> None:
        _upsert_job_row(root, job_id, kind, "working", progress=pct, message=msg)

    def _runner() -> None:
        try:
            res = worker_fn(cancel_event, _progress)
            if cancel_event.is_set():
                _upsert_job_row(root, job_id, kind, "cancelled", progress=1.0, message="Cancelled", result=res)
                outcome["cancelled"] = True
                outcome["result"] = res
            else:
                _upsert_job_row(root, job_id, kind, "completed", progress=1.0, message="Completed", result=res)
                outcome["result"] = res
        except Exception as exc:
            _upsert_job_row(root, job_id, kind, "failed", progress=1.0, message="Failed", error=str(exc))
            outcome["error"] = exc
        finally:
            if on_complete is not None:
                try:
                    on_complete()
                except Exception:
                    pass
            try:
                build_research_state(root)
            except Exception:
                pass
            with _LOCK:
                _CANCEL_EVENTS.pop(job_id, None)

    th = threading.Thread(target=_runner, name=f"nb-{kind}-{job_id}", daemon=True)
    th.start()

    wait_budget = 0.0 if force_async else max(0.0, float(ceiling_secs))
    th.join(timeout=wait_budget)

    if th.is_alive():
        return {
            "status": "working",
            "job_id": job_id,
            "kind": kind,
            "poll_after_s": DEFAULT_POLL_AFTER_SECS,
            "message": f"Task exceeded {wait_budget:.1f}s ceiling and continues in background.",
        }

    if "error" in outcome:
        raise outcome["error"]

    res = outcome.get("result")
    if isinstance(res, dict):
        return {**res, "job_id": job_id}
    return {"status": "completed", "job_id": job_id, "result": res}


def get_job_status(workspace_root: Path, job_id: str | None = None) -> dict[str, Any]:
    """Return status for a specific job_id or list recent jobs when job_id is omitted."""
    root = Path(workspace_root).resolve()
    conn = connect_db(get_db_path(root))
    try:
        if job_id and job_id.strip():
            row = conn.execute(
                "SELECT * FROM notebook_jobs WHERE job_id = ?",
                (job_id.strip(),),
            ).fetchone()
            if row is None:
                raise ValueError(f"Job not found: job_id={job_id}")
            payload = dict(row)
            raw_res = payload.pop("result_json", None)
            payload["result"] = json.loads(raw_res) if raw_res else None
            return payload

        rows = conn.execute(
            """
            SELECT job_id, kind, status, progress, message, error, created_at, updated_at
            FROM notebook_jobs
            ORDER BY updated_at DESC
            LIMIT 10
            """
        ).fetchall()
        return {"jobs": [dict(r) for r in rows]}
    finally:
        conn.close()


def cancel_job(workspace_root: Path, job_id: str) -> dict[str, Any]:
    """Signal cancellation for an active background job."""
    clean_id = (job_id or "").strip()
    if not clean_id:
        raise ValueError("job_id is required for action='cancel'")

    root = Path(workspace_root).resolve()
    with _LOCK:
        ev = _CANCEL_EVENTS.get(clean_id)
    if ev is not None:
        ev.set()

    conn = connect_db(get_db_path(root))
    try:
        row = conn.execute(
            "SELECT status, kind FROM notebook_jobs WHERE job_id = ?",
            (clean_id,),
        ).fetchone()
        if row is None:
            raise ValueError(f"Job not found: job_id={clean_id}")
        cur_status = str(row["status"])
        if cur_status == "working":
            _upsert_job_row(root, clean_id, str(row["kind"]), "cancelled", progress=1.0, message="Cancelled by user")
            cur_status = "cancelled"
        return {"job_id": clean_id, "status": cur_status}
    finally:
        conn.close()


def build_research_state(workspace_root: Path) -> dict[str, Any]:
    """Build and write compact <300-token research_state.json summary for rapid recovery."""
    root = Path(workspace_root).resolve()
    airlock_dir = root / ".airlock"
    airlock_dir.mkdir(parents=True, exist_ok=True)

    conn = connect_db(get_db_path(root))
    try:
        docs_total = int(conn.execute("SELECT COUNT(*) FROM documents").fetchone()[0])
        pages_total = int(conn.execute("SELECT COUNT(*) FROM pages").fetchone()[0])
        chunks_total = int(conn.execute("SELECT COUNT(*) FROM chunks").fetchone()[0])
        retracted_docs = int(
            conn.execute("SELECT COUNT(*) FROM documents WHERE retraction_status = 'retracted'").fetchone()[0]
        )
        bib_total = 0
        has_bib = conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='bibliography'"
        ).fetchone()
        if has_bib is not None:
            bib_total = int(conn.execute("SELECT COUNT(*) FROM bibliography").fetchone()[0])
        working_jobs = int(
            conn.execute("SELECT COUNT(*) FROM notebook_jobs WHERE status = 'working'").fetchone()[0]
        )
        sync_row = conn.execute("SELECT value FROM sync_meta WHERE key = 'last_sync_at'").fetchone()
        last_sync = str(sync_row[0])[:19] if sync_row else ""
    finally:
        conn.close()

    ledger_path = airlock_dir / "ledger.jsonl"
    claims_total = 0
    verified_claims = 0
    unverified_claims = 0
    if ledger_path.is_file():
        for line in ledger_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                continue
            claims_total += 1
            st = str(rec.get("status") or "").lower()
            if st == "verified":
                verified_claims += 1
            else:
                unverified_claims += 1
    verified_pct = round((verified_claims / claims_total) * 100.0, 1) if claims_total > 0 else 0.0

    matrix_path = airlock_dir / "matrix.csv"
    matrix_rows = 0
    matrix_gaps = 0
    matrix_fill_pct = 0.0
    if matrix_path.is_file():
        with matrix_path.open("r", encoding="utf-8", newline="") as f:
            rows = list(csv.DictReader(f))
        matrix_rows = len(rows)
        total_cells = 0
        gap_cells = 0
        for row in rows:
            for k, v in row.items():
                if k in ("doc_id", "citekey", "filename", "year"):
                    continue
                total_cells += 1
                val = str(v or "").strip()
                if not val or val.upper().startswith("GAP"):
                    gap_cells += 1
        matrix_gaps = gap_cells
        if total_cells > 0:
            matrix_fill_pct = round(((total_cells - gap_cells) / total_cells) * 100.0, 1)

    drafts_dir = root / "drafts"
    draft_files = 0
    if drafts_dir.is_dir():
        drafts_base = drafts_dir.resolve()
        for dirpath, dirnames, filenames in os.walk(drafts_base, followlinks=False):
            dirnames[:] = [
                d
                for d in dirnames
                if not d.startswith(".") and d not in ("node_modules", "__pycache__", "venv")
            ]
            for fname in filenames:
                if fname.startswith(".") or fname.startswith("~$"):
                    continue
                if Path(fname).suffix.lower() in (".md", ".txt", ".docx"):
                    draft_files += 1

    state = {
        "v": "0.2.0",
        "docs": docs_total,
        "pages": pages_total,
        "chunks": chunks_total,
        "bib": bib_total,
        "retracted": retracted_docs,
        "claims": claims_total,
        "verified": verified_claims,
        "unverified": unverified_claims,
        "verified_pct": verified_pct,
        "matrix_rows": matrix_rows,
        "matrix_gaps": matrix_gaps,
        "matrix_fill_pct": matrix_fill_pct,
        "drafts": draft_files,
        "jobs_working": working_jobs,
        "last_sync": last_sync,
    }
    state_path = airlock_dir / "research_state.json"
    state_path.write_text(json.dumps(state, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    return state
