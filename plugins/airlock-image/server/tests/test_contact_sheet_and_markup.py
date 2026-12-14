"""Unit tests for Role-Tagged Contact Sheets, 3-angle turnarounds, Visual Markup, and side-by-side compare."""

from __future__ import annotations

import json
from pathlib import Path

from PIL import Image

from db import ImageAirDB
from image_mcp import _get_services, dispatch_jsonrpc
from library import ImageLibrary


def _make_png(path: Path, color=(40, 120, 200), size=(400, 300)) -> Path:
    Image.new("RGB", size, color).save(path, format="PNG")
    return path


def test_contact_sheet_grid_and_turnaround_via_mcp(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)

    a1 = lib.index_file(_make_png(tmp_path / "subj.png", (200, 60, 60)), title="Subject")
    a2 = lib.index_file(_make_png(tmp_path / "outfit.png", (60, 200, 60)), title="Outfit")
    a3 = lib.index_file(_make_png(tmp_path / "light.png", (60, 60, 200)), title="Lighting")
    a4 = lib.index_file(_make_png(tmp_path / "bg.png", (200, 200, 60)), title="Background")

    # 2x2 role-tagged contact sheet
    resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "image_contact_sheet",
                "arguments": {
                    "op": "create_grid",
                    "library_root": str(tmp_path),
                    "asset_ids": [a1["asset_id"], a2["asset_id"], a3["asset_id"], a4["asset_id"]],
                    "roles": ["SUBJECT", "OUTFIT", "LIGHTING", "BACKGROUND"],
                    "grid": "2x2",
                    "title": "Scene 01 Reference Grid",
                },
            },
        }
    )
    assert resp["result"]["isError"] is False
    payload = json.loads(resp["result"]["content"][0]["text"])
    assert payload["grid"] == "2x2"
    assert [s["badge"] for s in payload["slots"]] == [
        "[1: SUBJECT]",
        "[2: OUTFIT]",
        "[3: LIGHTING]",
        "[4: BACKGROUND]",
    ]
    sheet_file = tmp_path / payload["sheet_path"]
    assert sheet_file.is_file()
    assert payload["asset"]["asset_id"].startswith("ast_")

    # 3-angle turnaround
    ta_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "image_contact_sheet",
                "arguments": {
                    "op": "create_turnaround",
                    "library_root": str(tmp_path),
                    "asset_ids": [a1["asset_id"], a2["asset_id"], a3["asset_id"]],
                    "title": "Aria Turnaround",
                },
            },
        }
    )
    assert ta_resp["result"]["isError"] is False
    ta_payload = json.loads(ta_resp["result"]["content"][0]["text"])
    assert [s["role"] for s in ta_payload["slots"]] == ["FRONT", "45_DEG", "90_DEG"]
    assert (tmp_path / ta_payload["sheet_path"]).is_file()


def test_visual_markup_non_destructive_and_side_by_side_compare(tmp_path: Path) -> None:
    svc = _get_services(str(tmp_path))
    lib: ImageLibrary = svc["library"]

    orig = lib.index_file(_make_png(tmp_path / "portrait.png", (80, 90, 100), (600, 600)), title="Portrait")
    edited = lib.index_file(_make_png(tmp_path / "portrait_v2.png", (120, 130, 140), (600, 600)), title="Portrait v2")

    mk_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "image_contact_sheet",
                "arguments": {
                    "op": "add_markup",
                    "library_root": str(tmp_path),
                    "asset_id": orig["asset_id"],
                    "annotations": [
                        {"type": "circle", "x": 0.5, "y": 0.3, "r": 0.12, "label": "Soften shadow"},
                        {"kind": "circle", "x1": 0.1, "y1": 0.1, "x2": 0.3, "y2": 0.3, "label": "UI bounds circle"},
                        {"type": "arrow", "x1": 0.2, "y": 0.8, "x2": 0.45, "y2": 0.65, "label": "Collar detail"},
                        {"type": "box", "x1": 0.6, "y1": 0.6, "x2": 0.9, "y2": 0.9, "label": "Remove prop"},
                        {"type": "callout", "x": 0.05, "y": 0.05, "label": "Keep face unchanged"},
                        {"kind": "callout", "x1": 0.15, "y1": 0.2, "label": "UI callout"},
                    ],
                },
            },
        }
    )
    assert mk_resp["result"]["isError"] is False
    mk_payload = json.loads(mk_resp["result"]["content"][0]["text"])
    assert len(mk_payload["annotations_applied"]) == 6
    mk_path = tmp_path / mk_payload["markup_path"]
    assert mk_path.is_file()
    # Original working file remains untouched
    assert mk_payload["asset"]["asset_id"] != orig["asset_id"]

    # Side-by-side comparison
    cmp_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "image_contact_sheet",
                "arguments": {
                    "op": "compare_side_by_side",
                    "library_root": str(tmp_path),
                    "asset_ids": [orig["asset_id"], edited["asset_id"]],
                    "roles": ["ORIGINAL", "V2_EDIT"],
                },
            },
        }
    )
    assert cmp_resp["result"]["isError"] is False
    cmp_payload = json.loads(cmp_resp["result"]["content"][0]["text"])
    assert [i["label"] for i in cmp_payload["items"]] == ["ORIGINAL", "V2_EDIT"]
    assert (tmp_path / cmp_payload["compare_path"]).is_file()
