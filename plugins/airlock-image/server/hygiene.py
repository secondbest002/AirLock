"""Image hygiene, magic-byte validation, decompression-bomb guard, C2PA/generator detection, and EXIF stripping."""

from __future__ import annotations

import hashlib
import math
import os
import re
import struct
import tempfile
import warnings
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from PIL import Image

MAX_IMAGE_PIXELS = 80_000_000  # Supports 8K (7680x4320 / 8192x8192), guards Celeron N4000 RAM
MAX_FILE_BYTES = 100 * 1024 * 1024  # 100 MB per ingest

ALLOWED_IMAGE_FORMATS = frozenset({"PNG", "WEBP", "JPG", "TGA", "SVG"})
EXT_TO_FORMAT: dict[str, str] = {
    ".png": "PNG",
    ".webp": "WEBP",
    ".jpg": "JPG",
    ".jpeg": "JPG",
    ".tga": "TGA",
    ".svg": "SVG",
}
FORMAT_TO_EXT: dict[str, str] = {
    "PNG": ".png",
    "WEBP": ".webp",
    "JPG": ".jpg",
    "TGA": ".tga",
    "SVG": ".svg",
}

_DISALLOWED_MAGICS: tuple[tuple[bytes, str], ...] = (
    (b"%!PS", "EPS/PostScript"),
    (b"\xc5\xd0\xd3\xc6", "EPS binary"),
    (b"II*\x00", "TIFF (little-endian)"),
    (b"MM\x00*", "TIFF (big-endian)"),
    (b"II+\x00", "BigTIFF"),
    (b"MM\x00+", "BigTIFF"),
    (b"%PDF", "PDF"),
    (b"BM", "BMP (legacy 8/24-bit not allowed in MVP ingest)"),
    (b"GIF87a", "GIF"),
    (b"GIF89a", "GIF"),
    (b"PK\x03\x04", "ZIP archive"),
    (b"MZ", "PE executable"),
    (b"\x7fELF", "ELF binary"),
)

_UNSAFE_SVG_PATTERNS = (
    re.compile(r"<!ENTITY\b", re.IGNORECASE),
    re.compile(r"<!DOCTYPE\b", re.IGNORECASE),
    re.compile(r"<\s*script\b", re.IGNORECASE),
    re.compile(r"javascript\s*:", re.IGNORECASE),
    re.compile(r"\bon[a-z]+\s*=", re.IGNORECASE),
    re.compile(r"<\s*foreignObject\b", re.IGNORECASE),
)

_CONTROL_CHARS_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")
_WHITESPACE_RE = re.compile(r"\s+")


