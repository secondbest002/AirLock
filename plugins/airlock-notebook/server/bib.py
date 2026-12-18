"""Two-stage academic bibliography verification, citekey normalization, and export."""

from __future__ import annotations

import json
import re
import sqlite3
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Callable, Sequence

from db import connect_db, get_db_path
from enrichment.zotero import BibEntry, ensure_bibliography_schema, parse_bibtex_file, upsert_bibliography_entries
from http_safety import MAX_HTTP_BYTES, safe_http_request
from jobs_store import build_research_state
from workspace_resolver import resolve_jailed_path

DEFAULT_USER_AGENT = "AirLock-NotebookAir/0.2.0 (https://github.com/secondbest002/AirLock)"
CROSSREF_WORK_URL = "https://api.crossref.org/works"
OPENALEX_WORK_URL = "https://api.openalex.org/works"

DOI_RE = re.compile(r"\b(10\.\d{4,9}/[-._;()/:A-Za-z0-9]+)\b", re.IGNORECASE)
STOPWORDS = frozenset({"the", "a", "an", "of", "in", "on", "for", "and", "to", "with", "dan", "yang", "di", "pada", "dari"})

HttpGetJson = Callable[[str, dict[str, str], float], dict[str, Any]]


def default_http_get_json(url: str, headers: dict[str, str], timeout: float = 8.0) -> dict[str, Any]:
    body, _ = safe_http_request(url, headers=headers, timeout=timeout, max_bytes=MAX_HTTP_BYTES)
    return json.loads(body.decode("utf-8", errors="replace"))


def normalize_doi(raw: str | None) -> str:
    if not raw:
        return ""
    cleaned = raw.strip()
    cleaned = re.sub(r"^https?://(?:dx\.)?doi\.org/", "", cleaned, flags=re.IGNORECASE)
    cleaned = re.sub(r"^doi:\s*", "", cleaned, flags=re.IGNORECASE).rstrip(".,;)]}")
    m = DOI_RE.search(cleaned)
    return m.group(1).lower().rstrip(".,;)]}") if m else ""


def make_canonical_citekey(
    authors: Sequence[str],
    year: int | str | None,
    title: str = "",
) -> str:
    """Generate a deterministic Better BibTeX-style citekey such as `santoso2023digital`."""
    surname = "anon"
    for a in authors:
        s = str(a or "").strip()
        if not s:
            continue
        if "," in s:
            cand = s.split(",", 1)[0]
        else:
            cand = s.split()[-1]
        cand_clean = re.sub(r"[^a-zA-Z0-9]+", "", cand).lower()
        if cand_clean:
            surname = cand_clean
            break

    yr_str = ""
    if year is not None:
        yr_m = re.search(r"(19\d{2}|20\d{2})", str(year))
        if yr_m:
            yr_str = yr_m.group(1)

    word = ""
    for tok in re.findall(r"[A-Za-z0-9]+", title or ""):
        low = tok.lower()
        if low not in STOPWORDS and len(low) >= 2:
            word = low
            break

    return f"{surname}{yr_str}{word}" or "ref0000"


def _row_to_bib_dict(row: sqlite3.Row) -> dict[str, Any]:
    d = dict(row)
    d["authors"] = json.loads(d.pop("authors_json", "[]") or "[]")
    d["attachment_paths"] = json.loads(d.pop("attachment_paths_json", "[]") or "[]")
    d.pop("raw_json", None)
    return d


def _parse_crossref_work(msg: dict[str, Any]) -> dict[str, Any]:
    titles = msg.get("title") or []
    title = str(titles[0]).strip() if isinstance(titles, list) and titles else ""
    authors: list[str] = []
    for c in msg.get("author") or []:
        if not isinstance(c, dict):
            continue
        fam = str(c.get("family") or "").strip()
        giv = str(c.get("given") or "").strip()
        name = f"{fam}, {giv}" if (fam and giv) else (fam or giv)
        if name:
            authors.append(name)

    year = None
    for k in ("published-print", "published-online", "issued", "created"):
        dp = (msg.get(k) or {}).get("date-parts") or []
        if dp and isinstance(dp[0], list) and dp[0]:
            try:
                year = int(dp[0][0])
                break
            except (TypeError, ValueError):
                continue

    retracted = False
    retraction_note = ""
    for upd in msg.get("update-to") or []:
        if isinstance(upd, dict) and str(upd.get("type") or "").lower() == "retraction":
            retracted = True
            retraction_note = str(upd.get("DOI") or upd.get("label") or "CrossRef retraction notice")
    if "[retracted]" in title.lower():
        retracted = True
        retraction_note = retraction_note or "Title marked [RETRACTED]"

    containers = msg.get("container-title") or []
    journal = str(containers[0]).strip() if isinstance(containers, list) and containers else ""
    doi = normalize_doi(msg.get("DOI"))
    return {
        "source": "crossref",
        "title": title,
        "authors": authors,
        "year": year,
        "doi": doi,
        "url": f"https://doi.org/{doi}" if doi else str(msg.get("URL") or ""),
        "container_title": journal,
        "volume": str(msg.get("volume") or ""),
        "issue": str(msg.get("issue") or ""),
        "pages": str(msg.get("page") or ""),
        "publisher": str(msg.get("publisher") or ""),
        "is_retracted": retracted,
        "retraction_note": retraction_note,
        "citekey": make_canonical_citekey(authors, year, title),
    }


