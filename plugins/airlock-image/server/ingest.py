"""Auto-Ingest Watcher (watchdog Downloads + Win32 Clipboard sequence monitor) and Inbox management."""

from __future__ import annotations

import ctypes
import hashlib
import io
import json
import math
import os
import re
import shutil
import sys
import threading
import time
from pathlib import Path
from typing import Any

import imagehash
from PIL import Image
from watchdog.events import FileSystemEvent, FileSystemEventHandler
from watchdog.observers import Observer

from db import ImageAirDB, new_id, utc_now
from hygiene import EXT_TO_FORMAT, FORMAT_TO_EXT, HygieneError, validate_and_inspect
from library import ImageLibrary, compute_phash
from prompt_studio import PromptStudio
from versions import VersionStore


def _get_win32_clipboard_seq() -> int:
    if sys.platform != "win32":
        return 0
    try:
        return int(ctypes.windll.user32.GetClipboardSequenceNumber())
    except Exception:
        return 0


_EXIF_TAG_IMAGE_DESCRIPTION = 270
_EXIF_TAG_USER_COMMENT = 37510
_EXIF_IFD_OFFSET = 0x8769

_A1111_FOOTER_RE = re.compile(r"(?:^|\n)(Steps:\s*\d+.*)$", re.DOTALL)
_A1111_KV_RE = re.compile(r"([A-Za-z0-9 _/\-]+?):\s*(\"[^\"]*\"|[^,]+)(?:,\s*|$)")


def _empty_ai_metadata() -> dict[str, Any]:
    return {
        "generator_app": "",
        "positive_prompt": "",
        "negative_prompt": "",
        "model": "",
        "seed": None,
        "steps": None,
        "cfg": None,
        "sampler": "",
    }


def _safe_int(value: Any) -> int | None:
    if value is None or isinstance(value, bool):
        return None
    try:
        return int(str(value).strip().strip('"'))
    except (ValueError, TypeError):
        return None


def _safe_float(value: Any) -> float | None:
    if value is None or isinstance(value, bool):
        return None
    try:
        return float(str(value).strip().strip('"'))
    except (ValueError, TypeError):
        return None


def _decode_exif_user_comment(raw: Any) -> str:
    """Decode EXIF UserComment (tag 37510) bytes or string safely."""
    if raw is None:
        return ""
    if isinstance(raw, str):
        return raw.strip("\x00 ").strip()
    if not isinstance(raw, (bytes, bytearray)):
        return str(raw).strip()
    data = bytes(raw)
    if len(data) >= 8:
        prefix = data[:8]
        payload = data[8:]
        if prefix.startswith(b"UNICODE"):
            # Try UTF-16BE first (EXIF standard), fall back to UTF-16LE / UTF-8
            for enc in ("utf-16-be", "utf-16-le", "utf-8"):
                try:
                    decoded = payload.decode(enc).strip("\x00 ").strip()
                    if decoded and ("\x00" not in decoded):
                        return decoded
                except UnicodeDecodeError:
                    continue
        elif prefix.startswith(b"ASCII"):
            return payload.decode("utf-8", errors="replace").strip("\x00 ").strip()
        elif prefix == b"\x00" * 8:
            return payload.decode("utf-8", errors="replace").strip("\x00 ").strip()
    return data.decode("utf-8", errors="replace").strip("\x00 ").strip()


def _parse_a1111_parameters(raw_text: str) -> dict[str, Any]:
    """Parse A1111 / Forge generation parameters text into normalized metadata."""
    meta = _empty_ai_metadata()
    text = (raw_text or "").strip()
    if not text:
        return meta

    footer = ""
    body = text
    footer_match = _A1111_FOOTER_RE.search(text)
    if footer_match:
        footer = footer_match.group(1).strip()
        body = text[: footer_match.start()].strip()

    neg_marker = "Negative prompt:"
    if neg_marker in body:
        pos_part, neg_part = body.split(neg_marker, 1)
        meta["positive_prompt"] = pos_part.strip()
        meta["negative_prompt"] = neg_part.strip()
    else:
        meta["positive_prompt"] = body.strip()

    kv: dict[str, str] = {}
    if footer:
        for match in _A1111_KV_RE.finditer(footer):
            k = match.group(1).strip().lower()
            v = match.group(2).strip().strip('"')
            kv[k] = v

    meta["steps"] = _safe_int(kv.get("steps"))
    meta["sampler"] = kv.get("sampler", "")
    meta["cfg"] = _safe_float(kv.get("cfg scale") or kv.get("cfg"))
    meta["seed"] = _safe_int(kv.get("seed"))
    meta["model"] = kv.get("model") or kv.get("model hash") or ""

    version_str = kv.get("version", "").lower()
    if "forge" in version_str or "forge" in footer.lower():
        meta["generator_app"] = "forge"
    elif footer or neg_marker in text:
        meta["generator_app"] = "a1111"

    return meta


