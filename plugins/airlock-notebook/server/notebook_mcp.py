#!/usr/bin/env python3
"""Stdio newline-delimited JSON-RPC 2.0 MCP server for AirLock Notebook."""

from __future__ import annotations

import json
import sys
import traceback
from pathlib import Path
from typing import Any

SERVER_DIR = Path(__file__).resolve().parent
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from db import connect_db, get_db_path, try_hybrid_search
from indexer import sync_workspace
from renderer import render_pdf_page
from workspace_resolver import (
    WorkspaceSecurityError,
    ensure_airlock_dir,
    resolve_jailed_path,
    resolve_workspace_root,
)

SERVER_NAME = "airlock-notebook"
SERVER_VERSION = "0.1.0"
PROTOCOL_VERSION = "2024-11-05"

DEFAULT_MAX_CHARS = 12000
MIN_MAX_CHARS = 500
MAX_MAX_CHARS = 50000

TOOLS: list[dict[str, Any]] = [
    {
        "name": "notebook_sync",
        "description": (
            "Index or inspect local research documents (PDF, DOCX, MD, TXT, CSV/Zotero) "
            "inside the jailed workspace. Supports incremental, background, status, and reindex_file modes."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "workspace": {"type": "string", "description": "Workspace @alias or absolute directory path."},
                "mode": {
                    "type": "string",
                    "enum": ["incremental", "background", "status", "reindex_file"],
                    "default": "incremental",
                },
                "max_seconds": {"type": "number", "default": 20.0, "description": "Time budget for incremental sync."},
                "file_path": {"type": "string", "description": "Relative or absolute path inside workspace (for reindex_file)."},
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
            "Search indexed notebook chunks using weighted FTS5 BM25 (and hybrid semantic RRF when available). "
            "Returns ranked snippets with doc_id, filename, page_num, and score."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search query string."},
                "workspace": {"type": "string", "description": "Workspace @alias or absolute directory path."},
                "limit": {"type": "integer", "default": 8, "minimum": 1, "maximum": 50},
                "doc_id": {"type": "integer", "description": "Optional document ID filter."},
                "ext": {"type": "string", "description": "Optional file extension filter (e.g. .pdf, .docx)."},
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
        "name": "notebook_outline",
        "description": (
            "Retrieve document metadata, table of contents / headings, and detected figure/table captions."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "doc_id": {"type": "integer", "description": "Document ID from notebook_search."},
                "workspace": {"type": "string", "description": "Workspace @alias or absolute directory path."},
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
        "name": "notebook_read_pages",
        "description": (
            "Read full extracted page text for a 1-based page range [start_page, end_page] of a document."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "doc_id": {"type": "integer", "description": "Document ID."},
                "start_page": {"type": "integer", "default": 1, "minimum": 1},
                "end_page": {"type": "integer", "minimum": 1},
                "workspace": {"type": "string", "description": "Workspace @alias or absolute directory path."},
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
        "name": "notebook_render_page",
        "description": (
            "Render a PDF page or normalized crop_norm [x0,y0,x1,y1] to a bounded-DPI WebP/PNG image "
            "inside the workspace cache."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "doc_id": {"type": "integer", "description": "PDF document ID."},
                "page_num": {"type": "integer", "minimum": 1, "description": "1-based page number."},
                "dpi": {"type": "integer", "default": 150, "minimum": 72, "maximum": 150},
                "crop_norm": {
                    "type": "array",
                    "items": {"type": "number"},
                    "minItems": 4,
                    "maxItems": 4,
                    "description": "Optional normalized [x0, y0, x1, y1] in [0, 1].",
                },
                "workspace": {"type": "string", "description": "Workspace @alias or absolute directory path."},
            },
            "required": ["doc_id", "page_num"],
        },
        "annotations": {
            "readOnlyHint": True,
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
    mode = str(args.get("mode") or "incremental")
    max_seconds = float(args.get("max_seconds") if args.get("max_seconds") is not None else 20.0)
    file_path = args.get("file_path")
    return sync_workspace(root, mode=mode, max_seconds=max_seconds, file_path=file_path)


def _handle_notebook_search(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    query = str(args.get("query") or "").strip()
    if not query:
        raise ValueError("query is required")
    limit = max(1, min(50, int(args.get("limit") or 8)))
    doc_id = int(args["doc_id"]) if args.get("doc_id") is not None else None
    ext = str(args["ext"]) if args.get("ext") else None

    conn = connect_db(get_db_path(root))
    try:
        hits = try_hybrid_search(conn, query, limit=limit, doc_id=doc_id, ext=ext)
    finally:
        conn.close()

    return {
        "query": query,
        "count": len(hits),
        "results": hits,
    }


def _handle_notebook_outline(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    doc_id = int(args["doc_id"])
    conn = connect_db(get_db_path(root))
    try:
        doc = conn.execute(
            """
            SELECT id, filename, rel_path, title, author, year, doi, page_count, word_count, zotero_item_key
            FROM documents WHERE id = ?
            """,
            (doc_id,),
        ).fetchone()
        if doc is None:
            raise ValueError(f"Document not found: doc_id={doc_id}")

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
    finally:
        conn.close()

    return {
        "document": dict(doc),
        "outlines": outlines,
        "figures": figures,
    }


def _handle_notebook_read_pages(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    doc_id = int(args["doc_id"])
    start_page = max(1, int(args.get("start_page") or 1))
    end_page = max(start_page, int(args.get("end_page") or start_page))

    conn = connect_db(get_db_path(root))
    try:
        doc = conn.execute(
            "SELECT id, filename, rel_path, title, page_count FROM documents WHERE id = ?",
            (doc_id,),
        ).fetchone()
        if doc is None:
            raise ValueError(f"Document not found: doc_id={doc_id}")

        rows = conn.execute(
            """
            SELECT page_num, text, char_count, low_text, ocr_status
            FROM pages
            WHERE doc_id = ? AND page_num BETWEEN ? AND ?
            ORDER BY page_num ASC
            """,
            (doc_id, start_page, end_page),
        ).fetchall()
    finally:
        conn.close()

    return {
        "document": dict(doc),
        "start_page": start_page,
        "end_page": end_page,
        "pages": [dict(r) for r in rows],
    }


def _handle_notebook_render_page(args: dict[str, Any]) -> dict[str, Any]:
    root = resolve_workspace_root(args.get("workspace"))
    doc_id = int(args["doc_id"])
    page_num = int(args["page_num"])
    dpi = int(args.get("dpi") or 150)
    crop_norm = args.get("crop_norm")

    conn = connect_db(get_db_path(root))
    try:
        doc = conn.execute(
            "SELECT id, file_path, filename, sha256 FROM documents WHERE id = ?",
            (doc_id,),
        ).fetchone()
        if doc is None:
            raise ValueError(f"Document not found: doc_id={doc_id}")
    finally:
        conn.close()

    jailed_pdf = resolve_jailed_path(root, doc["file_path"])
    return render_pdf_page(
        jailed_pdf,
        page_num,
        workspace_root=root,
        sha256=str(doc["sha256"] or ""),
        dpi=dpi,
        crop_norm=crop_norm,
    )


TOOL_HANDLERS = {
    "notebook_sync": _handle_notebook_sync,
    "notebook_search": _handle_notebook_search,
    "notebook_outline": _handle_notebook_outline,
    "notebook_read_pages": _handle_notebook_read_pages,
    "notebook_render_page": _handle_notebook_render_page,
}


def dispatch_jsonrpc(req: dict[str, Any]) -> dict[str, Any] | None:
    """Handle a single JSON-RPC 2.0 request or notification."""
    method = req.get("method")
    req_id = req.get("id")
    params = req.get("params") or {}

    # Notifications have no id and require no response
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
        try:
            payload = handler(arguments)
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
