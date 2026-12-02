"""Phase 3 Academic Enrichment modules for AirLock Notebook MCP server.

Provides:
- semantic: Zero-downtime sqlite-vec / pure-Python cosine migration, pluggable embedders, and hybrid RRF search.
- ocr: Page scan classifier, Windows TESSDATA_PREFIX auto-detector, Tier 1 PyMuPDF OCR runner, and 10-page checkpoint queue.
- zotero: Bibliography schema, 3-source Zotero ingestion (Local API, SQLite shadow copy, CSV/BibTeX), and 4-stage matching waterfall.
"""

from .ocr import (
    OcrPageResult,
    TessdataDetection,
    TesseractUnavailableError,
    claim_next_job,
    classify_page_for_ocr,
    complete_job,
    detect_tessdata,
    enqueue_doc,
    ensure_indexing_queue_schema,
    fail_job,
    run_tier1_ocr_page,
    update_checkpoint,
)
from .semantic import (
    BaseEmbedder,
    GeminiEmbedder,
    HashMockEmbedder,
    LocalOnnxEmbedder,
    SemanticSchemaStatus,
    cosine_similarity,
    deserialize_f32,
    ensure_semantic_schema,
    hybrid_rrf_search,
    l2_normalize,
    serialize_f32,
    upsert_chunk_embedding,
)
from .zotero import (
    BibEntry,
    ensure_bibliography_schema,
    fetch_zotero_local_api,
    link_documents_to_bibliography,
    parse_bibtex_file,
    parse_zotero_csv,
    read_zotero_sqlite_shadow_copy,
    upsert_bibliography_entries,
)

__all__ = [
    "BaseEmbedder",
    "BibEntry",
    "GeminiEmbedder",
    "HashMockEmbedder",
    "LocalOnnxEmbedder",
    "OcrPageResult",
    "SemanticSchemaStatus",
    "TessdataDetection",
    "TesseractUnavailableError",
    "claim_next_job",
    "classify_page_for_ocr",
    "complete_job",
    "cosine_similarity",
    "deserialize_f32",
    "detect_tessdata",
    "enqueue_doc",
    "ensure_bibliography_schema",
    "ensure_indexing_queue_schema",
    "ensure_semantic_schema",
    "fail_job",
    "fetch_zotero_local_api",
    "hybrid_rrf_search",
    "l2_normalize",
    "link_documents_to_bibliography",
    "parse_bibtex_file",
    "parse_zotero_csv",
    "read_zotero_sqlite_shadow_copy",
    "run_tier1_ocr_page",
    "serialize_f32",
    "update_checkpoint",
    "upsert_bibliography_entries",
    "upsert_chunk_embedding",
]