def _extract_comfy_node_text(nodes: dict[str, Any], node_ref: Any, depth: int = 0) -> str:
    """Resolve a ComfyUI link `[node_id, slot]` or literal string to its prompt text."""
    if depth > 6 or node_ref is None:
        return ""
    if isinstance(node_ref, str):
        return node_ref.strip()
    if isinstance(node_ref, (list, tuple)) and node_ref:
        node_id = str(node_ref[0])
        node = nodes.get(node_id)
        if not isinstance(node, dict):
            return ""
        inputs = node.get("inputs") or {}
        if not isinstance(inputs, dict):
            return ""
        for key in ("text", "text_g", "text_l", "t5xxl", "clip_l", "prompt", "string"):
            val = inputs.get(key)
            if isinstance(val, str) and val.strip():
                return val.strip()
            if isinstance(val, (list, tuple)):
                resolved = _extract_comfy_node_text(nodes, val, depth + 1)
                if resolved:
                    return resolved
        for key in ("conditioning", "conditioning_1", "conditioning_to", "positive"):
            if key in inputs:
                resolved = _extract_comfy_node_text(nodes, inputs[key], depth + 1)
                if resolved:
                    return resolved
    return ""


def _parse_comfyui_prompt(prompt_raw: Any, workflow_raw: Any = None) -> dict[str, Any]:
    """Parse ComfyUI prompt/workflow JSON into normalized AI metadata."""
    meta = _empty_ai_metadata()
    nodes: dict[str, Any] | None = None
    if isinstance(prompt_raw, dict):
        nodes = prompt_raw
    elif isinstance(prompt_raw, str) and prompt_raw.strip():
        try:
            parsed = json.loads(prompt_raw)
            if isinstance(parsed, dict):
                nodes = parsed
        except (ValueError, TypeError):
            nodes = None

    if not nodes:
        if workflow_raw:
            meta["generator_app"] = "comfyui"
        return meta

    meta["generator_app"] = "comfyui"
    clip_texts: list[str] = []

    for node in nodes.values():
        if not isinstance(node, dict):
            continue
        cls = str(node.get("class_type") or "")
        cls_lower = cls.lower()
        inputs = node.get("inputs") if isinstance(node.get("inputs"), dict) else {}

        if "sampler" in cls_lower:
            if meta["seed"] is None:
                meta["seed"] = _safe_int(inputs.get("seed") if "seed" in inputs else inputs.get("noise_seed"))
            if meta["steps"] is None:
                meta["steps"] = _safe_int(inputs.get("steps"))
            if meta["cfg"] is None:
                meta["cfg"] = _safe_float(inputs.get("cfg"))
            if not meta["sampler"] and isinstance(inputs.get("sampler_name"), str):
                meta["sampler"] = inputs["sampler_name"].strip()
            if not meta["positive_prompt"] and "positive" in inputs:
                meta["positive_prompt"] = _extract_comfy_node_text(nodes, inputs.get("positive"))
            if not meta["negative_prompt"] and "negative" in inputs:
                meta["negative_prompt"] = _extract_comfy_node_text(nodes, inputs.get("negative"))

        if not meta["model"] and any(tok in cls_lower for tok in ("checkpointloader", "unetloader", "diffusionmodelloader")):
            for key in ("ckpt_name", "unet_name", "model_name"):
                val = inputs.get(key)
                if isinstance(val, str) and val.strip():
                    meta["model"] = val.strip()
                    break

        if meta["seed"] is None and "noise" in cls_lower and "noise_seed" in inputs:
            meta["seed"] = _safe_int(inputs.get("noise_seed"))

        if "cliptextencode" in cls_lower:
            for key in ("text", "text_g", "t5xxl", "clip_l"):
                val = inputs.get(key)
                if isinstance(val, str) and val.strip():
                    clip_texts.append(val.strip())
                    break

    if not meta["positive_prompt"] and clip_texts:
        meta["positive_prompt"] = clip_texts[0]
    if not meta["negative_prompt"] and len(clip_texts) > 1:
        meta["negative_prompt"] = clip_texts[1]

    return meta


