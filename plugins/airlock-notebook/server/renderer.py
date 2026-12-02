"""Bounded-DPI PDF page & normalized crop renderer with 250 MB LRU WebP cache."""

from __future__ import annotations

import hashlib
import os
from pathlib import Path
from typing import Any, Sequence

import fitz  # PyMuPDF
from PIL import Image

MAX_DPI = 150
MIN_DPI = 72
MAX_DIM_PX = 1568
DEFAULT_CACHE_MAX_BYTES = 250 * 1024 * 1024
WEBP_QUALITY = 82


class RenderError(ValueError):
    """Raised when page rendering arguments or target PDF are invalid."""


def _cache_dir(workspace_root: Path) -> Path:
    d = Path(workspace_root).resolve() / ".airlock" / "cache" / "pages"
    d.mkdir(parents=True, exist_ok=True)
    return d


def _crop_hash(crop_norm: Sequence[float]) -> str:
    formatted = ",".join(f"{float(v):.4f}" for v in crop_norm)
    return hashlib.sha256(formatted.encode("utf-8")).hexdigest()[:6]


def _validate_crop_norm(crop_norm: Sequence[float]) -> tuple[float, float, float, float]:
    if len(crop_norm) != 4:
        raise RenderError("crop_norm must have exactly 4 floats: [x0, y0, x1, y1]")
    x0, y0, x1, y1 = (float(v) for v in crop_norm)
    if not (0.0 <= x0 < x1 <= 1.0 and 0.0 <= y0 < y1 <= 1.0):
        raise RenderError("crop_norm coordinates must satisfy 0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1")
    return (x0, y0, x1, y1)


def evict_lru_cache(cache_dir: Path, max_bytes: int = DEFAULT_CACHE_MAX_BYTES) -> int:
    """Evict oldest-accessed cache files until total size <= max_bytes. Returns evicted count."""
    if not cache_dir.is_dir():
        return 0
    files: list[tuple[float, int, Path]] = []
    total_size = 0
    for entry in cache_dir.iterdir():
        if entry.is_file():
            try:
                st = entry.stat()
                total_size += st.st_size
                files.append((st.st_atime, st.st_size, entry))
            except OSError:
                continue

    if total_size <= max_bytes:
        return 0

    # Oldest access time first
    files.sort(key=lambda item: item[0])
    evicted = 0
    for _, size, path in files:
        if total_size <= max_bytes:
            break
        try:
            path.unlink()
            total_size -= size
            evicted += 1
        except OSError:
            continue
    return evicted


def render_pdf_page(
    pdf_path: Path,
    page_num: int,
    *,
    workspace_root: Path,
    sha256: str = "",
    dpi: int = MAX_DPI,
    crop_norm: Sequence[float] | None = None,
    max_cache_bytes: int = DEFAULT_CACHE_MAX_BYTES,
) -> dict[str, Any]:
    """Render a 1-based PDF page (or normalized crop) to WebP (PNG fallback) in LRU cache."""
    pdf_file = Path(pdf_path).resolve()
    if not pdf_file.is_file():
        raise RenderError(f"PDF file not found: {pdf_file}")
    if pdf_file.suffix.lower() != ".pdf":
        raise RenderError(f"Only PDF files can be rendered, got: {pdf_file.suffix}")

    clamped_dpi = max(MIN_DPI, min(MAX_DPI, int(dpi)))
    norm_crop = _validate_crop_norm(crop_norm) if crop_norm is not None else None

    sha12 = (sha256[:12] if sha256 else hashlib.sha256(str(pdf_file).encode("utf-8")).hexdigest()[:12])
    suffix_crop = f"_crop_{_crop_hash(norm_crop)}" if norm_crop is not None else ""
    stem = f"{sha12}_p{int(page_num)}{suffix_crop}"

    cdir = _cache_dir(workspace_root)
    webp_path = cdir / f"{stem}.webp"
    png_path = cdir / f"{stem}.png"

    for cached_file, fmt in ((webp_path, "webp"), (png_path, "png")):
        if cached_file.is_file():
            try:
                os.utime(cached_file, None)
            except OSError:
                pass
            with Image.open(cached_file) as im:
                w, h = im.size
            rel = cached_file.relative_to(Path(workspace_root).resolve()).as_posix()
            return {
                "image_path": rel,
                "abs_path": str(cached_file),
                "page_num": int(page_num),
                "dpi": clamped_dpi,
                "width": w,
                "height": h,
                "format": fmt,
                "cached": True,
            }

    with fitz.open(str(pdf_file)) as doc:
        if page_num < 1 or page_num > len(doc):
            raise RenderError(f"page_num {page_num} out of range (1..{len(doc)})")
        page = doc[page_num - 1]
        page_rect = page.rect

        if norm_crop is not None:
            x0, y0, x1, y1 = norm_crop
            clip = fitz.Rect(
                page_rect.x0 + x0 * page_rect.width,
                page_rect.y0 + y0 * page_rect.height,
                page_rect.x0 + x1 * page_rect.width,
                page_rect.y0 + y1 * page_rect.height,
            )
        else:
            clip = page_rect

        zoom = clamped_dpi / 72.0
        max_side_px = max(clip.width * zoom, clip.height * zoom)
        if max_side_px > MAX_DIM_PX and max_side_px > 0:
            zoom = zoom * (MAX_DIM_PX / max_side_px)
            effective_dpi = max(1, int(round(zoom * 72.0)))
        else:
            effective_dpi = clamped_dpi

        mat = fitz.Matrix(zoom, zoom)
        pix = page.get_pixmap(matrix=mat, clip=clip, alpha=False)
        img = Image.frombytes("RGB", (pix.width, pix.height), pix.samples)

    out_path = webp_path
    out_fmt = "webp"
    try:
        img.save(webp_path, format="WEBP", quality=WEBP_QUALITY, method=4)
    except Exception:
        out_path = png_path
        out_fmt = "png"
        img.save(png_path, format="PNG", optimize=True)

    evict_lru_cache(cdir, max_bytes=max_cache_bytes)

    rel_out = out_path.relative_to(Path(workspace_root).resolve()).as_posix()
    return {
        "image_path": rel_out,
        "abs_path": str(out_path),
        "page_num": int(page_num),
        "dpi": effective_dpi,
        "width": img.width,
        "height": img.height,
        "format": out_fmt,
        "cached": False,
    }
