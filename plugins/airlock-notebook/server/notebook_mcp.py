#!/usr/bin/env python3
"""Stdio newline-delimited JSON-RPC 2.0 MCP server for AirLock Notebook (NotebookAir v0.2.0)."""

from __future__ import annotations

import base64
import json
import sys
import traceback
from pathlib import Path
from typing import Any

SERVER_DIR = Path(__file__).resolve().parent
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from bib import export_bibliography, resolve_doi_or_query, upsert_bib_record, verify_bibliography
from db import connect_db, get_db_path, try_hybrid_search
from doc import (
    check_manuscript_consistency,
    compile_manuscript,
    read_manuscript,
    write_manuscript_section,
)
from enrichment.zotero import (
    fetch_zotero_local_api,
    link_documents_to_bibliography,
    parse_bibtex_file,
    parse_zotero_csv,
    upsert_bibliography_entries,
)
from indexer import extract_pdf_annotations, sync_workspace
from jobs_store import SOFT_CEILING_SECS, build_research_state, cancel_job, get_job_status, run_with_ceiling
from ledger import DEFAULT_QUOTE_THRESHOLD, audit_draft, query_ledger, record_claim
from matrix import extract_literature_matrix, propose_matrix_schema, query_matrix_gaps
from renderer import render_pdf_page
from scholarly import search_scholarly
from workspace_resolver import (
    WorkspaceSecurityError,
    ensure_airlock_dir,
    resolve_jailed_path,
    resolve_workspace_root,
)

SERVER_NAME = "airlock-notebook"
SERVER_VERSION = "0.2.0"
PROTOCOL_VERSION = "2024-11-05"

DEFAULT_MAX_CHARS = 12000
MIN_MAX_CHARS = 500
MAX_MAX_CHARS = 50000

_WS_PROP = {
    "type": "string",
    "description": "Workspace @alias or directory path inside AirLock.",
}

