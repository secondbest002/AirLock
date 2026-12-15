"""Tests for bounded-DPI PDF page & crop renderer and 250 MB LRU cache eviction."""

from __future__ import annotations

import os
import sys
from pathlib import Path

import fitz
import pytest

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from renderer import (
    MAX_DIM_PX,
    MAX_DPI,
    MAX_RENDER_CACHE_FILES,
    RenderError,
    evict_lru_cache,
    render_pdf_page,
)


def _make_pdf(path: Path, *, width: float = 595, height: float = 842) -> None:
    doc = fitz.open()
    page = doc.new_page(width=width, height=height)
    page.insert_text((72, 100), "Rendered PDF Test Page 1")
    doc.save(str(path))
    doc.close()


def test_render_page_clamps_dpi_and_caches(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    pdf = ws / "paper.pdf"
    _make_pdf(pdf)

    res1 = render_pdf_page(
        pdf,
        1,
        workspace_root=ws,
        sha256="abcdef1234567890",
        dpi=300,  # should clamp to <= 150
    )
    assert res1["cached"] is False
    assert res1["dpi"] <= MAX_DPI
    assert max(res1["width"], res1["height"]) <= MAX_DIM_PX
    assert Path(res1["abs_path"]).is_file()
    assert res1["image_path"].startswith(".airlock/cache/pages/abcdef123456_p1.")

    # Second call hits cache
    res2 = render_pdf_page(
        pdf,
        1,
        workspace_root=ws,
        sha256="abcdef1234567890",
        dpi=150,
    )
    assert res2["cached"] is True
    assert res2["abs_path"] == res1["abs_path"]


def test_render_large_page_clamps_max_dim_px(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    pdf = ws / "poster.pdf"
    # 2000pt x 1500pt at 150 DPI would be > 4000px without clamping
    _make_pdf(pdf, width=2000, height=1500)

    res = render_pdf_page(pdf, 1, workspace_root=ws, sha256="112233445566", dpi=150)
    assert max(res["width"], res["height"]) <= MAX_DIM_PX


def test_render_crop_norm_and_validation(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    pdf = ws / "paper.pdf"
    _make_pdf(pdf)

    res = render_pdf_page(
        pdf,
        1,
        workspace_root=ws,
        sha256="deadbeefcafe",
        crop_norm=[0.1, 0.1, 0.5, 0.5],
    )
    assert "_crop_" in res["image_path"]
    assert res["width"] > 0 and res["height"] > 0

    with pytest.raises(RenderError):
        render_pdf_page(pdf, 1, workspace_root=ws, crop_norm=[0.8, 0.1, 0.2, 0.5])

    with pytest.raises(RenderError):
        render_pdf_page(pdf, 99, workspace_root=ws)


def test_lru_cache_eviction(tmp_path: Path) -> None:
    cache_dir = tmp_path / "pages"
    cache_dir.mkdir(parents=True)

    f1 = cache_dir / "old.webp"
    f2 = cache_dir / "mid.webp"
    f3 = cache_dir / "new.webp"
    for idx, f in enumerate((f1, f2, f3), start=1):
        f.write_bytes(b"x" * 1000)
        os.utime(f, (1000 * idx, 1000 * idx))

    evicted = evict_lru_cache(cache_dir, max_bytes=2000)
    assert evicted == 1
    assert not f1.exists()
    assert f2.exists()
    assert f3.exists()


def test_render_page_png_default_and_webp_mode(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    pdf = ws / "paper.pdf"
    _make_pdf(pdf)

    res_png = render_pdf_page(pdf, 1, workspace_root=ws, sha256="aaaa11112222")
    assert res_png["format"] == "png"
    assert res_png["image_path"].endswith(".png")
    assert Path(res_png["abs_path"]).is_file()

    res_webp = render_pdf_page(
        pdf,
        1,
        workspace_root=ws,
        sha256="aaaa11112222",
        image_format="webp",
    )
    assert res_webp["format"] == "webp"
    assert res_webp["image_path"].endswith(".webp")
    assert res_webp["cached"] is False
    assert Path(res_webp["abs_path"]).is_file()

    res_webp_cached = render_pdf_page(
        pdf,
        1,
        workspace_root=ws,
        sha256="aaaa11112222",
        image_format="webp",
    )
    assert res_webp_cached["cached"] is True
    assert res_webp_cached["format"] == "webp"

    with pytest.raises(RenderError):
        render_pdf_page(pdf, 1, workspace_root=ws, image_format="bmp")


def test_lru_cache_eviction_by_max_files_cap(tmp_path: Path) -> None:
    assert MAX_RENDER_CACHE_FILES == 120
    cache_dir = tmp_path / "pages_cap"
    cache_dir.mkdir(parents=True)

    created = []
    for idx in range(1, 6):
        f = cache_dir / f"page_{idx}.webp"
        f.write_bytes(b"a" * 64)
        os.utime(f, (1000 * idx, 1000 * idx))
        created.append(f)

    evicted = evict_lru_cache(cache_dir, max_bytes=10 * 1024 * 1024, max_files=3)
    assert evicted == 2
    assert not created[0].exists()
    assert not created[1].exists()
    assert created[2].exists()
    assert created[3].exists()
    assert created[4].exists()
