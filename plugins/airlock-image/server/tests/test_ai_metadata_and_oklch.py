"""Targeted unit tests for Zero-Decode AI Metadata Harvesting and OKLCH Palette Indexing."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from PIL import Image, PngImagePlugin

from db import ImageAirDB
from ingest import (
    IngestManager,
    extract_ai_metadata_header_only,
    extract_dominant_palette,
    rgb_to_oklch,
)
from library import ImageLibrary


def _save_png_with_text(path: Path, text: dict[str, str], color: tuple[int, int, int] = (30, 60, 200)) -> Path:
    img = Image.new("RGB", (64, 64), color)
    info = PngImagePlugin.PngInfo()
    for k, v in text.items():
        info.add_text(k, v)
    img.save(path, format="PNG", pnginfo=info)
    return path


def test_extract_a1111_header_only_without_pixel_decode(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    params = (
        "cinematic cyberpunk alley in heavy rain, neon reflections\n"
        "Negative prompt: blurry, lowres, watermark\n"
        "Steps: 28, Sampler: DPM++ 2M Karras, CFG scale: 7.5, Seed: 424242, "
        "Size: 1024x1024, Model: juggernautXL_v9, Version: f2.0.1v1.10.1-previous-forge"
    )
    png = _save_png_with_text(tmp_path / "a1111_forge.png", {"parameters": params})

    # Assert strict zero-decode: calling Image.Image.load() must fail the test
    def _forbid_load(self: Image.Image):  # pragma: no cover - only runs on violation
        raise AssertionError("extract_ai_metadata_header_only must NOT call img.load()!")

    monkeypatch.setattr(Image.Image, "load", _forbid_load)

    meta = extract_ai_metadata_header_only(png)
    assert meta["generator_app"] == "forge"
    assert "cyberpunk alley" in meta["positive_prompt"]
    assert meta["negative_prompt"] == "blurry, lowres, watermark"
    assert meta["model"] == "juggernautXL_v9"
    assert meta["seed"] == 424242
    assert meta["steps"] == 28
    assert meta["cfg"] == pytest.approx(7.5)
    assert meta["sampler"] == "DPM++ 2M Karras"


def test_extract_comfyui_json_header_only(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    graph = {
        "3": {
            "class_type": "KSampler",
            "inputs": {
                "seed": 987654321,
                "steps": 24,
                "cfg": 6.0,
                "sampler_name": "euler",
                "positive": ["6", 0],
                "negative": ["7", 0],
            },
        },
        "4": {
            "class_type": "CheckpointLoaderSimple",
            "inputs": {"ckpt_name": "flux1-dev-fp8.safetensors"},
        },
        "6": {
            "class_type": "CLIPTextEncode",
            "inputs": {"text": "minimalist botanical poster on cream paper"},
        },
        "7": {
            "class_type": "CLIPTextEncode",
            "inputs": {"text": "oversaturated, noise"},
        },
    }
    png = _save_png_with_text(tmp_path / "comfy.png", {"prompt": json.dumps(graph)})

    def _forbid_load(self: Image.Image):  # pragma: no cover
        raise AssertionError("extract_ai_metadata_header_only must NOT call img.load()!")

    monkeypatch.setattr(Image.Image, "load", _forbid_load)

    meta = extract_ai_metadata_header_only(png)
    assert meta["generator_app"] == "comfyui"
    assert meta["positive_prompt"] == "minimalist botanical poster on cream paper"
    assert meta["negative_prompt"] == "oversaturated, noise"
    assert meta["model"] == "flux1-dev-fp8.safetensors"
    assert meta["seed"] == 987654321
    assert meta["steps"] == 24
    assert meta["cfg"] == pytest.approx(6.0)
    assert meta["sampler"] == "euler"


def test_extract_novelai_and_exif_user_comment(tmp_path: Path) -> None:
    nai_comment = json.dumps(
        {
            "prompt": "watercolor alpine lake at dawn",
            "uc": "low quality, bad anatomy",
            "steps": 28,
            "scale": 5.5,
            "seed": 112233,
            "sampler": "k_euler_ancestral",
        }
    )
    nai_png = _save_png_with_text(
        tmp_path / "novelai.png",
        {"Software": "NovelAI", "Source": "NovelAI Diffusion V3", "Description": "watercolor alpine lake at dawn", "Comment": nai_comment},
    )
    nai_meta = extract_ai_metadata_header_only(nai_png)
    assert nai_meta["generator_app"] == "novelai"
    assert nai_meta["positive_prompt"] == "watercolor alpine lake at dawn"
    assert nai_meta["negative_prompt"] == "low quality, bad anatomy"
    assert nai_meta["steps"] == 28
    assert nai_meta["cfg"] == pytest.approx(5.5)
    assert nai_meta["seed"] == 112233
    assert nai_meta["sampler"] == "k_euler_ancestral"

    # JPEG with EXIF UserComment (tag 37510)
    jpg_path = tmp_path / "a1111_exif.jpg"
    img = Image.new("RGB", (64, 64), (180, 90, 40))
    exif = img.getexif()
    exif[37510] = b"ASCII\x00\x00\x00golden hour desert dunes\nNegative prompt: clouds\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 77, Model: sdxl_base"
    img.save(jpg_path, format="JPEG", exif=exif)

    jpg_meta = extract_ai_metadata_header_only(jpg_path)
    assert jpg_meta["generator_app"] == "a1111"
    assert jpg_meta["positive_prompt"] == "golden hour desert dunes"
    assert jpg_meta["negative_prompt"] == "clouds"
    assert jpg_meta["steps"] == 20
    assert jpg_meta["seed"] == 77


def test_ai_metadata_wired_into_ingest_and_fts_search(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path / "lib")
    lib = ImageLibrary(db)
    ingest = IngestManager(db, lib)

    src = _save_png_with_text(
        tmp_path / "incoming.png",
        {
            "parameters": (
                "bioluminescent deep sea jellyfish floating in midnight abyss\n"
                "Negative prompt: text, logo\n"
                "Steps: 30, Sampler: Euler a, CFG scale: 6.5, Seed: 555, Model: dreamshaperXL"
            )
        },
        color=(15, 40, 140),
    )

    staged = ingest.stage_file(src, source="downloads")
    assert staged["detected_generator"] == "a1111"

    accepted = ingest.accept(staged["ingest_id"], title="Abyss Study")
    asset_id = accepted["asset"]["asset_id"]

    # FTS5 search finds the asset via harvested positive prompt & model
    hits_prompt = lib.search_assets("bioluminescent jellyfish")
    assert any(h["asset_id"] == asset_id for h in hits_prompt)

    hits_model = lib.search_assets("dreamshaperXL")
    assert any(h["asset_id"] == asset_id for h in hits_model)

    inspected = lib.inspect_asset(asset_id)
    assert inspected is not None
    assert inspected["ai_metadata"]["generator_app"] == "a1111"
    assert inspected["ai_metadata"]["steps"] == 30
    assert len(inspected["palette"]) >= 1


def test_rgb_to_oklch_and_dominant_palette_search(tmp_path: Path) -> None:
    # Verify pure-Python OKLCH conversion sanity bounds
    l_w, c_w, _ = rgb_to_oklch(255, 255, 255)
    l_b, c_b, _ = rgb_to_oklch(0, 0, 0)
    l_r, c_r, h_r = rgb_to_oklch(255, 0, 0)
    l_g, c_g, h_g = rgb_to_oklch(0, 255, 0)
    l_bl, c_bl, h_bl = rgb_to_oklch(0, 0, 255)

    assert l_w == pytest.approx(1.0, abs=1e-3) and c_w < 1e-4
    assert l_b == pytest.approx(0.0, abs=1e-3) and c_b < 1e-4
    assert 20.0 <= h_r <= 40.0 and c_r > 0.2
    assert 130.0 <= h_g <= 155.0 and c_g > 0.2
    assert 255.0 <= h_bl <= 275.0 and c_bl > 0.2

    # Multi-color image palette extraction (32x32 + MEDIANCUT)
    stripe = Image.new("RGB", (64, 64), (220, 30, 30))
    for y in range(32, 64):
        for x in range(64):
            stripe.putpixel((x, y), (30, 80, 220))
    palette = extract_dominant_palette(stripe, max_colors=5)
    assert 2 <= len(palette) <= 5
    assert palette[0]["rank"] == 1
    assert all(s["hex"].startswith("#") and len(s["hex"]) == 7 for s in palette)

    # Index distinct colored assets and verify search_by_color (hex & hue)
    db = ImageAirDB(tmp_path / "color_lib")
    lib = ImageLibrary(db)

    red_path = _save_png_with_text(tmp_path / "crimson.png", {}, color=(225, 25, 30))
    blue_path = _save_png_with_text(tmp_path / "cobalt.png", {}, color=(25, 65, 225))
    gray_path = _save_png_with_text(tmp_path / "neutral.png", {}, color=(128, 128, 128))

    a_red = lib.index_file(red_path, title="Crimson Banner")
    a_blue = lib.index_file(blue_path, title="Cobalt Ocean")
    a_gray = lib.index_file(gray_path, title="Neutral Gray")

    hex_hits = lib.search_by_color("#e01a20")
    assert len(hex_hits) >= 1
    assert hex_hits[0]["asset_id"] == a_red["asset_id"]
    assert all(h["asset_id"] != a_blue["asset_id"] for h in hex_hits)

    # Search by blue OKLCH hue (~264 deg) should match cobalt and exclude neutral gray & red
    hue_hits = lib.search_by_color(h_bl, hue_tolerance=25.0)
    assert [h["asset_id"] for h in hue_hits] == [a_blue["asset_id"]]
    assert all(h["asset_id"] != a_gray["asset_id"] for h in hue_hits)