def _parse_novelai_metadata(info: dict[str, Any]) -> dict[str, Any]:
    """Parse NovelAI PNG text chunk metadata (Description + JSON Comment)."""
    meta = _empty_ai_metadata()
    comment_raw = info.get("Comment") or info.get("comment") or ""
    comment_obj: dict[str, Any] = {}
    if isinstance(comment_raw, str) and comment_raw.strip().startswith("{"):
        try:
            parsed = json.loads(comment_raw)
            if isinstance(parsed, dict):
                comment_obj = parsed
        except (ValueError, TypeError):
            comment_obj = {}

    software = str(info.get("Software") or "").lower()
    source = str(info.get("Source") or "")
    is_novelai = (
        "novelai" in software
        or "novelai" in source.lower()
        or ("uc" in comment_obj and ("steps" in comment_obj or "scale" in comment_obj))
    )
    if not is_novelai:
        return meta

    meta["generator_app"] = "novelai"
    meta["positive_prompt"] = str(comment_obj.get("prompt") or info.get("Description") or "").strip()
    meta["negative_prompt"] = str(comment_obj.get("uc") or "").strip()
    meta["steps"] = _safe_int(comment_obj.get("steps"))
    meta["cfg"] = _safe_float(comment_obj.get("scale"))
    meta["seed"] = _safe_int(comment_obj.get("seed"))
    meta["sampler"] = str(comment_obj.get("sampler") or "").strip()
    meta["model"] = str(source or comment_obj.get("model") or "").strip()
    return meta


def extract_ai_metadata_header_only(path: Path | str) -> dict[str, Any]:
    """Extract normalized AI generation metadata from image headers WITHOUT decoding pixels (no img.load())."""
    p = Path(path)
    if not p.is_file() or p.suffix.lower() == ".svg":
        return _empty_ai_metadata()

    try:
        with Image.open(p) as img:
            # Header-only inspection: strictly do NOT call img.load()
            info: dict[str, Any] = dict(img.info or {})
            exif_user_comment = ""
            exif_image_desc = ""
            try:
                exif = img.getexif()
                if exif:
                    raw_desc = exif.get(_EXIF_TAG_IMAGE_DESCRIPTION)
                    if raw_desc is not None:
                        exif_image_desc = _decode_exif_user_comment(raw_desc)
                    raw_uc = exif.get(_EXIF_TAG_USER_COMMENT)
                    if raw_uc is None:
                        exif_ifd = exif.get_ifd(_EXIF_IFD_OFFSET)
                        if isinstance(exif_ifd, dict):
                            raw_uc = exif_ifd.get(_EXIF_TAG_USER_COMMENT)
                    if raw_uc is not None:
                        exif_user_comment = _decode_exif_user_comment(raw_uc)
            except Exception:
                pass
    except Exception:
        return _empty_ai_metadata()

    # 1. ComfyUI JSON in PNG/WebP info chunks
    if "prompt" in info or "workflow" in info:
        comfy = _parse_comfyui_prompt(info.get("prompt"), info.get("workflow"))
        if comfy["generator_app"]:
            return comfy

    # 2. A1111 / Forge in `parameters` info chunk
    params_text = info.get("parameters")
    if isinstance(params_text, str) and params_text.strip():
        a1111 = _parse_a1111_parameters(params_text)
        if a1111["generator_app"] or a1111["positive_prompt"]:
            if not a1111["generator_app"]:
                a1111["generator_app"] = "a1111"
            return a1111

    # 3. NovelAI in `Description` + `Comment` JSON
    novelai = _parse_novelai_metadata(info)
    if novelai["generator_app"]:
        return novelai

    # 4. EXIF UserComment (tag 37510) — A1111/Forge JPEG/WebP or ComfyUI JSON
    if exif_user_comment:
        if exif_user_comment.lstrip().startswith("{"):
            try:
                parsed_uc = json.loads(exif_user_comment)
                if isinstance(parsed_uc, dict):
                    if "uc" in parsed_uc and ("steps" in parsed_uc or "scale" in parsed_uc):
                        return _parse_novelai_metadata({"Comment": exif_user_comment, "Description": exif_image_desc})
                    comfy_uc = _parse_comfyui_prompt(parsed_uc)
                    if comfy_uc["positive_prompt"] or comfy_uc["model"] or comfy_uc["steps"] is not None:
                        return comfy_uc
            except (ValueError, TypeError):
                pass
        a1111_uc = _parse_a1111_parameters(exif_user_comment)
        if a1111_uc["generator_app"] or a1111_uc["positive_prompt"]:
            if not a1111_uc["generator_app"]:
                a1111_uc["generator_app"] = "a1111"
            return a1111_uc

    # 5. EXIF ImageDescription (tag 270) or generic Description/Comment fallback
    desc_candidate = exif_image_desc or str(info.get("Description") or "").strip()
    if desc_candidate:
        parsed_desc = _parse_a1111_parameters(desc_candidate)
        if parsed_desc["generator_app"]:
            return parsed_desc
        meta = _empty_ai_metadata()
        meta["positive_prompt"] = desc_candidate
        return meta

    return _empty_ai_metadata()


