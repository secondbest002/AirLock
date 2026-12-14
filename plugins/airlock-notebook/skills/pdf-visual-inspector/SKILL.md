---
name: pdf-visual-inspector
description: Use when inspecting PDF charts, equations, multi-column tables, or scanned pages via notebook_read(view="render_page"). Do NOT use for clean searchable text PDFs.
license: MIT
metadata:
  plugin: airlock-notebook
  category: vision-triage
  language: id-en
  version: 2.0.0
---

# PDF Visual Inspector Protocol (NotebookAir v0.2.0)

Use this skill whenever `notebook__notebook_read(view="pages")` text is insufficient, corrupted, or loses layout semantics across charts, equations, multi-column tables, or scanned pages.

## 1. Visual Triage Triggers

Escalate to visual rendering whenever:
1. Charts, ROC curves, SEM/PLS path diagrams, or heatmaps hold values only visually.
2. Equations contain broken Unicode symbols, missing exponents, or matrix distortions.
3. Multi-column tables collapse columns into unreadable lines.
4. Pages have `low_text=1` or mojibake replacement characters.
5. Zotero/reader highlights need visual verification via `notebook__notebook_read(doc_id=..., view="annotations")`.

Consult `references/visual-triage-checklist.md` for DPI and verification checklists.

## 2. Execution Workflow

1. **Render page or provenance crop**:
   - Call `notebook__notebook_read(doc_id=..., view="render_page", page_num=..., dpi=120)` for full-page diagrams, or pass `crop_norm=[x0, y0, x1, y1]` / `chunk_id=...` with `dpi=150` to crop directly around `chunk_provenance.bbox_json`.
   - When returning preview images to UI widgets, keep `include_base64=False` for agent tool calls so context remains lean (pass `image_path` instead).
2. **Inspect via Vision Client**:
   - Inspect `rendered_image_path` directly with a vision-capable client or subagent (or set `include_base64=True` / enable `webmcp_allow_image_content` if required) and transcribe headers, numerical cells, axes, p-values, and R² verbatim.
3. **Cross-Check & Cite**:
   - Verify transcribed values against body text from `notebook__notebook_read(view="pages")`.
   - Cite visually confirmed facts as `[CiteKey, hal. N (visual)]` and report unclear scans as `[UNREADABLE: ...]` instead of guessing.
