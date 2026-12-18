#!/usr/bin/env python3
"""Stdio newline-delimited JSON-RPC 2.0 MCP server for AirLock ImageAir (pack=image, 7 unified tools)."""

from __future__ import annotations

from collections import OrderedDict
import json
import os
import sys
import traceback
from pathlib import Path
from typing import Any

SERVER_DIR = Path(__file__).resolve().parent
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from bible import BibleManager
from db import ImageAirDB
from hygiene import HygieneError
from ingest import IngestManager
from jobs_store import SOFT_CEILING_SECS, cancel_job, get_job_status, run_with_ceiling
from library import ImageLibrary
from prompt_studio import PromptStudio
from versions import VersionStore

SERVER_NAME = "airlock-image"
SERVER_VERSION = "0.1.0"
PROTOCOL_VERSION = "2024-11-05"

DEFAULT_MAX_CHARS = 12000
MIN_MAX_CHARS = 500
MAX_MAX_CHARS = 50000

_LIB_PROP = {
    "type": "string",
    "description": "Optional ImageAir library directory path (defaults to AIRLOCK_IMAGE_LIBRARY / workspace).",
}

TOOLS: list[dict[str, Any]] = [
    {
        "name": "image_library",
        "description": (
            "Browse, search (FTS5 + format/generator/tag filters), inspect, deduplicate (ImageHash), "
            "preview (<=512px adaptive thumbnail), scan, or index local visual assets."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["list", "search", "inspect", "dedup", "preview", "scan", "scan_status", "scan_cancel", "index"],
                    "default": "list",
                },
                "library_root": _LIB_PROP,
                "asset_id": {"type": "string"},
                "job_id": {"type": "string", "description": "Background scan job ID for op='scan_status' or 'scan_cancel'."},
                "query": {"type": "string"},
                "path": {"type": "string", "description": "File path for op='index' or subdir for op='scan'."},
                "title": {"type": "string"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "notes": {"type": "string"},
                "format": {"type": "string", "enum": ["PNG", "WEBP", "JPG", "TGA", "SVG"]},
                "generator_tag": {"type": "string", "enum": ["nano-banana-3", "gpt-image-2.6", "manual"]},
                "tag": {"type": "string"},
                "bible_id": {"type": "string"},
                "include_trashed": {"type": "boolean", "default": False},
                "allow_safe_mismatch": {"type": "boolean", "default": True},
                "force_async": {"type": "boolean", "default": False},
                "compact": {"type": "boolean", "default": False},
                "max_distance": {"type": "integer", "default": 8, "minimum": 0, "maximum": 32},
                "max_px": {"type": "integer", "default": 512, "minimum": 64, "maximum": 512},
                "include_base64": {"type": "boolean", "default": False},
                "limit": {"type": "integer", "default": 50, "minimum": 1, "maximum": 200},
                "offset": {"type": "integer", "default": 0, "minimum": 0},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": True, "destructiveHint": False, "idempotentHint": True},
    },
    {
        "name": "image_bible",
        "description": (
            "Manage Character, Style, and Product Bibles: Canon Anchor, 4-6 optimal multi-angle references, "
            "and Semantic Locking tokens (face, hair, lighting, style, exclusions)."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["list", "get", "upsert", "set_canon", "set_refs", "set_tokens"],
                },
                "library_root": _LIB_PROP,
                "bible_id": {"type": "string"},
                "name": {"type": "string"},
                "kind": {"type": "string", "enum": ["character", "style", "product"], "default": "character"},
                "canon_asset_id": {"type": "string"},
                "ref_asset_ids": {"type": "array", "items": {"type": "string"}},
                "locked_tokens": {"type": "object"},
                "merge": {"type": "boolean", "default": True},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": True},
    },
    {
        "name": "image_prompt",
        "description": (
            "Compile calibrated prompts for Nano Banana 3 (6-block Job-first) or GPT Image 2.6 "
            "(labeled sections + Change/Preserve pairs), manage active prompt queue, and return copy-ready output."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["craft", "set_active", "get_active", "list_history", "copy_ready"],
                },
                "library_root": _LIB_PROP,
                "prompt_id": {"type": "string"},
                "target_generator": {
                    "type": "string",
                    "enum": ["nano-banana-3", "gpt-image-2.6"],
                    "default": "nano-banana-3",
                },
                "job_mode": {
                    "type": "string",
                    "enum": ["create", "edit", "cutout", "upscale"],
                    "default": "create",
                },
                "bible_id": {"type": "string"},
                "contact_sheet_id": {"type": "string"},
                "reference_roles": {"type": "array", "items": {"type": "string"}},
                "blocks": {"type": "object"},
                "set_active": {"type": "boolean", "default": True},
                "auto_bind_next": {"type": "boolean", "default": True},
                "limit": {"type": "integer", "default": 20, "minimum": 1, "maximum": 100},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": False},
    },
    {
        "name": "image_ingest",
        "description": (
            "Control Auto-Ingest Watcher (Downloads + Win32 Clipboard), inspect inbox, stage files, "
            "accept into library with hygiene checks, bind to Active Prompt as a new version, or dismiss."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": [
                        "status",
                        "start_watcher",
                        "stop_watcher",
                        "inbox_list",
                        "stage_file",
                        "accept",
                        "bind_to_prompt",
                        "dismiss",
                    ],
                },
                "library_root": _LIB_PROP,
                "downloads_dir": {"type": "string"},
                "watch_downloads": {"type": "boolean", "default": True},
                "watch_clipboard": {"type": "boolean", "default": True},
                "ingest_id": {"type": "string"},
                "path": {"type": "string"},
                "source": {"type": "string", "enum": ["downloads", "clipboard"], "default": "downloads"},
                "status_filter": {"type": "string", "enum": ["pending", "bound", "accepted", "dismissed"]},
                "target_asset_id": {"type": "string"},
                "prompt_id": {"type": "string"},
                "title": {"type": "string"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "bible_id": {"type": "string"},
                "note": {"type": "string"},
                "limit": {"type": "integer", "default": 30, "minimum": 1, "maximum": 100},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": False},
    },
    {
        "name": "image_contact_sheet",
        "description": (
            "Build Role-Tagged Contact Sheets (2x2, 3x2, 3x3), 3-angle turnarounds, non-destructive Visual Markup "
            "overlays (circles, arrows, boxes, callouts), and side-by-side comparisons."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["create_grid", "create_turnaround", "add_markup", "compare_side_by_side"],
                },
                "library_root": _LIB_PROP,
                "asset_ids": {"type": "array", "items": {"type": "string"}},
                "roles": {"type": "array", "items": {"type": "string"}},
                "grid": {"type": "string", "enum": ["2x2", "3x2", "3x3"], "default": "2x2"},
                "asset_id": {"type": "string"},
                "annotations": {"type": "array", "items": {"type": "object"}},
                "title": {"type": "string"},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": False},
    },
    {
        "name": "image_process",
        "description": (
            "Batch resize (aspect-lock), crop, convert (PNG/WEBP/JPG/TGA 24/32-bit), strip EXIF/GPS, "
            "run export presets (web-social-clean, transparent-cutout, print-archive, xash3d-hd-tga/.pk3), "
            "and inspect GoldSrc/Xash3D .mdl internal texture names."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["run", "list_presets", "export_preset", "inspect_mdl"],
                },
                "library_root": _LIB_PROP,
                "asset_ids": {"type": "array", "items": {"type": "string"}},
                "preset": {"type": "string"},
                "target_format": {"type": "string", "enum": ["PNG", "WEBP", "JPG", "TGA"]},
                "width": {"type": "integer"},
                "height": {"type": "integer"},
                "strip_metadata": {"type": "boolean", "default": True},
                "output_dir": {"type": "string"},
                "model_name": {"type": "string"},
                "mdl_path": {"type": "string"},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": False},
    },
    {
        "name": "image_versions",
        "description": (
            "Manage immutable content-addressed asset versions: list, get, commit, non-destructive rollback, "
            "reversible trash/restore, and verified cross-pack handoff bundling."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": [
                        "list",
                        "get",
                        "commit",
                        "rollback",
                        "trash",
                        "restore",
                        "prepare_handoff",
                        "save_recipe",
                        "get_recipe",
                        "list_recipes",
                        "diff",
                    ],
                },
                "library_root": _LIB_PROP,
                "asset_id": {"type": "string"},
                "asset_ids": {"type": "array", "items": {"type": "string"}},
                "version_id": {"type": "string"},
                "version_a_id": {"type": "string"},
                "version_b_id": {"type": "string"},
                "recipe_id": {"type": "string"},
                "left_recipe_id": {"type": "string"},
                "right_recipe_id": {"type": "string"},
                "recipe": {"type": "object"},
                "label": {"type": "string"},
                "source_path": {"type": "string"},
                "note": {"type": "string"},
                "prompt_id": {"type": "string"},
                "prompt_snapshot": {"type": "string"},
                "pinned_refs": {"type": "array", "items": {"type": "string"}},
                "generator_tag": {"type": "string"},
                "target_pack": {"type": "string", "default": "code"},
                "dest_dir": {"type": "string"},
                "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            },
            "required": ["op"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "idempotentHint": False},
    },
]

