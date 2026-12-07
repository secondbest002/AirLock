"""Claim-evidence ledger (`ledger.jsonl`) and deterministic Levenshtein >= 0.90 audit gate."""

from __future__ import annotations

import json
import re
import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from db import connect_db, get_db_path
from jobs_store import build_research_state
from workspace_resolver import resolve_jailed_path

DEFAULT_QUOTE_THRESHOLD = 0.90

CITEKEY_TAG_RE = re.compile(r"@([A-Za-z0-9_:-]+)")
DOI_RE = re.compile(r"\b(10\.\d{4,9}/[-._;()/:A-Za-z0-9]+)\b", re.IGNORECASE)
QUOTE_RE = re.compile(r'["\u201c]([^"\u201d\n]{20,600})["\u201d]')


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def normalize_for_quote_match(text: str) -> str:
    """Normalize typography/whitespace/breadcrumbs cleanly without hiding content words."""
    if not text:
        return ""
    lines = [
        line
        for line in text.splitlines()
        if not (line.startswith("[") and "| hal." in line and line.endswith("]"))
    ]
    joined = "\n".join(lines)
    joined = (
        joined.replace("\u201c", '"')
        .replace("\u201d", '"')
        .replace("\u2018", "'")
        .replace("\u2019", "'")
        .replace("\u2013", "-")
        .replace("\u2014", "-")
        .replace("\xa0", " ")
    )
    return " ".join(joined.lower().split())


def levenshtein_distance(a: str, b: str) -> int:
    """Space-optimized Wagner-Fischer edit distance between two strings."""
    if a == b:
        return 0
    if len(a) < len(b):
        a, b = b, a
    if not b:
        return len(a)
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, start=1):
        curr = [i]
        for j, cb in enumerate(b, start=1):
            cost = 0 if ca == cb else 1
            curr.append(min(curr[j - 1] + 1, prev[j] + 1, prev[j - 1] + cost))
        prev = curr
    return prev[-1]


def levenshtein_similarity(a: str, b: str) -> float:
    """Normalized Levenshtein similarity in [0.0, 1.0]."""
    if not a and not b:
        return 1.0
    max_len = max(len(a), len(b))
    if max_len == 0:
        return 1.0
    dist = levenshtein_distance(a, b)
    return round(max(0.0, 1.0 - (dist / max_len)), 4)


