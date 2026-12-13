---
name: prompt-craft-multigen
description: Use when crafting, refining, or compiling image generation or editing prompts for Google Gemini Web (Nano Banana 3) or OpenAI ChatGPT (GPT Image 2.6) via ImageAir. Do NOT use for general coding or non-visual tasks.
license: MIT
metadata:
  plugin: airlock-image
  category: prompt-craft
  version: 0.1.0
---

# Multi-Generator Prompt Craft (Nano Banana 3 & GPT Image 2.6)

Use this playbook before calling `image_prompt(op="craft")` to produce generator-calibrated prompts with zero drift and clean copy-ready handoff.

## 1. Choose Generator & Structure
- **Nano Banana 3 (Google Gemini Web):** Use **Job-first** (`Create` / `Edit` / `Cutout` / `Upscale`) followed by the **6-Block Brief** (`Purpose → Subject & Action → Scene → Camera & Framing → Style & Lighting → Exact Constraints`). Read `references/nano-banana-3.md` for HEX/font rules, layer decomposition, and 8K upscale syntax.
- **GPT Image 2.6 (OpenAI ChatGPT):** Use **Labeled Sections** (`Image Type`, `Scene`, `Subject & Visible Details`, `Change` + `Preserve`, `Reference Roles`, `Exact Text`, `Exclusions`). Read `references/gpt-image-2-6.md` for photorealistic portrait phrasing and numbered reference role assignment.

## 2. Standard Workflow
1. If working on a recurring character, style, or product, load its Bible first via `image_bible(op="get", bible_id=...)`.
2. Call `image_prompt(op="craft", target_generator=..., job_mode=..., bible_id=..., blocks=..., reference_roles=..., set_active=True, auto_bind_next=True)`.
3. Call `image_prompt(op="copy_ready")` to get the clean prompt string plus the ordered `upload_references` list (`CANON_ANCHOR`, `BIBLE_REF_*`, `CONTACT_SHEET`).
4. Instruct the user to paste the prompt and upload the listed references in order; once they download/copy the result, `image_ingest` automatically stages and binds it to the Active Prompt.

## 3. Gotchas
- **Never omit `Preserve` on edits:** In GPT Image 2.6, stating only what to change causes unintended facial, lighting, or background drift. Always pair every `Change` with an explicit `Preserve`.
- **Quote exact text literally:** Wrap every requested word/logo in double quotes (`"AIRLOCK"`) and specify font weight/style and `#HEX` palette when precision matters.
- **Do not overload negative prompts:** Put concrete visual exclusions in `Exact Constraints` / `Exclusions` (e.g., `no watermark, no plastic skin, no extra fingers`) instead of long generic negative keyword dumps.
- **Photorealistic human portraits:** In GPT Image 2.6, explicitly include `"photorealistic, real photograph"` in `Image Type` to avoid painterly/CGI defaults.