def format_ai_metadata_for_fts(ai_meta: dict[str, Any]) -> str:
    """Format normalized AI metadata fields into a single FTS5-indexable string."""
    if not ai_meta:
        return ""
    parts = [
        str(ai_meta.get("positive_prompt") or "").strip(),
        str(ai_meta.get("negative_prompt") or "").strip(),
        str(ai_meta.get("model") or "").strip(),
        str(ai_meta.get("sampler") or "").strip(),
        str(ai_meta.get("generator_app") or "").strip(),
    ]
    return " ".join(p for p in parts if p)


def _srgb_to_linear(channel_0_255: float) -> float:
    c = max(0.0, min(1.0, float(channel_0_255) / 255.0))
    if c <= 0.04045:
        return c / 12.92
    return ((c + 0.055) / 1.055) ** 2.4


def _cbrt(x: float) -> float:
    return math.copysign(abs(x) ** (1.0 / 3.0), x)


def rgb_to_oklch(r: int | float, g: int | float, b: int | float) -> tuple[float, float, float]:
    """Pure-Python sRGB (0..255) to OKLCH (L in [0,1], C >= 0, H in [0,360)) conversion."""
    lr = _srgb_to_linear(r)
    lg = _srgb_to_linear(g)
    lb = _srgb_to_linear(b)

    l_ = 0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb
    m_ = 0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb
    s_ = 0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb

    l_c = _cbrt(l_)
    m_c = _cbrt(m_)
    s_c = _cbrt(s_)

    L = 0.2104542553 * l_c + 0.7936177850 * m_c - 0.0040720468 * s_c
    a = 1.9779984951 * l_c - 2.4285922050 * m_c + 0.4505937099 * s_c
    b_val = 0.0259040371 * l_c + 0.7827717662 * m_c - 0.8086757660 * s_c

    C = math.hypot(a, b_val)
    H = (math.degrees(math.atan2(b_val, a)) + 360.0) % 360.0 if C > 1e-7 else 0.0
    return (round(max(0.0, min(1.0, L)), 6), round(C, 6), round(H, 4))


def extract_dominant_palette(
    img_or_path: Path | str | Image.Image,
    max_colors: int = 5,
) -> list[dict[str, Any]]:
    """Extract up to `max_colors` dominant OKLCH swatches via 32x32 thumbnail + MEDIANCUT quantization."""
    count_limit = max(1, int(max_colors))
    close_after = False
    img: Image.Image | None = None

    try:
        if isinstance(img_or_path, Image.Image):
            img = img_or_path
        else:
            p = Path(img_or_path)
            if not p.is_file() or p.suffix.lower() == ".svg":
                return []
            img = Image.open(p)
            close_after = True

        work = img.convert("RGB")
        work.thumbnail((32, 32), Image.Resampling.BOX)
        quantized = work.quantize(colors=count_limit, method=Image.Quantize.MEDIANCUT)
        raw_palette = quantized.getpalette() or []
        color_counts = quantized.getcolors(maxcolors=max(256, count_limit * 4)) or []
    except Exception:
        return []
    finally:
        if close_after and img is not None:
            try:
                img.close()
            except Exception:
                pass

    color_counts.sort(key=lambda item: item[0], reverse=True)
    swatches: list[dict[str, Any]] = []
    seen_hex: set[str] = set()
    for _, pal_idx in color_counts:
        base = int(pal_idx) * 3
        if base + 2 >= len(raw_palette):
            continue
        r, g, b = int(raw_palette[base]), int(raw_palette[base + 1]), int(raw_palette[base + 2])
        hex_code = f"#{r:02x}{g:02x}{b:02x}"
        if hex_code in seen_hex:
            continue
        seen_hex.add(hex_code)
        l_val, c_val, h_val = rgb_to_oklch(r, g, b)
        swatches.append(
            {
                "rank": len(swatches) + 1,
                "hex": hex_code,
                "l": l_val,
                "c": c_val,
                "h": h_val,
            }
        )
        if len(swatches) >= count_limit:
            break
    return swatches


