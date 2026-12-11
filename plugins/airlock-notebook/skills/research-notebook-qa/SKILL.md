---
name: research-notebook-qa
description: Use when answering research questions or synthesizing local literature with [CiteKey, hal. N] provenance via notebook__* tools. Do NOT use for software/code tasks or BibTeX export.
license: MIT
metadata:
  plugin: airlock-notebook
  category: research
  language: id-en
  version: 2.0.0
---

# Research Notebook Q&A Protocol (NotebookAir v0.2.0)

Use this skill whenever answering research questions, synthesizing findings, or comparing arguments across indexed local literature via `notebook__*` MCP tools.

## 1. PaperQA2 Retrieval-Compose-Synthesize Sequence

Always ground every factual claim in verified full-page passages before drafting an answer:

1. **Preview search first**: Call `notebook__notebook_search(query=..., scope="local", preview=True, limit=8)` (or `scope="both"` to pair local corpus with OpenAlex/CrossRef/arXiv) to inspect candidate hits cleanly.
2. **Filter by IMRaD section when helpful**: Re-query with `section="bab_3_method"` or `section="bab_4_results"` to avoid literature-review bleed or bibliography noise.
3. **Inspect structure**: Call `notebook__notebook_read(doc_id=..., view="outline")` to verify chapters, tables, and figures.
4. **Read primary pages in full**: Call `notebook__notebook_read(doc_id=..., view="pages", start_page=..., end_page=...)` on every cited page before quoting or citing statistics.
5. **Escalate visual or scanned pages**: If text is low-confidence or table/chart-heavy, follow `pdf-visual-inspector` using `notebook__notebook_read(doc_id=..., view="render_page", page_num=..., dpi=150, chunk_id=...)`.

## 2. Mandatory Provenance Citation Format

Every claim MUST carry a citekey-and-page citation:

`[CiteKey, hal. N]` or `[Filename, hal. N]`

- Prefer canonical `bibtex_key` / `citekey` alongside the 1-based page number verified from `notebook_read(view="pages")`.
- Check `retraction_status`: if a document is flagged `retracted`, warn the user immediately and exclude it from positive evidence.
- Consult `references/citation-rules.md` and `references/claims-schema.md` via `read_skill_resource`.

## 3. Anti-Hallucination & Asynchronous Long Tasks

- If `notebook_sync` returns `{ status: "working", job_id, poll_after_s }`, poll via `notebook__notebook_job(action="status", job_id=...)`.
- Mark unsupported questions explicitly as `[GAP: tidak ditemukan di sumber terindeks]` and name the searched docs/sections.
- Record verified evidence in the ledger with `notebook__notebook_ledger(action="record", ...)` when building multi-claim answers.
