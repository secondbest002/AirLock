# Citation Rules (`[CiteKey / Filename, hal. N]`)

## 1. Standard Inline Format

- Single page: `[santoso2023digital, hal. 14]` or `[Santoso_2023_LayananDigital.pdf, hal. 14]`
- Contiguous page range: `[santoso2023digital, hal. 14-16]`
- Multiple non-contiguous pages: `[santoso2023digital, hal. 14, 19]`
- Multiple sources supporting one claim: `[santoso2023digital, hal. 14]; [wijaya2024kebijakan, hal. 7]`

## 2. Printed Page vs. PDF Page Alignment

When a PDF's printed journal/book page number differs from its 1-based PDF index (e.g., frontmatter `i-xii` or journal offprint starting at p. 201):

- Always include the 1-based PDF page number used by `notebook__notebook_read(view="pages")` so the reader can jump directly to the verified page.
- Append the printed page number when helpful: `[santoso2023digital, hal. 4 / cetak 204]`.

## 3. Direct Quotes vs. Paraphrases

- **Direct quote**: Enclose exact substring in double quotes `"..."` ONLY if verified verbatim via `notebook__notebook_read(view="pages")` (passes Levenshtein `>= 0.90` check in `notebook_ledger(action="audit_draft")`).
- **Paraphrase**: Summarize in your own words and place `[CiteKey, hal. N]` immediately after the paraphrased clause.
- **Secondary citation**: Write `menurut Author B (sebagaimana dikutip dalam [CiteKeyA, hal. N])` and mark primary verification as `GAP` until primary source PDF is indexed.

## 4. Forbidden Practices

- Never cite from `notebook__notebook_search` snippets without reading the full page via `notebook__notebook_read(view="pages")`.
- Never invent page numbers or expose raw OS filesystem paths inside citations.
