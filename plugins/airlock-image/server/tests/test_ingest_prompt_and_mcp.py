"""Unit tests for Phase 2: BibleManager, PromptStudio, IngestManager, and image_mcp JSON-RPC server."""

from __future__ import annotations

import io
import json
from pathlib import Path

from PIL import Image, PngImagePlugin

from bible import BibleManager
from db import ImageAirDB
from image_mcp import TOOLS, dispatch_jsonrpc
from ingest import IngestManager
from library import ImageLibrary
from prompt_studio import PromptStudio
from versions import VersionStore


def _make_png(path: Path, color=(40, 80, 160), size=(128, 128), text: dict[str, str] | None = None) -> Path:
    img = Image.new("RGB", size, color)
    info = PngImagePlugin.PngInfo()
    for k, v in (text or {}).items():
        info.add_text(k, v)
    img.save(path, format="PNG", pnginfo=info)
    return path


def test_bible_crud_canon_refs_sweet_spot_and_tokens(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)
    bm = BibleManager(db)

    assets = [
        lib.index_file(_make_png(tmp_path / f"ref_{i}.png", (i * 25, 90, 140)), title=f"Ref {i}")
        for i in range(7)
    ]
    aids = [a["asset_id"] for a in assets]

    bib = bm.upsert_bible("Aria Character", kind="character", locked_tokens={"face": "oval face, warm brown eyes"})
    bid = bib["bible_id"]

    bib = bm.set_canon(bid, aids[0])
    assert bib["canon_asset_id"] == aids[0]
    assert bib["canon_asset"]["title"] == "Ref 0"

    # 4 refs -> sweet spot, no advisory warning
    bib4 = bm.set_refs(bid, aids[:4])
    assert bib4["ref_count"] == 4
    assert "advisory" not in bib4

    # 7 refs -> exceeds 4-6 sweet spot, advisory warning present
    bib7 = bm.set_refs(bid, aids)
    assert bib7["ref_count"] == 7
    assert "Warning:" in bib7["advisory"]

    # Merge tokens
    bib_tok = bm.set_tokens(bid, {"hair": "shoulder-length dark chestnut", "exclusions": "no extra fingers"})
    assert bib_tok["locked_tokens"]["face"] == "oval face, warm brown eyes"
    assert bib_tok["locked_tokens"]["hair"] == "shoulder-length dark chestnut"


def test_prompt_studio_nano_banana_and_gpt_image_and_copy_ready(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)
    bm = BibleManager(db)
    ps = PromptStudio(db, bm)

    a_canon = lib.index_file(_make_png(tmp_path / "canon.png", (50, 60, 70)), title="Aria Canon")
    a_ref = lib.index_file(_make_png(tmp_path / "angle45.png", (70, 80, 90)), title="Aria 45deg")
    bib = bm.upsert_bible(
        "Aria",
        canon_asset_id=a_canon["asset_id"],
        ref_asset_ids=[a_canon["asset_id"], a_ref["asset_id"]],
        locked_tokens={
            "face": "oval face, subtle freckles",
            "hair": "dark bob cut",
            "lighting": "soft north-window daylight",
            "exclusions": "no plastic skin, no watermark",
        },
    )

    # Nano Banana 3 Job-first 6-block brief
    p_nb = ps.craft(
        target_generator="nano-banana-3",
        job_mode="create",
        bible_id=bib["bible_id"],
        blocks={
            "purpose": "Editorial studio portrait",
            "subject_action": "smiling subtly while holding a ceramic mug",
            "scene": "minimalist warm studio",
            "camera_framing": "85mm lens, chest-up medium close-up",
            "exact_text": "AIRLOCK",
            "hex_colors": ["#111111", "#F5F5F5"],
        },
        reference_roles=["[1: SUBJECT]", "[2: OUTFIT]"],
    )
    assert p_nb["is_active"] is True
    assert "JOB: Create" in p_nb["compiled_text"]
    assert "[LOCKED IDENTITY — Face: oval face, subtle freckles; Hair: dark bob cut]" in p_nb["compiled_text"]
    assert 'Exact text: "AIRLOCK"' in p_nb["compiled_text"]
    assert "[1: SUBJECT]" in p_nb["compiled_text"]

    # GPT Image 2.6 Edit with Change + Preserve pair
    p_gpt = ps.craft(
        target_generator="gpt-image-2.6",
        job_mode="edit",
        bible_id=bib["bible_id"],
        blocks={
            "photorealistic": True,
            "subject_action": "standing in rainy Tokyo street",
            "change_preserve": {
                "change": "Swap jacket to matte charcoal trench coat",
                "preserve": "Keep exact facial identity, hair, and framing",
            },
        },
        reference_roles=["[1: SUBJECT]"],
    )
    assert "Photorealistic real photograph" in p_gpt["compiled_text"]
    assert "Change: Swap jacket to matte charcoal trench coat" in p_gpt["compiled_text"]
    assert "Preserve: Keep exact facial identity, hair, and framing" in p_gpt["compiled_text"]
    assert ps.get_active()["prompt_id"] == p_gpt["prompt_id"]

    # Copy-ready includes ordered upload_references (Canon Anchor + non-duplicate Bible Ref)
    cr = ps.copy_ready()
    assert cr["prompt_id"] == p_gpt["prompt_id"]
    roles = [u["role"] for u in cr["upload_references"]]
    assert roles == ["CANON_ANCHOR", "BIBLE_REF_1"]


