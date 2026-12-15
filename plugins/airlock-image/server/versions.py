"""Immutable content-addressed versioning, non-destructive rollback, reversible trash, and handoff packaging."""

from __future__ import annotations

import json
import os
import shutil
import tempfile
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


def _normalize_recipe_payload(
    recipe: dict[str, Any] | list[dict[str, Any]],
) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """Normalize a declarative edit recipe into (params_dict, steps_list)."""
    if isinstance(recipe, list):
        steps = [dict(s) for s in recipe if isinstance(s, dict)]
        params: dict[str, Any] = {}
        for step in steps:
            op_name = str(step.get("op") or "").strip()
            step_params = step.get("params")
            if op_name:
                params[op_name] = step_params if step_params is not None else {
                    k: v for k, v in step.items() if k != "op"
                }
        return params, steps

    if not isinstance(recipe, dict):
        raise ValueError("Edit recipe must be a JSON object or list of step objects.")

    if "params" in recipe and isinstance(recipe["params"], dict):
        params = dict(recipe["params"])
        raw_steps = recipe.get("steps")
        steps = [dict(s) for s in raw_steps if isinstance(s, dict)] if isinstance(raw_steps, list) else []
    else:
        raw_steps = recipe.get("steps")
        steps = [dict(s) for s in raw_steps if isinstance(s, dict)] if isinstance(raw_steps, list) else []
        ignored = {"recipe_id", "asset_id", "version_id", "base_version_id", "label", "note", "created_at", "recipe_path", "steps"}
        params = {k: v for k, v in recipe.items() if k not in ignored}

    if not steps and params:
        steps = [{"op": k, "params": v} for k, v in params.items()]
    return params, steps


def diff_edit_recipes(
    recipe_a: dict[str, Any] | list[dict[str, Any]],
    recipe_b: dict[str, Any] | list[dict[str, Any]],
) -> dict[str, Any]:
    """Compute a compact, deterministic parameter diff between two edit recipes."""
    params_a, steps_a = _normalize_recipe_payload(recipe_a)
    params_b, steps_b = _normalize_recipe_payload(recipe_b)

    keys_a = set(params_a.keys())
    keys_b = set(params_b.keys())

    added: dict[str, Any] = {k: params_b[k] for k in sorted(keys_b - keys_a)}
    removed: dict[str, Any] = {k: params_a[k] for k in sorted(keys_a - keys_b)}
    changed: dict[str, dict[str, Any]] = {}
    unchanged_keys: list[str] = []

    for k in sorted(keys_a & keys_b):
        if params_a[k] != params_b[k]:
            changed[k] = {"before": params_a[k], "after": params_b[k]}
        else:
            unchanged_keys.append(k)

    steps_changed = steps_a != steps_b
    identical = not (added or removed or changed or steps_changed)

    parts: list[str] = []
    if changed:
        parts.append(f"{len(changed)} changed ({', '.join(changed.keys())})")
    if added:
        parts.append(f"{len(added)} added ({', '.join(added.keys())})")
    if removed:
        parts.append(f"{len(removed)} removed ({', '.join(removed.keys())})")
    if not parts:
        summary = "identical" if identical else "step order changed"
    else:
        summary = "; ".join(parts)

    out: dict[str, Any] = {
        "identical": identical,
        "changed": changed,
        "added": added,
        "removed": removed,
        "unchanged_keys": unchanged_keys,
        "steps_changed": steps_changed,
        "summary": summary,
    }
    if steps_changed:
        out["steps_before"] = steps_a
        out["steps_after"] = steps_b
    return out


