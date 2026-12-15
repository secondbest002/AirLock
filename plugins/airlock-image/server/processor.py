"""Batch image processor (aspect-lock resize, convert, alpha cleanup, EXIF strip) and modular export presets (.pk3/TGA)."""

from __future__ import annotations

import json
import zipfile
from pathlib import Path
from typing import Any

from PIL import Image

from db import new_id
from hygiene import FORMAT_TO_EXT, MAX_IMAGE_PIXELS, strip_metadata_header_only, validate_and_inspect
from mdl_inspect import inspect_mdl

EXPORT_PRESETS: dict[str, dict[str, Any]] = {
    "web-social-clean": {
        "label": "Web / Social Clean",
        "description": "Aspect-locked <= 2048px WEBP (quality 88), EXIF/GPS/XMP stripped.",
        "target_format": "WEBP",
        "max_dim": 2048,
        "quality": 88,
        "strip_metadata": True,
        "optional": False,
    },
    "transparent-cutout": {
        "label": "Transparent Cutout (PNG RGBA)",
        "description": "32-bit RGBA PNG with alpha fringe threshold cleanup, EXIF stripped.",
        "target_format": "PNG",
        "max_dim": None,
        "alpha_threshold": 12,
        "strip_metadata": True,
        "optional": False,
    },
    "print-archive": {
        "label": "Print / Lossless Archive",
        "description": "Lossless PNG preserving full resolution, GPS/camera EXIF stripped.",
        "target_format": "PNG",
        "max_dim": None,
        "strip_metadata": True,
        "optional": False,
    },
    "xash3d-hd-tga": {
        "label": "Xash3D FWGS HD Materials (.tga + .pk3)",
        "description": "Optional game-modding preset: 24/32-bit RLE TGA under materials/models/<model>/ + optional .pk3 ZIP.",
        "target_format": "TGA",
        "max_dim": 2048,
        "strip_metadata": True,
        "optional": True,
    },
}


def list_presets() -> list[dict[str, Any]]:
    return [{"preset_id": k, **v} for k, v in EXPORT_PRESETS.items()]


def _cleanup_alpha(img: Image.Image, threshold: int) -> Image.Image:
    rgba = img.convert("RGBA")
    r, g, b, a = rgba.split()
    cleaned_a = a.point(lambda p: 0 if p < threshold else (255 if p > 255 - threshold else p))
    return Image.merge("RGBA", (r, g, b, cleaned_a))


