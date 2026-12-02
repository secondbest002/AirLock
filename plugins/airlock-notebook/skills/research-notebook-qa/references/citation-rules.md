# Citation Rules (`[Filename, hal. N]`)

## 1. Standard Inline Format

- Single page: `[Santoso_2023_LayananDigital.pdf, hal. 14]`
- Contiguous page range: `[Santoso_2023_LayananDigital.pdf, hal. 14-16]`
- Multiple non-contiguous pages: `[Santoso_2023_LayananDigital.pdf, hal. 14, 19]`
- Multiple sources supporting one claim: `[Santoso_2023_LayananDigital.pdf, hal. 14]; [Wijaya_2024_Kebijakan.pdf, hal. 7]`

## 2. Printed Page vs. PDF Page Alignment

When a PDF's printed journal/book page number differs from its 1-based PDF index (e.g., frontmatter `i-xii` or journal offprint starting at p. 201):

- Always include the 1-based PDF page number used by `notebook__notebook_read_pages` so the reader can jump directly to the verified page.
- Append the printed page number when helpful: `[JurnalEkonomi_2023.pdf, hal. 4 / cetak 204]`.

## 3. Direct Quotes vs. Paraphrases

- **Direct quote**: Enclose exact substring in double quotes `"..."` ONLY if copied verbatim from `notebook__notebook_read_pages` output (or verified visually via `pdf-visual-inspector`). Never alter numbers, units, or p-values.
- **Paraphrase**: Summarize in your own words and place `[Filename, hal. N]` immediately after the paraphrased clause.
- **Secondary citation (kutipan tidak langsung)**: If Document A cites Author B without Document B being in the notebook, explicitly write `menurut Author B (sebagaimana dikutip dalam [DocA.pdf, hal. N])` and mark primary verification as `GAP` if primary verification was requested.

## 4. Forbidden Practices

- Never cite from `notebook__notebook_search` snippets without reading the full page via `notebook__notebook_read_pages`.
- Never invent page numbers or use `hal. ?` — if a page number is unreadable, inspect it visually or report `GAP`.
- Never expose raw OS filesystem paths (`D:\...`, `/working_dir/...`) inside citations; use basename only.
