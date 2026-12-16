"""Core ImageAir asset indexing, FTS5 search, ImageHash deduplication, and adaptive thumbnail cache."""

from __future__ import annotations

import base64
import json
import math
import shutil
from pathlib import Path
from typing import Any

import imagehash
from PIL import Image

from db import (
    ImageAirDB,
    build_fts_query,
    new_id,
    upsert_asset_ai_metadata,
    upsert_asset_colors,
    upsert_asset_fts,
    utc_now,
)
from hygiene import EXT_TO_FORMAT, HygieneError, MAX_IMAGE_PIXELS, validate_and_inspect
from versions import VersionStore

MAX_THUMB_PX = 512
FAST_THUMB_PX = 256
FAST_THUMB_QUALITY = 78
DEFAULT_MAX_THUMB_BYTES = 75_000  # Keep well below ~80 KB MCP payload budget


def compute_phash(path: Path, fmt: str) -> str:
    """Compute 64-bit perceptual hash hex string for raster images; empty string for SVG."""
    if fmt.upper() == "SVG":
        return ""
    prev_limit = Image.MAX_IMAGE_PIXELS
    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        with Image.open(path) as img:
            return str(imagehash.phash(img))
    finally:
        Image.MAX_IMAGE_PIXELS = prev_limit


def phash_distance(hex_a: str, hex_b: str) -> int:
    """Compute Hamming distance between two ImageHash hex strings."""
    return int(imagehash.hex_to_hash(hex_a) - imagehash.hex_to_hash(hex_b))


def _row_to_asset_dto(row: Any, version_count: int | None = None) -> dict[str, Any]:
    dto: dict[str, Any] = {
        "asset_id": row["id"],
        "title": row["title"],
        "rel_path": row["rel_path"],
        "current_version_id": row["current_version_id"],
        "format": row["format"],
        "width": row["width"],
        "height": row["height"],
        "aspect_ratio": row["aspect_ratio"],
        "has_alpha": bool(row["has_alpha"]),
        "c2pa_status": row["c2pa_status"],
        "generator_tag": row["generator_tag"],
        "phash": row["phash"],
        "tags": json.loads(row["tags_json"] or "[]"),
        "notes": row["notes"],
        "bible_id": row["bible_id"],
        "trashed_at": row["trashed_at"],
        "created_at": row["created_at"],
        "updated_at": row["updated_at"],
    }
    if version_count is not None:
        dto["version_count"] = version_count
    try:
        sha_val = row["current_sha256"]
        if sha_val:
            dto["sha256"] = sha_val
    except (KeyError, IndexError):
        pass
    return dto


