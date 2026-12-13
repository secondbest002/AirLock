"""Read-only pure-Python struct reader for GoldSrc / Xash3D .mdl internal texture names."""

from __future__ import annotations

import struct
from pathlib import Path
from typing import Any

from hygiene import HygieneError

# GoldSrc studiohdr_t (version 10):
#   0..4   id ("IDST")
#   4..8   version (int32 = 10)
#   8..72  name (char[64])
#  72..76  length (int32)
#  76..180 vectors/counts
# 180..184 numtextures (int32)
# 184..188 textureindex (int32)
# Each mstudiotexture_t is 80 bytes:
#   0..64  name (char[64])
#  64..68  flags (int32)
#  68..72  width (int32)
#  72..76  height (int32)
#  76..80  index (int32)
_STUDIOHDR_MIN_BYTES = 188
_TEXTURE_STRUCT_SIZE = 80


def _decode_cstr(raw: bytes) -> str:
    null_pos = raw.find(b"\x00")
    if null_pos != -1:
        raw = raw[:null_pos]
    return raw.decode("ascii", errors="replace").strip()


def inspect_mdl(mdl_path: Path | str) -> dict[str, Any]:
    """Read GoldSrc/Xash3D .mdl header and extract internal texture names and dimensions (read-only)."""
    p = Path(mdl_path)
    if not p.is_file():
        raise FileNotFoundError(f"MDL file not found: {p}")

    data = p.read_bytes()
    if len(data) < _STUDIOHDR_MIN_BYTES:
        raise HygieneError("CORRUPT_MDL", f"MDL file too small ({len(data)} bytes): {p.name}")

    magic = data[:4]
    if magic != b"IDST":
        raise HygieneError("DISALLOWED_FORMAT", f"Invalid MDL magic {magic!r}; expected b'IDST'.")

    version = struct.unpack_from("<i", data, 4)[0]
    model_name = _decode_cstr(data[8:72])
    declared_len = struct.unpack_from("<i", data, 72)[0]
    num_textures, texture_index = struct.unpack_from("<ii", data, 180)

    if num_textures < 0 or num_textures > 4096:
        raise HygieneError("CORRUPT_MDL", f"Implausible numtextures={num_textures} in {p.name}.")
    if num_textures > 0 and (texture_index < _STUDIOHDR_MIN_BYTES or texture_index + num_textures * _TEXTURE_STRUCT_SIZE > len(data)):
        raise HygieneError("CORRUPT_MDL", f"Texture table out of bounds in {p.name}.")

    textures: list[dict[str, Any]] = []
    for i in range(num_textures):
        off = texture_index + i * _TEXTURE_STRUCT_SIZE
        tex_name = _decode_cstr(data[off : off + 64])
        flags, width, height, _ = struct.unpack_from("<iiii", data, off + 64)
        textures.append(
            {
                "index": i,
                "name": tex_name,
                "stem": Path(tex_name).stem,
                "flags": flags,
                "width": width,
                "height": height,
                "masked_alpha": bool(flags & 0x0040),
                "additive": bool(flags & 0x0020),
            }
        )

    model_stem = p.stem
    return {
        "path": str(p),
        "model_stem": model_stem,
        "internal_name": model_name,
        "version": version,
        "declared_length": declared_len,
        "actual_length": len(data),
        "texture_count": len(textures),
        "textures": textures,
        "xash3d_material_dir": f"materials/models/{model_stem}/",
    }