SERVICES_CACHE_MAX_ENTRIES = 8
_SERVICES_CACHE: OrderedDict[str, dict[str, Any]] = OrderedDict()


def _allowed_library_roots() -> list[Path]:
    roots: list[Path] = []
    for env_key in ("AIRLOCK_IMAGE_LIBRARY", "AIRLOCK_WORKSPACE_DIR"):
        val = os.environ.get(env_key, "").strip()
        if val:
            resolved = Path(val).expanduser().resolve()
            if resolved not in roots:
                roots.append(resolved)
    return roots


def _resolve_library_root(raw: str | None) -> Path:
    allowed_roots = _allowed_library_roots()
    if raw:
        resolved = Path(raw).expanduser().resolve()
        if allowed_roots:
            if not any(resolved.is_relative_to(base) for base in allowed_roots):
                raise HygieneError(
                    f"Requested library_root '{resolved}' is outside allowed roots."
                )
        else:
            fallback_root = Path(os.getcwd()).resolve()
            if not resolved.is_relative_to(fallback_root):
                raise HygieneError(
                    f"Requested library_root '{resolved}' is outside workspace root '{fallback_root}'."
                )
        return resolved
    if allowed_roots:
        return allowed_roots[0]
    return Path(os.getcwd()).resolve()


def _arg_library_root(args: dict[str, Any]) -> str | None:
    raw = args.get("library_root") or args.get("workspace")
    return str(raw).strip() if isinstance(raw, str) and raw.strip() else None


