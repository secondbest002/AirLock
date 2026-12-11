---
name: literature-matrix-gap
description: Use when building multi-paper literature matrices and research gap tables across 10-50 papers via notebook_matrix. Do NOT use for single-paper Q&A or citation formatting.
license: MIT
metadata:
  plugin: airlock-notebook
  category: literature-review
  language: id-en
  version: 1.0.0
---

# Literature Matrix & Gap Synthesis Protocol

Use this skill for BAB II Tinjauan Pustaka state-of-the-art tables and research gap discovery across multiple indexed papers.

## 1. Two-Phase Elicit Workflow

1. **Phase 1 — Propose & Confirm Schema (3-5 Paper Pilot)**:
   - Call `notebook__notebook_matrix(action="propose_schema", research_focus=..., sample_limit=5)`.
   - Present the proposed columns (`citekey`, `year`, `research_question`, `method`, `sample_size`, `key_findings`, `limitations`, `evidence_page`) and pilot documents to the user before bulk extraction.
2. **Phase 2 — Extract Page-Anchored Matrix**:
   - Run `notebook__notebook_matrix(action="extract", doc_ids=..., columns=..., limit=50)`.
   - If extraction exceeds the 12s WebMCP ceiling, it automatically promotes to `{ status: "working", job_id, poll_after_s }` — poll via `notebook__notebook_job(action="status", job_id=...)`.
   - Full results persist in `.airlock/matrix.csv` and `.airlock/matrix.md` without flooding chat context.
3. **Phase 3 — Gap Synthesis**:
   - Call `notebook__notebook_matrix(action="query_gaps")` to inspect fill percentages, methodological clusters, year distribution, and unanswered `GAP` cells.
   - Cross-check notable cells in full pages via `notebook__notebook_read(view="pages")` before citing them in BAB II prose.
