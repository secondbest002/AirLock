"""Unit tests for Wave P2-A: lossless header-only hygiene fast-path and non-destructive edit recipes."""

from __future__ import annotations

import json
import struct
from pathlib import Path

import pytest
from PIL import Image, PngImagePlugin

from db import ImageAirDB
from hygiene import strip_metadata, strip_metadata_header_only, validate_and_inspect
from image_mcp import dispatch_jsonrpc
from library import ImageLibrary
from processor import build_edit_recipe, process_assets
from versions import VersionStore, diff_edit_recipes


def _make_patterned_png_with_metadata(path: Path) -> Path:
    img = Image.new("RGBA", (64, 48))
    px = img.load()
    for y in range(48):
        for x in range(64):
            px[x, y] = ((x * 4) % 256, (y * 5) % 256, ((x + y) * 3) % 256, 200 if (x + y) % 2 == 0 else 255)
    pnginfo = PngImagePlugin.PngInfo()
    pnginfo.add_text("Software", "AirLock Test Generator")
    pnginfo.add_text("GPS", "Lat=0.0,Lon=0.0")
    pnginfo.add_itxt("Description", "Unicode metadata: café 日本語")
    img.save(path, format="PNG", pnginfo=pnginfo)
    return path


def _iter_png_chunk_types(path: Path) -> list[bytes]:
    raw = path.read_bytes()
    assert raw[:8] == b"\x89PNG\r\n\x1a\n"
    pos = 8
    types: list[bytes] = []
    while pos < len(raw):
        length = struct.unpack(">I", raw[pos : pos + 4])[0]
        ctype = raw[pos + 4 : pos + 8]
        types.append(ctype)
        pos += 12 + length
    return types


def _make_jpeg_with_exif_and_com(path: Path) -> Path:
    img = Image.new("RGB", (64, 48))
    px = img.load()
    for y in range(48):
        for x in range(64):
            px[x, y] = ((x * 3) % 256, (y * 5) % 256, 128)
    exif = Image.Exif()
    exif[0x010F] = "TestCameraMake"
    exif[0x0110] = "TestCameraModel"
    exif[0x0131] = "SecretSoftware"
    tmp_path = path.with_suffix(".raw.jpg")
    img.save(tmp_path, format="JPEG", quality=92, exif=exif.tobytes())

    # Inject a COM (0xFE) marker right after SOI to verify COM stripping too
    raw = tmp_path.read_bytes()
    com_payload = b"Secret JPEG comment"
    com_seg = b"\xff\xfe" + struct.pack(">H", len(com_payload) + 2) + com_payload
    path.write_bytes(raw[:2] + com_seg + raw[2:])
    tmp_path.unlink()
    return path


def _iter_jpeg_markers(path: Path) -> list[int]:
    raw = path.read_bytes()
    assert raw[:2] == b"\xff\xd8"
    pos = 2
    markers: list[int] = []
    while pos < len(raw):
        if raw[pos] != 0xFF:
            break
        while pos < len(raw) and raw[pos] == 0xFF:
            pos += 1
        if pos >= len(raw):
            break
        m = raw[pos]
        pos += 1
        markers.append(m)
        if m == 0xD9:
            break
        if m == 0x01 or (0xD0 <= m <= 0xD7):
            continue
        seg_len = struct.unpack(">H", raw[pos : pos + 2])[0]
        pos += seg_len
        if m == 0xDA:
            # Scan until EOI
            break
    return markers