def find_best_quote_match(quote: str, candidate_text: str) -> tuple[float, str]:
    """Find best sliding-window Levenshtein similarity of `quote` inside `candidate_text`."""
    norm_q = normalize_for_quote_match(quote)
    norm_c = normalize_for_quote_match(candidate_text)
    if not norm_q or not norm_c:
        return (0.0, "")

    if norm_q in norm_c:
        pos = norm_c.find(norm_q)
        return (1.0, norm_c[pos : pos + len(norm_q)])

    if len(norm_c) <= len(norm_q) + 20:
        return (levenshtein_similarity(norm_q, norm_c), norm_c[: len(norm_q) + 20])

    q_words = norm_q.split()
    c_words = norm_c.split()
    w_len = len(q_words)
    if w_len == 0 or not c_words:
        return (0.0, "")

    q_set = set(q_words)
    best_sim = 0.0
    best_excerpt = ""
    min_win = max(1, w_len - max(2, w_len // 5))
    max_win = min(len(c_words), w_len + max(2, w_len // 5))
    candidate_spans: list[tuple[int, int, float]] = []

    for win_size in {w_len, min_win, max_win}:
        if win_size > len(c_words):
            continue
        for start in range(0, len(c_words) - win_size + 1):
            window_words = c_words[start : start + win_size]
            overlap = len(q_set & set(window_words)) / len(q_set)
            if overlap >= 0.45:
                candidate_spans.append((start, start + win_size, overlap))

    candidate_spans.sort(key=lambda item: -item[2])
    for start, end, _ in candidate_spans[:24]:
        excerpt = " ".join(c_words[start:end])
        sim = levenshtein_similarity(norm_q, excerpt)
        if sim > best_sim:
            best_sim = sim
            best_excerpt = excerpt
        if best_sim >= 0.99:
            break

    return (round(best_sim, 4), best_excerpt)


def _lookup_target_docs(
    conn: sqlite3.Connection,
    *,
    doc_id: int | None = None,
    citekey: str | None = None,
) -> list[sqlite3.Row]:
    if doc_id is not None:
        return conn.execute(
            "SELECT id, filename, citekey, retraction_status FROM documents WHERE id = ?",
            (int(doc_id),),
        ).fetchall()
    if citekey and citekey.strip():
        ck = citekey.strip()
        rows = conn.execute(
            """
            SELECT id, filename, citekey, retraction_status
            FROM documents
            WHERE LOWER(citekey) = LOWER(?) OR LOWER(filename) = LOWER(?)
            """,
            (ck, ck),
        ).fetchall()
        return rows
    return conn.execute("SELECT id, filename, citekey, retraction_status FROM documents").fetchall()


def verify_quote_against_corpus(
    conn: sqlite3.Connection,
    quote: str,
    *,
    doc_id: int | None = None,
    citekey: str | None = None,
    page_no: int | None = None,
    threshold: float = DEFAULT_QUOTE_THRESHOLD,
) -> dict[str, Any]:
    """Deterministic quote-substring + Levenshtein (>= 0.90) verifier against indexed `pages`."""
    docs = _lookup_target_docs(conn, doc_id=doc_id, citekey=citekey)
    if not docs:
        return {
            "status": "missing_source",
            "similarity": 0.0,
            "matched_page": None,
            "excerpt": "",
            "doc_id": doc_id,
            "citekey": citekey or "",
            "filename": "",
        }

    doc_ids = [int(d["id"]) for d in docs]
    doc_map = {int(d["id"]): dict(d) for d in docs}
    placeholders = ",".join("?" for _ in doc_ids)

    best_page_hit: tuple[float, int, int, str] = (0.0, doc_ids[0], 0, "")
    if page_no is not None:
        cited_pages = conn.execute(
            f"SELECT doc_id, page_num, text FROM pages WHERE doc_id IN ({placeholders}) AND page_num = ?",
            [*doc_ids, int(page_no)],
        ).fetchall()
        for pg in cited_pages:
            sim, excerpt = find_best_quote_match(quote, str(pg["text"] or ""))
            if sim > best_page_hit[0]:
                best_page_hit = (sim, int(pg["doc_id"]), int(pg["page_num"]), excerpt)
        if best_page_hit[0] >= threshold:
            meta = doc_map[best_page_hit[1]]
            return {
                "status": "verified",
                "similarity": best_page_hit[0],
                "matched_page": best_page_hit[2],
                "excerpt": best_page_hit[3],
                "doc_id": best_page_hit[1],
                "citekey": meta.get("citekey") or "",
                "filename": meta.get("filename") or "",
            }

    all_pages = conn.execute(
        f"SELECT doc_id, page_num, text FROM pages WHERE doc_id IN ({placeholders}) ORDER BY doc_id ASC, page_num ASC",
        doc_ids,
    ).fetchall()
    best_any: tuple[float, int, int, str] = best_page_hit
    for pg in all_pages:
        if page_no is not None and int(pg["page_num"]) == int(page_no):
            continue
        sim, excerpt = find_best_quote_match(quote, str(pg["text"] or ""))
        if sim > best_any[0]:
            best_any = (sim, int(pg["doc_id"]), int(pg["page_num"]), excerpt)
        if best_any[0] >= 0.99:
            break

    meta = doc_map.get(best_any[1], {})
    if best_any[0] >= threshold:
        status = "page_wrong" if (page_no is not None and best_any[2] != int(page_no)) else "verified"
    else:
        status = "quote_mismatch"
    return {
        "status": status,
        "similarity": best_any[0],
        "matched_page": best_any[2] if best_any[2] > 0 else None,
        "excerpt": best_any[3],
        "doc_id": best_any[1] if best_any[2] > 0 else doc_ids[0],
        "citekey": meta.get("citekey") or citekey or "",
        "filename": meta.get("filename") or "",
    }


def _ledger_path(workspace_root: Path) -> Path:
    d = Path(workspace_root).resolve() / ".airlock"
    d.mkdir(parents=True, exist_ok=True)
    return d / "ledger.jsonl"


def _load_ledger_entries(ledger_file: Path) -> list[dict[str, Any]]:
    if not ledger_file.is_file():
        return []
    out: list[dict[str, Any]] = []
    for line in ledger_file.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            rec = json.loads(line)
            if isinstance(rec, dict):
                out.append(rec)
        except json.JSONDecodeError:
            continue
    return out


def record_claim(
    workspace_root: Path,
    *,
    statement: str,
    citekey: str = "",
    doc_id: int | None = None,
    page_no: int | None = None,
    verbatim_quote: str = "",
    stance: str = "supports",
    threshold: float = DEFAULT_QUOTE_THRESHOLD,
) -> dict[str, Any]:
    """Record a grounded claim in `.airlock/ledger.jsonl` after deterministic quote validation."""
    root = Path(workspace_root).resolve()
    clean_stmt = " ".join((statement or "").split())
    if not clean_stmt:
        raise ValueError("statement is required")

    norm_stance = (stance or "supports").strip().lower()
    if norm_stance not in ("supports", "refutes", "neutral", "gap"):
        norm_stance = "supports"

    ledger_file = _ledger_path(root)
    existing = _load_ledger_entries(ledger_file)
    claim_id = f"C-{len(existing) + 1:03d}"

    status = "gap" if norm_stance == "gap" else "unverified"
    similarity = 0.0
    matched_page = page_no
    resolved_doc_id = doc_id
    resolved_citekey = citekey.strip()
    filename = ""

    if verbatim_quote.strip():
        conn = connect_db(get_db_path(root))
        try:
            verdict = verify_quote_against_corpus(
                conn,
                verbatim_quote.strip(),
                doc_id=doc_id,
                citekey=resolved_citekey or None,
                page_no=page_no,
                threshold=threshold,
            )
            status = str(verdict["status"])
            similarity = float(verdict["similarity"])
            matched_page = verdict["matched_page"] or page_no
            resolved_doc_id = verdict["doc_id"]
            resolved_citekey = resolved_citekey or str(verdict.get("citekey") or "")
            filename = str(verdict.get("filename") or "")
        finally:
            conn.close()
    elif doc_id is not None or resolved_citekey:
        conn = connect_db(get_db_path(root))
        try:
            docs = _lookup_target_docs(conn, doc_id=doc_id, citekey=resolved_citekey or None)
            if docs:
                resolved_doc_id = int(docs[0]["id"])
                resolved_citekey = resolved_citekey or str(docs[0]["citekey"] or "")
                filename = str(docs[0]["filename"] or "")
                status = "verified" if norm_stance != "gap" else "gap"
            else:
                status = "missing_source"
        finally:
            conn.close()

    entry = {
        "claim_id": claim_id,
        "statement": clean_stmt,
        "citekey": resolved_citekey,
        "doc_id": resolved_doc_id,
        "filename": filename,
        "page_no": matched_page,
        "verbatim_quote": verbatim_quote.strip(),
        "stance": norm_stance,
        "status": status,
        "similarity": similarity,
        "recorded_at": _utc_now(),
    }
    with ledger_file.open("a", encoding="utf-8") as f:
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")

    build_research_state(root)
    return entry


def query_ledger(
    workspace_root: Path,
    *,
    status: str | None = None,
    stance: str | None = None,
    citekey: str | None = None,
    query: str | None = None,
    limit: int = 50,
) -> dict[str, Any]:
    """Filter claim ledger entries and return coverage statistics."""
    root = Path(workspace_root).resolve()
    all_entries = _load_ledger_entries(_ledger_path(root))
    filtered: list[dict[str, Any]] = []
    q_low = (query or "").strip().lower()
    st_low = (status or "").strip().lower()
    sc_low = (stance or "").strip().lower()
    ck_low = (citekey or "").strip().lower()

    for rec in all_entries:
        if st_low and str(rec.get("status") or "").lower() != st_low:
            continue
        if sc_low and str(rec.get("stance") or "").lower() != sc_low:
            continue
        if ck_low and str(rec.get("citekey") or "").lower() != ck_low:
            continue
        if q_low and q_low not in str(rec.get("statement") or "").lower() and q_low not in str(rec.get("verbatim_quote") or "").lower():
            continue
        filtered.append(rec)

    verified_cnt = sum(1 for r in all_entries if str(r.get("status") or "").lower() == "verified")
    total_cnt = len(all_entries)
    return {
        "total_claims": total_cnt,
        "verified_claims": verified_cnt,
        "verified_pct": round((verified_cnt / total_cnt) * 100.0, 1) if total_cnt > 0 else 0.0,
        "count": min(len(filtered), max(1, int(limit))),
        "claims": filtered[-max(1, int(limit)):],
    }


def _read_draft_input(workspace_root: Path, draft_text: str | None, file_path: str | None) -> str:
    if draft_text is not None and draft_text.strip():
        return draft_text
    if file_path and file_path.strip():
        target = resolve_jailed_path(workspace_root, file_path.strip())
        if not target.is_file():
            raise FileNotFoundError(f"Draft file not found: {target}")
        if target.suffix.lower() == ".docx":
            import docx

            d = docx.Document(str(target))
            return "\n".join(p.text for p in d.paragraphs if p.text.strip())
        return target.read_text(encoding="utf-8", errors="replace")
    raise ValueError("Either draft_text or file_path must be provided")


def audit_draft(
    workspace_root: Path,
    *,
    draft_text: str | None = None,
    file_path: str | None = None,
    threshold: float = DEFAULT_QUOTE_THRESHOLD,
    verify_online_dois: bool = False,
    http_get_json: Any = None,
) -> dict[str, Any]:
    """Audit draft quotes, citekeys, and DOIs with deterministic Levenshtein >= 0.90 gate."""
    root = Path(workspace_root).resolve()
    text = _read_draft_input(root, draft_text, file_path)

    citekeys = sorted(set(CITEKEY_TAG_RE.findall(text)))
    dois = sorted({m.rstrip(".,;)]}").lower() for m in DOI_RE.findall(text)})
    quotes = [m.strip() for m in QUOTE_RE.findall(text)]

    conn = connect_db(get_db_path(root))
    citekey_findings: list[dict[str, Any]] = []
    quote_findings: list[dict[str, Any]] = []
    doi_findings: list[dict[str, Any]] = []
    try:
        has_bib = (
            conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='bibliography'").fetchone()
            is not None
        )
        for ck in citekeys:
            doc_row = conn.execute(
                "SELECT id, filename, retraction_status FROM documents WHERE LOWER(citekey) = LOWER(?) LIMIT 1",
                (ck,),
            ).fetchone()
            bib_row = (
                conn.execute("SELECT id, title, doi FROM bibliography WHERE LOWER(citekey) = LOWER(?) LIMIT 1", (ck,)).fetchone()
                if has_bib
                else None
            )
            if doc_row is not None and str(doc_row["retraction_status"]) == "retracted":
                status = "RETRACTED_SOURCE"
            elif doc_row is not None or bib_row is not None:
                status = "VERIFIED"
            else:
                status = "MISSING_SOURCE"
            citekey_findings.append({"citekey": ck, "status": status})

        for quote in quotes:
            pos = text.find(quote)
            ctx_window = text[max(0, pos - 160) : min(len(text), pos + len(quote) + 160)]
            nearby_cks = CITEKEY_TAG_RE.findall(ctx_window)
            target_ck = nearby_cks[-1] if nearby_cks else None
            verdict = verify_quote_against_corpus(
                conn,
                quote,
                citekey=target_ck,
                threshold=threshold,
            )
            quote_findings.append(
                {
                    "quote": quote[:200],
                    "citekey": verdict.get("citekey") or target_ck or "",
                    "status": verdict["status"].upper(),
                    "similarity": verdict["similarity"],
                    "matched_page": verdict["matched_page"],
                }
            )
    finally:
        conn.close()

    if verify_online_dois:
        from bib import verify_bibliography

        for d_val in dois:
            res = verify_bibliography(root, doi=d_val, offline=False, http_get_json=http_get_json)
            doi_findings.append({"doi": d_val, "status": res["status"], "retracted": res["retracted"]})
    else:
        for d_val in dois:
            doi_findings.append({"doi": d_val, "status": "PRESENT_LOCAL_UNCHECKED", "retracted": False})

    bad_cites = sum(1 for c in citekey_findings if c["status"] != "VERIFIED")
    bad_quotes = sum(1 for q in quote_findings if q["status"] != "VERIFIED")
    bad_dois = sum(1 for d in doi_findings if d["retracted"] or "INVALID" in d["status"])

    verified_cites = len(citekey_findings) - bad_cites
    citation_coverage_pct = (
        round((verified_cites / len(citekey_findings)) * 100.0, 1)
        if citekey_findings
        else 100.0
    )

    overall_verdict = "PASS" if (bad_cites == 0 and bad_quotes == 0 and bad_dois == 0) else "FAIL"
    return {
        "verdict": overall_verdict,
        "threshold": threshold,
        "citation_coverage_pct": citation_coverage_pct,
        "citekeys_checked": len(citekey_findings),
        "quotes_checked": len(quote_findings),
        "dois_checked": len(doi_findings),
        "citekey_findings": citekey_findings,
        "quote_findings": quote_findings,
        "doi_findings": doi_findings,
    }