class VersionStore:
    """Manages immutable SHA-256 blobs and version pointers for ImageAir assets."""

    def __init__(self, db: ImageAirDB) -> None:
        self.db = db
        self.recipes_dir = self.db.meta_dir / "recipes"

    def save_edit_recipe(
        self,
        asset_id: str,
        recipe: dict[str, Any] | list[dict[str, Any]],
        *,
        version_id: str | None = None,
        base_version_id: str | None = None,
        label: str = "",
        note: str = "",
        recipe_id: str | None = None,
    ) -> dict[str, Any]:
        """Persist a declarative JSON edit recipe alongside version metadata without duplicating blobs."""
        with self.db.connect() as conn:
            asset = conn.execute(
                "SELECT id, current_version_id FROM assets WHERE id = ?",
                (asset_id,),
            ).fetchone()
            if not asset:
                raise KeyError(f"Asset not found: {asset_id}")

        params, steps = _normalize_recipe_payload(recipe)
        rid = recipe_id or new_id("rcp")
        eff_base = base_version_id or asset["current_version_id"]
        now = utc_now()

        self.recipes_dir.mkdir(parents=True, exist_ok=True)
        target = self.recipes_dir / f"{rid}.json"
        rel_path = target.relative_to(self.db.library_root).as_posix()

        payload: dict[str, Any] = {
            "recipe_id": rid,
            "asset_id": asset_id,
            "version_id": version_id,
            "base_version_id": eff_base,
            "label": label or "",
            "note": note or "",
            "params": params,
            "steps": steps,
            "recipe_path": rel_path,
            "created_at": now,
        }

        fd, tmp_name = tempfile.mkstemp(prefix=".rcp_", suffix=".tmp", dir=str(self.recipes_dir))
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(payload, fh, indent=2, ensure_ascii=False)
            os.replace(tmp_name, target)
        except Exception:
            if os.path.exists(tmp_name):
                try:
                    os.unlink(tmp_name)
                except OSError:
                    pass
            raise

        return payload

    def get_edit_recipe(self, identifier: str) -> dict[str, Any] | None:
        """Retrieve a saved edit recipe by recipe_id, version_id, or asset_id (latest match)."""
        if not identifier or not self.recipes_dir.is_dir():
            return None

        direct = self.recipes_dir / f"{identifier}.json"
        if direct.is_file():
            try:
                return json.loads(direct.read_text(encoding="utf-8"))
            except Exception:
                return None

        matches: list[dict[str, Any]] = []
        for path in self.recipes_dir.glob("*.json"):
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
            except Exception:
                continue
            if data.get("version_id") == identifier or data.get("asset_id") == identifier:
                matches.append(data)
        if not matches:
            return None
        matches.sort(key=lambda d: str(d.get("created_at") or ""))
        return matches[-1]

    def list_edit_recipes(self, asset_id: str | None = None) -> list[dict[str, Any]]:
        """List saved edit recipes, optionally filtered by asset_id."""
        if not self.recipes_dir.is_dir():
            return []
        items: list[dict[str, Any]] = []
        for path in self.recipes_dir.glob("*.json"):
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
            except Exception:
                continue
            if asset_id and data.get("asset_id") != asset_id:
                continue
            items.append(data)
        items.sort(key=lambda d: str(d.get("created_at") or ""))
        return items

    def diff_edit_recipes(
        self,
        left: str | dict[str, Any] | list[dict[str, Any]],
        right: str | dict[str, Any] | list[dict[str, Any]],
    ) -> dict[str, Any]:
        """Compare two edit recipes by recipe_id/version_id/asset_id or inline dict/list."""
        left_id: str | None = None
        right_id: str | None = None
        if isinstance(left, str):
            left_id = left
            left_obj = self.get_edit_recipe(left)
            if left_obj is None:
                raise KeyError(f"Edit recipe not found: {left}")
        else:
            left_obj = left

        if isinstance(right, str):
            right_id = right
            right_obj = self.get_edit_recipe(right)
            if right_obj is None:
                raise KeyError(f"Edit recipe not found: {right}")
        else:
            right_obj = right

        diff = diff_edit_recipes(left_obj, right_obj)
        if left_id is not None:
            diff["left_id"] = left_id
        if right_id is not None:
            diff["right_id"] = right_id
        return diff

    def diff_versions(self, version_a_id: str, version_b_id: str) -> dict[str, Any]:
        """Compute a compact metadata and optional edit-recipe diff between two versions."""
        ver_a = self.get_version(version_a_id)
        if not ver_a:
            raise KeyError(f"Version not found: {version_a_id}")
        ver_b = self.get_version(version_b_id)
        if not ver_b:
            raise KeyError(f"Version not found: {version_b_id}")

        meta_fields = ("width", "height", "format", "sha256", "generator_tag", "prompt_snapshot", "note")
        meta_changes: dict[str, dict[str, Any]] = {}
        for field in meta_fields:
            if ver_a.get(field) != ver_b.get(field):
                meta_changes[field] = {"before": ver_a.get(field), "after": ver_b.get(field)}

        recipe_a = self.get_edit_recipe(version_a_id)
        recipe_b = self.get_edit_recipe(version_b_id)
        recipe_diff: dict[str, Any] | None = None
        if recipe_a is not None or recipe_b is not None:
            recipe_diff = diff_edit_recipes(recipe_a or {}, recipe_b or {})

        return {
            "version_a_id": version_a_id,
            "version_b_id": version_b_id,
            "same_blob": ver_a["sha256"] == ver_b["sha256"],
            "metadata_changes": meta_changes,
            "recipe_diff": recipe_diff,
        }

    def blob_path_for(self, sha256: str, fmt: str) -> Path:
        ext = FORMAT_TO_EXT.get(fmt.upper(), ".bin")
        return self.db.blobs_dir / sha256[:2] / f"{sha256}{ext}"

    def store_blob(self, src_path: Path | str, fmt: str, sha256: str) -> Path:
        """Store an immutable content-addressed blob. Never overwrites an existing blob."""
        target = self.blob_path_for(sha256, fmt)
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.exists():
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