def test_png_header_only_strips_metadata_without_pixel_decode(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    src = _make_patterned_png_with_metadata(tmp_path / "src.png")
    with Image.open(src) as orig_img:
        orig_bytes = orig_img.tobytes()
        orig_mode = orig_img.mode
        orig_size = orig_img.size

    src_chunks = _iter_png_chunk_types(src)
    assert b"tEXt" in src_chunks
    assert b"iTXt" in src_chunks

    def _forbid_load(self: Image.Image) -> None:
        raise AssertionError("Image.Image.load() must NOT be called during header-only PNG stripping!")

    monkeypatch.setattr(Image.Image, "load", _forbid_load)

    dst_direct = tmp_path / "clean_direct.png"
    assert strip_metadata_header_only(src, dst_direct) is True

    dst_via_api = tmp_path / "clean_api.png"
    assert strip_metadata(src, dst_via_api) == dst_via_api

    monkeypatch.undo()

    for out_path in (dst_direct, dst_via_api):
        chunks = _iter_png_chunk_types(out_path)
        assert b"IHDR" in chunks
        assert b"IDAT" in chunks
        assert b"IEND" in chunks
        for dropped in (b"tEXt", b"zTXt", b"iTXt", b"eXIf", b"tIME"):
            assert dropped not in chunks

        with Image.open(out_path) as clean_img:
            assert clean_img.size == orig_size
            assert clean_img.mode == orig_mode
            assert clean_img.tobytes() == orig_bytes


def test_jpeg_header_only_strips_exif_and_com_without_pixel_decode(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    src = _make_jpeg_with_exif_and_com(tmp_path / "photo.jpg")
    src_markers = _iter_jpeg_markers(src)
    assert 0xE1 in src_markers  # APP1 EXIF present
    assert 0xFE in src_markers  # COM present

    def _forbid_load(self: Image.Image) -> None:
        raise AssertionError("Image.Image.load() must NOT be called during header-only JPEG stripping!")

    monkeypatch.setattr(Image.Image, "load", _forbid_load)

    dst_direct = tmp_path / "clean_photo.jpg"
    assert strip_metadata_header_only(src, dst_direct) is True

    dst_via_api = tmp_path / "clean_photo_api.jpg"
    assert strip_metadata(src, dst_via_api) == dst_via_api

    monkeypatch.undo()

    for out_path in (dst_direct, dst_via_api):
        markers = _iter_jpeg_markers(out_path)
        assert 0xE1 not in markers
        assert 0xED not in markers
        assert 0xFE not in markers
        assert 0xDA in markers

        with Image.open(out_path) as clean_img:
            clean_img.load()
            assert clean_img.size == (64, 48)
            assert len(clean_img.getexif()) == 0
        inspected = validate_and_inspect(out_path)
        assert inspected.format == "JPG"


def test_header_only_rejects_malformed_and_unsupported_formats(tmp_path: Path) -> None:
    bad = tmp_path / "truncated.png"
    bad.write_bytes(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00")
    dst_bad = tmp_path / "out_bad.png"
    assert strip_metadata_header_only(bad, dst_bad) is False
    assert not dst_bad.exists()

    webp = tmp_path / "sample.webp"
    Image.new("RGB", (32, 32), (10, 20, 30)).save(webp, format="WEBP")
    dst_webp = tmp_path / "out.webp"
    assert strip_metadata_header_only(webp, dst_webp) is False
    # High-level strip_metadata safely falls back to Pillow for WEBP
    assert strip_metadata(webp, dst_webp) == dst_webp
    assert dst_webp.is_file()


def test_edit_recipes_save_get_diff_and_mcp_routing(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    versions = VersionStore(db)
    lib = ImageLibrary(db, versions)

    src = _make_patterned_png_with_metadata(tmp_path / "hero.png")
    asset = lib.index_file(src, title="Hero")
    aid = asset["asset_id"]
    v0_id = versions.list_versions(aid)[0]["version_id"]

    blobs_before = list(db.blobs_dir.rglob("*.*"))

    recipe_a = build_edit_recipe(
        crop=[0, 0, 48, 48],
        width=32,
        height=32,
        target_format="WEBP",
        quality=90,
        strip_metadata=True,
    )
    recipe_b = build_edit_recipe(
        crop=[0, 0, 48, 48],
        width=64,
        height=64,
        target_format="PNG",
        quality=95,
        strip_metadata=True,
        alpha_threshold=12,
    )

    saved_a = versions.save_edit_recipe(aid, recipe_a, version_id=v0_id, label="draft-webp")
    saved_b = versions.save_edit_recipe(aid, recipe_b, label="final-png")

    # Non-destructive: zero extra image blobs written on disk
    blobs_after = list(db.blobs_dir.rglob("*.*"))
    assert len(blobs_after) == len(blobs_before)

    # Lookup by recipe_id and version_id
    fetched_a = versions.get_edit_recipe(saved_a["recipe_id"])
    assert fetched_a is not None
    assert fetched_a["params"]["format"] == "WEBP"
    assert versions.get_edit_recipe(v0_id)["recipe_id"] == saved_a["recipe_id"]

    # Direct diff_edit_recipes check
    direct_diff = diff_edit_recipes(saved_a, saved_b)
    assert direct_diff["identical"] is False
    assert direct_diff["changed"]["format"] == {"before": "WEBP", "after": "PNG"}
    assert direct_diff["changed"]["quality"] == {"before": 90, "after": 95}
    assert direct_diff["changed"]["resize"] == {
        "before": {"width": 32, "height": 32},
        "after": {"width": 64, "height": 64},
    }
    assert direct_diff["added"] == {"alpha_threshold": 12}
    assert direct_diff["removed"] == {}
    assert "crop" in direct_diff["unchanged_keys"]
    assert "strip_metadata" in direct_diff["unchanged_keys"]

    # VersionStore.diff_edit_recipes via recipe IDs
    id_diff = versions.diff_edit_recipes(saved_a["recipe_id"], saved_b["recipe_id"])
    assert id_diff["left_id"] == saved_a["recipe_id"]
    assert id_diff["right_id"] == saved_b["recipe_id"]
    assert id_diff["changed"]["format"]["after"] == "PNG"

    # Processor fast-path + automatic recipe recording
    proc_res = process_assets(
        {"db": db, "library": lib, "versions": versions},
        [aid],
        strip_metadata=True,
        record_recipe=True,
        recipe_label="clean-passthrough",
    )
    assert proc_res["outputs"][0]["fast_path"] == "header_only"
    assert proc_res["outputs"][0]["recipe_id"].startswith("rcp_")

    # JSON-RPC routing for image_versions op="diff"
    rpc_resp = dispatch_jsonrpc(
        {
            "jsonrpc": "2.0",
            "id": 901,
            "method": "tools/call",
            "params": {
                "name": "image_versions",
                "arguments": {
                    "op": "diff",
                    "library_root": str(tmp_path),
                    "left_recipe_id": saved_a["recipe_id"],
                    "right_recipe_id": saved_b["recipe_id"],
                },
            },
        }
    )
    assert rpc_resp["result"]["isError"] is False
    rpc_payload = json.loads(rpc_resp["result"]["content"][0]["text"])
    assert rpc_payload["op"] == "diff"
    assert rpc_payload["added"] == {"alpha_threshold": 12}
