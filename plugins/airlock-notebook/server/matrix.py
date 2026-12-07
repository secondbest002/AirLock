"""Elicit-style literature matrix extraction, CSV/Markdown persistence, and gap analysis."""

from __future__ import annotations

import csv
import re
import threading
from pathlib import Path
from typing import Any, Callable, Sequence

from db import connect_db, get_db_path
from jobs_store import build_research_state

DEFAULT_MATRIX_COLUMNS: tuple[str, ...] = (
    "doc_id",
    "citekey",
    "filename",
    "year",
    "research_question",
    "method",
    "sample_size",
    "key_findings",
    "limitations",
    "evidence_page",
)

_SAMPLE_RE = re.compile(
    r"(?:\b[Nn]\s*=\s*(\d{1,6})\b|\b(\d{1,6})\s+(?:respondents|responden|participants|partisipan|samples|sampel|informan|patients|mahasiswa)\b)",
    re.IGNORECASE,
)
_METHOD_KEYWORDS: tuple[tuple[str, str], ...] = (
    ("pls-sem", "PLS-SEM"),
    ("structural equation", "SEM"),
    ("regresi linear", "Linear Regression"),
    ("linear regression", "Linear Regression"),
    ("logistic regression", "Logistic Regression"),
    ("random forest", "Random Forest"),
    ("transformer", "Transformer / Deep Learning"),
    ("anova", "ANOVA"),
    ("kualitatif", "Qualitative"),
    ("qualitative", "Qualitative"),
    ("studi kasus", "Case Study"),
    ("case study", "Case Study"),
    ("mixed method", "Mixed Methods"),
    ("eksperimen", "Experiment"),
    ("experiment", "Experiment"),
    ("survey", "Survey"),
    ("survei", "Survey"),
)


def _strip_breadcrumb(text: str) -> str:
    if text.startswith("[") and "\n" in text:
        first, rest = text.split("\n", 1)
        if first.endswith("]"):
            return rest.strip()
    return text.strip()


def _pick_sentence(chunks: list[dict[str, Any]], keywords: Sequence[str], preferred_sections: Sequence[str]) -> tuple[str, int | None]:
    for sec in preferred_sections:
        for ch in chunks:
            if ch["section_path"] != sec:
                continue
            body = _strip_breadcrumb(ch["text"])
            for sent in re.split(r"(?<=[.!?])\s+", body):
                low = sent.lower()
                if any(k in low for k in keywords):
                    return (" ".join(sent.split())[:220], int(ch["page_no"]))
    for ch in chunks:
        body = _strip_breadcrumb(ch["text"])
        for sent in re.split(r"(?<=[.!?])\s+", body):
            low = sent.lower()
            if any(k in low for k in keywords):
                return (" ".join(sent.split())[:220], int(ch["page_no"]))
    return ("GAP", None)


def _extract_method(chunks: list[dict[str, Any]]) -> tuple[str, int | None]:
    ordered = sorted(
        chunks,
        key=lambda c: (0 if c["section_path"] == "bab_3_method" else 1, int(c["page_no"])),
    )
    found: list[str] = []
    first_page: int | None = None
    for ch in ordered:
        low = _strip_breadcrumb(ch["text"]).lower()
        for needle, label in _METHOD_KEYWORDS:
            if needle in low and label not in found:
                found.append(label)
                if first_page is None:
                    first_page = int(ch["page_no"])
    if found:
        return (", ".join(found[:3]), first_page)
    return ("GAP", None)


def _extract_sample_size(chunks: list[dict[str, Any]]) -> tuple[str, int | None]:
    ordered = sorted(
        chunks,
        key=lambda c: (0 if c["section_path"] in ("bab_3_method", "bab_4_results") else 1, int(c["page_no"])),
    )
    for ch in ordered:
        body = _strip_breadcrumb(ch["text"])
        m = _SAMPLE_RE.search(body)
        if m:
            val = m.group(1) or m.group(2)
            return (f"N = {val}", int(ch["page_no"]))
    return ("GAP", None)