def _close_services(svc: dict[str, Any]) -> None:
    ingest = svc.get("ingest")
    if ingest is not None and callable(getattr(ingest, "stop_watcher", None)):
        try:
            ingest.stop_watcher()
        except Exception:
            pass
    db = svc.get("db")
    if db is not None and callable(getattr(db, "close", None)):
        try:
            db.close()
        except Exception:
            pass


def _get_services(library_root: str | None) -> dict[str, Any]:
    root = _resolve_library_root(library_root)
    key = str(root)
    if key in _SERVICES_CACHE:
        _SERVICES_CACHE.move_to_end(key)
        return _SERVICES_CACHE[key]
    db = ImageAirDB(root)
    versions = VersionStore(db)
    library = ImageLibrary(db, versions)
    bibles = BibleManager(db)
    prompts = PromptStudio(db, bibles)
    ingest = IngestManager(db, library, versions, prompts)
    svc = {
        "db": db,
        "versions": versions,
        "library": library,
        "bibles": bibles,
        "prompts": prompts,
        "ingest": ingest,
    }
    _SERVICES_CACHE[key] = svc
    while len(_SERVICES_CACHE) > SERVICES_CACHE_MAX_ENTRIES:
        _, evicted = _SERVICES_CACHE.popitem(last=False)
        _close_services(evicted)
    return svc


def _clamp_max_chars(raw: Any) -> int:
    try:
        val = int(raw)
    except (TypeError, ValueError):
        return DEFAULT_MAX_CHARS
    return max(MIN_MAX_CHARS, min(val, MAX_MAX_CHARS))


