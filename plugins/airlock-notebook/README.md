# NotebookAir (`airlock-notebook` v0.2.0)

Academic & thesis research domain pack (`pack=notebook`) for AirLock. Provides provenance-first PDF/DOCX/Zotero ingestion, bilingual IMRaD indexing, CrossRef/OpenAlex/arXiv discovery & retraction verification, Elicit-style literature matrices, deterministic Levenshtein quote auditing, `BAB I-V` drafting, and a sandboxed Micro-UI dashboard (`airlock-pack://`).

## Layered Runtime & Optional Extras

- **Core Lite (`<150 MB`, zero PyTorch):** `pymupdf`, `pdfplumber`, `python-docx`, `pillow`, `sqlite-vec`, `bibtexparser`, `pytest`.
- **Purgeable Extras (`uv sync --extra ...`):**
  - `lite-ocr`: `rapidocr-onnxruntime`
  - `lite-semantic`: `fastembed` + `flashrank`
  - `heavy-layout`: `docling` (Deep PDF table & layout parsing)
  - `heavy-semantic`: `sentence-transformers` (Multilingual BGE-M3 retrieval/reranking)
  - `heavy-math`: `marker-pdf` (Inline LaTeX OCR)
  - `heavy-cpu` / `heavy-cuda`: Windows CPU or CUDA 12.4 PyTorch index variants

## 8 Compound MCP Tools (WebMCP 12s Soft Ceiling)

- `notebook_sync`: `local_pdf` | `zotero` | `doi` | `status` | `list_docs` | `reindex_file` (with `ocr_fallback` & `parser_tier`).
- `notebook_search`: `scope` (`local` | `scholarly` | `both`), `preview` mode, IMRaD `section` filter, hybrid BM25/vector + OpenAlex/CrossRef/arXiv.
- `notebook_read`: `outline` | `pages` | `render_page` (supports `crop_norm`, `chunk_id` provenance bbox, and `include_base64`) | `annotations`.
- `notebook_bib`: `verify` (Local -> CrossRef -> OpenAlex + retraction gate) | `resolve` | `upsert` | `export` (`bibtex` | `apa_id` | `ieee` | `csl_json`).
- `notebook_matrix`: `propose_schema` -> `extract` (`.airlock/matrix.csv`/`.md`) -> `query_gaps`.
- `notebook_ledger`: `record` -> `query` -> `audit_draft` (Levenshtein `>= 0.90` verbatim quote gate & citation coverage).
- `notebook_doc`: `read` | `write_section` | `check_consistency` | `compile` (Pandoc `--citeproc` or `python-docx`/LaTeX fallback).
- `notebook_job`: `status` | `cancel` | `state` (`<300`-token `.airlock/research_state.json`).

## 7 Skills (`skills/`)

- `research-notebook-qa`, `pdf-visual-inspector`, `academic-fact-check`, `literature-matrix-gap`, `claim-evidence-ledger`, `thesis-chapter-drafter`, `bibliography-csl-export`.

## Testing

```bash
uv lock --directory plugins/airlock-notebook
uv run --frozen --directory plugins/airlock-notebook pytest -v
```