def _downscale_reduced(img: Image.Image, target_w: int, target_h: int) -> Image.Image:
    """Downscale using integer `reduce()` pre-pass when >= 2x to avoid full-res buffer duplication."""
    orig_w, orig_h = img.size
    if orig_w == target_w and orig_h == target_h:
        return img
    factor = min(orig_w // max(1, target_w), orig_h // max(1, target_h))
    src = img.reduce(factor) if factor >= 2 else img
    if src.size == (target_w, target_h):
        return src
    return src.resize((target_w, target_h), Image.Resampling.LANCZOS)


def _resize_aspect_lock(
    img: Image.Image,
    *,
    width: int | None = None,
    height: int | None = None,
    max_dim: int | None = None,
) -> Image.Image:
    orig_w, orig_h = img.size
    if width and height:
        # Fit within box while preserving aspect ratio without full-res img.copy()
        box_w, box_h = int(width), int(height)
        if orig_w <= box_w and orig_h <= box_h:
            return img
        scale = min(box_w / orig_w, box_h / orig_h)
        new_w = min(box_w, max(1, int(round(orig_w * scale))))
        new_h = min(box_h, max(1, int(round(orig_h * scale))))
        return _downscale_reduced(img, new_w, new_h)
    if width and not height:
        new_w = int(width)
        new_h = max(1, int(round(orig_h * (new_w / orig_w))))
        return _downscale_reduced(img, new_w, new_h)
    if height and not width:
        new_h = int(height)
        new_w = max(1, int(round(orig_w * (new_h / orig_h))))
        return _downscale_reduced(img, new_w, new_h)
    if max_dim and max(orig_w, orig_h) > max_dim:
        box = int(max_dim)
        scale = box / max(orig_w, orig_h)
        new_w = min(box, max(1, int(round(orig_w * scale))))
        new_h = min(box, max(1, int(round(orig_h * scale))))
        return _downscale_reduced(img, new_w, new_h)
    return img


def build_edit_recipe(
    *,
    crop: list[int] | tuple[int, int, int, int] | None = None,
    width: int | None = None,
    height: int | None = None,
    max_dim: int | None = None,
    alpha_threshold: int | None = None,
    target_format: str | None = None,
    quality: int | None = None,
    strip_metadata: bool | None = None,
) -> dict[str, Any]:
    """Construct a declarative, JSON-serializable edit recipe from processing params."""
    params: dict[str, Any] = {}
    if crop is not None:
        params["crop"] = list(crop)
    if width is not None or height is not None:
        resize: dict[str, int] = {}
        if width is not None:
            resize["width"] = int(width)
        if height is not None:
            resize["height"] = int(height)
        params["resize"] = resize
    if max_dim is not None:
        params["max_dim"] = int(max_dim)
    if alpha_threshold is not None:
        params["alpha_threshold"] = int(alpha_threshold)
    if target_format is not None:
        params["format"] = str(target_format).upper()
    if quality is not None:
        params["quality"] = int(quality)
    if strip_metadata is not None:
        params["strip_metadata"] = bool(strip_metadata)
    return params


def process_assets(
    svc: dict[str, Any],
    asset_ids: list[str],
    *,
    target_format: str | None = None,
    width: int | None = None,
    height: int | None = None,
    max_dim: int | None = None,
    alpha_threshold: int | None = None,
    strip_metadata: bool = True,
    quality: int = 90,
    output_dir: Path | str | None = None,
    record_recipe: bool = False,
    recipe_label: str = "",
) -> dict[str, Any]:
    """Batch resize (aspect-lock), convert format, clean alpha, and strip metadata."""
    if not asset_ids:
        raise ValueError("asset_ids must be non-empty.")

    lib = svc["library"]
    out_root = Path(output_dir) if output_dir else (svc["db"].library_root / "exports" / new_id("exp"))
    out_root.mkdir(parents=True, exist_ok=True)

    outputs: list[dict[str, Any]] = []
    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        for aid in asset_ids:
            dto = lib.inspect_asset(aid)
            if not dto or dto.get("trashed_at"):
                raise KeyError(f"Active asset not found: {aid}")
            ver = dto["current_version"]
            src_path = svc["db"].library_root / ver["blob_path"]
            info = validate_and_inspect(src_path)

            if info.format == "SVG":
                dst = out_root / f"{Path(dto['rel_path']).stem}.svg"
                dst.write_bytes(src_path.read_bytes())
                outputs.append({"asset_id": aid, "format": "SVG", "output_path": str(dst), "width": info.width, "height": info.height})
                continue

            out_fmt = (target_format or info.format).upper()
            if out_fmt == "JPEG":
                out_fmt = "JPG"
            if out_fmt not in ("PNG", "WEBP", "JPG", "TGA"):
                raise ValueError(f"Unsupported target format: {out_fmt}")

            ext = FORMAT_TO_EXT[out_fmt]
            dst = out_root / f"{Path(dto['rel_path']).stem}{ext}"

            used_header_only = False
            no_pixel_transforms = (
                width is None
                and height is None
                and max_dim is None
                and alpha_threshold is None
                and out_fmt == info.format
            )
            if strip_metadata and no_pixel_transforms and out_fmt in ("PNG", "JPG"):
                if strip_metadata_header_only(src_path, dst):
                    used_header_only = True
                    out_w, out_h = info.width, info.height
                    bpp = None

            if not used_header_only:
                with Image.open(src_path) as img:
                    if (img.format or "").upper() == "JPEG" and (width or height or max_dim):
                        draft_w = int(width or max_dim or img.width)
                        draft_h = int(height or max_dim or img.height)
                        img.draft("RGB", (draft_w * 2, draft_h * 2))
                    work = _resize_aspect_lock(img, width=width, height=height, max_dim=max_dim)
                    if alpha_threshold is not None and (info.has_alpha or work.mode in ("RGBA", "LA", "PA")):
                        work = _cleanup_alpha(work, int(alpha_threshold))

                    has_alpha_out = work.mode in ("RGBA", "LA", "PA")
                    if out_fmt == "JPG":
                        work = work.convert("RGB")
                        work.save(dst, format="JPEG", quality=quality, optimize=True)
                    elif out_fmt == "PNG":
                        work = work.convert("RGBA" if has_alpha_out else "RGB")
                        work.save(dst, format="PNG", optimize=True)
                    elif out_fmt == "WEBP":
                        work = work.convert("RGBA" if has_alpha_out else "RGB")
                        work.save(dst, format="WEBP", quality=quality)
                    elif out_fmt == "TGA":
                        # Xash3D rule: 24-bit RGB for solid, 32-bit RGBA only when alpha is present
                        work = work.convert("RGBA" if has_alpha_out else "RGB")
                        work.save(dst, format="TGA", compression="tga_rle")

                    out_w, out_h = work.size
                    bpp = 32 if (out_fmt == "TGA" and has_alpha_out) else (24 if out_fmt == "TGA" else None)

            item_out: dict[str, Any] = {
                "asset_id": aid,
                "format": out_fmt,
                "width": out_w,
                "height": out_h,
                "metadata_stripped": bool(strip_metadata),
                "output_path": str(dst),
            }
            if used_header_only:
                item_out["fast_path"] = "header_only"
            if bpp is not None:
                item_out["tga_bpp"] = bpp
            if record_recipe and "versions" in svc:
                recipe_params = build_edit_recipe(
                    width=width,
                    height=height,
                    max_dim=max_dim,
                    alpha_threshold=alpha_threshold,
                    target_format=out_fmt,
                    quality=quality,
                    strip_metadata=strip_metadata,
                )
                saved_recipe = svc["versions"].save_edit_recipe(
                    aid,
                    recipe_params,
                    version_id=ver.get("version_id"),
                    label=recipe_label,
                )
                item_out["recipe_id"] = saved_recipe["recipe_id"]
            outputs.append(item_out)
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    return {
        "output_dir": str(out_root),
        "count": len(outputs),
        "outputs": outputs,
    }


def export_preset(
    svc: dict[str, Any],
    preset: str,
    asset_ids: list[str],
    *,
    output_dir: Path | str | None = None,
    model_name: str | None = None,
    mdl_path: str | None = None,
    create_pk3: bool = True,
    width: int | None = None,
    height: int | None = None,
    target_format: str | None = None,
    strip_metadata: bool | None = None,
) -> dict[str, Any]:
    """Run a named export preset; supports Xash3D HD TGA + .pk3 ZIP packaging."""
    if preset not in EXPORT_PRESETS:
        raise ValueError(f"Unknown preset '{preset}'. Available: {sorted(EXPORT_PRESETS)}.")

    cfg = EXPORT_PRESETS[preset]
    eff_strip = cfg.get("strip_metadata", True) if strip_metadata is None else bool(strip_metadata)
    eff_max_dim = None if (width or height) else cfg.get("max_dim")
    if preset != "xash3d-hd-tga":
        res = process_assets(
            svc,
            asset_ids,
            target_format=target_format or cfg["target_format"],
            width=width,
            height=height,
            max_dim=eff_max_dim,
            alpha_threshold=cfg.get("alpha_threshold"),
            strip_metadata=eff_strip,
            quality=int(cfg.get("quality", 92)),
            output_dir=output_dir,
        )
        return {"preset": preset, **res}

    # Optional Xash3D HD TGA + .pk3 preset
    mdl_info = inspect_mdl(mdl_path) if mdl_path else None
    eff_model = (model_name or (mdl_info["model_stem"] if mdl_info else "") or "custom_model").strip()
    base_dir = Path(output_dir) if output_dir else (svc["db"].library_root / "exports" / f"xash3d_{eff_model}")
    mat_dir = base_dir / "materials" / "models" / eff_model
    mat_dir.mkdir(parents=True, exist_ok=True)

    res = process_assets(
        svc,
        asset_ids,
        target_format=target_format or "TGA",
        width=width,
        height=height,
        max_dim=None if (width or height) else cfg.get("max_dim", 2048),
        strip_metadata=True if strip_metadata is None else bool(strip_metadata),
        output_dir=mat_dir,
    )

    pk3_path: Path | None = None
    if create_pk3:
        pk3_path = base_dir / f"{eff_model}_hd.pk3"
        with zipfile.ZipFile(pk3_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for item in res["outputs"]:
                p = Path(item["output_path"])
                arcname = f"materials/models/{eff_model}/{p.name}"
                zf.write(p, arcname=arcname)

    out: dict[str, Any] = {
        "preset": preset,
        "model_name": eff_model,
        "materials_dir": str(mat_dir),
        "pk3_path": str(pk3_path) if pk3_path else None,
        "cvar_hint": "Set `host_allow_materials 2` in Xash3D FWGS to load external HD materials.",
        **res,
    }
    if mdl_info:
        out["mdl_textures"] = [t["name"] for t in mdl_info["textures"]]
    return out


def dispatch(svc: dict[str, Any], args: dict[str, Any]) -> dict[str, Any]:
    op = args.get("op")
    if op == "list_presets":
        return {"op": op, "presets": list_presets()}
    if op == "inspect_mdl":
        mdl_path = str(args.get("mdl_path") or "")
        if not mdl_path:
            raise ValueError("mdl_path is required for op='inspect_mdl'.")
        return {"op": op, "mdl": inspect_mdl(mdl_path)}
    if op == "run":
        return {
            "op": op,
            **process_assets(
                svc,
                list(args.get("asset_ids") or []),
                target_format=args.get("target_format"),
                width=args.get("width"),
                height=args.get("height"),
                strip_metadata=bool(args.get("strip_metadata", True)),
                output_dir=args.get("output_dir"),
            ),
        }
    if op == "export_preset":
        return {
            "op": op,
            **export_preset(
                svc,
                str(args.get("preset") or ""),
                list(args.get("asset_ids") or []),
                output_dir=args.get("output_dir"),
                model_name=args.get("model_name"),
                mdl_path=args.get("mdl_path"),
                width=args.get("width"),
                height=args.get("height"),
                target_format=args.get("target_format"),
                strip_metadata=args.get("strip_metadata"),
            ),
        }
    raise ValueError(f"Unsupported image_process op: {op}")