def propose_matrix_schema(
    workspace_root: Path,
    *,
    doc_ids: Sequence[int] | None = None,
    research_focus: str = "",
    sample_limit: int = 5,
) -> dict[str, Any]:
    """Phase 1 of Elicit-style matrix synthesis: propose schema columns + pilot papers."""
    root = Path(workspace_root).resolve()
    conn = connect_db(get_db_path(root))
    try:
        if doc_ids:
            placeholders = ",".join("?" for _ in doc_ids)
            rows = conn.execute(
                f"SELECT id, filename, title, citekey, year, page_count FROM documents WHERE id IN ({placeholders}) ORDER BY id ASC",
                [int(d) for d in doc_ids],
            ).fetchall()
        else:
            rows = conn.execute(
                "SELECT id, filename, title, citekey, year, page_count FROM documents WHERE ext != '.csv' ORDER BY id ASC LIMIT ?",
                (max(1, min(15, int(sample_limit))),),
            ).fetchall()
    finally:
        conn.close()

    return {
        "action": "propose_schema",
        "research_focus": research_focus.strip(),
        "columns": list(DEFAULT_MATRIX_COLUMNS),
        "pilot_documents": [dict(r) for r in rows],
        "instructions": "Confirm or adjust columns before running notebook_matrix(action='extract').",
    }


def extract_literature_matrix(
    workspace_root: Path,
    *,
    doc_ids: Sequence[int] | None = None,
    columns: Sequence[str] | None = None,
    limit: int = 50,
    cancel_event: threading.Event | None = None,
    progress_cb: Callable[[float, str], None] | None = None,
) -> dict[str, Any]:
    """Phase 2: extract page-anchored matrix rows to `.airlock/matrix.csv` & `matrix.md`."""
    root = Path(workspace_root).resolve()
    cols = [str(c).strip() for c in (columns or DEFAULT_MATRIX_COLUMNS) if str(c).strip()]
    if "citekey" not in cols:
        cols.insert(0, "citekey")

    conn = connect_db(get_db_path(root))
    rows_out: list[dict[str, Any]] = []
    try:
        if doc_ids:
            placeholders = ",".join("?" for _ in doc_ids)
            docs = conn.execute(
                f"SELECT id, filename, title, citekey, year FROM documents WHERE id IN ({placeholders}) ORDER BY id ASC",
                [int(d) for d in doc_ids],
            ).fetchall()
        else:
            docs = conn.execute(
                "SELECT id, filename, title, citekey, year FROM documents WHERE ext != '.csv' ORDER BY id ASC LIMIT ?",
                (max(1, min(50, int(limit))),),
            ).fetchall()

        total_docs = max(1, len(docs))
        for idx, doc in enumerate(docs, start=1):
            if cancel_event is not None and cancel_event.is_set():
                break
            did = int(doc["id"])
            chunk_rows = conn.execute(
                """
                SELECT c.id, c.page_num AS page_no, c.heading, c.text,
                       COALESCE(cp.section_path, 'body') AS section_path
                FROM chunks c
                LEFT JOIN chunk_provenance cp ON cp.chunk_id = c.id
                WHERE c.doc_id = ?
                ORDER BY c.page_num ASC, c.chunk_index ASC
                """,
                (did,),
            ).fetchall()
            chunks = [dict(r) for r in chunk_rows]
            citekey = str(doc["citekey"] or Path(doc["filename"]).stem)

            rq, rq_pg = _pick_sentence(
                chunks,
                ("research question", "aim", "purpose", "bertujuan", "rumusan", "investigate", "examine"),
                ("abstract", "bab_1_introduction"),
            )
            method, m_pg = _extract_method(chunks)
            sample, s_pg = _extract_sample_size(chunks)
            findings, f_pg = _pick_sentence(
                chunks,
                ("finding", "result", "significant", "signifikan", "berpengaruh", "menunjukkan", "r2", "accuracy", "showed"),
                ("bab_4_results", "bab_5_conclusion", "abstract"),
            )
            limits, l_pg = _pick_sentence(
                chunks,
                ("limitation", "keterbatasan", "future work", "penelitian selanjutnya", "shortcoming", "restricted"),
                ("bab_5_conclusion", "bab_4_results"),
            )

            ev_pages = sorted({p for p in (rq_pg, m_pg, s_pg, f_pg, l_pg) if p is not None})
            evidence_ref = (
                f"[{citekey}, hal. {', '.join(str(p) for p in ev_pages)}]"
                if ev_pages
                else f"[{citekey}, hal. 1]"
            )

            full_record = {
                "doc_id": did,
                "citekey": citekey,
                "filename": doc["filename"],
                "year": doc["year"] if doc["year"] is not None else "GAP",
                "research_question": rq,
                "method": method,
                "sample_size": sample,
                "key_findings": findings,
                "limitations": limits,
                "evidence_page": evidence_ref,
            }
            rows_out.append({c: full_record.get(c, "GAP") for c in cols})
            if progress_cb is not None:
                progress_cb(idx / total_docs, f"Extracted matrix row {idx}/{total_docs}")
    finally:
        conn.close()

    airlock_dir = root / ".airlock"
    airlock_dir.mkdir(parents=True, exist_ok=True)
    csv_path = airlock_dir / "matrix.csv"
    with csv_path.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=cols)
        writer.writeheader()
        for r in rows_out:
            writer.writerow(r)

    md_lines = [
        "| " + " | ".join(cols) + " |",
        "| " + " | ".join("---" for _ in cols) + " |",
    ]
    for r in rows_out:
        cells = [str(r.get(c, "")).replace("|", "\\|").replace("\n", " ") for c in cols]
        md_lines.append("| " + " | ".join(cells) + " |")
    md_path = airlock_dir / "matrix.md"
    md_path.write_text("\n".join(md_lines) + "\n", encoding="utf-8")

    gaps = query_matrix_gaps(root)
    build_research_state(root)
    return {
        "action": "extract",
        "status": "completed",
        "rows_count": len(rows_out),
        "csv_path": ".airlock/matrix.csv",
        "md_path": ".airlock/matrix.md",
        "gap_summary": gaps,
        "preview_rows": rows_out[:5],
    }