def test_ingest_auto_bind_clipboard_and_version_commit(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    vs = VersionStore(db)
    lib = ImageLibrary(db, vs)
    ps = PromptStudio(db)
    im = IngestManager(db, lib, vs, ps)

    base_asset = lib.index_file(_make_png(tmp_path / "hero.png", (10, 20, 30)), title="Hero")
    active_p = ps.craft(
        target_generator="nano-banana-3",
        job_mode="edit",
        blocks={"subject_action": "Add rim light"},
        set_active=True,
        auto_bind_next=True,
    )

    # Simulate Downloads file arrival
    dl_dir = tmp_path / "_downloads"
    dl_dir.mkdir()
    dl_img = _make_png(
        dl_dir / "gemini_edit.png",
        (200, 150, 80),
        size=(256, 256),
        text={"Software": "Google DeepMind Nano Banana 3"},
    )
    staged = im.stage_file(dl_img, source="downloads")
    assert staged["status"] == "bound"
    assert staged["bound_prompt_id"] == active_p["prompt_id"]
    assert staged["detected_generator"] == "nano-banana-3"

    # Deduplicating identical SHA-256 staging
    staged_dup = im.stage_file(dl_img, source="downloads")
    assert staged_dup["ingest_id"] == staged["ingest_id"]
    assert staged_dup.get("deduplicated") is True

    # Bind to existing asset as v1 immutable version
    bound = im.bind_to_prompt(staged["ingest_id"], target_asset_id=base_asset["asset_id"])
    assert bound["version"]["version_num"] == 1
    assert len(vs.list_versions(base_asset["asset_id"])) == 2

    # Clipboard raw bytes staging + dismiss
    buf = io.BytesIO()
    Image.new("RGB", (64, 64), (120, 40, 200)).save(buf, format="PNG")
    clip_item = im.stage_clipboard_image(buf.getvalue())
    assert clip_item["source"] == "clipboard"
    dismissed = im.dismiss(clip_item["ingest_id"])
    assert dismissed["status"] == "dismissed"

    # Watcher start/stop lifecycle on temp Downloads folder (including UI `running` field)
    assert im.status()["running"] is False
    st_on = im.start_watcher(downloads_dir=dl_dir, watch_downloads=True, watch_clipboard=False)
    assert st_on["watching_downloads"] is True
    assert st_on["running"] is True
    st_off = im.stop_watcher()
    assert st_off["watching_downloads"] is False
    assert st_off["running"] is False


def test_mcp_jsonrpc_protocol_and_7_unified_tools(tmp_path: Path) -> None:
    init_resp = dispatch_jsonrpc({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
    assert init_resp["result"]["serverInfo"]["name"] == "airlock-image"

    list_resp = dispatch_jsonrpc({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
    tool_names = [t["name"] for t in list_resp["result"]["tools"]]
    assert len(TOOLS) == 7
    assert tool_names == [
        "image_library",
        "image_bible",
        "image_prompt",
        "image_ingest",
        "image_contact_sheet",
        "image_process",
        "image_versions",
    ]

    # Index an image via image_library tool call
    sample = _make_png(tmp_path / "sample.png", (33, 66, 99))
    idx_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "image_library",
                "arguments": {
                    "op": "index",
                    "library_root": str(tmp_path),
                    "path": str(sample),
                    "title": "MCP Sample",
                    "tags": ["smoke"],
                },
            },
        }
    )
    assert idx_resp["result"]["isError"] is False
    payload = json.loads(idx_resp["result"]["content"][0]["text"])
    assert payload["asset"]["title"] == "MCP Sample"

    # Craft prompt via image_prompt tool call
    prm_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "image_prompt",
                "arguments": {
                    "op": "craft",
                    "library_root": str(tmp_path),
                    "target_generator": "nano-banana-3",
                    "job_mode": "create",
                    "blocks": {"purpose": "Icon test"},
                },
            },
        }
    )
    assert prm_resp["result"]["isError"] is False
    assert "JOB: Create" in json.loads(prm_resp["result"]["content"][0]["text"])["prompt"]["compiled_text"]

    # image_contact_sheet validation error when asset_ids is empty
    cs_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "image_contact_sheet",
                "arguments": {"op": "create_grid", "library_root": str(tmp_path)},
            },
        }
    )
    assert cs_resp["result"]["isError"] is True
    assert "asset_ids" in cs_resp["result"]["content"][0]["text"]


