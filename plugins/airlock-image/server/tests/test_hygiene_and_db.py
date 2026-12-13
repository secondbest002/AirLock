"""Unit tests for ImageAir hygiene, SQLite FTS5, ImageHash dedup, and adaptive thumbnails."""

from __future__ import annotations

from pathlib import Path

import pytest
from PIL import Image, PngImagePlugin

from db import ImageAirDB
from hygiene import (
    HygieneError,
    compute_aspect_ratio,
    sanitize_metadata_str,
    strip_metadata,
    validate_and_inspect,
)
from library import ImageLibrary


def _make_png(path: Path, size: tuple[int, int] = (128, 128), color=(40, 120, 200, 255), text: dict[str, str] | None = None) -> Path:
    mode = "RGBA" if len(color) == 4 else "RGB"
    img = Image.new(mode, size, color)
    pnginfo = PngImagePlugin.PngInfo()
    for k, v in (text or {}).items():
        pnginfo.add_text(k, v)
    img.save(path, format="PNG", pnginfo=pnginfo)
    return path


def _make_patterned_png(path: Path, size: tuple[int, int] = (128, 128), seed: int = 0) -> Path:
    img = Image.new("RGB", size)
    px = img.load()
    for y in range(size[1]):
        for x in range(size[0]):
            if seed == 0:
                val = 240 if (x // 16 + y // 16) % 2 == 0 else 20
                px[x, y] = (val, val // 2, 255 - val)
            else:
                val = 230 if (x * 3 + y) % 32 < 10 else 30
                px[x, y] = (255 - val, val, (x + y) % 255)
    img.save(path, format="PNG")
    return path


def test_hygiene_accepts_valid_formats_and_detects_alpha(tmp_path: Path) -> None:
    png = _make_png(tmp_path / "hero.png", (640, 360), (10, 20, 30, 128))
    jpg = tmp_path / "photo.jpg"
    Image.new("RGB", (300, 300), (200, 100, 50)).save(jpg, format="JPEG")
    webp = tmp_path / "sticker.webp"
    Image.new("RGBA", (256, 256), (10, 200, 50, 200)).save(webp, format="WEBP")
    tga = tmp_path / "skin.tga"
    Image.new("RGBA", (128, 128), (120, 80, 40, 255)).save(tga, format="TGA")
    svg = tmp_path / "icon.svg"
    svg.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle cx="32" cy="32" r="28"/></svg>', encoding="utf-8")

    i_png = validate_and_inspect(png)
    assert i_png.format == "PNG"
    assert i_png.aspect_ratio == "16:9"
    assert i_png.has_alpha is True

    i_jpg = validate_and_inspect(jpg)
    assert i_jpg.format == "JPG"
    assert i_jpg.aspect_ratio == "1:1"
    assert i_jpg.has_alpha is False

    assert validate_and_inspect(webp).format == "WEBP"
    assert validate_and_inspect(tga).format == "TGA"
    i_svg = validate_and_inspect(svg)
    assert i_svg.format == "SVG"
    assert (i_svg.width, i_svg.height) == (64, 64)


def test_hygiene_rejects_disallowed_and_fake_extensions(tmp_path: Path) -> None:
    # Fake .png containing JPEG magic bytes
    fake_png = tmp_path / "spoofed.png"
    Image.new("RGB", (64, 64), (1, 2, 3)).save(fake_png, format="JPEG")
    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(fake_png)
    assert exc.value.code == "MAGIC_MISMATCH"

    # Disallowed EPS header
    eps_file = tmp_path / "bad.eps"
    eps_file.write_bytes(b"%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 10 10\n")
    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(eps_file)
    assert exc.value.code == "DISALLOWED_FORMAT"

    # Disallowed TIFF header disguised as .png
    tiff_file = tmp_path / "bomb.png"
    tiff_file.write_bytes(b"II*\x00\x08\x00\x00\x00")
    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(tiff_file)
    assert exc.value.code == "DISALLOWED_FORMAT"

    # Unsafe SVG with <script>
    bad_svg = tmp_path / "xss.svg"
    bad_svg.write_text('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>', encoding="utf-8")
    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(bad_svg)
    assert exc.value.code == "UNSAFE_SVG"


def test_hygiene_decompression_bomb_and_size_guards(tmp_path: Path) -> None:
    img_path = _make_png(tmp_path / "big.png", (200, 200))
    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(img_path, max_pixels=10_000)
    assert exc.value.code == "DECOMPRESSION_BOMB"

    with pytest.raises(HygieneError) as exc:
        validate_and_inspect(img_path, max_bytes=32)
    assert exc.value.code == "FILE_TOO_LARGE"


def test_hygiene_c2pa_detection_and_metadata_stripping(tmp_path: Path) -> None:
    nb_png = _make_png(
        tmp_path / "gemini_out.png",
        (128, 128),
        text={"Software": "Google DeepMind Nano Banana 3", "c2pa.claim": "urn:c2pa:test\x00\x07"},
    )
    info = validate_and_inspect(nb_png)
    assert info.c2pa_status == "present"
    assert info.generator_tag == "nano-banana-3"
    assert "\x00" not in info.metadata_sanitized.get("c2pa.claim", "")

    gpt_png = _make_png(
        tmp_path / "chatgpt_out.png",
        (128, 128),
        text={"Generator": "OpenAI GPT Image 2.6"},
    )
    assert validate_and_inspect(gpt_png).generator_tag == "gpt-image-2.6"

    # Strip metadata into clean output
    cleaned = strip_metadata(nb_png, tmp_path / "clean_export.png")
    clean_info = validate_and_inspect(cleaned)
    assert clean_info.c2pa_status == "none"
    assert clean_info.generator_tag == "manual"
    assert "Software" not in clean_info.metadata_sanitized
    assert sanitize_metadata_str("  hello\x00world\t\n! ") == "helloworld !"
    assert compute_aspect_ratio(1920, 1080) == "16:9"


def test_library_fts5_search_dedup_and_thumbnails(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    lib = ImageLibrary(db)

    p1 = _make_patterned_png(tmp_path / "aria_portrait_a.png", (1024, 1024), seed=0)
    p2 = _make_patterned_png(tmp_path / "aria_portrait_b.png", (512, 512), seed=0)  # Near-identical pHash
    p3 = _make_patterned_png(tmp_path / "cyber_alley.png", (640, 360), seed=1)

    a1 = lib.index_file(p1, title="Aria Studio Portrait", tags=["portrait", "aria"], notes="Canon headshot", generator_tag="nano-banana-3")
    a2 = lib.index_file(p2, title="Aria Studio Portrait Copy", tags=["portrait", "aria"], generator_tag="nano-banana-3")
    a3 = lib.index_file(p3, title="Cyberpunk Neon Alley", tags=["background", "scifi"], generator_tag="gpt-image-2.6")

    # Idempotent re-index
    a1_again = lib.index_file(p1)
    assert a1_again["asset_id"] == a1["asset_id"]

    # FTS5 search + generator filter
    hits = lib.search_assets("Aria portrait", generator_tag="nano-banana-3")
    assert {h["asset_id"] for h in hits} == {a1["asset_id"], a2["asset_id"]}

    hits_scifi = lib.search_assets("Cyberpunk", generator_tag="gpt-image-2.6")
    assert [h["asset_id"] for h in hits_scifi] == [a3["asset_id"]]

    # ImageHash dedup clusters p1 & p2 together, leaves p3 out
    clusters = lib.find_duplicates(max_distance=8)
    assert len(clusters) == 1
    assert {item["asset_id"] for item in clusters[0]["assets"]} == {a1["asset_id"], a2["asset_id"]}

    # Adaptive thumbnail <= 512px and cached on second call
    t1 = lib.get_thumbnail(a1["asset_id"], max_px=1024, include_base64=True)
    assert t1["width"] <= 512 and t1["height"] <= 512
    assert t1["bytes"] <= 75_000
    assert t1["cached"] is False
    assert isinstance(t1["base64"], str) and len(t1["base64"]) > 10

    t2 = lib.get_thumbnail(a1["asset_id"], max_px=1024)
    assert t2["cached"] is True