def query_matrix_gaps(workspace_root: Path) -> dict[str, Any]:
    """Summarize fill rates, GAP cells, year range, and method diversity from `.airlock/matrix.csv`."""
    root = Path(workspace_root).resolve()
    csv_path = root / ".airlock" / "matrix.csv"
    if not csv_path.is_file():
        return {
            "exists": False,
            "rows_count": 0,
            "fill_pct": 0.0,
            "total_gaps": 0,
            "column_gaps": {},
            "gap_entries": [],
        }

    with csv_path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        cols = list(reader.fieldnames or [])
        rows = list(reader)

    meta_cols = {"doc_id", "citekey", "filename", "evidence_page"}
    target_cols = [c for c in cols if c not in meta_cols]
    col_gaps = {c: 0 for c in target_cols}
    gap_entries: list[dict[str, str]] = []
    years: list[int] = []
    methods: dict[str, int] = {}

    total_cells = 0
    gap_cells = 0
    for row in rows:
        ck = str(row.get("citekey") or row.get("filename") or "")
        yr_raw = str(row.get("year") or "").strip()
        if yr_raw.isdigit():
            years.append(int(yr_raw))
        meth_raw = str(row.get("method") or "").strip()
        if meth_raw and not meth_raw.upper().startswith("GAP"):
            for part in [m.strip() for m in meth_raw.split(",") if m.strip()]:
                methods[part] = methods.get(part, 0) + 1
        for col in target_cols:
            total_cells += 1
            val = str(row.get(col) or "").strip()
            if not val or val.upper().startswith("GAP"):
                gap_cells += 1
                col_gaps[col] = col_gaps.get(col, 0) + 1
                gap_entries.append({"citekey": ck, "column": col})

    fill_pct = round(((total_cells - gap_cells) / total_cells) * 100.0, 1) if total_cells > 0 else 0.0
    return {
        "exists": True,
        "rows_count": len(rows),
        "fill_pct": fill_pct,
        "total_gaps": gap_cells,
        "column_gaps": col_gaps,
        "year_range": [min(years), max(years)] if years else [],
        "methods_distribution": methods,
        "gap_entries": gap_entries[:25],
    }
