"""Active Prompt Queue and SOTA multi-generator prompt compiler (Nano Banana 3 & GPT Image 2.6)."""

from __future__ import annotations

import json
from typing import Any

from bible import BibleManager
from db import ImageAirDB, new_id, utc_now

VALID_GENERATORS = frozenset({"nano-banana-3", "gpt-image-2.6"})
VALID_JOB_MODES = frozenset({"create", "edit", "cutout", "upscale"})


def _fmt_list_or_str(val: Any) -> str:
    if val is None:
        return ""
    if isinstance(val, list):
        return ", ".join(str(x).strip() for x in val if str(x).strip())
    return str(val).strip()


def _build_semantic_lock_prefix(tokens: dict[str, Any]) -> str:
    parts: list[str] = []
    for key in ("face", "hair"):
        val = _fmt_list_or_str(tokens.get(key))
        if val:
            parts.append(f"{key.title()}: {val}")
    return "; ".join(parts)


def _normalize_blocks(blocks: dict[str, Any] | None) -> dict[str, Any]:
    """Normalize UI block aliases (`subject`, `change`, `preserve`) into canonical compiler keys."""
    eff = dict(blocks or {})
    if not _fmt_list_or_str(eff.get("subject_action")) and _fmt_list_or_str(eff.get("subject")):
        eff["subject_action"] = eff["subject"]
    if not eff.get("change_preserve"):
        has_change = bool(_fmt_list_or_str(eff.get("change")))
        has_preserve = bool(_fmt_list_or_str(eff.get("preserve")))
        if has_change or has_preserve:
            eff["change_preserve"] = {
                "change": _fmt_list_or_str(eff.get("change")),
                "preserve": _fmt_list_or_str(eff.get("preserve")),
            }
    return eff


def compile_nano_banana_3(
    *,
    job_mode: str,
    blocks: dict[str, Any],
    bible: dict[str, Any] | None = None,
    reference_roles: list[str] | None = None,
) -> str:
    """Compile a Job-first 6-block brief calibrated for Google Gemini Web (Nano Banana 3)."""
    blocks = _normalize_blocks(blocks)
    tokens = (bible or {}).get("locked_tokens") or {}
    job_verb = {
        "create": "Create",
        "edit": "Edit",
        "cutout": "Cutout (isolated transparent-ready subject)",
        "upscale": "Upscale & refine detail",
    }.get(job_mode, "Create")

    purpose = _fmt_list_or_str(blocks.get("purpose")) or f"{job_verb} a clean, high-fidelity visual asset."
    subject = _fmt_list_or_str(blocks.get("subject_action"))
    lock_prefix = _build_semantic_lock_prefix(tokens)
    if lock_prefix:
        subject = f"[LOCKED IDENTITY — {lock_prefix}] {subject}".strip()

    scene = _fmt_list_or_str(blocks.get("scene"))
    camera = _fmt_list_or_str(blocks.get("camera_framing"))

    style_parts = [
        _fmt_list_or_str(blocks.get("style_lighting")),
        f"Style: {_fmt_list_or_str(tokens.get('style'))}" if tokens.get("style") else "",
        f"Lighting: {_fmt_list_or_str(tokens.get('lighting'))}" if tokens.get("lighting") else "",
    ]
    style_lighting = "; ".join(p for p in style_parts if p)

    constraint_parts: list[str] = []
    if blocks.get("exact_text"):
        constraint_parts.append(f'Exact text: "{blocks["exact_text"]}"')
    if blocks.get("hex_colors"):
        constraint_parts.append(f"Palette: {_fmt_list_or_str(blocks['hex_colors'])}")
    if blocks.get("font"):
        constraint_parts.append(f"Typography: {blocks['font']}")
    if blocks.get("change_preserve"):
        cp = blocks["change_preserve"]
        if isinstance(cp, dict):
            cp_parts: list[str] = []
            if _fmt_list_or_str(cp.get("change")):
                cp_parts.append(f"Change: {_fmt_list_or_str(cp.get('change'))}")
            if _fmt_list_or_str(cp.get("preserve")):
                cp_parts.append(f"Preserve: {_fmt_list_or_str(cp.get('preserve'))}")
            if cp_parts:
                constraint_parts.append("; ".join(cp_parts))
        else:
            constraint_parts.append(f"Change/Preserve: {_fmt_list_or_str(cp)}")
    if blocks.get("constraints"):
        constraint_parts.append(_fmt_list_or_str(blocks["constraints"]))
    if reference_roles:
        constraint_parts.append("Reference roles: " + ", ".join(reference_roles))
    if tokens.get("exclusions"):
        constraint_parts.append(f"Avoid: {_fmt_list_or_str(tokens['exclusions'])}")

    lines = [
        f"JOB: {job_verb}",
        f"1. Purpose: {purpose}",
        f"2. Subject & Action: {subject or 'Primary subject as specified in attached reference.'}",
    ]
    if scene:
        lines.append(f"3. Scene: {scene}")
    if camera:
        lines.append(f"4. Camera & Framing: {camera}")
    if style_lighting:
        lines.append(f"5. Style & Lighting: {style_lighting}")
    if constraint_parts:
        lines.append("6. Exact Constraints: " + " | ".join(constraint_parts))
    return "\n".join(lines)


