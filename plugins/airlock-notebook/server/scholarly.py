"""Online scholarly discovery across OpenAlex, CrossRef, and arXiv (https-only, transport-injectable)."""

from __future__ import annotations

import json
import re
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
from typing import Any, Callable, Sequence

from http_safety import MAX_HTTP_BYTES, safe_http_request

DEFAULT_USER_AGENT = "AirLock-NotebookAir/0.2.0 (https://github.com/secondbest002/AirLock)"
OPENALEX_SEARCH_URL = "https://api.openalex.org/works"
CROSSREF_SEARCH_URL = "https://api.crossref.org/works"
ARXIV_SEARCH_URL = "https://export.arxiv.org/api/query"

HttpGetBytes = Callable[[str, dict[str, str], float], bytes]


def default_http_get_bytes(url: str, headers: dict[str, str], timeout: float = 8.0) -> bytes:
    body, _ = safe_http_request(url, headers=headers, timeout=timeout, max_bytes=MAX_HTTP_BYTES)
    return body


def _reconstruct_openalex_abstract(inv: Any, max_words: int = 80) -> str:
    if not isinstance(inv, dict) or not inv:
        return ""
    pairs: list[tuple[int, str]] = []
    for word, positions in inv.items():
        if not isinstance(positions, list):
            continue
        for pos in positions:
            if isinstance(pos, int):
                pairs.append((pos, str(word)))
    pairs.sort(key=lambda x: x[0])
    return " ".join(w for _, w in pairs[:max_words])


def _clean_doi(raw: str | None) -> str:
    if not raw:
        return ""
    cleaned = raw.strip()
    cleaned = re.sub(r"^https?://(?:dx\.)?doi\.org/", "", cleaned, flags=re.IGNORECASE)
    return cleaned.lower().strip()


def _parse_openalex(raw_bytes: bytes) -> list[dict[str, Any]]:
    data = json.loads(raw_bytes.decode("utf-8", errors="replace"))
    out: list[dict[str, Any]] = []
    for work in data.get("results") or []:
        if not isinstance(work, dict):
            continue
        authors = [
            str(a.get("author", {}).get("display_name") or "").strip()
            for a in (work.get("authorships") or [])
            if isinstance(a, dict) and str(a.get("author", {}).get("display_name") or "").strip()
        ]
        doi = _clean_doi(work.get("doi"))
        out.append(
            {
                "source": "openalex",
                "title": str(work.get("display_name") or work.get("title") or "").strip(),
                "authors": authors[:8],
                "year": work.get("publication_year"),
                "doi": doi,
                "url": f"https://doi.org/{doi}" if doi else str(work.get("id") or ""),
                "is_retracted": bool(work.get("is_retracted", False)),
                "cited_by_count": int(work.get("cited_by_count") or 0),
                "abstract_snippet": _reconstruct_openalex_abstract(work.get("abstract_inverted_index")),
            }
        )
    return out


def _parse_crossref(raw_bytes: bytes) -> list[dict[str, Any]]:
    data = json.loads(raw_bytes.decode("utf-8", errors="replace"))
    items = (data.get("message") or {}).get("items") or []
    out: list[dict[str, Any]] = []
    for item in items:
        if not isinstance(item, dict):
            continue
        titles = item.get("title") or []
        title = str(titles[0]).strip() if isinstance(titles, list) and titles else ""
        authors: list[str] = []
        for c in item.get("author") or []:
            if not isinstance(c, dict):
                continue
            fam = str(c.get("family") or "").strip()
            giv = str(c.get("given") or "").strip()
            name = f"{fam}, {giv}" if (fam and giv) else (fam or giv)
            if name:
                authors.append(name)
        date_parts = (
            (item.get("published-print") or item.get("published-online") or item.get("created") or {}).get("date-parts")
            or []
        )
        year = None
        if date_parts and isinstance(date_parts[0], list) and date_parts[0]:
            try:
                year = int(date_parts[0][0])
            except (TypeError, ValueError):
                year = None
        retracted = False
        for upd in item.get("update-to") or []:
            if isinstance(upd, dict) and str(upd.get("type") or "").lower() == "retraction":
                retracted = True
        if "[retracted]" in title.lower():
            retracted = True
        doi = _clean_doi(item.get("DOI"))
        abstract_raw = re.sub(r"<[^>]+>", " ", str(item.get("abstract") or "")).strip()
        out.append(
            {
                "source": "crossref",
                "title": title,
                "authors": authors[:8],
                "year": year,
                "doi": doi,
                "url": f"https://doi.org/{doi}" if doi else str(item.get("URL") or ""),
                "is_retracted": retracted,
                "cited_by_count": int(item.get("is-referenced-by-count") or 0),
                "abstract_snippet": " ".join(abstract_raw.split()[:80]),
            }
        )
    return out


