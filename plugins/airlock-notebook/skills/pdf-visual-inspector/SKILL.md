---
name: pdf-visual-inspector
description: Visual triage and inspection protocol for PDF charts, equations, multi-column tables, scanned pages, and workspace .jpg/.png images using notebook__notebook_render_page and delegate_local_agent(image_paths=[...]).
license: MIT
metadata:
  plugin: airlock-notebook
  category: vision-triage
  language: id-en
  version: 1.0.0
---

# PDF Visual Inspector Protocol

Use this skill whenever text extraction (`notebook__notebook_read_pages`) is insufficient, corrupted, or loses layout semantics—such as charts, statistical plots, mathematical equations, multi-column tables, scanned pages, or standalone `.jpg`/`.png` figures in the workspace.

## 1. Visual Triage Triggers

Escalate from text reading to visual rendering whenever ANY of the following occurs:

1. **Charts & Diagrams**: Bar/line/scatter plots, ROC curves, SEM/PLS path diagrams, flowcharts, or heatmaps where values exist only visually.
2. **Mathematical Equations**: Broken symbols, missing superscripts/subscripts, Greek letters rendered as mojibake, or unparsed matrices.
3. **Multi-Column Tables**: Column alignment shifts, merged headers, or numeric cells colliding into a single line in extracted text.
4. **Scanned / Low-Text Pages**: Pages flagged as `tier1_ocr`, pages with high `img_coverage`, or pages containing replacement characters (`\ufffd`).
5. **Workspace Images**: Standalone `.jpg`, `.jpeg`, `.png`, or `.webp` figures (e.g., SPSS/SmartPLS output screenshots, lab photos, scanned appendices).

Consult `references/visual-triage-checklist.md` for DPI selection and verification checks.

## 2. Execution Workflow

1. **Render target PDF page(s)**:
   - Call `notebook__notebook_render_page(doc_id=..., page_num=..., dpi=120)` for standard diagrams/tables (or `dpi=150` max, pairing with `crop_norm=[x0, y0, x1, y1]` to zoom tightly into dense small-font tables, mathematical derivations, or low-contrast scans).
   - Render only the specific pages needed (typically 1–3 pages per batch) to conserve tokens and disk space.
2. **Inspect via Vision-Capable Local Agent**:
   - Call `delegate_local_agent(action="start", mode="read_only", goal=..., image_paths=[rendered_image_path, ...])` (using the returned `.webp` or `.png` `image_path`) with a focused extraction prompt specifying exact fields to transcribe (e.g., axis labels, legend entries, table headers + row values, equation symbols, p-values, R²).
   - For standalone workspace `.jpg`/`.png`/`.webp` files, pass their relative workspace path directly in `image_paths=[...]`.
3. **Cross-Check & Cite**:
   - Cross-check visually transcribed numbers against surrounding body text from `notebook__notebook_read_pages`.
   - Cite visually verified facts as `[Filename, hal. N (visual)]` (or `[ImageName.png (visual)]` for standalone images).
   - If a number or label remains blurry even after `dpi=150` + targeted `crop_norm`, report it as `[UNREADABLE: ...]` instead of guessing.

## 3. Bundled References

Load via `read_skill_resource("pdf-visual-inspector", path)`:
- `references/visual-triage-checklist.md` — DPI guidelines, table/equation transcription rules, and quality gates.
