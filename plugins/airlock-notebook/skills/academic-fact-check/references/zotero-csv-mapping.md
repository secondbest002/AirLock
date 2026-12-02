# Zotero CSV / BibTeX / SQLite Field Mapping

Use this mapping when reconciling thesis citations against Zotero exports (`enrichment/zotero.py`) and generating APA 7th entries.

## 1. Zotero CSV Columns to `bibliography` Table

| Zotero CSV Column | `bibliography` Column | APA 7th Role |
| :--- | :--- | :--- |
| `Key` | `zotero_key` | Stable unique Zotero item key |
| `Item Type` | `item_type` | `journalArticle`, `book`, `thesis`, `conferencePaper` |
| `Author` (`;` separated) | `authors_json` | In-text surname(s) & Daftar Pustaka author list |
| `Publication Year` / `Date` | `year` | `(Year)` in-text and reference list |
| `Title` | `title` | Sentence-case article/book title |
| `Publication Title` | `container_title` | Italicized journal or conference title |
| `Volume` / `Issue` / `Pages` | `volume`, `issue`, `pages` | `*Vol*(Issue), start–end` |
| `Publisher` | `publisher` | Book/thesis publisher (APA 7th omits city) |
| `DOI` | `doi` | Normalized `10.xxxx/...` -> `https://doi.org/...` |
| `File Attachments` (`;` separated) | `attachment_paths_json` | Stage 1 exact PDF path matching |
| `Extra` (`Citation Key: ...`) | `citekey` | Stage 3 normalized filename matching |

## 2. 4-Stage PDF Matching Waterfall Confidence

When auditing a `.docx` citation against linked PDFs in `document_bibliography_links`:

1. **`exact_attachment_path` (`1.00`)**: Exact local PDF path from Zotero attachment metadata.
2. **`doi_first_2_pages` (`0.99`)**: DOI regex extracted from pages 1–2 of the PDF matches `bibliography.doi`.
3. **`normalized_filename` (`0.90`)**: Normalized PDF filename stem matches `citekey` or attachment basename.
4. **`fuzzy_title_author_year` (`0.75–0.89`)**: Fuzzy match on title + author surname + year; visually verify title page before issuing a `CRITICAL` mismatch verdict.
