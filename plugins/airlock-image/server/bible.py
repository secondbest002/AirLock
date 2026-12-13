"""Character & Style Bible CRUD with Canon Anchor, 4-6 multi-angle ref validation, and Semantic Locking tokens."""

from __future__ import annotations

import json
from typing import Any

from db import ImageAirDB, new_id, utc_now

VALID_BIBLE_KINDS = frozenset({"character", "style", "product"})
MIN_RECOMMENDED_REFS = 4
MAX_RECOMMENDED_REFS = 6
STANDARD_TOKEN_KEYS = ("face", "hair", "lighting", "style", "exclusions")


def _ref_advisory(ref_ids: list[str]) -> str | None:
    count = len(ref_ids)
    if count > MAX_RECOMMENDED_REFS:
        return (
            f"Warning: {count} reference images exceed the 4-6 sweet spot; "
            "more than 6 references can cause identity/style dilution in Nano Banana 3 and GPT Image 2.6."
        )
    if 0 < count < MIN_RECOMMENDED_REFS:
        return (
            f"Tip: {count} reference(s) pinned. Adding 4-6 multi-angle references (Front/45°/90°/detail) "
            "improves consistency across long sessions."
        )
    return None


class BibleManager:
    """Manages Character, Style, and Product Bibles in `.imageair/imageair.sqlite`."""

    def __init__(self, db: ImageAirDB) -> None:
        self.db = db

    def _hydrate(self, conn: Any, row: Any) -> dict[str, Any]:
        ref_ids: list[str] = json.loads(row["ref_asset_ids_json"] or "[]")
        tokens: dict[str, Any] = json.loads(row["locked_tokens_json"] or "{}")

        canon_info = None
        if row["canon_asset_id"]:
            c = conn.execute(
                "SELECT id, title, rel_path, width, height, format FROM assets WHERE id = ?",
                (row["canon_asset_id"],),
            ).fetchone()
            if c:
                canon_info = {
                    "asset_id": c["id"],
                    "title": c["title"],
                    "rel_path": c["rel_path"],
                    "width": c["width"],
                    "height": c["height"],
                    "format": c["format"],
                }

        refs_resolved: list[dict[str, Any]] = []
        for aid in ref_ids:
            r = conn.execute(
                "SELECT id, title, rel_path, width, height, format FROM assets WHERE id = ?",
                (aid,),
            ).fetchone()
            if r:
                refs_resolved.append(
                    {
                        "asset_id": r["id"],
                        "title": r["title"],
                        "rel_path": r["rel_path"],
                        "width": r["width"],
                        "height": r["height"],
                        "format": r["format"],
                    }
                )

        dto: dict[str, Any] = {
            "bible_id": row["id"],
            "name": row["name"],
            "kind": row["kind"],
            "canon_asset_id": row["canon_asset_id"],
            "canon_asset": canon_info,
            "ref_asset_ids": ref_ids,
            "ref_count": len(ref_ids),
            "refs": refs_resolved,
            "locked_tokens": tokens,
            "updated_at": row["updated_at"],
        }
        advisory = _ref_advisory(ref_ids)
        if advisory:
            dto["advisory"] = advisory
        return dto

    def _assert_asset_exists(self, conn: Any, asset_id: str) -> None:
        row = conn.execute("SELECT 1 FROM assets WHERE id = ? AND trashed_at IS NULL", (asset_id,)).fetchone()
        if not row:
            raise KeyError(f"Active asset not found: {asset_id}")

    def list_bibles(self, *, kind: str | None = None) -> list[dict[str, Any]]:
        if kind and kind not in VALID_BIBLE_KINDS:
            raise ValueError(f"Invalid bible kind '{kind}'. Expected one of {sorted(VALID_BIBLE_KINDS)}.")
        with self.db.connect() as conn:
            if kind:
                rows = conn.execute(
                    "SELECT * FROM bibles WHERE kind = ? ORDER BY updated_at DESC, name ASC",
                    (kind,),
                ).fetchall()
            else:
                rows = conn.execute("SELECT * FROM bibles ORDER BY updated_at DESC, name ASC").fetchall()
            return [self._hydrate(conn, r) for r in rows]

    def get_bible(self, bible_id: str) -> dict[str, Any] | None:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            if not row:
                return None
            return self._hydrate(conn, row)

    def upsert_bible(
        self,
        name: str,
        *,
        kind: str = "character",
        bible_id: str | None = None,
        canon_asset_id: str | None = None,
        ref_asset_ids: list[str] | None = None,
        locked_tokens: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        clean_name = (name or "").strip()
        if not clean_name:
            raise ValueError("Bible name must be non-empty.")
        if kind not in VALID_BIBLE_KINDS:
            raise ValueError(f"Invalid bible kind '{kind}'. Expected one of {sorted(VALID_BIBLE_KINDS)}.")

        now = utc_now()
        with self.db.connect() as conn:
            if canon_asset_id:
                self._assert_asset_exists(conn, canon_asset_id)
            dedup_refs: list[str] = []
            if ref_asset_ids is not None:
                seen: set[str] = set()
                for aid in ref_asset_ids:
                    if aid not in seen:
                        self._assert_asset_exists(conn, aid)
                        seen.add(aid)
                        dedup_refs.append(aid)

            existing = None
            if bible_id:
                existing = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            if not existing:
                existing = conn.execute("SELECT * FROM bibles WHERE name = ?", (clean_name,)).fetchone()

            if existing:
                eff_id = existing["id"]
                eff_canon = canon_asset_id if canon_asset_id is not None else existing["canon_asset_id"]
                eff_refs = dedup_refs if ref_asset_ids is not None else json.loads(existing["ref_asset_ids_json"] or "[]")
                eff_tokens = (
                    locked_tokens
                    if locked_tokens is not None
                    else json.loads(existing["locked_tokens_json"] or "{}")
                )
                conn.execute(
                    """
                    UPDATE bibles
                    SET name = ?, kind = ?, canon_asset_id = ?, ref_asset_ids_json = ?,
                        locked_tokens_json = ?, updated_at = ?
                    WHERE id = ?
                    """,
                    (
                        clean_name,
                        kind,
                        eff_canon,
                        json.dumps(eff_refs),
                        json.dumps(eff_tokens),
                        now,
                        eff_id,
                    ),
                )
            else:
                eff_id = bible_id or new_id("bib")
                conn.execute(
                    """
                    INSERT INTO bibles (id, name, kind, canon_asset_id, ref_asset_ids_json, locked_tokens_json, updated_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        eff_id,
                        clean_name,
                        kind,
                        canon_asset_id,
                        json.dumps(dedup_refs),
                        json.dumps(locked_tokens or {}),
                        now,
                    ),
                )

            row = conn.execute("SELECT * FROM bibles WHERE id = ?", (eff_id,)).fetchone()
            return self._hydrate(conn, row)

    def set_canon(self, bible_id: str, canon_asset_id: str) -> dict[str, Any]:
        now = utc_now()
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            if not row:
                raise KeyError(f"Bible not found: {bible_id}")
            self._assert_asset_exists(conn, canon_asset_id)
            conn.execute(
                "UPDATE bibles SET canon_asset_id = ?, updated_at = ? WHERE id = ?",
                (canon_asset_id, now, bible_id),
            )
            conn.execute(
                "UPDATE assets SET bible_id = ?, updated_at = ? WHERE id = ?",
                (bible_id, now, canon_asset_id),
            )
            updated = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            return self._hydrate(conn, updated)

    def set_refs(self, bible_id: str, ref_asset_ids: list[str]) -> dict[str, Any]:
        now = utc_now()
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            if not row:
                raise KeyError(f"Bible not found: {bible_id}")
            dedup_refs: list[str] = []
            seen: set[str] = set()
            for aid in ref_asset_ids:
                if aid not in seen:
                    self._assert_asset_exists(conn, aid)
                    seen.add(aid)
                    dedup_refs.append(aid)
            conn.execute(
                "UPDATE bibles SET ref_asset_ids_json = ?, updated_at = ? WHERE id = ?",
                (json.dumps(dedup_refs), now, bible_id),
            )
            updated = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            return self._hydrate(conn, updated)

    def set_tokens(
        self,
        bible_id: str,
        locked_tokens: dict[str, Any],
        *,
        merge: bool = True,
    ) -> dict[str, Any]:
        if not isinstance(locked_tokens, dict):
            raise ValueError("locked_tokens must be a JSON object.")
        now = utc_now()
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            if not row:
                raise KeyError(f"Bible not found: {bible_id}")
            current = json.loads(row["locked_tokens_json"] or "{}") if merge else {}
            for k, v in locked_tokens.items():
                if v is None or v == "":
                    current.pop(k, None)
                else:
                    current[str(k)] = v
            conn.execute(
                "UPDATE bibles SET locked_tokens_json = ?, updated_at = ? WHERE id = ?",
                (json.dumps(current), now, bible_id),
            )
            updated = conn.execute("SELECT * FROM bibles WHERE id = ?", (bible_id,)).fetchone()
            return self._hydrate(conn, updated)