def compile_gpt_image_2_6(
    *,
    job_mode: str,
    blocks: dict[str, Any],
    bible: dict[str, Any] | None = None,
    reference_roles: list[str] | None = None,
) -> str:
    """Compile a labeled-section brief with Change+Preserve pairs calibrated for GPT Image 2.6."""
    blocks = _normalize_blocks(blocks)
    tokens = (bible or {}).get("locked_tokens") or {}
    image_type = _fmt_list_or_str(blocks.get("image_type") or blocks.get("purpose"))
    if blocks.get("photorealistic") and "photorealistic" not in image_type.lower():
        image_type = f"Photorealistic real photograph. {image_type}".strip()
    if not image_type:
        image_type = f"{job_mode.title()} visual asset"

    scene = _fmt_list_or_str(blocks.get("scene"))
    subject = _fmt_list_or_str(blocks.get("subject_action"))
    lock_prefix = _build_semantic_lock_prefix(tokens)
    if lock_prefix:
        subject = f"{lock_prefix}. {subject}".strip()

    style_parts = [
        _fmt_list_or_str(blocks.get("style_lighting")),
        _fmt_list_or_str(tokens.get("style")),
        _fmt_list_or_str(tokens.get("lighting")),
    ]
    style_str = "; ".join(p for p in style_parts if p)

    sections = [f"Image Type: {image_type}"]
    if scene:
        sections.append(f"Scene: {scene}")
    sections.append(f"Subject & Visible Details: {subject or 'Match attached primary reference.'}")
    if style_str:
        sections.append(f"Style & Lighting: {style_str}")
    if blocks.get("camera_framing"):
        sections.append(f"Framing & Camera: {_fmt_list_or_str(blocks['camera_framing'])}")

    # Golden rule for GPT Image 2.6 edits: explicit Change + Preserve pair
    cp = blocks.get("change_preserve")
    if job_mode == "edit" or cp:
        if isinstance(cp, dict):
            change_txt = _fmt_list_or_str(cp.get("change")) or "Apply requested local edit."
            preserve_txt = _fmt_list_or_str(cp.get("preserve")) or "Preserve identity, pose, lighting, and framing."
            sections.append(f"Change: {change_txt}\nPreserve: {preserve_txt}")
        elif cp:
            sections.append(f"Change & Preserve: {_fmt_list_or_str(cp)}")
        else:
            sections.append(
                "Change: Apply the specified modification cleanly.\n"
                "Preserve: Keep subject facial identity, proportions, camera angle, and background unchanged."
            )

    if reference_roles:
        sections.append("Reference Roles:\n" + "\n".join(f"- {r}" for r in reference_roles))
    if blocks.get("exact_text"):
        sections.append(f'Exact Text: "{blocks["exact_text"]}"')

    exclusions = [
        _fmt_list_or_str(blocks.get("constraints")),
        _fmt_list_or_str(tokens.get("exclusions")),
    ]
    excl_str = "; ".join(e for e in exclusions if e)
    if excl_str:
        sections.append(f"Exclusions: {excl_str}")

    return "\n\n".join(sections)


