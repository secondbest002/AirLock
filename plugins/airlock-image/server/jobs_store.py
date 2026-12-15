"""Background job manager with soft ceiling for ImageAir library scans."""

from __future__ import annotations

import json
import threading
import uuid
from typing import Any, Callable

from db import ImageAirDB, utc_now

SOFT_CEILING_SECS = 8.0
DEFAULT_POLL_AFTER_SECS = 2

_LOCK = threading.Lock()
_CANCEL_EVENTS: dict[str, threading.Event] = {}


def _upsert_job_row(
    db: ImageAirDB,
    job_id: str,
    kind: str,
    status: str,
    *,
    progress: float = 0.0,
    message: str = "",
    result: dict[str, Any] | None = None,
    error: str | None = None,
) -> None:
    now = utc_now()
    with db.connect() as conn:
        existing = conn.execute(
            "SELECT created_at FROM image_jobs WHERE job_id = ?",
            (job_id,),
        ).fetchone()
        created_at = str(existing["created_at"]) if existing is not None else now
        conn.execute(
            """
            INSERT INTO image_jobs (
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
                json.dumps(result, ensure_ascii=False, separators=(",", ":")) if result is not None else None,
                error[:600] if error else None,
                created_at,
                now,
            ),
        )


def run_with_ceiling(
    db: ImageAirDB,
    kind: str,
    worker_fn: Callable[[threading.Event, Callable[[float, str], None]], dict[str, Any]],
    *,
    ceiling_secs: float = SOFT_CEILING_SECS,
    force_async: bool = False,
) -> dict[str, Any]:
    """Run work inside a background thread, promoting seamlessly to an async job after ceiling_secs."""
    job_id = f"imgjob_{uuid.uuid4().hex[:10]}"
    cancel_event = threading.Event()
    outcome: dict[str, Any] = {}

    with _LOCK:
        _CANCEL_EVENTS[job_id] = cancel_event

    _upsert_job_row(db, job_id, kind, "working", progress=0.05, message=f"Running {kind}")

    def _progress(pct: float, msg: str = "") -> None:
        _upsert_job_row(db, job_id, kind, "working", progress=pct, message=msg)

    def _runner() -> None:
        try:
            res = worker_fn(cancel_event, _progress)
            if cancel_event.is_set():
                _upsert_job_row(db, job_id, kind, "cancelled", progress=1.0, message="Cancelled", result=res)
                outcome["cancelled"] = True
                outcome["result"] = res
            else:
                _upsert_job_row(db, job_id, kind, "completed", progress=1.0, message="Completed", result=res)
                outcome["result"] = res
        except Exception as exc:
            _upsert_job_row(db, job_id, kind, "failed", progress=1.0, message="Failed", error=str(exc))
            outcome["error"] = exc
        finally:
            with _LOCK:
                _CANCEL_EVENTS.pop(job_id, None)

    th = threading.Thread(target=_runner, name=f"image-{kind}-{job_id}", daemon=True)
    th.start()

    if not force_async and ceiling_secs > 0:
        th.join(timeout=ceiling_secs)
    elif not force_async and ceiling_secs <= 0:
        th.join()

    if th.is_alive():
        return {
            "status": "working",
            "job_id": job_id,
            "kind": kind,
            "poll_after_secs": DEFAULT_POLL_AFTER_SECS,
            "message": f"Background {kind} promoted after {ceiling_secs:.1f}s ceiling.",
        }

    if "error" in outcome:
        raise outcome["error"]

    final_res = dict(outcome.get("result") or {})
    final_res.setdefault("job_id", job_id)
    if outcome.get("cancelled"):
        final_res["status"] = "cancelled"
    return final_res


def get_job_status(db: ImageAirDB, job_id: str | None = None) -> dict[str, Any]:
    """Return status for a specific job_id, or the most recent job if omitted."""
    with db.connect() as conn:
        if job_id:
            row = conn.execute(
                "SELECT * FROM image_jobs WHERE job_id = ?",
                (job_id,),
            ).fetchone()
        else:
            row = conn.execute(
                "SELECT * FROM image_jobs ORDER BY updated_at DESC LIMIT 1"
            ).fetchone()

    if row is None:
        return {"status": "not_found", "job_id": job_id}

    parsed_result: Any = None
    if row["result_json"]:
        try:
            parsed_result = json.loads(row["result_json"])
        except Exception:
            parsed_result = None

    return {
        "job_id": str(row["job_id"]),
        "kind": str(row["kind"]),
        "status": str(row["status"]),
        "progress": float(row["progress"] or 0.0),
        "message": str(row["message"] or ""),
        "result": parsed_result,
        "error": row["error"],
        "created_at": str(row["created_at"]),
        "updated_at": str(row["updated_at"]),
    }


def cancel_job(db: ImageAirDB, job_id: str) -> dict[str, Any]:
    """Signal a running background scan job to cancel."""
    with _LOCK:
        ev = _CANCEL_EVENTS.get(job_id)
    if ev is not None:
        ev.set()
        return {"job_id": job_id, "status": "cancelling"}
    cur = get_job_status(db, job_id)
    return {"job_id": job_id, "status": cur.get("status", "not_found")}
