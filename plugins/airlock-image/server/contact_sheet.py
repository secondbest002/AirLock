"""Role-Tagged Contact Sheet builder (2x2, 3x2, 3x3), 3-angle turnaround, Visual Markup Overlay, and side-by-side compare."""

from __future__ import annotations

import math
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw, ImageFont, ImageOps

from db import new_id
from hygiene import MAX_IMAGE_PIXELS

GRID_DIMS: dict[str, tuple[int, int]] = {
    "2x2": (2, 2),
    "3x2": (3, 2),
    "3x3": (3, 3),
}

_DEFAULT_BG = (18, 18, 18)
_DEFAULT_CELL_BG = (28, 28, 28)
_DEFAULT_BORDER = (56, 56, 56)
_BADGE_BG = (12, 12, 12, 225)
_BADGE_FG = (245, 245, 245)


def _load_font(size: int = 18) -> ImageFont.ImageFont | ImageFont.FreeTypeFont:
    try:
        return ImageFont.load_default(size=size)
    except TypeError:
        return ImageFont.load_default()


def _resolve_asset_blob(svc: dict[str, Any], asset_id: str) -> tuple[Path, dict[str, Any]]:
    lib = svc["library"]
    dto = lib.inspect_asset(asset_id)
    if not dto or dto.get("trashed_at"):
        raise KeyError(f"Active asset not found: {asset_id}")
    ver = dto.get("current_version")
    if not ver:
        raise ValueError(f"Asset {asset_id} has no current version.")
    blob_path = svc["db"].library_root / ver["blob_path"]
    if not blob_path.is_file():
        raise FileNotFoundError(f"Blob missing for {asset_id}: {blob_path}")
    if dto["format"] == "SVG":
        raise ValueError(f"SVG asset '{asset_id}' cannot be composited directly into raster contact sheet.")
    return blob_path, dto


def _draw_badge(draw: ImageDraw.ImageDraw, xy: tuple[int, int], text: str, font: Any) -> None:
    x, y = xy
    bbox = draw.textbbox((0, 0), text, font=font)
    tw = bbox[2] - bbox[0]
    th = bbox[3] - bbox[1]
    pad_x, pad_y = 10, 6
    draw.rounded_rectangle(
        [x, y, x + tw + pad_x * 2, y + th + pad_y * 2],
        radius=6,
        fill=_BADGE_BG,
        outline=(220, 220, 220),
        width=1,
    )
    draw.text((x + pad_x, y + pad_y - 1), text, fill=_BADGE_FG, font=font)


def _draw_dashed_ellipse(
    draw: ImageDraw.ImageDraw,
    bbox: tuple[int, int, int, int],
    color: tuple[int, int, int],
    width: int = 4,
    segments: int = 24,
) -> None:
    step = 360.0 / segments
    for i in range(0, segments, 2):
        start = i * step
        end = start + step * 0.65
        draw.arc(bbox, start=start, end=end, fill=color, width=width)


def _draw_arrow(
    draw: ImageDraw.ImageDraw,
    start: tuple[int, int],
    end: tuple[int, int],
    color: tuple[int, int, int],
    width: int = 4,
) -> None:
    draw.line([start, end], fill=color, width=width)
    dx = end[0] - start[0]
    dy = end[1] - start[1]
    angle = math.atan2(dy, dx)
    head_len = max(14, width * 4)
    spread = math.pi / 6
    p1 = (
        int(end[0] - head_len * math.cos(angle - spread)),
        int(end[1] - head_len * math.sin(angle - spread)),
    )
    p2 = (
        int(end[0] - head_len * math.cos(angle + spread)),
        int(end[1] - head_len * math.sin(angle + spread)),
    )
    draw.polygon([end, p1, p2], fill=color)


def _norm_or_px(val: float, dim: int) -> int:
    if 0.0 <= val <= 1.0:
        return int(round(val * dim))
    return int(round(val))