class PromptStudio:
    """Manages active prompt state, multi-generator compilation, and copy-ready handoff."""

    def __init__(self, db: ImageAirDB, bibles: BibleManager | None = None) -> None:
        self.db = db
        self.bibles = bibles or BibleManager(db)

    def _row_to_dto(self, row: Any) -> dict[str, Any]:
        return {
            "prompt_id": row["id"],
            "target_generator": row["target_generator"],
            "job_mode": row["job_mode"],
            "bible_id": row["bible_id"],
            "contact_sheet_id": row["contact_sheet_id"],
            "blocks": json.loads(row["blocks_json"] or "{}"),
            "compiled_text": row["compiled_text"],
            "is_active": bool(row["is_active"]),
            "auto_bind_next": bool(row["auto_bind_next"]),
            "created_at": row["created_at"],
        }

    def craft(
        self,
        *,
        target_generator: str = "nano-banana-3",
        job_mode: str = "create",
        blocks: dict[str, Any] | None = None,
        bible_id: str | None = None,
        contact_sheet_id: str | None = None,
        reference_roles: list[str] | None = None,
        set_active: bool = True,
        auto_bind_next: bool = True,
    ) -> dict[str, Any]:
        if target_generator not in VALID_GENERATORS:
            raise ValueError(f"Unsupported generator '{target_generator}'. Expected {sorted(VALID_GENERATORS)}.")
        if job_mode not in VALID_JOB_MODES:
            raise ValueError(f"Unsupported job_mode '{job_mode}'. Expected {sorted(VALID_JOB_MODES)}.")

        bible = self.bibles.get_bible(bible_id) if bible_id else None
        if bible_id and not bible:
            raise KeyError(f"Bible not found: {bible_id}")

        eff_blocks = _normalize_blocks(blocks)
        if reference_roles:
            eff_blocks["reference_roles"] = list(reference_roles)

        if target_generator == "nano-banana-3":
            compiled = compile_nano_banana_3(
                job_mode=job_mode,
                blocks=eff_blocks,
                bible=bible,
                reference_roles=reference_roles,
            )
        else:
            compiled = compile_gpt_image_2_6(
                job_mode=job_mode,
                blocks=eff_blocks,
                bible=bible,
                reference_roles=reference_roles,
            )

        pid = new_id("prm")
        now = utc_now()
        with self.db.connect() as conn:
            if set_active:
                conn.execute("UPDATE prompts SET is_active = 0 WHERE is_active = 1")
            conn.execute(
                """
                INSERT INTO prompts (
                    id, target_generator, job_mode, bible_id, contact_sheet_id,
                    blocks_json, compiled_text, is_active, auto_bind_next, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    pid,
                    target_generator,
                    job_mode,
                    bible_id,
                    contact_sheet_id,
                    json.dumps(eff_blocks),
                    compiled,
                    1 if set_active else 0,
                    1 if auto_bind_next else 0,
                    now,
                ),
            )
            row = conn.execute("SELECT * FROM prompts WHERE id = ?", (pid,)).fetchone()
        return self._row_to_dto(row)

    def set_active(self, prompt_id: str, *, auto_bind_next: bool | None = None) -> dict[str, Any]:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM prompts WHERE id = ?", (prompt_id,)).fetchone()
            if not row:
                raise KeyError(f"Prompt not found: {prompt_id}")
            conn.execute("UPDATE prompts SET is_active = 0 WHERE is_active = 1")
            if auto_bind_next is None:
                conn.execute("UPDATE prompts SET is_active = 1 WHERE id = ?", (prompt_id,))
            else:
                conn.execute(
                    "UPDATE prompts SET is_active = 1, auto_bind_next = ? WHERE id = ?",
                    (1 if auto_bind_next else 0, prompt_id),
                )
            updated = conn.execute("SELECT * FROM prompts WHERE id = ?", (prompt_id,)).fetchone()
        return self._row_to_dto(updated)

    def get_active(self) -> dict[str, Any] | None:
        with self.db.connect() as conn:
            row = conn.execute(
                "SELECT * FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
            ).fetchone()
        return self._row_to_dto(row) if row else None

    def list_history(
        self,
        *,
        limit: int = 20,
        target_generator: str | None = None,
    ) -> list[dict[str, Any]]:
        with self.db.connect() as conn:
            if target_generator:
                rows = conn.execute(
                    "SELECT * FROM prompts WHERE target_generator = ? ORDER BY created_at DESC LIMIT ?",
                    (target_generator, limit),
                ).fetchall()
            else:
                rows = conn.execute(
                    "SELECT * FROM prompts ORDER BY created_at DESC LIMIT ?",
                    (limit,),
                ).fetchall()
        return [self._row_to_dto(r) for r in rows]

    def copy_ready(self, prompt_id: str | None = None) -> dict[str, Any]:
        """Return clean copy-ready prompt string plus ordered reference upload instructions."""
        with self.db.connect() as conn:
            if prompt_id:
                row = conn.execute("SELECT * FROM prompts WHERE id = ?", (prompt_id,)).fetchone()
            else:
                row = conn.execute(
                    "SELECT * FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
                ).fetchone()
        if not row:
            raise KeyError("No prompt found (specify prompt_id or craft an active prompt first).")

        dto = self._row_to_dto(row)
        uploads: list[dict[str, str]] = []
        if dto["bible_id"]:
            bible = self.bibles.get_bible(dto["bible_id"])
            if bible:
                if bible.get("canon_asset"):
                    uploads.append(
                        {
                            "role": "CANON_ANCHOR",
                            "asset_id": bible["canon_asset"]["asset_id"],
                            "rel_path": bible["canon_asset"]["rel_path"],
                        }
                    )
                ref_num = 1
                for ref in bible.get("refs") or []:
                    if bible.get("canon_asset") and ref["asset_id"] == bible["canon_asset"]["asset_id"]:
                        continue
                    uploads.append(
                        {
                            "role": f"BIBLE_REF_{ref_num}",
                            "asset_id": ref["asset_id"],
                            "rel_path": ref["rel_path"],
                        }
                    )
                    ref_num += 1

        if dto["contact_sheet_id"]:
            uploads.append(
                {
                    "role": "CONTACT_SHEET",
                    "asset_id": dto["contact_sheet_id"],
                    "rel_path": dto["contact_sheet_id"],
                }
            )

        return {
            "prompt_id": dto["prompt_id"],
            "target_generator": dto["target_generator"],
            "job_mode": dto["job_mode"],
            "auto_bind_next": dto["auto_bind_next"],
            "prompt_text": dto["compiled_text"],
            "upload_references": uploads,
        }