class _DownloadsHandler(FileSystemEventHandler):
    def __init__(self, manager: IngestManager) -> None:
        self._manager = manager

    def _enqueue(self, path_str: str) -> None:
        p = Path(path_str)
        if p.suffix.lower() not in EXT_TO_FORMAT:
            return
        self._manager._enqueue_download_path(p)

    def on_created(self, event: FileSystemEvent) -> None:
        if not event.is_directory:
            self._enqueue(str(event.src_path))

    def on_moved(self, event: FileSystemEvent) -> None:
        if not event.is_directory:
            self._enqueue(str(event.dest_path))


class IngestManager:
    """Stages incoming images from Downloads/Clipboard, auto-binds active prompts, and accepts into Library."""

    def __init__(
        self,
        db: ImageAirDB,
        library: ImageLibrary | None = None,
        versions: VersionStore | None = None,
        prompts: PromptStudio | None = None,
    ) -> None:
        self.db = db
        self.versions = versions or VersionStore(db)
        self.library = library or ImageLibrary(db, self.versions)
        self.prompts = prompts or PromptStudio(db)
        self.staging_dir = self.db.meta_dir / "ingest_staging"
        self.staging_dir.mkdir(parents=True, exist_ok=True)

        self._lock = threading.Lock()
        self._observer: Observer | None = None
        self._downloads_dir: Path | None = None
        self._dl_pending_lock = threading.Lock()
        self._dl_pending: dict[Path, float] = {}
        self._dl_wake = threading.Event()
        self._dl_stop = threading.Event()
        self._dl_worker: threading.Thread | None = None
        self._clip_thread: threading.Thread | None = None
        self._clip_stop = threading.Event()
        self._watching_clipboard = False

    def _enqueue_download_path(self, path: Path) -> None:
        """Non-blocking coalescing enqueue called from the Watchdog observer thread."""
        with self._dl_pending_lock:
            self._dl_pending[path] = time.monotonic()
        self._dl_wake.set()

    def _wait_for_file_stable(self, path: Path, *, max_wait_secs: float = 3.0) -> bool:
        """Wait until a newly written download file stops growing and is readable."""
        deadline = time.monotonic() + max_wait_secs
        prev_size = -1
        while not self._dl_stop.is_set():
            try:
                if not path.is_file():
                    return False
                size = path.stat().st_size
            except OSError:
                return False
            if size > 0 and size == prev_size:
                return True
            prev_size = size
            if time.monotonic() >= deadline:
                return size > 0
            if self._dl_stop.wait(0.15):
                return False
        return False

    def _downloads_worker_loop(self, debounce_secs: float = 0.35) -> None:
        while not self._dl_stop.is_set():
            self._dl_wake.wait(timeout=0.5)
            self._dl_wake.clear()
            while not self._dl_stop.is_set():
                now = time.monotonic()
                ready: list[Path] = []
                next_wait: float | None = None
                with self._dl_pending_lock:
                    for p, ts in list(self._dl_pending.items()):
                        remaining = debounce_secs - (now - ts)
                        if remaining <= 0:
                            ready.append(p)
                            del self._dl_pending[p]
                        elif next_wait is None or remaining < next_wait:
                            next_wait = remaining
                for p in ready:
                    if self._dl_stop.is_set():
                        break
                    if not self._wait_for_file_stable(p):
                        continue
                    try:
                        self.stage_file(p, source="downloads")
                    except Exception:
                        pass
                if next_wait is None:
                    break
                if self._dl_stop.wait(min(next_wait, 0.25)):
                    break

    def _row_to_dto(self, row: Any) -> dict[str, Any]:
        return {
            "ingest_id": row["id"],
            "source": row["source"],
            "staging_path": row["staging_path"],
            "sha256": row["sha256"],
            "phash": row["phash"],
            "detected_generator": row["detected_generator"],
            "c2pa_summary": row["c2pa_summary"],
            "width": row["width"],
            "height": row["height"],
            "status": row["status"],
            "bound_prompt_id": row["bound_prompt_id"],
            "created_at": row["created_at"],
        }

    def stage_file(self, src_path: Path | str, *, source: str = "downloads") -> dict[str, Any]:
        """Validate with hygiene, stage into `.imageair/ingest_staging/`, and auto-bind if active prompt requests it."""
        if source not in ("downloads", "clipboard"):
            raise ValueError("source must be 'downloads' or 'clipboard'.")

        src = Path(src_path)
        info = validate_and_inspect(src)
        ai_meta = extract_ai_metadata_header_only(src)
        detected_generator = (
            ai_meta["generator_app"]
            if (info.generator_tag == "manual" and ai_meta.get("generator_app"))
            else info.generator_tag
        )
        phash = compute_phash(src, info.format)
        self.staging_dir.mkdir(parents=True, exist_ok=True)

        with self.db.connect() as conn:
            dup = conn.execute(
                "SELECT * FROM ingest_inbox WHERE sha256 = ? AND status IN ('pending', 'bound') LIMIT 1",
                (info.sha256,),
            ).fetchone()
            if dup:
                dto = self._row_to_dto(dup)
                dto["deduplicated"] = True
                return dto

            ingest_id = new_id("ing")
            ext = FORMAT_TO_EXT.get(info.format, src.suffix.lower() or ".png")
            staged_abs = self.staging_dir / f"{ingest_id}{ext}"
            shutil.copy2(src, staged_abs)
            rel_staged = staged_abs.relative_to(self.db.library_root).as_posix()

            active = conn.execute(
                "SELECT id, auto_bind_next FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
            ).fetchone()
            bound_prompt_id = active["id"] if (active and active["auto_bind_next"]) else None
            status = "bound" if bound_prompt_id else "pending"
            now = utc_now()

            conn.execute(
                """
                INSERT INTO ingest_inbox (
                    id, source, staging_path, sha256, phash, detected_generator,
                    c2pa_summary, width, height, status, bound_prompt_id, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    ingest_id,
                    source,
                    rel_staged,
                    info.sha256,
                    phash,
                    detected_generator,
                    info.c2pa_summary,
                    info.width,
                    info.height,
                    status,
                    bound_prompt_id,
                    now,
                ),
            )
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
        return self._row_to_dto(row)

    def stage_pil_image(self, img: Image.Image, *, source: str = "clipboard") -> dict[str, Any]:
        """Single-pass staging for an in-memory PIL Image (eliminates redundant PNG re-encodes)."""
        if source not in ("downloads", "clipboard"):
            raise ValueError("source must be 'downloads' or 'clipboard'.")

        width, height = img.size
        if width <= 0 or height <= 0:
            raise HygieneError("Clipboard image has invalid dimensions.")

        self.staging_dir.mkdir(parents=True, exist_ok=True)
        tmp_path = self.staging_dir / f"_clip_{new_id('tmp')}.png"
        try:
            img.save(tmp_path, format="PNG", compress_level=1)
            sha256 = hashlib.sha256(tmp_path.read_bytes()).hexdigest()
            try:
                phash = str(imagehash.phash(img.convert("RGB")))
            except Exception:
                phash = None

            with self.db.connect() as conn:
                dup = conn.execute(
                    "SELECT * FROM ingest_inbox WHERE sha256 = ? AND status IN ('pending', 'bound') LIMIT 1",
                    (sha256,),
                ).fetchone()
                if dup:
                    dto = self._row_to_dto(dup)
                    dto["deduplicated"] = True
                    return dto

                ingest_id = new_id("ing")
                staged_abs = self.staging_dir / f"{ingest_id}.png"
                os.replace(tmp_path, staged_abs)
                rel_staged = staged_abs.relative_to(self.db.library_root).as_posix()

                active = conn.execute(
                    "SELECT id, auto_bind_next FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
                ).fetchone()
                bound_prompt_id = active["id"] if (active and active["auto_bind_next"]) else None
                status = "bound" if bound_prompt_id else "pending"
                now = utc_now()

                conn.execute(
                    """
                    INSERT INTO ingest_inbox (
                        id, source, staging_path, sha256, phash, detected_generator,
                        c2pa_summary, width, height, status, bound_prompt_id, created_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        ingest_id,
                        source,
                        rel_staged,
                        sha256,
                        phash,
                        "manual",
                        "",
                        width,
                        height,
                        status,
                        bound_prompt_id,
                        now,
                    ),
                )
                row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            return self._row_to_dto(row)
        finally:
            if tmp_path.exists():
                try:
                    tmp_path.unlink()
                except OSError:
                    pass

    def stage_clipboard_image(self, image_bytes: bytes) -> dict[str, Any]:
        """Stage raw PNG/image bytes captured from clipboard into the ingest inbox."""
        with Image.open(io.BytesIO(image_bytes)) as img:
            img.load()
            return self.stage_pil_image(img, source="clipboard")

    def _clipboard_loop(self, poll_secs: float = 1.0) -> None:
        last_seq = _get_win32_clipboard_seq()
        while not self._clip_stop.wait(poll_secs):
            seq = _get_win32_clipboard_seq()
            if seq == 0 or seq == last_seq:
                continue
            last_seq = seq
            try:
                from PIL import ImageGrab

                clip = ImageGrab.grabclipboard()
                if isinstance(clip, Image.Image):
                    self.stage_pil_image(clip, source="clipboard")
            except Exception:
                continue

    def start_watcher(
        self,
        *,
        downloads_dir: Path | str | None = None,
        watch_downloads: bool = True,
        watch_clipboard: bool = True,
    ) -> dict[str, Any]:
        with self._lock:
            if watch_downloads and self._observer is None:
                target = Path(downloads_dir).resolve() if downloads_dir else (Path.home() / "Downloads")
                if target.is_dir():
                    self._dl_stop.clear()
                    worker = threading.Thread(
                        target=self._downloads_worker_loop,
                        name="imageair-downloads-worker",
                        daemon=True,
                    )
                    worker.start()
                    self._dl_worker = worker

                    obs = Observer()
                    obs.schedule(_DownloadsHandler(self), str(target), recursive=False)
                    obs.daemon = True
                    obs.start()
                    self._observer = obs
                    self._downloads_dir = target

            if watch_clipboard and not self._watching_clipboard and sys.platform == "win32":
                self._clip_stop.clear()
                t = threading.Thread(target=self._clipboard_loop, name="imageair-clipboard", daemon=True)
                t.start()
                self._clip_thread = t
                self._watching_clipboard = True

        return self.status()

    def stop_watcher(self) -> dict[str, Any]:
        with self._lock:
            if self._observer is not None:
                self._observer.stop()
                self._observer.join(timeout=2.0)
                self._observer = None
                self._downloads_dir = None
            if self._dl_worker is not None:
                self._dl_stop.set()
                self._dl_wake.set()
                self._dl_worker.join(timeout=2.0)
                self._dl_worker = None
                with self._dl_pending_lock:
                    self._dl_pending.clear()
            if self._watching_clipboard:
                self._clip_stop.set()
                if self._clip_thread is not None:
                    self._clip_thread.join(timeout=2.0)
                self._clip_thread = None
                self._watching_clipboard = False
        return self.status()

    def status(self) -> dict[str, Any]:
        with self.db.connect() as conn:
            counts = dict(
                conn.execute(
                    "SELECT status, COUNT(*) FROM ingest_inbox GROUP BY status"
                ).fetchall()
            )
        watching_downloads = self._observer is not None and self._observer.is_alive()
        watching_clipboard = bool(self._watching_clipboard)
        return {
            "running": bool(watching_downloads or watching_clipboard),
            "watching_downloads": watching_downloads,
            "downloads_dir": str(self._downloads_dir) if self._downloads_dir else None,
            "watching_clipboard": watching_clipboard,
            "clipboard_supported": sys.platform == "win32",
            "inbox_counts": {
                "pending": int(counts.get("pending", 0)),
                "bound": int(counts.get("bound", 0)),
                "accepted": int(counts.get("accepted", 0)),
                "dismissed": int(counts.get("dismissed", 0)),
            },
        }

    def inbox_list(self, *, status: str | None = None, limit: int = 30) -> list[dict[str, Any]]:
        with self.db.connect() as conn:
            if status:
                rows = conn.execute(
                    "SELECT * FROM ingest_inbox WHERE status = ? ORDER BY created_at DESC LIMIT ?",
                    (status, limit),
                ).fetchall()
            else:
                rows = conn.execute(
                    "SELECT * FROM ingest_inbox WHERE status IN ('pending', 'bound') ORDER BY created_at DESC LIMIT ?",
                    (limit,),
                ).fetchall()
        return [self._row_to_dto(r) for r in rows]

    def accept(
        self,
        ingest_id: str,
        *,
        title: str | None = None,
        tags: list[str] | None = None,
        bible_id: str | None = None,
        notes: str = "",
    ) -> dict[str, Any]:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            if row["status"] == "dismissed":
                raise ValueError(f"Ingest item {ingest_id} was already dismissed.")
            staged_abs = self.db.library_root / row["staging_path"]
            if not staged_abs.is_file():
                raise FileNotFoundError(f"Staged file missing: {staged_abs}")

        asset = self.library.index_file(
            staged_abs,
            title=title or f"ingest_{ingest_id}",
            tags=tags,
            notes=notes,
            bible_id=bible_id,
            generator_tag=row["detected_generator"],
        )
        with self.db.connect() as conn:
            conn.execute("UPDATE ingest_inbox SET status = 'accepted' WHERE id = ?", (ingest_id,))
        return {"ingest_id": ingest_id, "status": "accepted", "asset": asset}

    def bind_to_prompt(
        self,
        ingest_id: str,
        *,
        target_asset_id: str | None = None,
        prompt_id: str | None = None,
        title: str | None = None,
        note: str = "",
    ) -> dict[str, Any]:
        """Bind a staged ingest item to a prompt and commit as a new version (or new asset)."""
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            staged_abs = self.db.library_root / row["staging_path"]
            if not staged_abs.is_file():
                raise FileNotFoundError(f"Staged file missing: {staged_abs}")

            eff_prompt_id = prompt_id or row["bound_prompt_id"]
            prompt_row = None
            if eff_prompt_id:
                prompt_row = conn.execute("SELECT * FROM prompts WHERE id = ?", (eff_prompt_id,)).fetchone()
            else:
                prompt_row = conn.execute(
                    "SELECT * FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
                ).fetchone()
                eff_prompt_id = prompt_row["id"] if prompt_row else None

        prompt_snapshot = prompt_row["compiled_text"] if prompt_row else ""
        gen_tag = (
            prompt_row["target_generator"]
            if (prompt_row and row["detected_generator"] == "manual")
            else row["detected_generator"]
        )

        if target_asset_id:
            version = self.versions.commit_version(
                target_asset_id,
                staged_abs,
                note=note or f"Bound from {row['source']} ingest ({ingest_id})",
                prompt_id=eff_prompt_id,
                prompt_snapshot=prompt_snapshot,
                generator_tag=gen_tag,
            )
            with self.db.connect() as conn:
                conn.execute(
                    "UPDATE ingest_inbox SET status = 'accepted', bound_prompt_id = ? WHERE id = ?",
                    (eff_prompt_id, ingest_id),
                )
            return {
                "ingest_id": ingest_id,
                "status": "accepted",
                "bound_prompt_id": eff_prompt_id,
                "asset_id": target_asset_id,
                "version": version,
            }

        asset = self.library.index_file(
            staged_abs,
            title=title or f"prompt_{eff_prompt_id or ingest_id}",
            notes=note or prompt_snapshot[:200],
            bible_id=prompt_row["bible_id"] if prompt_row else None,
            generator_tag=gen_tag,
        )
        with self.db.connect() as conn:
            conn.execute(
                "UPDATE versions SET prompt_id = ?, prompt_snapshot = ? WHERE id = ?",
                (eff_prompt_id, prompt_snapshot, asset["current_version_id"]),
            )
            conn.execute(
                "UPDATE ingest_inbox SET status = 'accepted', bound_prompt_id = ? WHERE id = ?",
                (eff_prompt_id, ingest_id),
            )
        return {
            "ingest_id": ingest_id,
            "status": "accepted",
            "bound_prompt_id": eff_prompt_id,
            "asset": asset,
        }

    def dismiss(self, ingest_id: str) -> dict[str, Any]:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            staged_abs = self.db.library_root / row["staging_path"]
            conn.execute("UPDATE ingest_inbox SET status = 'dismissed' WHERE id = ?", (ingest_id,))
        if staged_abs.is_file():
            try:
                staged_abs.unlink()
            except OSError:
                pass
        return {"ingest_id": ingest_id, "status": "dismissed"}