def _parse_openalex_work(work: dict[str, Any]) -> dict[str, Any]:
    title = str(work.get("display_name") or work.get("title") or "").strip()
    authors = [
        str(a.get("author", {}).get("display_name") or "").strip()
        for a in (work.get("authorships") or [])
        if isinstance(a, dict) and str(a.get("author", {}).get("display_name") or "").strip()
    ]
    year = work.get("publication_year")
    doi = normalize_doi(work.get("doi"))
    retracted = bool(work.get("is_retracted", False)) or "[retracted]" in title.lower()
    src = (work.get("primary_location") or {}).get("source") or {}
    journal = str(src.get("display_name") or "").strip()
    return {
        "source": "openalex",
        "title": title,
        "authors": authors,
        "year": year,
        "doi": doi,
        "url": f"https://doi.org/{doi}" if doi else str(work.get("id") or ""),
        "container_title": journal,
        "volume": str((work.get("biblio") or {}).get("volume") or ""),
        "issue": str((work.get("biblio") or {}).get("issue") or ""),
        "pages": "",
        "publisher": "",
        "is_retracted": retracted,
        "retraction_note": "OpenAlex is_retracted=true" if retracted else "",
        "citekey": make_canonical_citekey(authors, year, title),
    }


def resolve_doi_or_query(
    workspace_root: Path,
    *,
    doi: str | None = None,
    query: str | None = None,
    upsert: bool = False,
    http_get_json: HttpGetJson | None = None,
) -> dict[str, Any]:
    """Resolve a DOI or bibliographic query via CrossRef -> OpenAlex and optionally persist locally."""
    clean_doi = normalize_doi(doi)
    clean_q = " ".join((query or "").split())
    if not clean_doi and not clean_q:
        raise ValueError("Provide either doi or query")

    getter = http_get_json or default_http_get_json
    headers = {"User-Agent": DEFAULT_USER_AGENT, "Accept": "application/json"}
    errors: list[str] = []
    resolved: dict[str, Any] | None = None

    if clean_doi:
        try:
            cr = getter(f"{CROSSREF_WORK_URL}/{urllib.parse.quote(clean_doi, safe='/')}", headers, 8.0)
            msg = cr.get("message") if isinstance(cr, dict) else None
            if isinstance(msg, dict) and (msg.get("title") or msg.get("DOI")):
                resolved = _parse_crossref_work(msg)
        except urllib.error.HTTPError as exc:
            errors.append(f"crossref:{exc.code}")
        except Exception as exc:
            errors.append(f"crossref:{exc}")

        if resolved is None:
            try:
                oa_target = urllib.parse.quote(f"https://doi.org/{clean_doi}", safe=":/")
                oa = getter(f"{OPENALEX_WORK_URL}/{oa_target}", headers, 8.0)
                if isinstance(oa, dict) and (oa.get("title") or oa.get("display_name")):
                    resolved = _parse_openalex_work(oa)
            except urllib.error.HTTPError as exc:
                errors.append(f"openalex:{exc.code}")
            except Exception as exc:
                errors.append(f"openalex:{exc}")
    else:
        try:
            cr = getter(f"{CROSSREF_WORK_URL}?{urllib.parse.urlencode({'query.bibliographic': clean_q, 'rows': 1})}", headers, 8.0)
            items = ((cr.get("message") or {}).get("items") or []) if isinstance(cr, dict) else []
            if items and isinstance(items[0], dict):
                resolved = _parse_crossref_work(items[0])
        except Exception as exc:
            errors.append(f"crossref:{exc}")

        if resolved is None:
            try:
                oa = getter(f"{OPENALEX_WORK_URL}?{urllib.parse.urlencode({'search': clean_q, 'per-page': 1})}", headers, 8.0)
                results = oa.get("results") or [] if isinstance(oa, dict) else []
                if results and isinstance(results[0], dict):
                    resolved = _parse_openalex_work(results[0])
            except Exception as exc:
                errors.append(f"openalex:{exc}")

    if resolved is None:
        return {
            "found": False,
            "doi": clean_doi,
            "query": clean_q,
            "errors": errors,
        }

    if upsert:
        bib_id = upsert_bib_record(workspace_root, resolved)
        resolved["bib_id"] = bib_id

    return {"found": True, "record": resolved, "errors": errors}


