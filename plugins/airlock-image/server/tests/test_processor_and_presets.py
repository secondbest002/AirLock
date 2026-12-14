"""Unit tests for batch processor, aspect-lock resize, export presets, .pk3 packaging, and .mdl struct reader."""

from __future__ import annotations

import json
import struct
import zipfile
from pathlib import Path

from PIL import Image, PngImagePlugin

from db import ImageAirDB
from hygiene import validate_and_inspect
from image_mcp import dispatch_jsonrpc
from library import ImageLibrary
from mdl_inspect import inspect_mdl


def _build_synthetic_mdl(path: Path, internal_name: str, textures: list[tuple[str, int, int, int]]) -> Path:
    """Build a minimal valid GoldSrc studiohdr_t v10 binary with mstudiotexture_t entries."""
    header_size = 188
    tex_table_offset = header_size
    tex_entry_size = 80
    total_len = header_size + len(textures) * tex_entry_size

    buf = bytearray(total_len)
    buf[0:4] = b"IDST"
    struct.pack_into("<i", buf, 4, 10)  # version 10
    name_bytes = internal_name.encode("ascii")[:63]
    buf[8 : 8 + len(name_bytes)] = name_bytes
    struct.pack_into("<i", buf, 72, total_len)
    struct.pack_into("<ii", buf, 180, len(textures), tex_table_offset)

    for idx, (tex_name, flags, w, h) in enumerate(textures):
        off = tex_table_offset + idx * tex_entry_size
        tb = tex_name.encode("ascii")[:63]
        buf[off : off + len(tb)] = tb
        struct.pack_into("<iiii", buf, off + 64, flags, w, h, 0)

    path.write_bytes(bytes(buf))
    return path


def test_processor_aspect_lock_alpha_cleanup_and_exif_strip(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)

    src = tmp_path / "cutout_raw.png"
    img = Image.new("RGBA", (1600, 800), (20, 180, 220, 255))
    # Add faint alpha fringe pixel (alpha=5) that should snap to 0 with threshold=12
    img.putpixel((0, 0), (20, 180, 220, 5))
    info = PngImagePlugin.PngInfo()
    info.add_text("Software", "Nano Banana 3")
    info.add_text("GPS", "SecretLocation")
    img.save(src, format="PNG", pnginfo=info)

    asset = lib.index_file(src, title="Cutout Raw")

    # 1. Batch run with aspect-lock width=800 -> height must become 400
    run_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "image_process",
                "arguments": {
                    "op": "run",
                    "library_root": str(tmp_path),
                    "asset_ids": [asset["asset_id"]],
                    "target_format": "WEBP",
                    "width": 800,
                    "strip_metadata": True,
                },
            },
        }
    )
    assert run_resp["result"]["isError"] is False
    run_payload = json.loads(run_resp["result"]["content"][0]["text"])
    out_item = run_payload["outputs"][0]
    assert (out_item["width"], out_item["height"]) == (800, 400)
    inspected = validate_and_inspect(out_item["output_path"])
    assert inspected.format == "WEBP"
    assert inspected.c2pa_status == "none"

    # 2. transparent-cutout preset cleans alpha fringe and strips metadata
    cut_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "image_process",
                "arguments": {
                    "op": "export_preset",
                    "library_root": str(tmp_path),
                    "preset": "transparent-cutout",
                    "asset_ids": [asset["asset_id"]],
                },
            },
        }
    )
    assert cut_resp["result"]["isError"] is False
    cut_payload = json.loads(cut_resp["result"]["content"][0]["text"])
    out_png = Path(cut_payload["outputs"][0]["output_path"])
    with Image.open(out_png) as cleaned:
        assert cleaned.getpixel((0, 0))[3] == 0
    assert "GPS" not in validate_and_inspect(out_png).metadata_sanitized

    # 3. export_preset honors optional width, height, target_format, strip_metadata overrides
    ovr_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 211,
            "method": "tools/call",
            "params": {
                "name": "image_process",
                "arguments": {
                    "op": "export_preset",
                    "library_root": str(tmp_path),
                    "preset": "web-social-clean",
                    "asset_ids": [asset["asset_id"]],
                    "width": 256,
                    "height": 256,
                    "target_format": "PNG",
                    "strip_metadata": True,
                },
            },
        }
    )
    assert ovr_resp["result"]["isError"] is False
    ovr_payload = json.loads(ovr_resp["result"]["content"][0]["text"])
    assert ovr_payload["outputs"][0]["format"] == "PNG"
    assert ovr_payload["outputs"][0]["width"] == 256
    assert ovr_payload["outputs"][0]["height"] == 128


def test_mdl_inspect_and_xash3d_hd_tga_pk3_export(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)

    mdl_path = _build_synthetic_mdl(
        tmp_path / "v_ak47.mdl",
        "models/v_ak47.mdl",
        [
            ("ak47_receiver.bmp", 0, 512, 512),
            ("ak47_wood.bmp", 0x0040, 256, 256),
        ],
    )
    mdl_info = inspect_mdl(mdl_path)
    assert mdl_info["version"] == 10
    assert mdl_info["model_stem"] == "v_ak47"
    assert mdl_info["texture_count"] == 2
    assert mdl_info["textures"][0]["name"] == "ak47_receiver.bmp"
    assert mdl_info["textures"][1]["masked_alpha"] is True
    assert mdl_info["xash3d_material_dir"] == "materials/models/v_ak47/"

    # Solid RGB -> 24-bit TGA; RGBA -> 32-bit TGA
    solid_png = tmp_path / "ak47_receiver.png"
    Image.new("RGB", (512, 512), (90, 90, 90)).save(solid_png, format="PNG")
    alpha_png = tmp_path / "ak47_wood.png"
    Image.new("RGBA", (256, 256), (140, 90, 40, 200)).save(alpha_png, format="PNG")

    a_solid = lib.index_file(solid_png, title="AK47 Receiver")
    a_alpha = lib.index_file(alpha_png, title="AK47 Wood")

    exp_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "image_process",
                "arguments": {
                    "op": "export_preset",
                    "library_root": str(tmp_path),
                    "preset": "xash3d-hd-tga",
                    "asset_ids": [a_solid["asset_id"], a_alpha["asset_id"]],
                    "mdl_path": str(mdl_path),
                },
            },
        }
    )
    assert exp_resp["result"]["isError"] is False
    exp_payload = json.loads(exp_resp["result"]["content"][0]["text"])
    assert exp_payload["model_name"] == "v_ak47"
    assert [o["tga_bpp"] for o in exp_payload["outputs"]] == [24, 32]
    assert exp_payload["mdl_textures"] == ["ak47_receiver.bmp", "ak47_wood.bmp"]

    pk3 = Path(exp_payload["pk3_path"])
    assert pk3.is_file()
    with zipfile.ZipFile(pk3, "r") as zf:
        names = sorted(zf.namelist())
    assert names == [
        "materials/models/v_ak47/ak47_receiver.tga",
        "materials/models/v_ak47/ak47_wood.tga",
    ]