def test_ui_aliases_workspace_injection_and_large_preview_json(tmp_path: Path) -> None:
    import os
    import random
    import subprocess
    import sys

    # Prompt aliases (`subject`, `change`, `preserve`) work cleanly in both generators
    db = ImageAirDB(tmp_path)
    ps = PromptStudio(db)
    p_nb = ps.craft(
        target_generator="nano-banana-3",
        job_mode="edit",
        blocks={
            "purpose": "Studio refresh",
            "subject": "cyberpunk scout portrait",
            "change": "swap jacket to charcoal",
            "preserve": "keep facial identity",
        },
    )
    assert "cyberpunk scout portrait" in p_nb["compiled_text"]
    assert "Change: swap jacket to charcoal" in p_nb["compiled_text"]
    assert "Preserve: keep facial identity" in p_nb["compiled_text"]

    p_gpt = ps.craft(
        target_generator="gpt-image-2.6",
        job_mode="edit",
        blocks={
            "purpose": "Editorial portrait",
            "subject": "scout in studio",
            "change": "add rim light",
            "preserve": "exact hairstyle",
        },
    )
    assert "scout in studio" in p_gpt["compiled_text"]
    assert "Change: add rim light" in p_gpt["compiled_text"]
    assert "Preserve: exact hairstyle" in p_gpt["compiled_text"]

    # Noisy image whose 384px WebP base64 preview exceeds DEFAULT_MAX_CHARS (12k)
    rng = random.Random(7)
    raw = bytes(rng.randrange(0, 256) for _ in range(384 * 384 * 3))
    noisy_path = tmp_path / "noisy_preview.png"
    Image.frombytes("RGB", (384, 384), raw).save(noisy_path, format="PNG")

    # Verify real stdio subprocess with workspace alias (no library_root) + Unicode bible lock
    mcp_script = Path(__file__).resolve().parents[1] / "image_mcp.py"
    child_env = {k: v for k, v in os.environ.items() if k != "PYTHONIOENCODING"}
    proc = subprocess.Popen(
        [sys.executable, str(mcp_script)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env=child_env,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None

        def rpc(req_id: int, method: str, params: dict) -> dict:
            proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n")
            proc.stdin.flush()
            line = proc.stdout.readline()
            assert line
            return json.loads(line)

        rpc(1, "initialize", {"protocolVersion": "2024-11-05", "capabilities": {}})
        scan_r = rpc(2, "tools/call", {"name": "image_library", "arguments": {"op": "scan", "workspace": str(tmp_path)}})
        scan_p = json.loads(scan_r["result"]["content"][0]["text"])
        assert scan_p["indexed_count"] >= 1
        aid = scan_p["indexed_ids"][0]

        st_r = rpc(3, "tools/call", {"name": "image_ingest", "arguments": {"op": "status", "workspace": str(tmp_path)}})
        st_p = json.loads(st_r["result"]["content"][0]["text"])
        assert st_p["running"] is False

        prev_r = rpc(
            4,
            "tools/call",
            {
                "name": "image_library",
                "arguments": {"op": "preview", "workspace": str(tmp_path), "asset_id": aid, "max_px": 384, "include_base64": True},
            },
        )
        assert prev_r["result"]["isError"] is False
        prev_p = json.loads(prev_r["result"]["content"][0]["text"])
        assert len(prev_p["thumbnail"]["base64"]) > 12000

        bib_r = rpc(
            5,
            "tools/call",
            {
                "name": "image_bible",
                "arguments": {"op": "upsert", "workspace": str(tmp_path), "name": "Aria", "locked_tokens": {"face": "warm smile — studio"}},
            },
        )
        bib_id = json.loads(bib_r["result"]["content"][0]["text"])["bible"]["bible_id"]

        prm_r = rpc(
            6,
            "tools/call",
            {
                "name": "image_prompt",
                "arguments": {
                    "op": "craft",
                    "workspace": str(tmp_path),
                    "bible_id": bib_id,
                    "target_generator": "nano-banana-3",
                    "blocks": {"subject": "standing near window"},
                },
            },
        )
        prm_p = json.loads(prm_r["result"]["content"][0]["text"])
        assert "[LOCKED IDENTITY — Face: warm smile — studio]" in prm_p["prompt"]["compiled_text"]
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.wait(timeout=5)


def test_image_scan_large_library_safe_mismatch_and_valid_json_budget(tmp_path: Path) -> None:
    import image_mcp

    # Create 28 PNG images in nested subfolders + 1 PNG saved with .jpg extension (web-download drift) + 1 unsupported .gif
    for i in range(28):
        sub = tmp_path / f"batch_{i % 3}" / f"set_{i % 2}"
        sub.mkdir(parents=True, exist_ok=True)
        img = Image.new("RGB", (32, 32), ((i * 17) % 255, (i * 31) % 255, (i * 47) % 255))
        img.save(sub / f"render_asset_{i:02d}.png", format="PNG")

    drift_path = tmp_path / "web_download_drift.jpg"
    Image.new("RGB", (24, 24), (10, 200, 90)).save(drift_path, format="PNG")
    (tmp_path / "legacy_anim.gif").write_bytes(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;")

    scan_resp = image_mcp.dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 201,
            "method": "tools/call",
            "params": {
                "name": "image_library",
                "arguments": {"op": "scan", "library_root": str(tmp_path)},
            },
        }
    )
    assert scan_resp is not None
    assert scan_resp["result"]["isError"] is False
    scan_data = json.loads(scan_resp["result"]["content"][0]["text"])
    assert scan_data["indexed_count"] == 29
    assert scan_data["error_count"] == 0
    assert scan_data["skipped_unsupported_ext"].get(".gif") == 1

    # List all 29 assets: must return valid JSON (not truncated mid-object at 12,000 chars)
    list_resp = image_mcp.dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 202,
            "method": "tools/call",
            "params": {
                "name": "image_library",
                "arguments": {"op": "list", "library_root": str(tmp_path), "limit": 50, "compact": True},
            },
        }
    )
    assert list_resp is not None
    assert list_resp["result"]["isError"] is False
    list_data = json.loads(list_resp["result"]["content"][0]["text"])
    assert list_data["total_count"] == 29
    assert list_data["count"] == 29
    assert list_data["has_more"] is False

    # Even with a tight max_chars=2500, structural budgeting must emit valid JSON
    tight_resp = image_mcp.dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 203,
            "method": "tools/call",
            "params": {
                "name": "image_library",
                "arguments": {"op": "list", "library_root": str(tmp_path), "limit": 50, "max_chars": 2500},
            },
        }
    )
    assert tight_resp is not None
    tight_data = json.loads(tight_resp["result"]["content"][0]["text"])
    assert tight_data["truncated"] is True
    assert tight_data["has_more"] is True
    assert tight_data["count"] == len(tight_data["assets"])