def _mark_document_retraction(
    conn: sqlite3.Connection,
    *,
    doi: str = "",
    citekey: str = "",
    status: str,
    note: str = "",
) -> None:
    if doi:
        conn.execute(
            "UPDATE documents SET retraction_status = ?, retraction_note = ? WHERE LOWER(doi) = LOWER(?)",
            (status, note[:400], doi),
        )
    if citekey:
        conn.execute(
            "UPDATE documents SET retraction_status = ?, retraction_note = ? WHERE LOWER(citekey) = LOWER(?)",
            (status, note[:400], citekey),
        )


def verify_bibliography(
    workspace_root: Path,
    *,
    doi: str | None = None,
    citekey: str | None = None,
    title: str | None = None,
    offline: bool = False,
    http_get_json: HttpGetJson | None = None,
) -> dict[str, Any]:
    """Two-stage verification cascade: Local SQLite/.bib -> CrossRef -> OpenAlex."""
    root = Path(workspace_root).resolve()
    clean_doi = normalize_doi(doi)
    clean_ck = (citekey or "").strip()
    clean_title = " ".join((title or "").split())

    conn = connect_db(get_db_path(root))
    ensure_bibliography_schema(conn)
    local_match: dict[str, Any] | None = None
    try:
        if clean_doi:
            row = conn.execute(
                "SELECT * FROM bibliography WHERE LOWER(doi) = LOWER(?) LIMIT 1",
                (clean_doi,),
            ).fetchone()
            if row is not None:
                local_match = _row_to_bib_dict(row)
        if local_match is None and clean_ck:
            row = conn.execute(
                "SELECT * FROM bibliography WHERE LOWER(citekey) = LOWER(?) LIMIT 1",
                (clean_ck,),
            ).fetchone()
            if row is not None:
                local_match = _row_to_bib_dict(row)
        if local_match is None and clean_title:
            row = conn.execute(
                "SELECT * FROM bibliography WHERE LOWER(title) LIKE LOWER(?) LIMIT 1",
                (f"%{clean_title[:60]}%",),
            ).fetchone()
            if row is not None:
                local_match = _row_to_bib_dict(row)
            else:
                bib_file = root / ".airlock" / "references.bib"
                if bib_file.is_file():
                    for parsed_entry in parse_bibtex_file(bib_file):
                        if clean_ck and parsed_entry.citekey == clean_ck:
                            local_match = {
                                "title": parsed_entry.title,
                                "authors": parsed_entry.authors,
                                "year": parsed_entry.year,
                                "citekey": parsed_entry.citekey,
                                "doi": parsed_entry.doi or "",
                            }
                            break
    finally:
        conn.close()

    if offline:
        return {
            "status": "LOCAL_ONLY" if local_match else "MISSING_LOCAL",
            "verified": bool(local_match),
            "retracted": False,
            "local_match": local_match,
            "remote_record": None,
            "warnings": [],
        }

    lookup_doi = clean_doi or (normalize_doi(local_match.get("doi")) if local_match else "")
    lookup_title = clean_title or (str(local_match.get("title") or "") if local_match else "")
    remote_res = resolve_doi_or_query(
        root,
        doi=lookup_doi or None,
        query=None if lookup_doi else (lookup_title or None),
        upsert=False,
        http_get_json=http_get_json,
    )

    if not remote_res.get("found"):
        not_found_status = (
            "FABRICATED_OR_INVALID_DOI"
            if lookup_doi and any("404" in err for err in remote_res.get("errors", []))
            else ("LOCAL_ONLY_OFFLINE" if local_match else "UNVERIFIED")
        )
        return {
            "status": not_found_status,
            "verified": False,
            "retracted": False,
            "local_match": local_match,
            "remote_record": None,
            "warnings": remote_res.get("errors", []),
        }

    remote = remote_res["record"]
    retracted = bool(remote.get("is_retracted"))
    note = str(remote.get("retraction_note") or "")
    mismatches: list[str] = []
    if clean_title and remote.get("title"):
        norm_in = set(re.sub(r"[^a-z0-9]+", " ", clean_title.lower()).split())
        norm_rem = set(re.sub(r"[^a-z0-9]+", " ", str(remote["title"]).lower()).split())
        if norm_in and norm_rem:
            overlap = len(norm_in & norm_rem) / len(norm_in)
            if overlap < 0.45:
                mismatches.append("title_mismatch")

    conn = connect_db(get_db_path(root))
    try:
        ensure_bibliography_schema(conn)
        with conn:
            _mark_document_retraction(
                conn,
                doi=remote.get("doi") or lookup_doi,
                citekey=clean_ck or remote.get("citekey", ""),
                status="retracted" if retracted else "clear",
                note=note,
            )
    finally:
        conn.close()
    build_research_state(root)

    status = "RETRACTED" if retracted else ("METADATA_MISMATCH" if mismatches else "VERIFIED")
    return {
        "status": status,
        "verified": (status == "VERIFIED"),
        "retracted": retracted,
        "retraction_note": note,
        "mismatches": mismatches,
        "local_match": local_match,
        "remote_record": remote,
        "warnings": remote_res.get("errors", []),
    }


