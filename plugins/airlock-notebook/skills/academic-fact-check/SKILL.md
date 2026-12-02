---
name: academic-fact-check
description: End-to-end fact-checking workflow for Indonesian S1/thesis manuscripts (BAB I-V .docx) against local Zotero PDF references, verifying direct quotes, paraphrases, statistics, page numbers, and APA 7th bibliography consistency.
license: MIT
metadata:
  plugin: airlock-notebook
  category: fact-check
  language: id
  version: 1.0.0
---

# Academic Fact-Check Protocol (Skripsi / Tesis BAB I–V)

Use this skill to audit an Indonesian S1/S2 thesis manuscript (`.docx` covering BAB I–V and Daftar Pustaka) against the author's local Zotero library and indexed PDF references via AirLock Notebook.

## 1. Audit Scope (BAB I–V + Daftar Pustaka)

Verify every citation-bearing sentence and empirical claim across:

- **BAB I (Pendahuluan)**: Fenomena data lapangan, angka statistik BPS/instansi, rumusan masalah, dan gap penelitian.
- **BAB II (Tinjauan Pustaka)**: Definisi teori, kutipan langsung/tidak langsung, grand theory, penelitian terdahulu (nama penulis, tahun, sampel, metode, temuan).
- **BAB III (Metodologi Penelitian)**: Rumus statistik (Slovin, Cronbach's Alpha, regresi/SEM-PLS), skala pengukuran, dan sumber instrumen kuesioner.
- **BAB IV (Hasil & Pembahasan)**: Konsistensi angka antara teks, tabel/gambar lampiran (eskalasi ke `pdf-visual-inspector` bila berupa screenshot SPSS/SmartPLS), serta perbandingan hasil dengan penelitian terdahulu.
- **BAB V (Kesimpulan & Saran)**: Pastikan kesimpulan tidak menambahkan klaim baru yang tidak dibuktikan di BAB IV.
- **Daftar Pustaka (APA 7th)**: Cek kesesuaian 1-to-1 antara sitasi in-text dan entri Daftar Pustaka (orphan citations, uncited references, tahun/ejaan nama, format DOI/italic).

## 2. Step-by-Step Verification Workflow

1. **Extract claims & citations from `.docx`**: Identify every in-text citation `(Penulis, Tahun)` or `Penulis (Tahun)` and group by chapter (BAB I–V).
2. **Match to Zotero bibliography**: Resolve each citation against the linked Zotero bibliography table (`bibliography` + `document_bibliography_links`) or exported CSV/BibTeX (see `references/zotero-csv-mapping.md`).
3. **Locate & read primary PDF pages**:
   - Call `notebook__notebook_search` to locate the exact passage in the linked PDF.
   - Call `notebook__notebook_read_pages` to read the full source page(s).
   - For scanned PDFs, tables, or statistical figures, invoke `pdf-visual-inspector`.
4. **Grade each claim using the GemNote Rubric**: Assign a verdict (`VERIFIED`, `PARAPHRASE_DRIFT`, `QUOTE_MISMATCH`, `STAT_MISMATCH`, `PAGE_WRONG`, `MISSING_SOURCE`, `APA_ERROR`) following `references/gemnote-rubric.md`.
5. **Produce actionable audit report**: Present a chapter-by-chapter findings table with exact `.docx` excerpt, source `[Filename, hal. N]`, verdict, severity (`CRITICAL | MAJOR | MINOR`), and concrete revision wording.

## 3. Hard Academic Integrity Rules

- **Zero fabricated fixes**: Never invent a replacement citation or page number from memory; if a source PDF is missing from the local library, mark `MISSING_SOURCE (GAP)`.
- **Preserve Indonesian academic conventions**: Distinguish `(Penulis, 2023, hlm. 45)` for direct quotes vs. `(Penulis, 2023)` for paraphrases, and flag secondary citations (`dalam ...`) that lack primary PDF verification.

## 4. Bundled References

Load via `read_skill_resource("academic-fact-check", path)`:
- `references/gemnote-rubric.md` — Claim grading rubric, severity tiers, and APA 7th checklist.
- `references/zotero-csv-mapping.md` — Zotero CSV/BibTeX/SQLite field mapping to APA 7th and 4-stage PDF linking rules.
