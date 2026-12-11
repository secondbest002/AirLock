---
name: academic-fact-check
description: Use when auditing thesis (BAB I-V) citations, statistics, and verbatim quotes via notebook_bib(verify) and notebook_ledger(audit_draft). Do NOT use for initial Q&A or drafting new chapters.
license: MIT
metadata:
  plugin: airlock-notebook
  category: fact-check
  language: id
  version: 2.0.0
---

# Academic Fact-Check Protocol (Skripsi / Tesis BAB I-V)

Use this skill to audit an Indonesian thesis draft (`BAB I-V`) against local PDFs and CrossRef/OpenAlex metadata via NotebookAir v0.2.0.

## 1. Integrated Audit Pipeline

1. **Manuscript & Bibliography Verification**:
   - Read draft chapters using `notebook__notebook_doc(action="read", file_path=...)`.
   - Verify DOI validity and retraction status via `notebook__notebook_bib(action="verify", doi=..., citekey=...)`.
2. **Deterministic Verbatim Quote & Coverage Audit**:
   - Run `notebook__notebook_ledger(action="audit_draft", file_path=..., threshold=0.90, verify_online_dois=True)`.
   - Inspect returned `citekey_findings` (`VERIFIED`, `MISSING_SOURCE`, `RETRACTED_SOURCE`) and `quote_findings` (`VERIFIED`, `PAGE_WRONG`, `QUOTE_MISMATCH`).
3. **Cross-Chapter Consistency Gate**:
   - Run `notebook__notebook_doc(action="check_consistency", manuscript_dir="drafts")` to catch undefined acronyms, broken Tabel/Gambar references, RQ vs Conclusion gaps, and unregistered `[@citekey]` tags.
4. **Full-Page & Visual Confirmation**:
   - Verify statistical claims (`N`, `p-value`, `R²`, `beta`) using `notebook__notebook_read(view="pages")` or `pdf-visual-inspector` when extracted text is ambiguous.

## 2. Hard Integrity Rules

- Apply verdicts from `references/gemnote-rubric.md` and field mappings from `references/zotero-csv-mapping.md`.
- Never fabricate DOIs, quotes, or page numbers; report missing primary PDFs explicitly as `MISSING_SOURCE (GAP)`.
