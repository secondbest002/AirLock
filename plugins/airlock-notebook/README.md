# AirLock Notebook (`airlock-notebook`)

Local research notebook MCP plugin for Airlock. Indexes, searches, outlines, reads, and renders PDF, DOCX, Markdown, TXT, and CSV/Zotero documents inside a jailed workspace.

## MCP Tools

- `notebook_sync`: Incremental, background, status, or single-file reindexing with 2-phase `(size_bytes, mtime_ns)` -> SHA-256 diffing.
- `notebook_search`: Weighted SQLite FTS5 BM25 search with optional hybrid semantic RRF enrichment.
- `notebook_outline`: Document table of contents / headings and detected figure/table captions.
- `notebook_read_pages`: Paginated full-text retrieval with `[Filename, hal. N]` citation support.
- `notebook_render_page`: Bounded-DPI WebP/PNG page and normalized crop rendering with 250 MB LRU cache eviction.

## Testing

```bash
uv sync --project plugins/airlock-notebook
uv run --project plugins/airlock-notebook pytest -v plugins/airlock-notebook/server/tests
```