def _load_tile_image(blob_path: Path, box_size: tuple[int, int]) -> Image.Image:
    """Decode and downscale a contact-sheet tile with low-RAM draft/reduce decoding."""
    tile_w, tile_h = box_size
    with Image.open(blob_path) as im:
        if (im.format or "").upper() == "JPEG":
            im.draft("RGB", (tile_w * 2, tile_h * 2))
        w, h = im.size
        factor = min(w // max(1, tile_w), h // max(1, tile_h)) if (tile_w > 0 and tile_h > 0) else 1
        src = im.reduce(factor) if factor >= 2 else im
        has_alpha = src.mode in ("RGBA", "LA", "PA") or (
            src.mode == "P" and "transparency" in src.info
        )
        if has_alpha:
            if src.mode != "RGBA":
                src = src.convert("RGBA")
        elif src.mode != "RGB":
            src = src.convert("RGB")
        return ImageOps.contain(src, (tile_w, tile_h), method=Image.Resampling.HAMMING)


def _paste_tile(canvas: Image.Image, tile: Image.Image, xy: tuple[int, int]) -> None:
    if tile.mode == "RGBA":
        canvas.paste(tile, xy, tile)
    else:
        canvas.paste(tile, xy)


def create_grid(
    svc: dict[str, Any],
    asset_ids: list[str],
    *,
    roles: list[str] | None = None,
    grid: str = "2x2",
    cell_size: int = 512,
    title: str = "",
    index_result: bool = True,
) -> dict[str, Any]:
    """Compose a Role-Tagged Contact Sheet (2x2, 3x2, 3x3) with corner badges."""
    if grid not in GRID_DIMS:
        raise ValueError(f"Unsupported grid '{grid}'. Expected one of {sorted(GRID_DIMS)}.")
    if not asset_ids:
        raise ValueError("asset_ids must be non-empty.")

    cols, rows = GRID_DIMS[grid]
    max_cells = cols * rows
    selected = asset_ids[:max_cells]
    cell_px = max(256, min(int(cell_size), 768))
    gutter = 16
    header_h = 48 if title else 16

    canvas_w = cols * cell_px + (cols + 1) * gutter
    canvas_h = header_h + rows * cell_px + (rows + 1) * gutter

    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        canvas = Image.new("RGB", (canvas_w, canvas_h), _DEFAULT_BG)
        draw = ImageDraw.Draw(canvas, "RGBA")
        font = _load_font(18)

        if title:
            draw.text((gutter, 14), title, fill=(245, 245, 245), font=_load_font(20))

        placements: list[dict[str, Any]] = []
        for idx, aid in enumerate(selected):
            blob_path, dto = _resolve_asset_blob(svc, aid)
            col = idx % cols
            row = idx // cols
            x0 = gutter + col * (cell_px + gutter)
            y0 = header_h + row * (cell_px + gutter)

            draw.rectangle([x0, y0, x0 + cell_px, y0 + cell_px], fill=_DEFAULT_CELL_BG + (255,), outline=_DEFAULT_BORDER + (255,), width=2)
            contained = _load_tile_image(blob_path, (cell_px - 16, cell_px - 16))
            px = x0 + (cell_px - contained.width) // 2
            py = y0 + (cell_px - contained.height) // 2
            _paste_tile(canvas, contained, (px, py))

            role_label = (roles[idx] if (roles and idx < len(roles) and roles[idx].strip()) else f"REF_{idx + 1}").upper()
            badge_text = f"[{idx + 1}: {role_label}]"
            _draw_badge(draw, (x0 + 10, y0 + 10), badge_text, font)
            placements.append({"slot": idx + 1, "role": role_label, "badge": badge_text, "asset_id": aid, "title": dto["title"]})

        out_dir = svc["db"].library_root / "_contact_sheets"
        out_dir.mkdir(parents=True, exist_ok=True)
        out_name = f"sheet_{grid}_{new_id('cs')}.png"
        out_path = out_dir / out_name
        canvas.save(out_path, format="PNG", optimize=True)
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    result: dict[str, Any] = {
        "sheet_path": out_path.relative_to(svc["db"].library_root).as_posix(),
        "grid": grid,
        "width": canvas_w,
        "height": canvas_h,
        "slots": placements,
    }
    if index_result:
        indexed = svc["library"].index_file(
            out_path,
            title=title or f"Contact Sheet ({grid})",
            tags=["contact-sheet", grid],
            notes=", ".join(p["badge"] for p in placements),
            generator_tag="manual",
        )
        result["asset"] = indexed
    return result


def create_turnaround(
    svc: dict[str, Any],
    asset_ids: list[str],
    *,
    title: str = "3-Angle Turnaround Sheet",
    cell_size: int = 512,
    index_result: bool = True,
) -> dict[str, Any]:
    """Compose a 3-angle turnaround strip (FRONT, 45°, 90°)."""
    if not asset_ids:
        raise ValueError("asset_ids must be non-empty (up to 3 angles: Front, 45°, 90°).")
    selected = asset_ids[:3]
    roles = ["FRONT", "45_DEG", "90_DEG"][: len(selected)]
    cols = len(selected)
    cell_px = max(256, min(int(cell_size), 768))
    gutter = 16
    header_h = 48
    canvas_w = cols * cell_px + (cols + 1) * gutter
    canvas_h = header_h + cell_px + gutter

    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        canvas = Image.new("RGB", (canvas_w, canvas_h), _DEFAULT_BG)
        draw = ImageDraw.Draw(canvas, "RGBA")
        draw.text((gutter, 14), title, fill=(245, 245, 245), font=_load_font(20))
        font = _load_font(18)

        slots: list[dict[str, Any]] = []
        for idx, aid in enumerate(selected):
            blob_path, dto = _resolve_asset_blob(svc, aid)
            x0 = gutter + idx * (cell_px + gutter)
            y0 = header_h
            draw.rectangle([x0, y0, x0 + cell_px, y0 + cell_px], fill=_DEFAULT_CELL_BG + (255,), outline=_DEFAULT_BORDER + (255,), width=2)
            contained = _load_tile_image(blob_path, (cell_px - 16, cell_px - 16))
            _paste_tile(canvas, contained, (x0 + (cell_px - contained.width) // 2, y0 + (cell_px - contained.height) // 2))
            badge = f"[{idx + 1}: {roles[idx]}]"
            _draw_badge(draw, (x0 + 10, y0 + 10), badge, font)
            slots.append({"slot": idx + 1, "role": roles[idx], "badge": badge, "asset_id": aid, "title": dto["title"]})

        out_dir = svc["db"].library_root / "_contact_sheets"
        out_dir.mkdir(parents=True, exist_ok=True)
        out_path = out_dir / f"turnaround_{new_id('ta')}.png"
        canvas.save(out_path, format="PNG", optimize=True)
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    res: dict[str, Any] = {
        "sheet_path": out_path.relative_to(svc["db"].library_root).as_posix(),
        "width": canvas_w,
        "height": canvas_h,
        "slots": slots,
    }
    if index_result:
        res["asset"] = svc["library"].index_file(
            out_path,
            title=title,
            tags=["contact-sheet", "turnaround"],
            notes=", ".join(s["badge"] for s in slots),
            generator_tag="manual",
        )
    return res


def add_markup(
    svc: dict[str, Any],
    asset_id: str,
    annotations: list[dict[str, Any]],
    *,
    title: str | None = None,
    index_result: bool = True,
) -> dict[str, Any]:
    """Draw non-destructive Visual Markup Overlay (dashed circle, arrow, box, callout) onto a copy."""
    if not annotations:
        raise ValueError("annotations must be a non-empty list.")

    blob_path, dto = _resolve_asset_blob(svc, asset_id)
    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        with Image.open(blob_path) as base_im:
            base_im.load()
            canvas = base_im.convert("RGBA")
        w, h = canvas.size
        draw = ImageDraw.Draw(canvas, "RGBA")
        font = _load_font(max(16, min(28, w // 36)))

        applied: list[dict[str, Any]] = []
        for idx, ann in enumerate(annotations, start=1):
            kind = str(ann.get("type") or ann.get("kind") or "circle").lower()
            color_raw = ann.get("color") or [255, 68, 68]
            color = (int(color_raw[0]), int(color_raw[1]), int(color_raw[2]))
            stroke = max(2, int(ann.get("width", max(3, w // 240))))
            label = str(ann.get("label") or "").strip()

            if kind == "circle":
                if "x" not in ann and ("x1" in ann or "x2" in ann):
                    x1_f = float(ann.get("x1", 0.35))
                    y1_f = float(ann.get("y1", 0.35))
                    x2_f = float(ann.get("x2", 0.65))
                    y2_f = float(ann.get("y2", 0.65))
                    cx = _norm_or_px((x1_f + x2_f) / 2.0, w)
                    cy = _norm_or_px((y1_f + y2_f) / 2.0, h)
                    rx = max(8, _norm_or_px(max(abs(x2_f - x1_f), abs(y2_f - y1_f)) / 2.0, min(w, h)))
                else:
                    cx = _norm_or_px(float(ann.get("x", 0.5)), w)
                    cy = _norm_or_px(float(ann.get("y", 0.5)), h)
                    rx = _norm_or_px(float(ann.get("r", 0.15)), min(w, h))
                bbox = (cx - rx, cy - rx, cx + rx, cy + rx)
                _draw_dashed_ellipse(draw, bbox, color, width=stroke)
                if label:
                    _draw_badge(draw, (max(8, cx - rx), max(8, cy - rx - 34)), f"{idx}. {label}", font)
            elif kind == "box":
                x1 = _norm_or_px(float(ann.get("x1", 0.2)), w)
                y1 = _norm_or_px(float(ann.get("y1", 0.2)), h)
                x2 = _norm_or_px(float(ann.get("x2", 0.8)), w)
                y2 = _norm_or_px(float(ann.get("y2", 0.8)), h)
                draw.rectangle([x1, y1, x2, y2], outline=color + (255,), width=stroke)
                if label:
                    _draw_badge(draw, (x1, max(8, y1 - 34)), f"{idx}. {label}", font)
            elif kind == "arrow":
                sx = _norm_or_px(float(ann.get("x1", 0.2)), w)
                sy = _norm_or_px(float(ann.get("y1", 0.2)), h)
                ex = _norm_or_px(float(ann.get("x2", 0.5)), w)
                ey = _norm_or_px(float(ann.get("y2", 0.5)), h)
                _draw_arrow(draw, (sx, sy), (ex, ey), color, width=stroke)
                if label:
                    _draw_badge(draw, (sx, max(8, sy - 34)), f"{idx}. {label}", font)
            elif kind == "callout":
                tx = _norm_or_px(float(ann.get("x", ann.get("x1", 0.1))), w)
                ty = _norm_or_px(float(ann.get("y", ann.get("y1", 0.1))), h)
                _draw_badge(draw, (tx, ty), label or f"Callout {idx}", font)
            else:
                raise ValueError(f"Unsupported markup type '{kind}'. Expected circle, box, arrow, or callout.")

            applied.append({"index": idx, "type": kind, "label": label})

        out_dir = svc["db"].library_root / "_contact_sheets"
        out_dir.mkdir(parents=True, exist_ok=True)
        out_path = out_dir / f"markup_{asset_id}_{new_id('mk')}.png"
        canvas.convert("RGB").save(out_path, format="PNG", optimize=True)
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    res: dict[str, Any] = {
        "source_asset_id": asset_id,
        "markup_path": out_path.relative_to(svc["db"].library_root).as_posix(),
        "width": w,
        "height": h,
        "annotations_applied": applied,
    }
    if index_result:
        res["asset"] = svc["library"].index_file(
            out_path,
            title=title or f"{dto['title']} (Visual Markup)",
            tags=["visual-markup"],
            notes="; ".join(a["label"] or a["type"] for a in applied),
            bible_id=dto.get("bible_id"),
            generator_tag="manual",
        )
    return res


def compare_side_by_side(
    svc: dict[str, Any],
    asset_ids: list[str],
    *,
    labels: list[str] | None = None,
    title: str = "Side-by-Side Comparison",
    cell_size: int = 512,
    index_result: bool = True,
) -> dict[str, Any]:
    """Build a side-by-side comparison sheet for 2-4 assets (e.g. Original vs v1)."""
    if len(asset_ids) < 2:
        raise ValueError("compare_side_by_side requires at least 2 asset_ids.")
    selected = asset_ids[:4]
    eff_labels = labels or [f"COMPARE_{i + 1}" for i in range(len(selected))]
    cols = len(selected)
    cell_px = max(256, min(int(cell_size), 768))
    gutter = 16
    header_h = 48
    canvas_w = cols * cell_px + (cols + 1) * gutter
    canvas_h = header_h + cell_px + gutter

    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        canvas = Image.new("RGB", (canvas_w, canvas_h), _DEFAULT_BG)
        draw = ImageDraw.Draw(canvas, "RGBA")
        draw.text((gutter, 14), title, fill=(245, 245, 245), font=_load_font(20))
        font = _load_font(18)

        items: list[dict[str, Any]] = []
        for idx, aid in enumerate(selected):
            blob_path, dto = _resolve_asset_blob(svc, aid)
            x0 = gutter + idx * (cell_px + gutter)
            y0 = header_h
            draw.rectangle([x0, y0, x0 + cell_px, y0 + cell_px], fill=_DEFAULT_CELL_BG + (255,), outline=_DEFAULT_BORDER + (255,), width=2)
            contained = _load_tile_image(blob_path, (cell_px - 16, cell_px - 16))
            _paste_tile(canvas, contained, (x0 + (cell_px - contained.width) // 2, y0 + (cell_px - contained.height) // 2))
            lbl = eff_labels[idx] if idx < len(eff_labels) else f"ITEM_{idx + 1}"
            _draw_badge(draw, (x0 + 10, y0 + 10), f"{lbl} ({dto['width']}x{dto['height']})", font)
            items.append({"asset_id": aid, "label": lbl, "width": dto["width"], "height": dto["height"]})

        out_dir = svc["db"].library_root / "_contact_sheets"
        out_dir.mkdir(parents=True, exist_ok=True)
        out_path = out_dir / f"compare_{new_id('cmp')}.png"
        canvas.save(out_path, format="PNG", optimize=True)
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    res: dict[str, Any] = {
        "compare_path": out_path.relative_to(svc["db"].library_root).as_posix(),
        "width": canvas_w,
        "height": canvas_h,
        "items": items,
    }
    if index_result:
        res["asset"] = svc["library"].index_file(
            out_path,
            title=title,
            tags=["comparison"],
            generator_tag="manual",
        )
    return res


def dispatch(svc: dict[str, Any], args: dict[str, Any]) -> dict[str, Any]:
    op = args.get("op")
    if op == "create_grid":
        return {
            "op": op,
            **create_grid(
                svc,
                list(args.get("asset_ids") or []),
                roles=args.get("roles"),
                grid=str(args.get("grid") or "2x2"),
                title=str(args.get("title") or ""),
            ),
        }
    if op == "create_turnaround":
        return {
            "op": op,
            **create_turnaround(
                svc,
                list(args.get("asset_ids") or []),
                title=str(args.get("title") or "3-Angle Turnaround Sheet"),
            ),
        }
    if op == "add_markup":
        return {
            "op": op,
            **add_markup(
                svc,
                str(args.get("asset_id") or ""),
                list(args.get("annotations") or []),
                title=args.get("title"),
            ),
        }
    if op == "compare_side_by_side":
        return {
            "op": op,
            **compare_side_by_side(
                svc,
                list(args.get("asset_ids") or []),
                labels=args.get("roles"),
                title=str(args.get("title") or "Side-by-Side Comparison"),
            ),
        }
    raise ValueError(f"Unsupported image_contact_sheet op: {op}")