def _budget_text(text: str, max_chars: int) -> str:
    if len(text) <= max_chars:
        return text
    return text[: max_chars - 40] + "\n... [truncated to MCP payload budget]"


def _budget_json_payload(payload: dict[str, Any], max_chars: int) -> str:
    """Serialize structured JSON compactly and trim list keys structurally so output is always valid JSON."""
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    if len(raw) <= max_chars:
        return raw

    trimmed = dict(payload)
    omitted = 0
    for key in ("assets", "indexed_ids", "errors"):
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
            if key == "assets":
                trimmed["count"] = len(arr_copy)
                trimmed["has_more"] = True
                trimmed["next_offset"] = int(trimmed.get("offset") or 0) + len(arr_copy)

    res_obj = trimmed.get("result")
    if isinstance(res_obj, dict):
        res_copy = dict(res_obj)
        for key in ("indexed_ids", "errors"):
            arr = res_copy.get(key)
            if not isinstance(arr, list) or not arr:
                continue
            arr_copy = list(arr)
            while arr_copy and len(json.dumps(trimmed, ensure_ascii=False, separators=(",", ":"))) > max_chars:
                drop = max(1, len(arr_copy) // 2)
                arr_copy = arr_copy[:-drop]
                omitted += drop
                res_copy[key] = arr_copy
                res_copy["truncated"] = True
                trimmed["result"] = res_copy
                trimmed["truncated"] = True
                trimmed["omitted_count"] = omitted

    return json.dumps(trimmed, ensure_ascii=False, separators=(",", ":"))


def _handle_image_library(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    lib: ImageLibrary = svc["library"]
    op = args.get("op", "list")

    if op == "list":
        limit = int(args.get("limit", 50))
        offset = int(args.get("offset", 0))
        compact = bool(args.get("compact", False))
        total_count = lib.count_assets(
            fmt=args.get("format"),
            generator_tag=args.get("generator_tag"),
            tag=args.get("tag"),
            bible_id=args.get("bible_id"),
            include_trashed=bool(args.get("include_trashed", False)),
        )
        items = lib.list_assets(
            fmt=args.get("format"),
            generator_tag=args.get("generator_tag"),
            tag=args.get("tag"),
            bible_id=args.get("bible_id"),
            include_trashed=bool(args.get("include_trashed", False)),
            limit=limit,
            offset=offset,
            compact=compact,
        )
        next_offset = offset + len(items)
        has_more = next_offset < total_count
        return {
            "op": op,
            "total_count": total_count,
            "count": len(items),
            "offset": offset,
            "limit": limit,
            "has_more": has_more,
            "next_offset": next_offset if has_more else None,
            "assets": items,
        }
    if op == "search":
        items = lib.search_assets(
            str(args.get("query") or ""),
            fmt=args.get("format"),
            generator_tag=args.get("generator_tag"),
            tag=args.get("tag"),
            limit=int(args.get("limit", 50)),
        )
        return {"op": op, "count": len(items), "assets": items}
    if op == "inspect":
        aid = str(args.get("asset_id") or "")
        if not aid:
            raise ValueError("asset_id is required for op='inspect'.")
        dto = lib.inspect_asset(aid)
        if not dto:
            raise KeyError(f"Asset not found: {aid}")
        return {"op": op, "asset": dto}
    if op == "dedup":
        clusters = lib.find_duplicates(max_distance=int(args.get("max_distance", 8)))
        return {"op": op, "cluster_count": len(clusters), "clusters": clusters}
    if op == "preview":
        aid = str(args.get("asset_id") or "")
        if not aid:
            raise ValueError("asset_id is required for op='preview'.")
        thumb = lib.get_thumbnail(
            aid,
            max_px=int(args.get("max_px", 512)),
            include_base64=bool(args.get("include_base64", False)),
        )
        return {"op": op, "thumbnail": thumb}
    if op == "scan":
        subdir = str(args.get("path") or "")
        allow_safe_mismatch = bool(args.get("allow_safe_mismatch", True))
        force_async = bool(args.get("force_async", False))
        db: ImageAirDB = svc["db"]

        def _worker(cancel_ev: Any, progress_cb: Any) -> dict[str, Any]:
            return lib.scan_library(
                subdir,
                allow_safe_mismatch=allow_safe_mismatch,
                cancel_event=cancel_ev,
                progress_cb=progress_cb,
            )

        res = run_with_ceiling(
            db,
            "scan",
            _worker,
            ceiling_secs=SOFT_CEILING_SECS,
            force_async=force_async,
        )
        return {"op": op, **res}
    if op == "scan_status":
        db = svc["db"]
        return {"op": op, **get_job_status(db, args.get("job_id"))}
    if op == "scan_cancel":
        db = svc["db"]
        jid = str(args.get("job_id") or "")
        if not jid:
            raise ValueError("job_id is required for op='scan_cancel'.")
        return {"op": op, **cancel_job(db, jid)}
    if op == "index":
        p = str(args.get("path") or "")
        if not p:
            raise ValueError("path is required for op='index'.")
        dto = lib.index_file(
            p,
            title=args.get("title"),
            tags=args.get("tags"),
            notes=str(args.get("notes") or ""),
            bible_id=args.get("bible_id"),
            generator_tag=args.get("generator_tag"),
        )
        return {"op": op, "asset": dto}
    raise ValueError(f"Unsupported image_library op: {op}")


def _handle_image_bible(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    bm: BibleManager = svc["bibles"]
    op = args.get("op")

    if op == "list":
        items = bm.list_bibles(kind=args.get("kind"))
        return {"op": op, "count": len(items), "bibles": items}
    if op == "get":
        bid = str(args.get("bible_id") or "")
        if not bid:
            raise ValueError("bible_id is required for op='get'.")
        dto = bm.get_bible(bid)
        if not dto:
            raise KeyError(f"Bible not found: {bid}")
        return {"op": op, "bible": dto}
    if op == "upsert":
        dto = bm.upsert_bible(
            str(args.get("name") or ""),
            kind=str(args.get("kind") or "character"),
            bible_id=args.get("bible_id"),
            canon_asset_id=args.get("canon_asset_id"),
            ref_asset_ids=args.get("ref_asset_ids"),
            locked_tokens=args.get("locked_tokens"),
        )
        return {"op": op, "bible": dto}
    if op == "set_canon":
        dto = bm.set_canon(str(args.get("bible_id") or ""), str(args.get("canon_asset_id") or ""))
        return {"op": op, "bible": dto}
    if op == "set_refs":
        dto = bm.set_refs(str(args.get("bible_id") or ""), list(args.get("ref_asset_ids") or []))
        return {"op": op, "bible": dto}
    if op == "set_tokens":
        dto = bm.set_tokens(
            str(args.get("bible_id") or ""),
            dict(args.get("locked_tokens") or {}),
            merge=bool(args.get("merge", True)),
        )
        return {"op": op, "bible": dto}
    raise ValueError(f"Unsupported image_bible op: {op}")


def _handle_image_prompt(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    ps: PromptStudio = svc["prompts"]
    op = args.get("op")

    if op == "craft":
        dto = ps.craft(
            target_generator=str(args.get("target_generator") or "nano-banana-3"),
            job_mode=str(args.get("job_mode") or "create"),
            blocks=args.get("blocks"),
            bible_id=args.get("bible_id"),
            contact_sheet_id=args.get("contact_sheet_id"),
            reference_roles=args.get("reference_roles"),
            set_active=bool(args.get("set_active", True)),
            auto_bind_next=bool(args.get("auto_bind_next", True)),
        )
        return {"op": op, "prompt": dto}
    if op == "set_active":
        dto = ps.set_active(
            str(args.get("prompt_id") or ""),
            auto_bind_next=args.get("auto_bind_next"),
        )
        return {"op": op, "prompt": dto}
    if op == "get_active":
        return {"op": op, "prompt": ps.get_active()}
    if op == "list_history":
        items = ps.list_history(
            limit=int(args.get("limit", 20)),
            target_generator=args.get("target_generator"),
        )
        return {"op": op, "count": len(items), "prompts": items}
    if op == "copy_ready":
        return {"op": op, **ps.copy_ready(args.get("prompt_id"))}
    raise ValueError(f"Unsupported image_prompt op: {op}")


def _handle_image_ingest(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    im: IngestManager = svc["ingest"]
    op = args.get("op")

    if op == "status":
        return {"op": op, **im.status()}
    if op == "start_watcher":
        return {
            "op": op,
            **im.start_watcher(
                downloads_dir=args.get("downloads_dir"),
                watch_downloads=bool(args.get("watch_downloads", True)),
                watch_clipboard=bool(args.get("watch_clipboard", True)),
            ),
        }
    if op == "stop_watcher":
        return {"op": op, **im.stop_watcher()}
    if op == "inbox_list":
        items = im.inbox_list(status=args.get("status_filter"), limit=int(args.get("limit", 30)))
        return {"op": op, "count": len(items), "items": items}
    if op == "stage_file":
        return {
            "op": op,
            "item": im.stage_file(str(args.get("path") or ""), source=str(args.get("source") or "downloads")),
        }
    if op == "accept":
        return {
            "op": op,
            **im.accept(
                str(args.get("ingest_id") or ""),
                title=args.get("title"),
                tags=args.get("tags"),
                bible_id=args.get("bible_id"),
                notes=str(args.get("note") or ""),
            ),
        }
    if op == "bind_to_prompt":
        return {
            "op": op,
            **im.bind_to_prompt(
                str(args.get("ingest_id") or ""),
                target_asset_id=args.get("target_asset_id"),
                prompt_id=args.get("prompt_id"),
                title=args.get("title"),
                note=str(args.get("note") or ""),
            ),
        }
    if op == "dismiss":
        return {"op": op, **im.dismiss(str(args.get("ingest_id") or ""))}
    raise ValueError(f"Unsupported image_ingest op: {op}")


def _handle_image_versions(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    vs: VersionStore = svc["versions"]
    op = args.get("op")

    if op == "list":
        items = vs.list_versions(str(args.get("asset_id") or ""))
        return {"op": op, "count": len(items), "versions": items}
    if op == "get":
        ver = vs.get_version(str(args.get("version_id") or ""))
        if not ver:
            raise KeyError(f"Version not found: {args.get('version_id')}")
        return {"op": op, "version": ver}
    if op == "commit":
        ver = vs.commit_version(
            str(args.get("asset_id") or ""),
            str(args.get("source_path") or ""),
            note=str(args.get("note") or ""),
            prompt_id=args.get("prompt_id"),
            prompt_snapshot=str(args.get("prompt_snapshot") or ""),
            pinned_refs=args.get("pinned_refs"),
            generator_tag=args.get("generator_tag"),
        )
        return {"op": op, "version": ver}
    if op == "rollback":
        return {"op": op, **vs.rollback(str(args.get("asset_id") or ""), str(args.get("version_id") or ""))}
    if op == "trash":
        return {"op": op, **vs.trash_asset(str(args.get("asset_id") or ""))}
    if op == "restore":
        return {"op": op, **vs.restore_asset(str(args.get("asset_id") or ""))}
    if op == "prepare_handoff":
        return {
            "op": op,
            **vs.prepare_handoff(
                list(args.get("asset_ids") or []),
                dest_dir=args.get("dest_dir"),
                target_pack=str(args.get("target_pack") or "code"),
            ),
        }
    if op == "save_recipe":
        rec = vs.save_edit_recipe(
            str(args.get("asset_id") or ""),
            args.get("recipe") or {},
            version_id=args.get("version_id"),
            label=str(args.get("label") or ""),
            note=str(args.get("note") or ""),
            recipe_id=args.get("recipe_id"),
        )
        return {"op": op, "recipe": rec}
    if op == "get_recipe":
        ident = str(args.get("recipe_id") or args.get("version_id") or args.get("asset_id") or "")
        rec = vs.get_edit_recipe(ident)
        if not rec:
            raise KeyError(f"Edit recipe not found: {ident}")
        return {"op": op, "recipe": rec}
    if op == "list_recipes":
        items = vs.list_edit_recipes(args.get("asset_id"))
        return {"op": op, "count": len(items), "recipes": items}
    if op == "diff":
        left_rcp = args.get("left_recipe_id")
        right_rcp = args.get("right_recipe_id")
        if left_rcp and right_rcp:
            return {"op": op, **vs.diff_edit_recipes(str(left_rcp), str(right_rcp))}
        return {
            "op": op,
            **vs.diff_versions(
                str(args.get("version_a_id") or ""),
                str(args.get("version_b_id") or ""),
            ),
        }
    raise ValueError(f"Unsupported image_versions op: {op}")


def _handle_image_contact_sheet(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    try:
        import contact_sheet  # type: ignore[import-not-found]
    except ImportError as exc:
        raise NotImplementedError(
            "image_contact_sheet module is scheduled for Phase 3 (server/contact_sheet.py)."
        ) from exc
    return contact_sheet.dispatch(svc, args)


def _handle_image_process(args: dict[str, Any]) -> dict[str, Any]:
    svc = _get_services(_arg_library_root(args))
    try:
        import processor  # type: ignore[import-not-found]
    except ImportError as exc:
        raise NotImplementedError(
            "image_process module is scheduled for Phase 3 (server/processor.py & server/mdl_inspect.py)."
        ) from exc
    return processor.dispatch(svc, args)


TOOL_HANDLERS = {
    "image_library": _handle_image_library,
    "image_bible": _handle_image_bible,
    "image_prompt": _handle_image_prompt,
    "image_ingest": _handle_image_ingest,
    "image_contact_sheet": _handle_image_contact_sheet,
    "image_process": _handle_image_process,
    "image_versions": _handle_image_versions,
}


def dispatch_jsonrpc(req: dict[str, Any]) -> dict[str, Any] | None:
    req_id = req.get("id")
    method = req.get("method", "")
    params = req.get("params") or {}

    if req_id is None:
        return None

    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            },
        }

    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}

    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}}

    if method == "resources/list":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "resources": [
                    {
                        "uri": "imageair://status",
                        "name": "ImageAir Library & Ingest Status",
                        "mimeType": "application/json",
                    }
                ]
            },
        }

    if method == "resources/read":
        uri = params.get("uri")
        if uri == "imageair://status":
            svc = _get_services(None)
            payload = {
                "library_root": str(svc["db"].library_root),
                "ingest": svc["ingest"].status(),
                "active_prompt": svc["prompts"].get_active(),
            }
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "contents": [
                        {
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": json.dumps(payload, ensure_ascii=False, indent=2),
                        }
                    ]
                },
            }
        return {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32602, "message": f"Unknown resource: {uri}"}}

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
        is_inline_preview = (
            tool_name == "image_library"
            and str(arguments.get("op") or "").strip().lower() == "preview"
            and bool(arguments.get("include_base64", False))
        )
        is_structured_library_op = (
            tool_name == "image_library"
            and str(arguments.get("op") or "list").strip().lower()
            in ("list", "search", "scan", "scan_status", "scan_cancel")
        )
        try:
            payload = handler(arguments)
            if is_inline_preview:
                text_out = _budget_text(
                    json.dumps(payload, ensure_ascii=False, separators=(",", ":")),
                    max(max_chars, 512_000),
                )
            elif is_structured_library_op:
                effective_cap = max(max_chars, 200_000) if arguments.get("max_chars") is None else max_chars
                text_out = _budget_json_payload(payload, effective_cap)
            else:
                text_out = _budget_text(json.dumps(payload, ensure_ascii=False, indent=2), max_chars)
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"content": [{"type": "text", "text": text_out}], "isError": False},
            }
        except (HygieneError, ValueError, KeyError, FileNotFoundError, NotImplementedError) as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"content": [{"type": "text", "text": f"Error: {exc}"}], "isError": True},
            }
        except Exception as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"Internal error in {tool_name}: {exc}\n{traceback.format_exc()}"}],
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
            resp = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": f"Parse error: {exc}"}}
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
