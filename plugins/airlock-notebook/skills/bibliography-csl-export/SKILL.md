---
name: bibliography-csl-export
description: Use when normalizing BibTeX citekeys, verifying DOIs/retractions, or exporting APA 7th/IEEE/BibTeX via notebook_bib and notebook_doc. Do NOT use for content Q&A or literature synthesis.
license: MIT
metadata:
  plugin: airlock-notebook
  category: bibliography
  language: id-en
  version: 1.0.0
---

# Bibliography Verification & CSL Compilation Protocol

Use this skill when synchronizing Zotero/BibTeX libraries, resolving DOIs, auditing retractions, or compiling final thesis manuscripts.

## 1. Verification & Sync Pipeline

1. **Ingest bibliography metadata**:
   - Run `notebook__notebook_sync(mode="zotero", zotero_source="local_api")` (or pass a workspace-relative `.bib`/`.csv` path), or ingest individual works via `notebook__notebook_sync(mode="doi", doi="10.xxxx/...")`.
2. **Two-stage verification & retraction check**:
   - Run `notebook__notebook_bib(action="verify", doi=..., citekey=...)` before citing high-stakes papers so CrossRef + OpenAlex check retraction notices and metadata accuracy.
   - Canonical citekeys follow Better BibTeX conventions (`<surname><year><keyword>`).
3. **Export Bibliography & Compile Manuscript**:
   - Export formatted Daftar Pustaka using `notebook__notebook_bib(action="export", format="apa_id|ieee|bibtex|csl_json", output_path=...)`.
   - Compile `drafts/` to `.docx` or `.tex` via `notebook__notebook_doc(action="compile", output_format="docx", csl_style="apa_id", output_path="exports/skripsi.docx")` (uses Pandoc `--citeproc` when available, with automatic `python-docx`/LaTeX fallback).
