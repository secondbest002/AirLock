---
name: research-notebook-qa
description: Grounded Q&A and evidence synthesis over local PDF/DOCX research notebooks using AirLock Notebook MCP tools with mandatory [Filename, hal. N] citations and anti-hallucination claims.yml / GAP tracking.
license: MIT
metadata:
  plugin: airlock-notebook
  category: research
  language: id-en
  version: 1.0.0
---

# Research Notebook Q&A Protocol

Use this skill whenever answering questions, synthesizing literature, extracting findings, or comparing arguments across indexed local documents via the `notebook__*` MCP tools.

## 1. Mandatory Retrieval Sequence (No Speculative Answering)

Always ground every factual claim in retrieved notebook pages before drafting an answer:

1. **Search first**: Call `notebook__notebook_search(query=..., limit=8)` (hybrid FTS5 + semantic RRF when available) to locate candidate documents and pages.
2. **Inspect structure**: For long PDFs, theses, or monographs, call `notebook__notebook_outline(doc_id=...)` to verify chapter/section boundaries and locate relevant page ranges.
3. **Read primary pages in full**: Call `notebook__notebook_read_pages(doc_id=..., start_page=..., end_page=...)` on every cited page before quoting, paraphrasing, or extracting numbers. Never cite from a search snippet alone.
4. **Escalate visual pages**: If a retrieved page contains garbled text, equations, charts, or multi-column tables, switch to the `pdf-visual-inspector` skill (`notebook__notebook_render_page` + `delegate_local_agent`).

## 2. Mandatory Citation Format

Every factual statement, statistic, definition, or paraphrase MUST carry an inline page-level citation in the exact format:

`[Filename, hal. N]` or `[Filename, hal. N-M]`

- Use the exact document filename (without raw drive letters or container paths) and the 1-based PDF/document page number returned by `notebook__notebook_read_pages`.
- For multi-source synthesis, attach a citation to each distinct claim rather than pooling citations at the end of a paragraph.
- Consult `references/citation-rules.md` for edge cases (page numbering offsets, Roman frontmatter, multi-author works, and direct vs. indirect quotes).

## 3. Anti-Hallucination & `claims.yml` / GAP Protocol

Never fill missing evidence from parametric memory:

- **Explicit `GAP` marking**: If the indexed notebook does not contain evidence for a sub-question, state `[GAP: tidak ditemukan di sumber terindeks]` and specify which document, chapter, or page range was searched.
- **Structured `claims.yml` ledger**: For multi-document literature reviews, methodology comparisons, or formal research memos, record verified claims in a structured ledger following `references/claims-schema.md` (capturing `claim_id`, `statement`, `status` (`verified | partial | contradicted | gap`), `citations`, and `verbatim_quote`).
- **Conflict transparency**: When two sources disagree (e.g., different sample sizes, definitions, or empirical effects), report both positions side-by-side with their respective `[Filename, hal. N]` citations instead of silently averaging or picking one.

## 4. Bundled References

Load via `read_skill_resource("research-notebook-qa", path)` when needed:
- `references/citation-rules.md` — Exact `[Filename, hal. N]` formatting, quote rules, and Roman/Arabic page alignment.
- `references/claims-schema.md` — YAML schema and example for anti-hallucination `claims.yml` ledgers and GAP tracking.
