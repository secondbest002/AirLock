"""Immutable content-addressed versioning, non-destructive rollback, reversible trash, and handoff packaging."""

from __future__ import annotations

import json
import shutil
from pathlib import Path
from typing import Any

from db import ImageAirDB, new_id, upsert_asset_fts, utc_now
from hygiene import FORMAT_TO_EXT, HygieneError, validate_and_inspect


def _compute_phash_safe(path: Path, fmt: str) -> str:
    if fmt == "SVG":
        return ""
    try:
        import imagehash
        from PIL import Image

        with Image.open(path) as img:
            return str(imagehash.phash(img))
    except Exception:
        return ""


class VersionStore:
    """Manages immutable SHA-256 blobs and version pointers for ImageAir assets."""

    def __init__(self, db: ImageAirDB) -> None:
        self.db = db

    def blob_path_for(self, sha256: str, fmt: str) -> Path:
        ext = FORMAT_TO_EXT.get(fmt.upper(), ".bin")
        return self.db.blobs_dir / sha256[:2] / f"{sha256}{ext}"

    def store_blob(self, src_path: Path | str, fmt: str, sha256: str) -> Path:
        """Store an immutable content-addressed blob. Uses O(1) hardlink when possible."""
        import os

        target = self.blob_path_for(sha256, fmt)
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.exists():
            try:
                os.link(src_path, target)
            except OSError:
                shutil.copy2(src_path, target)
        return target

    def list_versions(self, asset_id: str) -> list[dict[str, Any]]:
        with self.db.connect() as conn:
            rows = conn.execute(
                """
                SELECT id, asset_id, version_num, sha256, blob_path, width, height,
                       format, generator_tag, prompt_id, prompt_snapshot, pinned_refs_json,
                       note, created_at
                FROM versions
                WHERE asset_id = ?
                ORDER BY version_num ASC
                """,
                (asset_id,),
            ).fetchall()
            asset = conn.execute(
                "SELECT current_version_id FROM assets WHERE id = ?",
                (asset_id,),
            ).fetchone()
            current_vid = asset["current_version_id"] if asset else None
        return [
            {
                "version_id": r["id"],
                "asset_id": r["asset_id"],
                "version_num": r["version_num"],
                "label": "Original" if r["version_num"] == 0 else f"v{r['version_num']}",
                "is_current": r["id"] == current_vid,
                "sha256": r["sha256"],
                "blob_path": r["blob_path"],
                "width": r["width"],
                "height": r["height"],
                "format": r["format"],
                "generator_tag": r["generator_tag"],
                "prompt_id": r["prompt_id"],
                "prompt_snapshot": r["prompt_snapshot"],
                "pinned_refs": json.loads(r["pinned_refs_json"] or "[]"),
                "note": r["note"],
                "created_at": r["created_at"],
            }
            for r in rows
        ]

    def get_version(self, version_id: str) -> dict[str, Any] | None:
        with self.db.connect() as conn:
            r = conn.execute(
                """
                SELECT v.*, a.current_version_id
                FROM versions v
                JOIN assets a ON a.id = v.asset_id
                WHERE v.id = ?
                """,
                (version_id,),
            ).fetchone()
        if not r:
            return None
        return {
            "version_id": r["id"],
            "asset_id": r["asset_id"],
            "version_num": r["version_num"],
            "label": "Original" if r["version_num"] == 0 else f"v{r['version_num']}",
            "is_current": r["id"] == r["current_version_id"],
            "sha256": r["sha256"],
            "blob_path": r["blob_path"],
            "width": r["width"],
            "height": r["height"],
            "format": r["format"],
            "generator_tag": r["generator_tag"],
            "prompt_id": r["prompt_id"],
            "prompt_snapshot": r["prompt_snapshot"],
            "pinned_refs": json.loads(r["pinned_refs_json"] or "[]"),
            "note": r["note"],
            "created_at": r["created_at"],
        }

    def commit_version(
        self,
        asset_id: str,
        source_path: Path | str,
        *,
        note: str = "",
        prompt_id: str | None = None,
        prompt_snapshot: str = "",
        pinned_refs: list[str] | None = None,
        generator_tag: str | None = None,
    ) -> dict[str, Any]:
        """Validate source_path, store immutable blob, append version_num, and advance current_version_id."""
        src = Path(source_path)
        info = validate_and_inspect(src)
        phash = _compute_phash_safe(src, info.format)
        blob = self.store_blob(src, info.format, info.sha256)
        rel_blob = blob.relative_to(self.db.library_root).as_posix()
        now = utc_now()

        with self.db.connect() as conn:
            asset = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")
            if asset["trashed_at"]:
                raise ValueError(f"Cannot commit version to trashed asset: {asset_id}")

            row = conn.execute(
                "SELECT COALESCE(MAX(version_num), -1) AS max_num FROM versions WHERE asset_id = ?",
                (asset_id,),
            ).fetchone()
            next_num = int(row["max_num"]) + 1
            version_id = new_id("ver")
            eff_gen = generator_tag or info.generator_tag or asset["generator_tag"]

            conn.execute(
                """
                INSERT INTO versions (
                    id, asset_id, version_num, sha256, blob_path, width, height, format,
                    generator_tag, prompt_id, prompt_snapshot, pinned_refs_json, note, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    version_id,
                    asset_id,
                    next_num,
                    info.sha256,
                    rel_blob,
                    info.width,
                    info.height,
                    info.format,
                    eff_gen,
                    prompt_id,
                    prompt_snapshot,
                    json.dumps(pinned_refs or []),
                    note,
                    now,
                ),
            )

            # Sync working file in library root to the newly committed version
            working_path = self.db.library_root / asset["rel_path"]
            working_path.parent.mkdir(parents=True, exist_ok=True)
            if src.resolve() != working_path.resolve():
                shutil.copy2(blob, working_path)

            conn.execute(
                """
                UPDATE assets
                SET current_version_id = ?, format = ?, width = ?, height = ?,
                    aspect_ratio = ?, has_alpha = ?, c2pa_status = ?,
                    generator_tag = ?, phash = ?, updated_at = ?
                WHERE id = ?
                """,
                (
                    version_id,
                    info.format,
                    info.width,
                    info.height,
                    info.aspect_ratio,
                    1 if info.has_alpha else 0,
                    info.c2pa_status,
                    eff_gen,
                    phash,
                    now,
                    asset_id,
                ),
            )

            combined_notes = " ".join(part for part in (asset["notes"], note) if part).strip()
            upsert_asset_fts(
                conn,
                asset_id,
                asset["title"],
                asset["tags_json"],
                prompt_text=prompt_snapshot,
                notes=combined_notes,
            )

        return {
            "version_id": version_id,
            "asset_id": asset_id,
            "version_num": next_num,
            "label": "Original" if next_num == 0 else f"v{next_num}",
            "sha256": info.sha256,
            "blob_path": rel_blob,
            "width": info.width,
            "height": info.height,
            "format": info.format,
            "generator_tag": eff_gen,
            "created_at": now,
        }

    def rollback(self, asset_id: str, target_version_id: str) -> dict[str, Any]:
        """Move current_version_id pointer back to target_version_id without deleting version history."""
        now = utc_now()
        with self.db.connect() as conn:
            asset = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")
            ver = conn.execute(
                "SELECT * FROM versions WHERE id = ? AND asset_id = ?",
                (target_version_id, asset_id),
            ).fetchone()
            if not ver:
                raise KeyError(f"Version {target_version_id} not found for asset {asset_id}")

            blob_abs = self.db.library_root / ver["blob_path"]
            if not blob_abs.is_file():
                raise FileNotFoundError(f"Immutable blob missing: {blob_abs}")

            working_path = self.db.library_root / asset["rel_path"]
            working_path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(blob_abs, working_path)

            phash = _compute_phash_safe(blob_abs, ver["format"])
            conn.execute(
                """
                UPDATE assets
                SET current_version_id = ?, format = ?, width = ?, height = ?,
                    generator_tag = ?, phash = ?, updated_at = ?
                WHERE id = ?
                """,
                (
                    target_version_id,
                    ver["format"],
                    ver["width"],
                    ver["height"],
                    ver["generator_tag"],
                    phash,
                    now,
                    asset_id,
                ),
            )
            total_versions = conn.execute(
                "SELECT COUNT(*) FROM versions WHERE asset_id = ?", (asset_id,)
            ).fetchone()[0]

        return {
            "asset_id": asset_id,
            "current_version_id": target_version_id,
            "version_num": ver["version_num"],
            "label": "Original" if ver["version_num"] == 0 else f"v{ver['version_num']}",
            "total_versions_preserved": int(total_versions),
            "rolled_back_at": now,
        }

    def trash_asset(self, asset_id: str) -> dict[str, Any]:
        """Move an asset's working file to reversible `.imageair/trash/` and mark trashed_at."""
        now = utc_now()
        with self.db.connect() as conn:
            asset = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")
            if asset["trashed_at"]:
                return {"asset_id": asset_id, "trashed_at": asset["trashed_at"], "already_trashed": True}

            working_path = self.db.library_root / asset["rel_path"]
            trash_file = self.db.trash_dir / f"{asset_id}__{working_path.name}"
            if working_path.is_file():
                shutil.move(str(working_path), str(trash_file))

            conn.execute(
                "UPDATE assets SET trashed_at = ?, updated_at = ? WHERE id = ?",
                (now, now, asset_id),
            )

        return {
            "asset_id": asset_id,
            "trashed_at": now,
            "trash_path": trash_file.relative_to(self.db.library_root).as_posix(),
            "reversible": True,
        }

    def restore_asset(self, asset_id: str) -> dict[str, Any]:
        """Restore a trashed asset back to its working path (or from its immutable current blob)."""
        now = utc_now()
        with self.db.connect() as conn:
            asset = conn.execute("SELECT * FROM assets WHERE id = ?", (asset_id,)).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")
            if not asset["trashed_at"]:
                return {"asset_id": asset_id, "restored": False, "reason": "Asset is not in trash."}

            working_path = self.db.library_root / asset["rel_path"]
            working_path.parent.mkdir(parents=True, exist_ok=True)
            trash_file = self.db.trash_dir / f"{asset_id}__{working_path.name}"

            if trash_file.is_file():
                shutil.move(str(trash_file), str(working_path))
            elif asset["current_version_id"]:
                ver = conn.execute(
                    "SELECT blob_path FROM versions WHERE id = ?",
                    (asset["current_version_id"],),
                ).fetchone()
                if ver:
                    blob_abs = self.db.library_root / ver["blob_path"]
                    if blob_abs.is_file():
                        shutil.copy2(blob_abs, working_path)

            conn.execute(
                "UPDATE assets SET trashed_at = NULL, updated_at = ? WHERE id = ?",
                (now, asset_id),
            )

        return {
            "asset_id": asset_id,
            "restored": True,
            "rel_path": asset["rel_path"],
            "restored_at": now,
        }

    def prepare_handoff(
        self,
        asset_ids: list[str],
        *,
        dest_dir: Path | str | None = None,
        target_pack: str = "code",
    ) -> dict[str, Any]:
        """Package verified current versions + manifest JSON ready for core_handoff_propose."""
        if not asset_ids:
            raise ValueError("asset_ids must be non-empty.")

        bundle_id = new_id("hnd")
        out_dir = Path(dest_dir) if dest_dir else (self.db.handoff_dir / bundle_id)
        out_dir.mkdir(parents=True, exist_ok=True)

        items: list[dict[str, Any]] = []
        with self.db.connect() as conn:
            for aid in asset_ids:
                asset = conn.execute("SELECT * FROM assets WHERE id = ?", (aid,)).fetchone()
                if not asset or asset["trashed_at"]:
                    raise KeyError(f"Active asset not found for handoff: {aid}")
                ver = conn.execute(
                    "SELECT * FROM versions WHERE id = ?",
                    (asset["current_version_id"],),
                ).fetchone()
                if not ver:
                    raise ValueError(f"Asset {aid} has no current version.")
                blob_abs = self.db.library_root / ver["blob_path"]
                if not blob_abs.is_file():
                    raise FileNotFoundError(f"Missing blob for {aid}: {blob_abs}")

                filename = Path(asset["rel_path"]).name
                dst_file = out_dir / filename
                shutil.copy2(blob_abs, dst_file)
                items.append(
                    {
                        "asset_id": aid,
                        "title": asset["title"],
                        "version_id": ver["id"],
                        "version_num": ver["version_num"],
                        "filename": filename,
                        "sha256": ver["sha256"],
                        "format": ver["format"],
                        "width": ver["width"],
                        "height": ver["height"],
                        "generator_tag": ver["generator_tag"],
                    }
                )

        manifest = {
            "bundle_id": bundle_id,
            "source_pack": "image",
            "target_pack": target_pack,
            "created_at": utc_now(),
            "count": len(items),
            "items": items,
        }
        manifest_path = out_dir / "handoff_manifest.json"
        manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

        return {
            "bundle_id": bundle_id,
            "bundle_dir": str(out_dir),
            "manifest_path": str(manifest_path),
            "target_pack": target_pack,
            "count": len(items),
            "items": items,
        }