TOOLS: list[dict[str, Any]] = [
    {
        "name": "notebook_sync",
        "description": (
            "Ingest or inspect research corpus (`local_pdf`, `zotero`, `doi`, `status`, `list_docs`, `reindex_file`) "
            "recursively across child directories, git worktrees, and submodules. "
            "Supports `ocr_fallback`, `parser_tier` ('lite'|'docling'), and auto-promotes >12s work into async jobs."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "mode": {
                    "type": "string",
                    "enum": ["local_pdf", "zotero", "doi", "status", "list_docs", "reindex_file", "incremental", "background"],
                    "default": "local_pdf",
                },
                "ocr_fallback": {"type": "boolean", "default": False},
                "parser_tier": {"type": "string", "enum": ["lite", "docling"], "default": "lite"},
                "max_seconds": {
                    "type": "number",
                    "default": 0,
                    "description": "Optional hard time cap in seconds (0 = unlimited background run until all documents finish).",
                },
                "file_path": {"type": "string", "description": "Workspace-relative path for reindex_file."},
                "doi": {"type": "string", "description": "DOI to resolve and upsert when mode='doi'."},
                "zotero_source": {
                    "type": "string",
                    "description": "Zotero source ('local_api' or workspace-relative .bib/.csv path) when mode='zotero'.",
                },
                "force_async": {"type": "boolean", "default": False},
                "limit": {"type": "integer", "description": "Optional page size for mode='list_docs' (1..500)."},
                "offset": {"type": "integer", "default": 0, "description": "Optional pagination offset for mode='list_docs'."},
                "query": {"type": "string", "description": "Optional filter query for mode='list_docs'."},
                "folder": {"type": "string", "description": "Optional subfolder prefix filter for mode='list_docs'."},
                "compact": {"type": "boolean", "default": False, "description": "Omit empty fields in mode='list_docs'."},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_search",
        "description": (
            "Unified local BM25/hybrid+provenance search and online OpenAlex/CrossRef/arXiv scholarly discovery. "
            "Use `preview=true` for compact result count + sample hits before full retrieval."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search query string."},
                "workspace": _WS_PROP,
                "scope": {"type": "string", "enum": ["local", "scholarly", "both"], "default": "local"},
                "preview": {"type": "boolean", "default": False},
                "limit": {"type": "integer", "default": 8, "minimum": 1, "maximum": 50},
                "doc_id": {"type": "integer"},
                "ext": {"type": "string"},
                "section": {"type": "string", "description": "Normalized IMRaD section filter (e.g. bab_3_method)."},
                "sources": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["openalex", "crossref", "arxiv"]},
                },
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["query"],
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_read",
        "description": (
            "Read indexed document views: `outline`, paginated full `pages`, bounded-DPI `render_page` "
            "(accepts `crop_norm` or `chunk_id` provenance bbox, and `include_base64=true`), or PDF `annotations`."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "doc_id": {"type": "integer", "description": "Indexed document ID."},
                "view": {
                    "type": "string",
                    "enum": ["outline", "pages", "render_page", "annotations"],
                    "default": "outline",
                },
                "start_page": {"type": "integer", "default": 1, "minimum": 1},
                "end_page": {"type": "integer", "minimum": 1},
                "page_num": {"type": "integer", "minimum": 1},
                "dpi": {"type": "integer", "default": 150, "minimum": 72, "maximum": 150},
                "crop_norm": {
                    "type": "array",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4,
                },
                "chunk_id": {"type": "integer", "description": "Optional chunk_id to auto-crop from chunk_provenance."},
                "include_base64": {"type": "boolean", "default": False},
                "workspace": _WS_PROP,
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["doc_id"],
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_bib",
        "description": (
            "Deterministic bibliography & retraction cascade (Local -> CrossRef -> OpenAlex): "
            "`verify`, `resolve`, `upsert`, and `export` (bibtex | apa_id | ieee | csl_json)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "action": {
                    "type": "string",
                    "enum": ["verify", "resolve", "upsert", "export"],
                    "default": "verify",
                },
                "doi": {"type": "string"},
                "citekey": {"type": "string"},
                "title": {"type": "string"},
                "query": {"type": "string"},
                "entry": {"type": "object", "description": "Bibliography record fields for action='upsert'."},
                "format": {"type": "string", "enum": ["bibtex", "apa_id", "ieee", "csl_json"], "default": "bibtex"},
                "output_path": {"type": "string"},
                "offline": {"type": "boolean", "default": False},
                "upsert": {"type": "boolean", "default": False},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_matrix",
        "description": (
            "Elicit-style literature synthesis matrix: `propose_schema` pilot -> `extract` page-anchored rows "
            "to `.airlock/matrix.csv`/`.md` (auto-async >12s) -> `query_gaps` coverage report."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "action": {
                    "type": "string",
                    "enum": ["propose_schema", "extract", "query_gaps"],
                    "default": "propose_schema",
                },
                "doc_ids": {"type": "array", "items": {"type": "integer"}},
                "columns": {"type": "array", "items": {"type": "string"}},
                "research_focus": {"type": "string"},
                "sample_limit": {"type": "integer", "default": 5},
                "limit": {"type": "integer", "default": 50},
                "force_async": {"type": "boolean", "default": False},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_ledger",
        "description": (
            "Claim-evidence ledger (`ledger.jsonl`) and anti-hallucination `audit_draft` gate "
            "with deterministic Levenshtein >= 0.90 verbatim quote verification and citation coverage."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "action": {
                    "type": "string",
                    "enum": ["record", "query", "audit_draft"],
                    "default": "query",
                },
                "statement": {"type": "string"},
                "citekey": {"type": "string"},
                "doc_id": {"type": "integer"},
                "page_no": {"type": "integer", "minimum": 1},
                "verbatim_quote": {"type": "string"},
                "stance": {"type": "string", "enum": ["supports", "refutes", "neutral", "gap"], "default": "supports"},
                "status": {"type": "string"},
                "query": {"type": "string"},
                "limit": {"type": "integer", "default": 50},
                "draft_text": {"type": "string"},
                "file_path": {"type": "string"},
                "threshold": {"type": "number", "default": DEFAULT_QUOTE_THRESHOLD},
                "verify_online_dois": {"type": "boolean", "default": False},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": False,
        },
    },
    {
        "name": "notebook_doc",
        "description": (
            "Thesis manuscript workspace (`BAB I-V`): `read` drafts, `write_section` with `[@citekey]`, "
            "`check_consistency` (acronyms, tables/figures, RQ-Conclusion, citekeys), and `compile`."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "action": {
                    "type": "string",
                    "enum": ["read", "write_section", "check_consistency", "compile"],
                    "default": "read",
                },
                "file_path": {"type": "string"},
                "manuscript_dir": {"type": "string", "default": "drafts"},
                "content": {"type": "string"},
                "section_heading": {"type": "string"},
                "output_format": {"type": "string", "enum": ["docx", "tex", "pdf"], "default": "docx"},
                "output_path": {"type": "string"},
                "csl_style": {"type": "string", "default": "apa_id"},
                "bib_path": {"type": "string"},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
    {
        "name": "notebook_job",
        "description": (
            "Poll or cancel background NotebookAir tasks (`status`, `cancel`) or read compact <300-token "
            "`research_state.json` (`state`) for instant session recovery."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": _WS_PROP,
                "action": {
                    "type": "string",
                    "enum": ["status", "cancel", "state"],
                    "default": "state",
                },
                "job_id": {"type": "string"},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
        },
        "annotations": {
            "readOnlyHint": False,
            "destructiveHint": False,
            "idempotentHint": True,
        },
    },
]


def _clamp_max_chars(val: Any) -> int:
    try:
        n = int(val)
    except (TypeError, ValueError):
        return DEFAULT_MAX_CHARS
    return max(MIN_MAX_CHARS, min(MAX_MAX_CHARS, n))


def _budget_text(text: str, max_chars: int) -> str:
    if len(text) <= max_chars:
        return text
    suffix = "\n...[truncated]"
    keep = max(0, max_chars - len(suffix))
    return text[:keep] + suffix


def _budget_json_payload(payload: dict[str, Any], max_chars: int) -> str:
    """Serialize structured JSON compactly and trim list keys structurally so output is always valid JSON."""
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    if len(raw) <= max_chars:
        return raw

    trimmed = dict(payload)
    omitted = 0
    for key in ("documents", "errors", "skipped_os_errors"):
        arr = trimmed.get(key)
        if not isinstance(arr, list) or not arr:
            continue
        arr_copy = list(arr)
        while arr_copy and len(json.dumps(trimmed, ensure_ascii=False, separators=(",", ":"))) > max_chars:
            drop = max(1, len(arr_copy) // 4)
            arr_copy = arr_copy[:-drop]
            omitted += drop
            trimmed[key] = arr_copy
            trimmed["truncated"] = True
            trimmed["omitted_count"] = omitted
            if key == "documents":
                trimmed["count"] = len(arr_copy)
                trimmed["has_more"] = True
                trimmed["next_offset"] = int(trimmed.get("offset") or 0) + len(arr_copy)

    res_obj = trimmed.get("result")
    if isinstance(res_obj, dict) and isinstance(res_obj.get("errors"), list):
        res_copy = dict(res_obj)
        err_list = list(res_copy["errors"])
        while err_list and len(json.dumps(trimmed, ensure_ascii=False, separators=(",", ":"))) > max_chars:
            drop = max(1, len(err_list) // 2)
            err_list = err_list[:-drop]
            omitted += drop
            res_copy["errors"] = err_list
            res_copy["errors_truncated"] = True
            trimmed["result"] = res_copy
            trimmed["truncated"] = True
            trimmed["omitted_count"] = omitted

    return json.dumps(trimmed, ensure_ascii=False, separators=(",", ":"))


def _log_error(workspace_root: Path | None, message: str) -> None:
    try:
        base = ensure_airlock_dir(workspace_root) if workspace_root else (Path.cwd() / ".airlock")
        base.mkdir(parents=True, exist_ok=True)
        log_file = base / "notebook_mcp.log"
        with log_file.open("a", encoding="utf-8") as f:
            f.write(message.rstrip() + "\n")
    except Exception:
        pass


def _handle_notebook_sync(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    mode = str(args.get("mode") or "local_pdf").strip().lower()
    ocr_fallback = bool(args.get("ocr_fallback", False))
    parser_tier = str(args.get("parser_tier") or "lite").strip().lower()
    raw_max_seconds = args.get("max_seconds")
    if raw_max_seconds is None or float(raw_max_seconds) <= 0:
        ceiling = SOFT_CEILING_SECS
        worker_max_seconds = 0.0
    else:
        explicit_max = float(raw_max_seconds)
        ceiling = min(SOFT_CEILING_SECS, explicit_max)
        worker_max_seconds = explicit_max
    force_async = bool(args.get("force_async", False))
    file_path = args.get("file_path")

    if mode in ("status", "list_docs", "reindex_file", "background"):
        res = sync_workspace(
            root,
            mode=mode,
            max_seconds=worker_max_seconds,
            file_path=file_path,
            ocr_fallback=ocr_fallback,
            parser_tier=parser_tier,
            limit=args.get("limit"),
            offset=int(args.get("offset") or 0),
            query=args.get("query"),
            folder=args.get("folder"),
            compact=bool(args.get("compact", False)),
        )
        if mode == "reindex_file":
            build_research_state(root)
        return res

    if mode == "doi":
        doi_val = str(args.get("doi") or "").strip()
        if not doi_val:
            raise ValueError("doi is required when mode='doi'")
        res = resolve_doi_or_query(root, doi=doi_val, upsert=True)
        build_research_state(root)
        return {"mode": "doi", **res}

    if mode == "zotero":
        z_src = str(args.get("zotero_source") or "local_api").strip()
        entries = []
        if z_src.lower().endswith(".bib"):
            entries = parse_bibtex_file(resolve_jailed_path(root, z_src))
        elif z_src.lower().endswith(".csv"):
            entries = parse_zotero_csv(resolve_jailed_path(root, z_src))
        else:
            entries = fetch_zotero_local_api()

        conn = connect_db(get_db_path(root))
        try:
            bib_ids = upsert_bibliography_entries(conn, entries)
            links = link_documents_to_bibliography(conn)
        finally:
            conn.close()
        build_research_state(root)
        return {
            "mode": "zotero",
            "status": "completed",
            "imported_entries": len(bib_ids),
            "linked_documents": len(links),
        }

    def _worker(cancel_ev: Any, progress_cb: Any) -> dict[str, Any]:
        return sync_workspace(
            root,
            mode=mode,
            max_seconds=worker_max_seconds,
            ocr_fallback=ocr_fallback,
            parser_tier=parser_tier,
            cancel_event=cancel_ev,
            progress_cb=progress_cb,
        )

    res = run_with_ceiling(root, f"sync_{mode}", _worker, ceiling_secs=ceiling, force_async=force_async)
    if res.get("status") != "working":
        build_research_state(root)
    return res


def _handle_notebook_search(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    query = str(args.get("query") or "").strip()
    if not query:
        raise ValueError("query is required")
    scope = str(args.get("scope") or "local").strip().lower()
    if scope not in ("local", "scholarly", "both"):
        raise ValueError(f"Unsupported search scope: {scope}")
    preview = bool(args.get("preview", False))
    limit = max(1, min(50, int(args.get("limit") or 8)))
    effective_limit = min(limit, 3) if preview else limit
    doc_id = int(args["doc_id"]) if args.get("doc_id") is not None else None
    ext = str(args["ext"]) if args.get("ext") else None
    section = str(args["section"]) if args.get("section") else None
    sources = args.get("sources") or ("openalex", "crossref", "arxiv")

    local_hits: list[dict[str, Any]] = []
    if scope in ("local", "both"):
        conn = connect_db(get_db_path(root))
        try:
            local_hits = try_hybrid_search(
                conn,
                query,
                limit=effective_limit,
                doc_id=doc_id,
                ext=ext,
                section=section,
            )
        finally:
            conn.close()
        if preview:
            local_hits = [
                {
                    "chunk_id": h["chunk_id"],
                    "doc_id": h["doc_id"],
                    "filename": h["filename"],
                    "page_num": h["page_num"],
                    "section_path": h.get("section_path", ""),
                    "score": h["score"],
                    "snippet": str(h.get("text") or "")[:240],
                }
                for h in local_hits
            ]

    scholarly_res: dict[str, Any] = {"count": 0, "results": [], "warnings": []}
    if scope in ("scholarly", "both"):
        scholarly_res = search_scholarly(query, limit=effective_limit, sources=sources)
        if preview:
            scholarly_res["results"] = [
                {
                    "source": r.get("source", ""),
                    "title": r.get("title", ""),
                    "year": r.get("year"),
                    "doi": r.get("doi", ""),
                    "is_retracted": bool(r.get("is_retracted", False)),
                }
                for r in scholarly_res["results"]
            ]

    if scope == "scholarly":
        combined = scholarly_res["results"]
    elif scope == "both":
        combined = [*local_hits, *scholarly_res["results"]]
    else:
        combined = local_hits

    return {
        "query": query,
        "scope": scope,
        "preview": preview,
        "count": len(local_hits) if scope == "local" else len(scholarly_res["results"]) if scope == "scholarly" else len(local_hits) + scholarly_res["count"],
        "results": combined,
        "local_results": local_hits,
        "scholarly_results": scholarly_res["results"],
        "warnings": scholarly_res.get("warnings", []),
    }


def _handle_notebook_read(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    doc_id = int(args["doc_id"])
    view = str(args.get("view") or "outline").strip().lower()

    conn = connect_db(get_db_path(root))
    try:
        doc = conn.execute(
            """
            SELECT id, file_path, filename, rel_path, title, author, year, doi, citekey,
                   sha256, page_count, word_count, zotero_item_key, parser_tier, retraction_status
            FROM documents WHERE id = ?
            """,
            (doc_id,),
        ).fetchone()
        if doc is None:
            raise ValueError(f"Document not found: doc_id={doc_id}")

        if view == "outline":
            outlines = [
                dict(r)
                for r in conn.execute(
                    "SELECT level, title, page_num FROM outlines WHERE doc_id = ? ORDER BY seq ASC",
                    (doc_id,),
                ).fetchall()
            ]
            figures = [
                dict(r)
                for r in conn.execute(
                    "SELECT page_num, kind, label, caption FROM figures WHERE doc_id = ? ORDER BY page_num ASC, id ASC",
                    (doc_id,),
                ).fetchall()
            ]
            doc_dict = dict(doc)
            doc_dict.pop("file_path", None)
            doc_dict.pop("sha256", None)
            return {"view": "outline", "document": doc_dict, "outlines": outlines, "figures": figures}

        if view == "pages":
            start_page = max(1, int(args.get("start_page") or 1))
            end_page = max(start_page, int(args.get("end_page") or start_page))
            rows = conn.execute(
                """
                SELECT page_num, text, char_count, low_text, ocr_status
                FROM pages
                WHERE doc_id = ? AND page_num BETWEEN ? AND ?
                ORDER BY page_num ASC
                """,
                (doc_id, start_page, end_page),
            ).fetchall()
            return {
                "view": "pages",
                "document": {
                    "id": doc["id"],
                    "filename": doc["filename"],
                    "rel_path": doc["rel_path"],
                    "title": doc["title"],
                    "page_count": doc["page_count"],
                },
                "start_page": start_page,
                "end_page": end_page,
                "pages": [dict(r) for r in rows],
            }

        if view == "annotations":
            jailed_pdf = resolve_jailed_path(root, doc["file_path"])
            annots = extract_pdf_annotations(jailed_pdf)
            return {
                "view": "annotations",
                "doc_id": doc_id,
                "filename": doc["filename"],
                "count": len(annots),
                "annotations": annots,
            }

        if view == "render_page":
            page_num = args.get("page_num")
            crop_norm = args.get("crop_norm")
            chunk_id = args.get("chunk_id")
            if chunk_id is not None:
                prov = conn.execute(
                    "SELECT page_no, bbox_json FROM chunk_provenance WHERE chunk_id = ? AND doc_id = ?",
                    (int(chunk_id), doc_id),
                ).fetchone()
                if prov is not None:
                    if page_num is None:
                        page_num = int(prov["page_no"])
                    if crop_norm is None:
                        try:
                            parsed_box = json.loads(prov["bbox_json"] or "[]")
                            if isinstance(parsed_box, list) and len(parsed_box) == 4:
                                crop_norm = parsed_box
                        except json.JSONDecodeError:
                            pass

            effective_page = int(page_num or 1)
            dpi = int(args.get("dpi") or 150)
            include_base64 = bool(args.get("include_base64", False))
            jailed_pdf = resolve_jailed_path(root, doc["file_path"])
            rendered = render_pdf_page(
                jailed_pdf,
                effective_page,
                workspace_root=root,
                sha256=str(doc["sha256"] or ""),
                dpi=dpi,
                crop_norm=crop_norm,
            )
            if include_base64:
                img_bytes = Path(rendered["abs_path"]).read_bytes()
                fmt = rendered.get("format") or "webp"
                rendered["image_data_url"] = f"data:image/{fmt};base64,{base64.b64encode(img_bytes).decode('ascii')}"
            return {"view": "render_page", **rendered}

        raise ValueError(f"Unsupported notebook_read view: {view}")
    finally:
        conn.close()


def _handle_notebook_bib(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    action = str(args.get("action") or "verify").strip().lower()
    if action == "verify":
        return verify_bibliography(
            root,
            doi=args.get("doi"),
            citekey=args.get("citekey"),
            title=args.get("title"),
            offline=bool(args.get("offline", False)),
        )
    if action == "resolve":
        return resolve_doi_or_query(
            root,
            doi=args.get("doi"),
            query=args.get("query") or args.get("title"),
            upsert=bool(args.get("upsert", False)),
        )
    if action == "upsert":
        entry = args.get("entry")
        if not isinstance(entry, dict):
            raise ValueError("entry object is required when action='upsert'")
        bib_id = upsert_bib_record(root, entry)
        return {"action": "upsert", "status": "upserted", "bib_id": bib_id}
    if action == "export":
        return export_bibliography(
            root,
            fmt=str(args.get("format") or "bibtex"),
            output_path=args.get("output_path"),
        )
    raise ValueError(f"Unsupported notebook_bib action: {action}")


def _handle_notebook_matrix(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    action = str(args.get("action") or "propose_schema").strip().lower()
    if action == "propose_schema":
        return propose_matrix_schema(
            root,
            doc_ids=args.get("doc_ids"),
            research_focus=str(args.get("research_focus") or ""),
            sample_limit=int(args.get("sample_limit") or 5),
        )
    if action == "extract":
        doc_ids = args.get("doc_ids")
        columns = args.get("columns")
        limit = int(args.get("limit") or 50)
        force_async = bool(args.get("force_async", False))

        def _worker(cancel_ev: Any, prog_cb: Any) -> dict[str, Any]:
            return extract_literature_matrix(
                root,
                doc_ids=doc_ids,
                columns=columns,
                limit=limit,
                cancel_event=cancel_ev,
                progress_cb=prog_cb,
            )

        return run_with_ceiling(root, "matrix_extract", _worker, ceiling_secs=SOFT_CEILING_SECS, force_async=force_async)
    if action == "query_gaps":
        return query_matrix_gaps(root)
    raise ValueError(f"Unsupported notebook_matrix action: {action}")


def _handle_notebook_ledger(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    action = str(args.get("action") or "query").strip().lower()
    if action == "record":
        return record_claim(
            root,
            statement=str(args.get("statement") or ""),
            citekey=str(args.get("citekey") or ""),
            doc_id=int(args["doc_id"]) if args.get("doc_id") is not None else None,
            page_no=int(args["page_no"]) if args.get("page_no") is not None else None,
            verbatim_quote=str(args.get("verbatim_quote") or ""),
            stance=str(args.get("stance") or "supports"),
            threshold=float(args.get("threshold") or DEFAULT_QUOTE_THRESHOLD),
        )
    if action == "query":
        return query_ledger(
            root,
            status=args.get("status"),
            stance=args.get("stance"),
            citekey=args.get("citekey"),
            query=args.get("query"),
            limit=int(args.get("limit") or 50),
        )
    if action == "audit_draft":
        return audit_draft(
            root,
            draft_text=args.get("draft_text"),
            file_path=args.get("file_path"),
            threshold=float(args.get("threshold") or DEFAULT_QUOTE_THRESHOLD),
            verify_online_dois=bool(args.get("verify_online_dois", False)),
        )
    raise ValueError(f"Unsupported notebook_ledger action: {action}")


def _handle_notebook_doc(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    action = str(args.get("action") or "read").strip().lower()
    manuscript_dir = str(args.get("manuscript_dir") or "drafts")
    if action == "read":
        return read_manuscript(root, file_path=args.get("file_path"), manuscript_dir=manuscript_dir)
    if action == "write_section":
        return write_manuscript_section(
            root,
            file_path=str(args.get("file_path") or ""),
            content=str(args.get("content") or ""),
            section_heading=args.get("section_heading"),
        )
    if action == "check_consistency":
        return check_manuscript_consistency(root, manuscript_dir=manuscript_dir)
    if action == "compile":
        return compile_manuscript(
            root,
            manuscript_dir=manuscript_dir,
            output_format=str(args.get("output_format") or "docx"),
            output_path=args.get("output_path"),
            csl_style=str(args.get("csl_style") or "apa_id"),
            bib_path=args.get("bib_path"),
        )
    raise ValueError(f"Unsupported notebook_doc action: {action}")


def _handle_notebook_job(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    action = str(args.get("action") or "state").strip().lower()
    if action == "state":
        return build_research_state(root)
    if action == "status":
        return get_job_status(root, args.get("job_id"))
    if action == "cancel":
        return cancel_job(root, str(args.get("job_id") or ""))
    raise ValueError(f"Unsupported notebook_job action: {action}")


TOOL_HANDLERS = {
    "notebook_sync": _handle_notebook_sync,
    "notebook_search": _handle_notebook_search,
    "notebook_read": _handle_notebook_read,
    "notebook_bib": _handle_notebook_bib,
    "notebook_matrix": _handle_notebook_matrix,
    "notebook_ledger": _handle_notebook_ledger,
    "notebook_doc": _handle_notebook_doc,
    "notebook_job": _handle_notebook_job,
}


def dispatch_jsonrpc(req: dict[str, Any]) -> dict[str, Any] | None:
    """Handle a single JSON-RPC 2.0 request or notification."""
    method = req.get("method")
    req_id = req.get("id")
    params = req.get("params") or {}

    if req_id is None:
        return None

    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            },
        }

    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}

    if method == "tools/list":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"tools": TOOLS},
        }

    if method == "tools/call":
        tool_name = params.get("name")
        arguments = params.get("arguments") or {}
        handler = TOOL_HANDLERS.get(tool_name)
        if handler is None:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32601, "message": f"Unknown tool: {tool_name}"},
            }

        max_chars = _clamp_max_chars(arguments.get("max_chars"))
        is_inline_render = (
            tool_name == "notebook_read"
            and str(arguments.get("view") or "").strip().lower() == "render_page"
            and bool(arguments.get("include_base64", False))
        )
        is_structured_sync_or_job = tool_name in ("notebook_sync", "notebook_job")
        is_list_docs = (
            tool_name == "notebook_sync"
            and str(arguments.get("mode") or "").strip().lower() == "list_docs"
        )
        try:
            payload = handler(arguments)
            if is_inline_render:
                text_out = _budget_text(
                    json.dumps(payload, ensure_ascii=False, separators=(",", ":")),
                    max(max_chars, 512_000),
                )
            elif is_structured_sync_or_job:
                effective_cap = max(max_chars, 200_000) if (is_list_docs and arguments.get("max_chars") is None) else max_chars
                text_out = _budget_json_payload(payload, effective_cap)
            else:
                text_out = _budget_text(json.dumps(payload, ensure_ascii=False, indent=2), max_chars)
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": text_out}],
                    "isError": False,
                },
            }
        except (WorkspaceSecurityError, ValueError, FileNotFoundError) as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"Error: {exc}"}],
                    "isError": True,
                },
            }
        except Exception as exc:
            ws_root: Path | None = None
            try:
                ws_root = resolve_workspace_root(arguments.get("workspace"))
            except Exception:
                pass
            _log_error(ws_root, f"[{tool_name}] {exc}\n{traceback.format_exc()}")
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"Internal error in {tool_name}: {exc}"}],
                    "isError": True,
                },
            }

    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"Method not found: {method}"},
    }


def main() -> int:
    if hasattr(sys.stdin, "reconfigure"):
        sys.stdin.reconfigure(encoding="utf-8", errors="replace")
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as exc:
            resp = {
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": f"Parse error: {exc}"},
            }
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()
            continue

        resp = dispatch_jsonrpc(req)
        if resp is not None:
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
