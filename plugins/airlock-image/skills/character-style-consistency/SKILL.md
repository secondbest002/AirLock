---
name: character-style-consistency
description: Use when maintaining consistent facial identity, character appearance, product silhouette, or brand visual style across multi-turn generations using ImageAir Bibles. Do NOT use for one-off unrelated concepts.
license: MIT
metadata:
  plugin: airlock-image
  category: consistency
  version: 0.1.0
---

# Character & Style Consistency Protocol

Enforce **Semantic Locking**, a single immutable **Canon Anchor**, and the **4–6 Optimal Multi-Angle References** rule via `image_bible`.

## 1. Setup Before Long Sessions
1. Create or update the Bible via `image_bible(op="upsert", name=..., kind="character|style|product")`.
2. Pin **1 Canon Anchor** via `image_bible(op="set_canon", bible_id=..., canon_asset_id=...)` — this image is NEVER re-rolled mid-session.
3. Generate or curate a **3-angle sheet** (Front / 45° / 90°) using `image_contact_sheet(op="create_turnaround")` (see `references/multi-angle-sheet.md`).
4. Pin **4–6 references** via `image_bible(op="set_refs", bible_id=..., ref_asset_ids=[...])`.
5. Lock immutable descriptors via `image_bible(op="set_tokens", locked_tokens={"face": ..., "hair": ..., "lighting": ..., "style": ..., "exclusions": ...})`.

## 2. Anti-Drift Rules During Generation
- Always pass `bible_id` to `image_prompt(op="craft")` so `face` and `hair` tokens are injected at the **very beginning** of the Subject block (Semantic Locking).
- When an output drifts, roll back or branch from the Canon Anchor rather than iterating recursively on a drifted generation (prevents generation-loss drift).

## 3. Gotchas
- **Do not exceed 6 reference images:** Attaching 7+ references dilutes attention in both Nano Banana 3 and GPT Image 2.6. If `image_bible(op="set_refs")` emits a `Warning`, prune redundant angles first.
- **Avoid recursive drift:** Never chain 5+ sequential edits without re-anchoring to the Canon Anchor.
- **Keep lighting separate from identity:** Do not bake scene-specific neon lighting into the `face` token; store reusable lighting in `lighting` or per-prompt `blocks.style_lighting`.