def _parse_arxiv(raw_bytes: bytes) -> list[dict[str, Any]]:
    root = ET.fromstring(raw_bytes.decode("utf-8", errors="replace"))
    ns = {"atom": "http://www.w3.org/2005/Atom", "arxiv": "http://arxiv.org/schemas/atom"}
    out: list[dict[str, Any]] = []
    for entry in root.findall("atom:entry", ns):
        title = " ".join((entry.findtext("atom:title", "", ns) or "").split())
        summary = " ".join((entry.findtext("atom:summary", "", ns) or "").split()[:80])
        published = entry.findtext("atom:published", "", ns) or ""
        year = int(published[:4]) if len(published) >= 4 and published[:4].isdigit() else None
        authors = [
            " ".join((a.findtext("atom:name", "", ns) or "").split())
            for a in entry.findall("atom:author", ns)
        ]
        authors = [a for a in authors if a]
        doi_el = entry.find("arxiv:doi", ns)
        doi = _clean_doi(doi_el.text if doi_el is not None else "")
        link_url = (entry.findtext("atom:id", "", ns) or "").strip()
        out.append(
            {
                "source": "arxiv",
                "title": title,
                "authors": authors[:8],
                "year": year,
                "doi": doi,
                "url": link_url,
                "is_retracted": False,
                "cited_by_count": 0,
                "abstract_snippet": summary,
            }
        )
    return out


def search_scholarly(
    query: str,
    *,
    limit: int = 8,
    sources: Sequence[str] = ("openalex", "crossref", "arxiv"),
    timeout: float = 8.0,
    http_get_bytes: HttpGetBytes | None = None,
) -> dict[str, Any]:
    """Query OpenAlex, CrossRef, and arXiv safely; degrades gracefully when offline."""
    clean_q = " ".join((query or "").split())
    if not clean_q:
        raise ValueError("query is required for scholarly search")

    getter = http_get_bytes or default_http_get_bytes
    per_source = max(1, min(15, int(limit)))
    headers = {"User-Agent": DEFAULT_USER_AGENT, "Accept": "application/json, application/atom+xml"}

    raw_records: list[dict[str, Any]] = []
    warnings: list[str] = []

    for src in [s.strip().lower() for s in sources]:
        try:
            if src == "openalex":
                url = f"{OPENALEX_SEARCH_URL}?{urllib.parse.urlencode({'search': clean_q, 'per-page': per_source})}"
                raw_records.extend(_parse_openalex(getter(url, headers, timeout)))
            elif src == "crossref":
                url = f"{CROSSREF_SEARCH_URL}?{urllib.parse.urlencode({'query': clean_q, 'rows': per_source})}"
                raw_records.extend(_parse_crossref(getter(url, headers, timeout)))
            elif src == "arxiv":
                url = (
                    f"{ARXIV_SEARCH_URL}?"
                    f"{urllib.parse.urlencode({'search_query': f'all:{clean_q}', 'start': 0, 'max_results': per_source})}"
                )
                raw_records.extend(_parse_arxiv(getter(url, headers, timeout)))
        except Exception as exc:
            warnings.append(f"{src}: {exc}")

    seen_dois: set[str] = set()
    seen_titles: set[str] = set()
    deduped: list[dict[str, Any]] = []
    for rec in raw_records:
        doi = str(rec.get("doi") or "").strip().lower()
        norm_title = re.sub(r"[^a-z0-9]+", " ", str(rec.get("title") or "").lower()).strip()
        if doi and doi in seen_dois:
            continue
        if norm_title and norm_title in seen_titles:
            continue
        if doi:
            seen_dois.add(doi)
        if norm_title:
            seen_titles.add(norm_title)
        deduped.append(rec)
        if len(deduped) >= limit:
            break

    return {
        "query": clean_q,
        "count": len(deduped),
        "results": deduped,
        "warnings": warnings,
    }