class ImageLibrary:
    """Indexes, searches, inspects, deduplicates, and thumbnails local visual assets."""

    def __init__(self, db: ImageAirDB, versions: VersionStore | None = None) -> None:
        self.db = db
        self.versions = versions or VersionStore(db)

    def _ensure_in_library(self, src: Path) -> tuple[Path, str]:
        resolved_src = src.resolve()
        try:
            rel = resolved_src.relative_to(self.db.library_root)
            return resolved_src, rel.as_posix()
        except ValueError:
            # Copy external file into library root with collision-safe name
            dst = self.db.library_root / src.name
            stem, suffix = src.stem, src.suffix
            counter = 1
            while dst.exists():
                dst = self.db.library_root / f"{stem}_{counter}{suffix}"
                counter += 1
            shutil.copy2(resolved_src, dst)
            return dst, dst.relative_to(self.db.library_root).as_posix()

    def index_file(
        self,
        path: Path | str,
        *,
        title: str | None = None,
        tags: list[str] | None = None,
        notes: str = "",
        bible_id: str | None = None,
        generator_tag: str | None = None,
        strict_ext: bool = True,
    ) -> dict[str, Any]:
        """Validate, index, and snapshot v0 immutable blob for an image file."""
        src = Path(path)
        info = validate_and_inspect(src, strict_ext=strict_ext)
        lib_path, rel_path = self._ensure_in_library(src)
        phash = compute_phash(lib_path, info.format)
        now = utc_now()

        # Lazy import avoids circular dependency with ingest.py
        from ingest import (
            extract_ai_metadata_header_only,
            extract_dominant_palette,
            format_ai_metadata_for_fts,
        )

        ai_meta = extract_ai_metadata_header_only(lib_path) if info.format.upper() != "SVG" else {}
        palette = extract_dominant_palette(lib_path, max_colors=5) if info.format.upper() != "SVG" else []
        fts_prompt_text = format_ai_metadata_for_fts(ai_meta)
        prompt_snapshot = str(ai_meta.get("positive_prompt") or "")

        with self.db.connect() as conn:
            existing = conn.execute(
                "SELECT * FROM assets WHERE rel_path = ?",
                (rel_path,),
            ).fetchone()
            if existing:
                return _row_to_asset_dto(existing)

            asset_id = new_id("ast")
            version_id = new_id("ver")
            blob = self.versions.store_blob(lib_path, info.format, info.sha256)
            rel_blob = blob.relative_to(self.db.library_root).as_posix()
            eff_title = (title or lib_path.stem).strip() or lib_path.name
            eff_tags = [str(t).strip() for t in (tags or []) if str(t).strip()]
            eff_gen = generator_tag or info.generator_tag
            if eff_gen == "manual" and ai_meta.get("generator_app"):
                eff_gen = str(ai_meta["generator_app"])

            conn.execute(
                """
                INSERT INTO assets (
                    id, title, rel_path, current_version_id, format, width, height,
                    aspect_ratio, has_alpha, c2pa_status, generator_tag, phash,
                    tags_json, notes, bible_id, trashed_at, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)
                """,
                (
                    asset_id,
                    eff_title,
                    rel_path,
                    version_id,
                    info.format,
                    info.width,
                    info.height,
                    info.aspect_ratio,
                    1 if info.has_alpha else 0,
                    info.c2pa_status,
                    eff_gen,
                    phash,
                    json.dumps(eff_tags),
                    notes,
                    bible_id,
                    now,
                    now,
                ),
            )
            conn.execute(
                """
                INSERT INTO versions (
                    id, asset_id, version_num, sha256, blob_path, width, height, format,
                    generator_tag, prompt_id, prompt_snapshot, pinned_refs_json, note, created_at
                ) VALUES (?, ?, 0, ?, ?, ?, ?, ?, ?, NULL, ?, '[]', 'Initial ingest', ?)
                """,
                (
                    version_id,
                    asset_id,
                    info.sha256,
                    rel_blob,
                    info.width,
                    info.height,
                    info.format,
                    eff_gen,
                    prompt_snapshot,
                    now,
                ),
            )
            upsert_asset_ai_metadata(conn, asset_id, ai_meta)
            upsert_asset_colors(conn, asset_id, palette)
            upsert_asset_fts(conn, asset_id, eff_title, eff_tags, prompt_text=fts_prompt_text, notes=notes)
            row = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()

        return _row_to_asset_dto(row, version_count=1)

    def scan_library(
        self,
        subdir: str = "",
        *,
        allow_safe_mismatch: bool = True,
        cancel_event: Any = None,
        progress_cb: Any = None,
    ) -> dict[str, Any]:
        """Recursively scan the library folder and index any newly discovered valid images."""
        import time

        known_unsupported_image_exts = frozenset(
            {".gif", ".bmp", ".tif", ".tiff", ".heic", ".heif", ".avif", ".ico", ".psd", ".raw", ".cr2", ".nef", ".dng"}
        )
        root = (self.db.library_root / subdir).resolve() if subdir else self.db.library_root
        indexed: list[str] = []
        skipped: list[str] = []
        errors: list[dict[str, str]] = []
        errors_by_code: dict[str, int] = {}
        skipped_unsupported_ext: dict[str, int] = {}

        with self.db.connect() as conn:
            existing_rel_paths = {
                str(r["rel_path"])
                for r in conn.execute("SELECT rel_path FROM assets").fetchall()
            }

        candidates: list[tuple[Path, str]] = []
        for path in sorted(root.rglob("*")):
            if not path.is_file():
                continue
            try:
                rel_parts = path.relative_to(self.db.library_root).parts
            except ValueError:
                continue
            if any(part.startswith(".") for part in rel_parts):
                continue
            ext = path.suffix.lower()
            if ext not in EXT_TO_FORMAT:
                if ext in known_unsupported_image_exts:
                    skipped_unsupported_ext[ext] = skipped_unsupported_ext.get(ext, 0) + 1
                continue
            rel_posix = path.relative_to(self.db.library_root).as_posix()
            if rel_posix in existing_rel_paths:
                skipped.append(rel_posix)
                continue
            candidates.append((path, rel_posix))

        total_candidates = len(candidates)
        last_prog_ts = time.monotonic()
        for idx, (path, rel_posix) in enumerate(candidates):
            if cancel_event is not None and cancel_event.is_set():
                break
            try:
                dto = self.index_file(path, strict_ext=not allow_safe_mismatch)
                indexed.append(dto["asset_id"])
                existing_rel_paths.add(rel_posix)
            except HygieneError as exc:
                errors_by_code[exc.code] = errors_by_code.get(exc.code, 0) + 1
                if len(errors) < 30:
                    errors.append({"path": rel_posix, "code": exc.code, "message": exc.message})
            except Exception as exc:
                errors_by_code["SCAN_ERROR"] = errors_by_code.get("SCAN_ERROR", 0) + 1
                if len(errors) < 30:
                    errors.append({"path": rel_posix, "code": "SCAN_ERROR", "message": str(exc)})

            if progress_cb is not None and total_candidates > 0:
                now_ts = time.monotonic()
                is_final = (idx + 1) == total_candidates
                step = 1 if total_candidates <= 20 else 5
                if is_final or (idx + 1) % step == 0 or (now_ts - last_prog_ts) >= 0.35:
                    last_prog_ts = now_ts
                    progress_cb(
                        (idx + 1) / total_candidates,
                        f"Scanning {idx + 1}/{total_candidates}: {rel_posix}",
                    )

        total_errors = sum(errors_by_code.values())
        return {
            "indexed_count": len(indexed),
            "indexed_ids": indexed,
            "skipped_count": len(skipped),
            "error_count": total_errors,
            "errors_by_code": errors_by_code,
            "errors": errors,
            "skipped_unsupported_ext": skipped_unsupported_ext,
            "total_candidates": total_candidates,
        }

    def count_assets(
        self,
        *,
        fmt: str | None = None,
        generator_tag: str | None = None,
        tag: str | None = None,
        bible_id: str | None = None,
        include_trashed: bool = False,
    ) -> int:
        clauses: list[str] = []
        params: list[Any] = []
        if not include_trashed:
            clauses.append("trashed_at IS NULL")
        if fmt:
            clauses.append("format = ?")
            params.append(fmt.upper())
        if generator_tag:
            clauses.append("generator_tag = ?")
            params.append(generator_tag)
        if bible_id:
            clauses.append("bible_id = ?")
            params.append(bible_id)
        where = f"WHERE {' AND '.join(clauses)}" if clauses else ""
        with self.db.connect() as conn:
            if not tag:
                return int(conn.execute(f"SELECT COUNT(*) FROM assets {where}", params).fetchone()[0])
            rows = conn.execute(f"SELECT tags_json FROM assets {where}", params).fetchall()
        tag_lower = tag.lower()
        total = 0
        for r in rows:
            try:
                tags_list = json.loads(r["tags_json"] or "[]")
            except Exception:
                tags_list = []
            if any(str(t).lower() == tag_lower for t in tags_list):
                total += 1
        return total

    def list_assets(
        self,
        *,
        fmt: str | None = None,
        generator_tag: str | None = None,
        tag: str | None = None,
        bible_id: str | None = None,
        include_trashed: bool = False,
        limit: int = 50,
        offset: int = 0,
        compact: bool = False,
    ) -> list[dict[str, Any]]:
        clauses: list[str] = []
        params: list[Any] = []
        if not include_trashed:
            clauses.append("a.trashed_at IS NULL")
        if fmt:
            clauses.append("a.format = ?")
            params.append(fmt.upper())
        if generator_tag:
            clauses.append("a.generator_tag = ?")
            params.append(generator_tag)
        if bible_id:
            clauses.append("a.bible_id = ?")
            params.append(bible_id)

        where = f"WHERE {' AND '.join(clauses)}" if clauses else ""
        sql = (
            "SELECT a.*, v.sha256 AS current_sha256 "
            "FROM assets a "
            "LEFT JOIN versions v ON v.id = a.current_version_id "
            f"{where} "
            "ORDER BY a.updated_at DESC, a.id DESC LIMIT ? OFFSET ?"
        )
        params.extend([limit, offset])

        with self.db.connect() as conn:
            rows = conn.execute(sql, params).fetchall()

        results = [_row_to_asset_dto(r) for r in rows]
        if tag:
            tag_lower = tag.lower()
            results = [r for r in results if any(t.lower() == tag_lower for t in r["tags"])]
        if compact:
            compact_keys = (
                "asset_id",
                "title",
                "rel_path",
                "format",
                "width",
                "height",
                "aspect_ratio",
                "has_alpha",
                "sha256",
                "file_size",
                "generator_tag",
                "tags",
                "bible_id",
                "updated_at",
            )
            results = [{k: item[k] for k in compact_keys if k in item and item[k] not in ("", None)} for item in results]
        return results

    def search_assets(
        self,
        query: str,
        *,
        fmt: str | None = None,
        generator_tag: str | None = None,
        tag: str | None = None,
        limit: int = 50,
    ) -> list[dict[str, Any]]:
        """Full-text FTS5 search across title, tags, prompt_text, and notes with optional filters."""
        fts_expr = build_fts_query(query)
        if not fts_expr:
            return self.list_assets(fmt=fmt, generator_tag=generator_tag, tag=tag, limit=limit)

        clauses = ["a.trashed_at IS NULL", "assets_fts MATCH ?"]
        params: list[Any] = [fts_expr]
        if fmt:
            clauses.append("a.format = ?")
            params.append(fmt.upper())
        if generator_tag:
            clauses.append("a.generator_tag = ?")
            params.append(generator_tag)

        sql = f"""
            SELECT a.*, v.sha256 AS current_sha256
            FROM assets_fts
            JOIN assets a ON a.id = assets_fts.asset_id
            LEFT JOIN versions v ON v.id = a.current_version_id
            WHERE {' AND '.join(clauses)}
            ORDER BY bm25(assets_fts), a.updated_at DESC
            LIMIT ?
        """
        params.append(limit)

        with self.db.connect() as conn:
            rows = conn.execute(sql, params).fetchall()

        results = [_row_to_asset_dto(r) for r in rows]
        if tag:
            tag_lower = tag.lower()
            results = [r for r in results if any(t.lower() == tag_lower for t in r["tags"])]
        return results

    def search_by_color(
        self,
        hex_or_hue: str | float | int,
        *,
        hue_tolerance: float = 25.0,
        max_distance: float = 0.25,
        limit: int = 50,
        include_trashed: bool = False,
    ) -> list[dict[str, Any]]:
        """Search indexed assets by target hex color (OKLab perceptual distance) or OKLCH hue angle (0..360)."""
        from ingest import rgb_to_oklch

        target_lab: tuple[float, float, float] | None = None
        target_hue: float | None = None

        if isinstance(hex_or_hue, (int, float)) and not isinstance(hex_or_hue, bool):
            target_hue = float(hex_or_hue) % 360.0
        else:
            raw = str(hex_or_hue).strip()
            hex_clean = raw[1:] if raw.startswith("#") else raw
            if len(hex_clean) == 3 and all(ch in "0123456789abcdefABCDEF" for ch in hex_clean):
                hex_clean = "".join(ch * 2 for ch in hex_clean)
            if len(hex_clean) == 6 and all(ch in "0123456789abcdefABCDEF" for ch in hex_clean):
                r = int(hex_clean[0:2], 16)
                g = int(hex_clean[2:4], 16)
                b = int(hex_clean[4:6], 16)
                tl, tc, th = rgb_to_oklch(r, g, b)
                rad = math.radians(th)
                target_lab = (tl, tc * math.cos(rad), tc * math.sin(rad))
            else:
                try:
                    target_hue = float(raw) % 360.0
                except ValueError as exc:
                    raise ValueError(
                        f"hex_or_hue must be a hex color (#RRGGBB / #RGB) or numeric hue angle, got: {hex_or_hue!r}"
                    ) from exc

        where = "" if include_trashed else "WHERE a.trashed_at IS NULL"
        sql = f"""
            SELECT a.*, c.rank AS color_rank, c.hex AS color_hex,
                   c.l AS color_l, c.c AS color_c, c.h AS color_h
            FROM asset_colors c
            JOIN assets a ON a.id = c.asset_id
            {where}
        """
        with self.db.connect() as conn:
            rows = conn.execute(sql).fetchall()

        best_by_asset: dict[str, tuple[float, int, dict[str, Any]]] = {}
        for r in rows:
            l_val = float(r["color_l"])
            c_val = float(r["color_c"])
            h_val = float(r["color_h"])
            rank = int(r["color_rank"])

            if target_lab is not None:
                rad = math.radians(h_val)
                a_val = c_val * math.cos(rad)
                b_val = c_val * math.sin(rad)
                dist = math.sqrt(
                    (l_val - target_lab[0]) ** 2
                    + (a_val - target_lab[1]) ** 2
                    + (b_val - target_lab[2]) ** 2
                )
                if dist > max_distance:
                    continue
                score = round(dist, 6)
            else:
                assert target_hue is not None
                if c_val < 0.02:
                    continue
                diff = abs(h_val - target_hue)
                dh = min(diff, 360.0 - diff)
                if dh > hue_tolerance:
                    continue
                score = round(dh, 4)

            aid = str(r["id"])
            prev = best_by_asset.get(aid)
            if prev is None or (score, rank) < (prev[0], prev[1]):
                dto = _row_to_asset_dto(r)
                dto["matched_color"] = {
                    "rank": rank,
                    "hex": r["color_hex"],
                    "l": l_val,
                    "c": c_val,
                    "h": h_val,
                }
                dto["color_distance"] = score
                best_by_asset[aid] = (score, rank, dto)

        ranked = sorted(best_by_asset.values(), key=lambda item: (item[0], item[1]))
        return [item[2] for item in ranked[: max(1, int(limit))]]

    def inspect_asset(self, asset_id: str) -> dict[str, Any] | None:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not row:
                return None
            vcount = conn.execute(
                "SELECT COUNT(*) FROM versions WHERE asset_id = ?",
                (asset_id,),
            ).fetchone()[0]
            cur_ver = conn.execute(
                "SELECT id, version_num, sha256, blob_path, prompt_snapshot, note FROM versions WHERE id = ?",
                (row["current_version_id"],),
            ).fetchone()
            color_rows = conn.execute(
                "SELECT rank, hex, l, c, h FROM asset_colors WHERE asset_id = ? ORDER BY rank ASC",
                (asset_id,),
            ).fetchall()
            ai_row = conn.execute(
                "SELECT generator_app, positive_prompt, negative_prompt, model, seed, steps, cfg, sampler FROM asset_ai_metadata WHERE asset_id = ?",
                (asset_id,),
            ).fetchone()

        dto = _row_to_asset_dto(row, version_count=int(vcount))
        if cur_ver:
            dto["current_version"] = {
                "version_id": cur_ver["id"],
                "version_num": cur_ver["version_num"],
                "sha256": cur_ver["sha256"],
                "blob_path": cur_ver["blob_path"],
                "prompt_snapshot": cur_ver["prompt_snapshot"],
                "note": cur_ver["note"],
            }
        if color_rows:
            dto["palette"] = [
                {
                    "rank": int(cr["rank"]),
                    "hex": cr["hex"],
                    "l": float(cr["l"]),
                    "c": float(cr["c"]),
                    "h": float(cr["h"]),
                }
                for cr in color_rows
            ]
        if ai_row:
            dto["ai_metadata"] = {
                "generator_app": ai_row["generator_app"],
                "positive_prompt": ai_row["positive_prompt"],
                "negative_prompt": ai_row["negative_prompt"],
                "model": ai_row["model"],
                "seed": int(ai_row["seed"]) if (ai_row["seed"] is not None and str(ai_row["seed"]).lstrip("-").isdigit()) else ai_row["seed"],
                "steps": ai_row["steps"],
                "cfg": ai_row["cfg"],
                "sampler": ai_row["sampler"],
            }
        return dto

    def find_duplicates(self, max_distance: int = 8) -> list[dict[str, Any]]:
        """Cluster near-duplicate active assets by perceptual hash Hamming distance."""
        with self.db.connect() as conn:
            rows = conn.execute(
                """
                SELECT id, title, rel_path, phash, width, height, format
                FROM assets
                WHERE trashed_at IS NULL AND phash != ''
                ORDER BY created_at ASC
                """
            ).fetchall()

        n = len(rows)
        if n < 2:
            return []

        hashes = [imagehash.hex_to_hash(r["phash"]) for r in rows]
        parent = list(range(n))

        def find(x: int) -> int:
            while parent[x] != x:
                parent[x] = parent[parent[x]]
                x = parent[x]
            return x

        def union(a: int, b: int) -> None:
            ra, rb = find(a), find(b)
            if ra != rb:
                parent[rb] = ra

        pair_dist: dict[tuple[int, int], int] = {}
        for i in range(n):
            for j in range(i + 1, n):
                dist = int(hashes[i] - hashes[j])
                if dist <= max_distance:
                    union(i, j)
                    pair_dist[(i, j)] = dist

        groups: dict[int, list[int]] = {}
        for i in range(n):
            groups.setdefault(find(i), []).append(i)

        clusters: list[dict[str, Any]] = []
        for idx, members in enumerate(
            sorted((m for m in groups.values() if len(m) > 1), key=len, reverse=True),
            start=1,
        ):
            dists = [
                pair_dist[(min(a, b), max(a, b))]
                for a in members
                for b in members
                if a < b and (a, b) in pair_dist
            ]
            clusters.append(
                {
                    "cluster_id": f"dup_{idx:03d}",
                    "count": len(members),
                    "max_distance_found": max(dists) if dists else 0,
                    "assets": [
                        {
                            "asset_id": rows[m]["id"],
                            "title": rows[m]["title"],
                            "rel_path": rows[m]["rel_path"],
                            "width": rows[m]["width"],
                            "height": rows[m]["height"],
                            "format": rows[m]["format"],
                            "phash": rows[m]["phash"],
                        }
                        for m in members
                    ],
                }
            )
        return clusters

    def get_thumbnail(
        self,
        asset_id: str,
        *,
        max_px: int = MAX_THUMB_PX,
        fmt: str = "WEBP",
        max_bytes: int = DEFAULT_MAX_THUMB_BYTES,
        include_base64: bool = False,
        tier: str | None = None,
    ) -> dict[str, Any]:
        """Generate or return cached adaptive thumbnail (<= 512px, or fast 256px WebP Q=78 tier)."""
        effective_max_px = min(int(max_px), FAST_THUMB_PX) if (tier or "").lower() == "fast" else int(max_px)
        clamped_px = max(64, min(effective_max_px, MAX_THUMB_PX))
        is_fast_tier = clamped_px <= FAST_THUMB_PX or (tier or "").lower() == "fast"
        out_fmt = "WEBP" if (tier or "").lower() == "fast" else fmt.upper()
        if out_fmt not in ("WEBP", "JPEG", "JPG"):
            out_fmt = "WEBP"
        pil_fmt = "JPEG" if out_fmt in ("JPEG", "JPG") else "WEBP"
        ext = ".jpg" if pil_fmt == "JPEG" else ".webp"

        with self.db.connect() as conn:
            asset = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")
            ver = conn.execute(
                "SELECT sha256, blob_path, format FROM versions WHERE id = ?",
                (asset["current_version_id"],),
            ).fetchone()

        if not ver:
            raise ValueError(f"Asset {asset_id} has no versioned blob.")

        src_path = self.db.library_root / ver["blob_path"]
        if ver["format"] == "SVG":
            data = src_path.read_bytes()
            result: dict[str, Any] = {
                "asset_id": asset_id,
                "format": "SVG",
                "thumb_path": str(src_path),
                "bytes": len(data),
                "cached": True,
            }
            if include_base64 and len(data) <= max_bytes:
                result["base64"] = base64.b64encode(data).decode("ascii")
            return result

        thumb_path = self.db.thumbs_dir / f"{ver['sha256']}_{clamped_px}{ext}"
        cached = thumb_path.is_file()

        if not cached:
            prev_limit = Image.MAX_IMAGE_PIXELS
            Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
            try:
                with Image.open(src_path) as img:
                    if (img.format or "").upper() == "JPEG":
                        img.draft("RGB", (clamped_px * 2, clamped_px * 2))
                    w, h = img.size
                    factor = min(w // max(1, clamped_px), h // max(1, clamped_px))
                    work = img.reduce(factor) if factor >= 2 else img.copy()
                    resampler = Image.Resampling.HAMMING if is_fast_tier else Image.Resampling.LANCZOS
                    qualities = (FAST_THUMB_QUALITY, 64, 50, 38) if (is_fast_tier and pil_fmt == "WEBP") else (82, 68, 52, 38)
                    target_px = clamped_px
                    for quality in qualities:
                        work.thumbnail((target_px, target_px), resampler)
                        if pil_fmt == "JPEG":
                            if work.mode != "RGB":
                                work = work.convert("RGB")
                        elif work.mode not in ("RGB", "RGBA"):
                            work = work.convert("RGBA" if asset["has_alpha"] else "RGB")
                        work.save(thumb_path, format=pil_fmt, quality=quality)
                        if thumb_path.stat().st_size <= max_bytes:
                            break
                        target_px = max(128, int(target_px * 0.75))
            finally:
                Image.MAX_IMAGE_PIXELS = prev_limit

        with Image.open(thumb_path) as timg:
            tw, th = timg.size
        size_bytes = thumb_path.stat().st_size
        res: dict[str, Any] = {
            "asset_id": asset_id,
            "format": pil_fmt,
            "width": tw,
            "height": th,
            "bytes": size_bytes,
            "thumb_path": thumb_path.relative_to(self.db.library_root).as_posix(),
            "cached": cached,
        }
        if include_base64:
            res["base64"] = base64.b64encode(thumb_path.read_bytes()).decode("ascii")
        return res
