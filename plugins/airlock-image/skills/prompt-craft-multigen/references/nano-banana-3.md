# Nano Banana 3 Prompt Reference (Late-2026)

## Job-First 6-Block Brief
Always open with the job verb (`Create`, `Edit`, `Cutout`, `Upscale`):
1. **Purpose:** End-use context (editorial portrait, transparent cutout sticker, UI icon, concept frame).
2. **Subject & Action:** Place locked identity tokens (`[LOCKED IDENTITY — Face: ...; Hair: ...]`) at the very start, followed by pose, expression, and action.
3. **Scene:** Environment, props, foreground/background depth.
4. **Camera & Framing:** Focal length (`35mm`, `85mm`), shot scale (`medium close-up`, `full-body`), camera height, depth of field.
5. **Style & Lighting:** Material realism, color temperature, key/rim light direction.
6. **Exact Constraints:**
   - Exact typography inside double quotes (`"STUDIO 01"`), font family/weight (`geometric sans-serif, bold`).
   - Exact `#HEX` colors (`#111111`, `#F5F5F5`).
   - Numbered Contact Sheet role references (`[1: SUBJECT]`, `[2: OUTFIT]`, `[3: LIGHTING]`, `[4: BACKGROUND]`).

## Cutout, Layer & Visual Markup Tips
- **Cutout / Transparent-ready:** Request solid uniform matte background (`#00FF00` or `#FFFFFF` high-contrast backdrop) with crisp subject edges, then run `image_process(op="export_preset", preset="transparent-cutout")`.
- **Visual Markup Edits:** Attach the marked-up copy from `image_contact_sheet(op="add_markup")` and reference each numbered callout (`Apply edits inside dashed red circle 1; remove the marked object in box 2; erase all markup lines in the final output`).
- **8K Upscale:** Use `job_mode="upscale"` with explicit instruction to preserve fine facial features, fabric weave, and typography without hallucinating new details.