def upsert_bib_record(workspace_root: Path, entry: dict[str, Any]) -> int:
    """Upsert a bibliography dict into SQLite `bibliography` and rewrite `.airlock/references.bib`."""
    root = Path(workspace_root).resolve()
    authors_raw = entry.get("authors") or []
    if isinstance(authors_raw, str):
        authors = [a.strip() for a in authors_raw.split(";") if a.strip()]
    else:
        authors = [str(a).strip() for a in authors_raw if str(a).strip()]

    title = str(entry.get("title") or "").strip()
    if not title:
        raise ValueError("Bibliography entry requires a non-empty title")

    year_val = entry.get("year")
    year = int(year_val) if year_val is not None and str(year_val).isdigit() else None
    doi = normalize_doi(entry.get("doi"))
    citekey = str(entry.get("citekey") or "").strip() or make_canonical_citekey(authors, year, title)

    bib_obj = BibEntry(
        title=title,
        authors=authors,
        year=year,
        citekey=citekey,
        zotero_key=str(entry.get("zotero_key") or "").strip() or None,
        item_type=str(entry.get("item_type") or "article"),
        doi=doi or None,
        url=str(entry.get("url") or "").strip() or (f"https://doi.org/{doi}" if doi else None),
        container_title=str(entry.get("container_title") or "").strip() or None,
        volume=str(entry.get("volume") or "").strip() or None,
        issue=str(entry.get("issue") or "").strip() or None,
        pages=str(entry.get("pages") or "").strip() or None,
        publisher=str(entry.get("publisher") or "").strip() or None,
        source_kind=str(entry.get("source") or entry.get("source_kind") or "manual"),
        raw=dict(entry),
    )

    conn = connect_db(get_db_path(root))
    try:
        ids = upsert_bibliography_entries(conn, [bib_obj])
    finally:
        conn.close()

    _write_references_bib(root)
    build_research_state(root)
    return ids[0]


def _format_bibtex_entry(rec: dict[str, Any]) -> str:
    citekey = str(rec.get("citekey") or make_canonical_citekey(rec.get("authors") or [], rec.get("year"), rec.get("title", "")))
    authors = " and ".join(str(a) for a in (rec.get("authors") or []))
    fields = [
        ("title", str(rec.get("title") or "")),
        ("author", authors),
        ("year", str(rec.get("year") or "")),
        ("journal", str(rec.get("container_title") or "")),
        ("volume", str(rec.get("volume") or "")),
        ("number", str(rec.get("issue") or "")),
        ("pages", str(rec.get("pages") or "")),
        ("doi", str(rec.get("doi") or "")),
        ("url", str(rec.get("url") or "")),
    ]
    lines = [f"@article{{{citekey},"]
    for k, v in fields:
        if v:
            safe_v = v.replace("{", "").replace("}", "")
            lines.append(f"  {k} = {{{safe_v}}},")
    lines.append("}")
    return "\n".join(lines)


