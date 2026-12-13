---
name: visual-curation-contact-sheet
description: Use when deduplicating image batches, assembling role-tagged reference contact sheets, drawing visual markup overlays for localized edits, or auditing before/after versions side-by-side in ImageAir.
license: MIT
metadata:
  plugin: airlock-image
  category: curation
  version: 0.1.0
---

# Visual Curation, Contact Sheets & Visual Markup Workflow

Use this token-efficient curation loop to keep reference uploads clean and edits surgical.

## 1. Deduplicate & Triage First
1. Run `image_library(op="dedup", max_distance=8)` to cluster near-identical generations via `ImageHash`.
2. Inspect candidates via `image_library(op="preview", asset_id=..., max_px=512)` (adaptive thumbnail `<= 75 KB`) instead of loading raw multi-megabyte originals.
3. Move rejects to reversible trash with `image_versions(op="trash", asset_id=...)`.

## 2. Role-Tagged Contact Sheets
- Combine up to 9 references into a single clean upload via `image_contact_sheet(op="create_grid", grid="2x2"|"3x2"|"3x3", asset_ids=[...], roles=["SUBJECT", "OUTFIT", "LIGHTING", "BACKGROUND"])`.
- Every cell receives a crisp corner badge (`[1: SUBJECT]`, `[2: OUTFIT]`, ...) so both Nano Banana 3 and GPT Image 2.6 resolve role assignments unambiguously.

## 3. Non-Destructive Visual Markup & Side-by-Side Audit
- For localized edits, call `image_contact_sheet(op="add_markup", asset_id=..., annotations=[{"type": "circle"|"arrow"|"box"|"callout", ...}])` to render overlays on a **separate copy** (never mutating the original).
- After ingesting the new generation (`image_ingest(op="bind_to_prompt")`), always run `image_contact_sheet(op="compare_side_by_side", asset_ids=[orig_id, new_id], roles=["BEFORE", "AFTER"])` to audit fidelity before advancing or handing off.

## 4. Gotchas
- **Always tell the generator to erase markup:** When uploading a Visual Markup image, explicitly state in `Exact Constraints` that dashed circles, arrows, and callout labels must NOT appear in the final rendered image.
- **Do not composite SVG directly:** Convert or rasterize vector icons before placing them into a raster contact sheet.
