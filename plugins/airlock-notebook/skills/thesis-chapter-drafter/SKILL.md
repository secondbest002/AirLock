---
name: thesis-chapter-drafter
description: Disciplined BAB I-V thesis section drafting from verified ledger claims only, enforcing outline approval, [@citekey] syntax, immediate audit_draft, and cross-chapter consistency checks.
license: MIT
metadata:
  plugin: airlock-notebook
  category: academic-writing
  language: id
  version: 1.0.0
---

# Thesis Chapter Drafter Protocol (BAB I-V)

Use this skill when drafting or revising sections of an Indonesian S1/S2 thesis (`drafts/bab1.md` ... `drafts/bab5.md`) using only grounded sources.

## 1. Strict Drafting Workflow

1. **Verify outline & ledger readiness**:
   - Inspect existing drafts with `notebook__notebook_doc(action="read", manuscript_dir="drafts")`.
   - Check verified claims using `notebook__notebook_ledger(action="query", status="verified")`; obtain user confirmation of section outline before drafting prose.
2. **Write section with canonical `[@citekey]`**:
   - Save section text via `notebook__notebook_doc(action="write_section", file_path="drafts/bab2.md", section_heading=..., content=...)`.
   - Cite every factual sentence with registered `[@citekey]` keys and exact page numbers for direct quotes.
3. **Mandatory Post-Draft Verification**:
   - Immediately run `notebook__notebook_ledger(action="audit_draft", file_path="drafts/bab2.md", threshold=0.90)` to verify quote fidelity and citation coverage.
   - Run `notebook__notebook_doc(action="check_consistency", manuscript_dir="drafts")` to check acronym definitions, `Tabel`/`Gambar` references, and BAB I Rumusan Masalah alignment with BAB V Kesimpulan.
4. **Halt on failures**: Resolve any `QUOTE_MISMATCH`, `MISSING_SOURCE`, or `RETRACTED_SOURCE` flag before advancing to the next section.