def _format_apa_id(rec: dict[str, Any]) -> str:
    authors = [str(a).strip() for a in (rec.get("authors") or []) if str(a).strip()]
    if not authors:
        auth_str = "Anonim"
    elif len(authors) == 1:
        auth_str = authors[0]
    elif len(authors) == 2:
        auth_str = f"{authors[0]}, & {authors[1]}"
    else:
        auth_str = f"{authors[0]} et al."
    yr = f"({rec['year']})" if rec.get("year") else "(t.t.)"
    title = str(rec.get("title") or "").strip().rstrip(".")
    journal = str(rec.get("container_title") or "").strip()
    vol = str(rec.get("volume") or "").strip()
    issue = str(rec.get("issue") or "").strip()
    pages = str(rec.get("pages") or "").strip()
    doi = normalize_doi(rec.get("doi"))

    parts = [f"{auth_str}. {yr}. {title}."]
    if journal:
        j_part = f"*{journal}*"
        if vol:
            j_part += f", *{vol}*"
            if issue:
                j_part += f"({issue})"
        if pages:
            j_part += f", {pages}"
        parts.append(j_part + ".")
    if doi:
        parts.append(f"https://doi.org/{doi}")
    elif rec.get("url"):
        parts.append(str(rec["url"]))
    return " ".join(parts)


def _format_ieee(rec: dict[str, Any], index: int) -> str:
    authors = ", ".join(str(a).strip() for a in (rec.get("authors") or [])[:6] if str(a).strip()) or "Anon."
    title = str(rec.get("title") or "").strip().rstrip(".")
    journal = str(rec.get("container_title") or "").strip()
    vol = str(rec.get("volume") or "").strip()
    pages = str(rec.get("pages") or "").strip()
    yr = str(rec.get("year") or "").strip()
    doi = normalize_doi(rec.get("doi"))
    seg = [f"[{index}] {authors}, \"{title},\""]
    if journal:
        seg.append(f"*{journal}*,")
    if vol:
        seg.append(f"vol. {vol},")
    if pages:
        seg.append(f"pp. {pages},")
    if yr:
        seg.append(f"{yr}.")
    if doi:
        seg.append(f"doi: {doi}.")
    return " ".join(seg)


def _write_references_bib(workspace_root: Path) -> Path:
    root = Path(workspace_root).resolve()
    bib_out = root / ".airlock" / "references.bib"
    bib_out.parent.mkdir(parents=True, exist_ok=True)
    conn = connect_db(get_db_path(root))
    ensure_bibliography_schema(conn)
    try:
        rows = conn.execute("SELECT * FROM bibliography ORDER BY citekey ASC, id ASC").fetchall()
        records = [_row_to_bib_dict(r) for r in rows]
    finally:
        conn.close()
    content = "\n\n".join(_format_bibtex_entry(r) for r in records)
    bib_out.write_text(content + ("\n" if content else ""), encoding="utf-8")
    return bib_out


def export_bibliography(
    workspace_root: Path,
    *,
    fmt: str = "bibtex",
    output_path: str | None = None,
) -> dict[str, Any]:
    """Export workspace bibliography as `bibtex`, `apa_id`, `ieee`, or `csl_json`."""
    root = Path(workspace_root).resolve()
    norm_fmt = (fmt or "bibtex").strip().lower()
    if norm_fmt not in ("bibtex", "apa_id", "ieee", "csl_json"):
        raise ValueError(f"Unsupported bibliography export format: {fmt}")

    conn = connect_db(get_db_path(root))
    ensure_bibliography_schema(conn)
    try:
        rows = conn.execute("SELECT * FROM bibliography ORDER BY citekey ASC, id ASC").fetchall()
        records = [_row_to_bib_dict(r) for r in rows]
    finally:
        conn.close()

    if norm_fmt == "bibtex":
        text = "\n\n".join(_format_bibtex_entry(r) for r in records)
    elif norm_fmt == "apa_id":
        text = "\n".join(_format_apa_id(r) for r in records)
    elif norm_fmt == "ieee":
        text = "\n".join(_format_ieee(r, i) for i, r in enumerate(records, start=1))
    else:
        csl_items = [
            {
                "id": r.get("citekey") or f"ref_{r.get('id')}",
                "type": "article-journal",
                "title": r.get("title") or "",
                "author": [{"literal": a} for a in (r.get("authors") or [])],
                "issued": {"date-parts": [[int(r["year"])]]} if r.get("year") else None,
                "container-title": r.get("container_title") or "",
                "volume": r.get("volume") or "",
                "issue": r.get("issue") or "",
                "page": r.get("pages") or "",
                "DOI": r.get("doi") or "",
                "URL": r.get("url") or "",
            }
            for r in records
        ]
        text = json.dumps(csl_items, ensure_ascii=False, indent=2)

    written_path: str | None = None
    if output_path and output_path.strip():
        target = resolve_jailed_path(root, output_path.strip())
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text + ("\n" if text else ""), encoding="utf-8")
        written_path = target.relative_to(root).as_posix()

    return {
        "format": norm_fmt,
        "count": len(records),
        "output_path": written_path,
        "content": text,
    }
