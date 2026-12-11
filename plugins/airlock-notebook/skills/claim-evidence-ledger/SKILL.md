---
name: claim-evidence-ledger
description: Use when logging grounded claims with stance (supports|refutes|neutral|gap) and verbatim quotes via notebook_ledger. Do NOT use for quick factual Q&A or final BibTeX export.
license: MIT
metadata:
  plugin: airlock-notebook
  category: evidence-ledger
  language: id-en
  version: 1.0.0
---

# Claim-Evidence Ledger Protocol

Use this skill to maintain a persistent, auditable claim ledger (`.airlock/ledger.jsonl`) before writing thesis sections or synthesizing disputed findings.

## 1. Ledger-First Authoring Rule

Never write empirical claims in prose until their source claims exist in `.airlock/ledger.jsonl`:

1. **Read evidence first**: Locate pages via `notebook__notebook_search` + `notebook__notebook_read(view="pages")`.
2. **Record claim with verbatim anchor**:
   - Call `notebook__notebook_ledger(action="record", statement=..., citekey=..., doc_id=..., page_no=..., verbatim_quote=..., stance="supports|refutes|neutral|gap")`.
   - `notebook_ledger` automatically verifies `verbatim_quote` against indexed `pages` using normalized Levenshtein `>= 0.90` and records status (`verified`, `page_wrong`, `quote_mismatch`, or `missing_source`).
3. **Track conflicting findings explicitly**: Log opposing results with `stance="refutes"` so BAB IV Pembahasan covers conflicting literature transparently.
4. **Recover fast across turns**: Query ledger health with `notebook__notebook_ledger(action="query", status="verified")` or compact `notebook__notebook_job(action="state")`.