class HygieneError(ValueError):
    """Raised when an image fails security, format, or integrity validation."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


@dataclass(slots=True)
class ImageInspection:
    """Validated metadata returned by `validate_and_inspect`."""

    path: str
    format: str
    width: int
    height: int
    aspect_ratio: str
    has_alpha: bool
    file_size: int
    sha256: str
    c2pa_status: str  # verified | present | none
    generator_tag: str  # nano-banana-3 | gpt-image-2.6 | manual
    c2pa_summary: str
    metadata_sanitized: dict[str, str] = field(default_factory=dict)


def sanitize_metadata_str(value: Any, max_len: int = 512) -> str:
    """Strip control characters, normalize whitespace, and bound length."""
    if value is None:
        return ""
    text = str(value)
    text = _CONTROL_CHARS_RE.sub("", text)
    text = _WHITESPACE_RE.sub(" ", text).strip()
    if len(text) > max_len:
        text = text[: max_len - 3].rstrip() + "..."
    return text


def compute_aspect_ratio(width: int, height: int) -> str:
    """Return reduced integer aspect ratio string like '16:9' or '1:1'."""
    if width <= 0 or height <= 0:
        return "unknown"
    g = math.gcd(width, height)
    return f"{width // g}:{height // g}"


def compute_sha256(path: Path) -> str:
    """Compute SHA-256 hex digest of a file in streaming chunks."""
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _looks_like_tga(header: bytes, footer: bytes) -> bool:
    """Check TGA v2 footer signature or strict TGA v1 header invariants."""
    if len(header) < 18:
        return False
    # TGA v2 signature in the last 18 bytes
    if len(footer) >= 18 and footer[-18:] == b"TRUEVISION-XFILE.\x00":
        return True
    # Strict TGA v1 header checks
    id_len, cmap_type, img_type = header[0], header[1], header[2]
    if cmap_type not in (0, 1):
        return False
    if img_type not in (1, 2, 3, 9, 10, 11):
        return False
    width, height = struct.unpack_from("<HH", header, 12)
    pixel_depth = header[16]
    if width <= 0 or height <= 0 or pixel_depth not in (8, 15, 16, 24, 32):
        return False
    # Reject ASCII-only text files that accidentally satisfy header ranges
    if id_len > 128:
        return False
    return True


def detect_magic_format(
    header: bytes,
    footer: bytes = b"",
    ext: str = "",
    *,
    allow_mdl: bool = False,
) -> str:
    """Detect file format strictly from magic bytes / structure; reject disallowed formats."""
    if not header:
        raise HygieneError("EMPTY_FILE", "File is empty.")

    for prefix, label in _DISALLOWED_MAGICS:
        if header.startswith(prefix):
            raise HygieneError(
                "DISALLOWED_FORMAT",
                f"Format {label} is not permitted by ImageAir hygiene policy.",
            )

    if header.startswith(b"\x89PNG\r\n\x1a\n"):
        return "PNG"
    if header.startswith(b"\xff\xd8\xff"):
        return "JPG"
    if len(header) >= 12 and header[:4] == b"RIFF" and header[8:12] == b"WEBP":
        return "WEBP"
    if header[:4] == b"IDST":
        if allow_mdl:
            return "MDL"
        raise HygieneError(
            "DISALLOWED_FORMAT",
            "MDL files are read-only model assets and cannot be ingested as images.",
        )

    # SVG detection (UTF-8 / BOM text starting with XML or <svg)
    head_text = header.lstrip(b"\xef\xbb\xbf\r\n\t ")
    if head_text.startswith((b"<svg", b"<?xml", b"<!--")):
        lower_head = head_text.decode("utf-8", errors="ignore").lower()
        if "<svg" in lower_head:
            return "SVG"

    # TGA has no fixed leading magic; require .tga extension or TGA v2 footer
    ext_lower = ext.lower()
    if (ext_lower == ".tga" or (len(footer) >= 18 and footer[-18:] == b"TRUEVISION-XFILE.\x00")) and _looks_like_tga(
        header, footer
    ):
        return "TGA"

    raise HygieneError(
        "UNKNOWN_FORMAT",
        f"Unrecognized or unsupported file header for extension '{ext or '(none)'}'.",
    )


def detect_c2pa_and_generator(
    raw_bytes: bytes,
    text_metadata: dict[str, str] | None = None,
) -> tuple[str, str, str]:
    """Read-only scan for C2PA/JUMBF provenance markers and known generator signatures."""
    haystack_parts: list[str] = []
    if text_metadata:
        for k, v in text_metadata.items():
            haystack_parts.append(f"{k}={v}")

    # Extract printable ASCII runs from the first 256 KB and last 64 KB (where JUMBF/EXIF/XMP live)
    sample = raw_bytes[:262144] + (raw_bytes[-65536:] if len(raw_bytes) > 262144 else b"")
    ascii_runs = re.findall(rb"[ -~]{4,}", sample)
    joined_ascii = " ".join(chunk.decode("ascii", errors="ignore") for chunk in ascii_runs[:400])
    haystack_parts.append(joined_ascii)
    haystack = " ".join(haystack_parts).lower()

    has_c2pa = (
        b"jumb" in sample
        or b"c2pa" in sample.lower()
        or "c2pa.assertions" in haystack
        or "c2pa.claim" in haystack
        or "urn:c2pa" in haystack
    )
    c2pa_status = "present" if has_c2pa else "none"

    generator_tag = "manual"
    if any(
        tok in haystack
        for tok in ("nano banana", "nano-banana", "google deepmind", "imagen", "synthid", "gemini")
    ):
        generator_tag = "nano-banana-3"
    elif any(
        tok in haystack
        for tok in ("gpt image", "gpt-image", "openai", "chatgpt", "dall-e")
    ):
        generator_tag = "gpt-image-2.6"

    if c2pa_status == "present":
        summary = sanitize_metadata_str(f"C2PA/JUMBF metadata present (generator: {generator_tag})", max_len=240)
    elif generator_tag != "manual":
        summary = sanitize_metadata_str(f"Generator signature detected: {generator_tag}", max_len=240)
    else:
        summary = ""

    return c2pa_status, generator_tag, summary


def _parse_svg_length(raw: str | None) -> int:
    if not raw:
        return 0
    m = re.match(r"^\s*([0-9]+(?:\.[0-9]+)?)", raw)
    if not m:
        return 0
    return max(0, int(round(float(m.group(1)))))


def _validate_svg(path: Path, raw_bytes: bytes) -> tuple[int, int, dict[str, str]]:
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise HygieneError("CORRUPT_IMAGE", "SVG file is not valid UTF-8.") from exc

    for pat in _UNSAFE_SVG_PATTERNS:
        if pat.search(text):
            raise HygieneError(
                "UNSAFE_SVG",
                f"SVG contains disallowed active/entity construct matching {pat.pattern}.",
            )

    try:
        root = ET.fromstring(text)
    except ET.ParseError as exc:
        raise HygieneError("CORRUPT_IMAGE", f"Malformed SVG XML: {exc}") from exc

    tag_local = root.tag.split("}")[-1].lower()
    if tag_local != "svg":
        raise HygieneError("CORRUPT_IMAGE", f"Expected <svg> root element, got <{tag_local}>.")

    width = _parse_svg_length(root.attrib.get("width"))
    height = _parse_svg_length(root.attrib.get("height"))
    if (width == 0 or height == 0) and "viewBox" in root.attrib:
        parts = re.split(r"[\s,]+", root.attrib["viewBox"].strip())
        if len(parts) == 4:
            try:
                width = width or max(0, int(round(float(parts[2]))))
                height = height or max(0, int(round(float(parts[3]))))
            except ValueError:
                pass

    sanitized = {
        "viewBox": sanitize_metadata_str(root.attrib.get("viewBox", ""), max_len=128),
    }
    return width, height, {k: v for k, v in sanitized.items() if v}


def validate_and_inspect(
    path: Path | str,
    *,
    max_bytes: int = MAX_FILE_BYTES,
    max_pixels: int = MAX_IMAGE_PIXELS,
    strict_ext: bool = True,
) -> ImageInspection:
    """Validate magic bytes, size, pixel budget, and extract sanitized image metadata."""
    p = Path(path)
    if not p.is_file():
        raise HygieneError("FILE_NOT_FOUND", f"File does not exist: {p}")

    file_size = p.stat().st_size
    if file_size == 0:
        raise HygieneError("EMPTY_FILE", f"File is empty: {p.name}")
    if file_size > max_bytes:
        raise HygieneError(
            "FILE_TOO_LARGE",
            f"File size {file_size} bytes exceeds limit of {max_bytes} bytes.",
        )

    raw_bytes = p.read_bytes()
    header = raw_bytes[:512]
    footer = raw_bytes[-64:] if len(raw_bytes) >= 18 else raw_bytes
    detected_fmt = detect_magic_format(header, footer, p.suffix)

    if detected_fmt not in ALLOWED_IMAGE_FORMATS:
        raise HygieneError("DISALLOWED_FORMAT", f"Unsupported image format: {detected_fmt}")

    # Reject fake/mismatched extensions when an explicit extension is present.
    # When strict_ext=False (workspace scan mode), allow benign raster drift among PNG/JPG/WEBP
    # (common for web-downloaded images) while still blocking disallowed or SVG mismatches.
    _safe_raster_drift = frozenset({"PNG", "JPG", "WEBP"})
    ext_lower = p.suffix.lower()
    if ext_lower:
        expected_fmt = EXT_TO_FORMAT.get(ext_lower)
        if expected_fmt is None:
            raise HygieneError(
                "DISALLOWED_FORMAT",
                f"Extension '{ext_lower}' is not in the allowed allowlist.",
            )
        if expected_fmt != detected_fmt:
            if strict_ext or expected_fmt not in _safe_raster_drift or detected_fmt not in _safe_raster_drift:
                raise HygieneError(
                    "MAGIC_MISMATCH",
                    f"Extension '{ext_lower}' expects {expected_fmt}, but magic bytes indicate {detected_fmt}.",
                )

    sha256 = hashlib.sha256(raw_bytes).hexdigest()

    if detected_fmt == "SVG":
        width, height, meta_sanitized = _validate_svg(p, raw_bytes)
        c2pa_status, generator_tag, c2pa_summary = detect_c2pa_and_generator(raw_bytes, meta_sanitized)
        return ImageInspection(
            path=str(p),
            format="SVG",
            width=width,
            height=height,
            aspect_ratio=compute_aspect_ratio(width, height),
            has_alpha=True,
            file_size=file_size,
            sha256=sha256,
            c2pa_status=c2pa_status,
            generator_tag=generator_tag,
            c2pa_summary=c2pa_summary,
            metadata_sanitized=meta_sanitized,
        )

    # Raster image validation with Pillow decompression-bomb guard
    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = max_pixels
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("error", Image.DecompressionBombWarning)
            with Image.open(p) as img:
                width, height = img.size
                if width <= 0 or height <= 0:
                    raise HygieneError("CORRUPT_IMAGE", "Image has non-positive dimensions.")
                if width * height > max_pixels:
                    raise HygieneError(
                        "DECOMPRESSION_BOMB",
                        f"Image dimensions {width}x{height} ({width * height} px) exceed MAX_IMAGE_PIXELS ({max_pixels}).",
                    )

                has_alpha = img.mode in ("RGBA", "LA", "PA", "RGBa", "La") or ("transparency" in img.info)
                meta_sanitized: dict[str, str] = {}
                for k, v in (img.info or {}).items():
                    if isinstance(v, (str, int, float)):
                        sk = sanitize_metadata_str(k, max_len=64)
                        sv = sanitize_metadata_str(v, max_len=512)
                        if sk and sv:
                            meta_sanitized[sk] = sv

                # Verify decode integrity
                img.verify()
    except HygieneError:
        raise
    except (Image.DecompressionBombError, Image.DecompressionBombWarning) as exc:
        raise HygieneError(
            "DECOMPRESSION_BOMB",
            f"Image rejected by decompression-bomb guard: {exc}",
        ) from exc
    except Exception as exc:
        raise HygieneError("CORRUPT_IMAGE", f"Failed to decode image '{p.name}': {exc}") from exc
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    c2pa_status, generator_tag, c2pa_summary = detect_c2pa_and_generator(raw_bytes, meta_sanitized)
    return ImageInspection(
        path=str(p),
        format=detected_fmt,
        width=width,
        height=height,
        aspect_ratio=compute_aspect_ratio(width, height),
        has_alpha=has_alpha,
        file_size=file_size,
        sha256=sha256,
        c2pa_status=c2pa_status,
        generator_tag=generator_tag,
        c2pa_summary=c2pa_summary,
        metadata_sanitized=meta_sanitized,
    )


_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_PNG_DROP_CHUNKS = frozenset({b"tEXt", b"zTXt", b"iTXt", b"eXIf", b"tIME"})
_JPEG_DROP_MARKERS = frozenset({0xE1, 0xED, 0xFE})  # APP1 (EXIF/XMP), APP13 (IPTC), COM
_STREAM_BUF_SIZE = 65536


def _copy_exact(src_fh: Any, dst_fh: Any, nbytes: int) -> bool:
    """Stream exactly nbytes from src_fh to dst_fh in bounded chunks."""
    remaining = nbytes
    while remaining > 0:
        chunk = src_fh.read(min(_STREAM_BUF_SIZE, remaining))
        if not chunk:
            return False
        dst_fh.write(chunk)
        remaining -= len(chunk)
    return True


def _skip_exact(src_fh: Any, nbytes: int) -> bool:
    """Advance src_fh by exactly nbytes, verifying EOF is not reached early."""
    remaining = nbytes
    while remaining > 0:
        chunk = src_fh.read(min(_STREAM_BUF_SIZE, remaining))
        if not chunk:
            return False
        remaining -= len(chunk)
    return True


def _strip_png_header_only(src: Path, dst: Path) -> bool:
    """Stream PNG chunks dropping ancillary metadata without decoding pixels."""
    tmp_path: Path | None = None
    try:
        dst.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(prefix=".png_strip_", suffix=".tmp", dir=str(dst.parent))
        tmp_path = Path(tmp_name)
        saw_ihdr = False
        saw_iend = False
        with src.open("rb") as fin, os.fdopen(fd, "wb") as fout:
            sig = fin.read(8)
            if sig != _PNG_SIGNATURE:
                return False
            fout.write(sig)

            while True:
                hdr = fin.read(8)
                if not hdr:
                    break
                if len(hdr) != 8:
                    return False
                length = struct.unpack(">I", hdr[:4])[0]
                ctype = hdr[4:8]
                if length > MAX_FILE_BYTES:
                    return False

                if not saw_ihdr:
                    if ctype != b"IHDR" or length != 13:
                        return False
                    saw_ihdr = True

                if ctype in _PNG_DROP_CHUNKS:
                    if not _skip_exact(fin, length + 4):
                        return False
                else:
                    fout.write(hdr)
                    if not _copy_exact(fin, fout, length + 4):
                        return False

                if ctype == b"IEND":
                    if length != 0:
                        return False
                    saw_iend = True
                    break

        if not (saw_ihdr and saw_iend):
            return False
        os.replace(tmp_path, dst)
        tmp_path = None
        return True
    except Exception:
        return False
    finally:
        if tmp_path is not None and tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass


def _strip_jpeg_header_only(src: Path, dst: Path) -> bool:
    """Stream JPEG segments dropping APP1/APP13/COM without decoding scan data."""
    tmp_path: Path | None = None
    try:
        dst.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(prefix=".jpg_strip_", suffix=".tmp", dir=str(dst.parent))
        tmp_path = Path(tmp_name)
        saw_sos = False
        saw_eoi = False

        with src.open("rb") as fin, os.fdopen(fd, "wb") as fout:
            soi = fin.read(2)
            if soi != b"\xff\xd8":
                return False
            fout.write(soi)

            pending_marker: int | None = None
            while True:
                if pending_marker is not None:
                    marker = pending_marker
                    pending_marker = None
                else:
                    b = fin.read(1)
                    if not b:
                        return False
                    if b != b"\xff":
                        return False
                    # Skip 0xFF fill bytes
                    while True:
                        m = fin.read(1)
                        if not m:
                            return False
                        if m != b"\xff":
                            marker = m[0]
                            break

                if marker == 0xD9:  # EOI
                    fout.write(b"\xff\xd9")
                    saw_eoi = True
                    break
                if marker == 0x01 or (0xD0 <= marker <= 0xD7):  # TEM or RST0..RST7
                    fout.write(bytes((0xFF, marker)))
                    continue
                if marker in (0x00, 0xD8):
                    return False

                len_bytes = fin.read(2)
                if len(len_bytes) != 2:
                    return False
                seg_len = struct.unpack(">H", len_bytes)[0]
                if seg_len < 2:
                    return False
                payload_len = seg_len - 2

                if marker in _JPEG_DROP_MARKERS:
                    if not _skip_exact(fin, payload_len):
                        return False
                    continue

                fout.write(bytes((0xFF, marker)))
                fout.write(len_bytes)
                if not _copy_exact(fin, fout, payload_len):
                    return False

                if marker == 0xDA:  # SOS: stream entropy-coded scan until next real marker
                    saw_sos = True
                    buf = b""
                    pos = 0
                    while True:
                        if pos >= len(buf):
                            buf = fin.read(_STREAM_BUF_SIZE)
                            pos = 0
                            if not buf:
                                return False
                        idx = buf.find(b"\xff", pos)
                        if idx == -1:
                            fout.write(buf[pos:])
                            pos = len(buf)
                            continue
                        if idx > pos:
                            fout.write(buf[pos:idx])
                        # Count consecutive 0xFF bytes and inspect the following byte
                        ff_count = 0
                        cur = idx
                        next_b: int | None = None
                        while True:
                            while cur < len(buf) and buf[cur] == 0xFF:
                                ff_count += 1
                                cur += 1
                            if cur < len(buf):
                                next_b = buf[cur]
                                cur += 1
                                break
                            buf = fin.read(_STREAM_BUF_SIZE)
                            cur = 0
                            if not buf:
                                return False
                        if next_b == 0x00 or (0xD0 <= next_b <= 0xD7):
                            # Stuffed 0xFF or inline restart marker: keep verbatim
                            fout.write(b"\xff" * ff_count)
                            fout.write(bytes((next_b,)))
                            pos = cur
                            continue
                        # Found terminating marker for this scan; push unread tail back via seek
                        unread = len(buf) - cur
                        if unread > 0:
                            fin.seek(-unread, os.SEEK_CUR)
                        pending_marker = next_b
                        break

        if not (saw_sos and saw_eoi):
            return False
        os.replace(tmp_path, dst)
        tmp_path = None
        return True
    except Exception:
        return False
    finally:
        if tmp_path is not None and tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass


def strip_metadata_header_only(src: Path | str, dst: Path | str) -> bool:
    """Losslessly strip PNG/JPEG metadata chunks/segments without decoding pixels.

    Returns True on success, or False if the format is unsupported or the file
    is malformed (caller may safely fall back to full Pillow re-encoding).
    """
    src_path = Path(src)
    dst_path = Path(dst)
    if not src_path.is_file():
        return False
    try:
        with src_path.open("rb") as fh:
            head = fh.read(8)
    except OSError:
        return False

    if head.startswith(_PNG_SIGNATURE):
        return _strip_png_header_only(src_path, dst_path)
    if head.startswith(b"\xff\xd8"):
        return _strip_jpeg_header_only(src_path, dst_path)
    return False


def strip_metadata(
    src_path: Path | str,
    dst_path: Path | str,
    *,
    target_format: str | None = None,
    quality: int = 92,
    header_only: bool = True,
) -> Path:
    """Save a clean copy with EXIF, GPS, XMP, and PNG text chunks stripped.

    Uses the lossless header-only fast-path for same-format PNG/JPEG when
    `header_only=True`, falling back cleanly to Pillow re-encoding otherwise.
    """
    src = Path(src_path)
    dst = Path(dst_path)
    info = validate_and_inspect(src)
    dst.parent.mkdir(parents=True, exist_ok=True)

    if info.format == "SVG":
        raw = src.read_text(encoding="utf-8")
        cleaned = re.sub(r"<!--.*?-->", "", raw, flags=re.DOTALL)
        cleaned = re.sub(r"<metadata\b[^>]*>.*?</metadata>", "", cleaned, flags=re.DOTALL | re.IGNORECASE)
        dst.write_text(cleaned.strip() + "\n", encoding="utf-8")
        return dst

    out_fmt = (target_format or info.format).upper()
    if out_fmt == "JPEG":
        out_fmt = "JPG"
    if out_fmt not in ("PNG", "WEBP", "JPG", "TGA"):
        raise HygieneError("DISALLOWED_FORMAT", f"Unsupported export target format: {out_fmt}")

    if header_only and out_fmt == info.format and out_fmt in ("PNG", "JPG"):
        if strip_metadata_header_only(src, dst):
            return dst

    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        with Image.open(src) as img:
            img.load()
            # Recreate image from raw pixel buffer to guarantee zero metadata carryover
            if out_fmt == "JPG":
                clean = img.convert("RGB")
                clean.save(dst, format="JPEG", quality=quality, optimize=True)
            elif out_fmt == "PNG":
                mode = "RGBA" if info.has_alpha else "RGB"
                clean = img.convert(mode)
                clean.save(dst, format="PNG", optimize=True)
            elif out_fmt == "WEBP":
                mode = "RGBA" if info.has_alpha else "RGB"
                clean = img.convert(mode)
                clean.save(dst, format="WEBP", quality=quality)
            elif out_fmt == "TGA":
                mode = "RGBA" if info.has_alpha else "RGB"
                clean = img.convert(mode)
                clean.save(dst, format="TGA", compression="tga_rle")
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit

    return dst
