"""SQLite WAL + FTS5 database layer for AirLock Notebook."""

from __future__ import annotations

import re
import sqlite3
from pathlib import Path
from typing import Any, Sequence

TOKEN_RE = re.compile(r"\w+", re.UNICODE)

SCHEMA_SQL = """
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS sync_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS documents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path TEXT NOT NULL UNIQUE,
    rel_path TEXT NOT NULL,
    filename TEXT NOT NULL,
    ext TEXT NOT NULL,
    title TEXT DEFAULT '',
    author TEXT DEFAULT '',
    year INTEGER,
    doi TEXT DEFAULT '',
    citekey TEXT DEFAULT '',
    size_bytes INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    page_count INTEGER NOT NULL DEFAULT 0,
    word_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'indexed',
    zotero_item_key TEXT DEFAULT '',
    zotero_citation TEXT DEFAULT '',
    indexed_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_documents_filename ON documents(filename);
CREATE INDEX IF NOT EXISTS idx_documents_ext ON documents(ext);

CREATE TABLE IF NOT EXISTS pages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    page_num INTEGER NOT NULL,
    text TEXT NOT NULL,
    char_count INTEGER NOT NULL DEFAULT 0,
    low_text INTEGER NOT NULL DEFAULT 0,
    ocr_status TEXT NOT NULL DEFAULT 'none',
    UNIQUE(doc_id, page_num)
);

CREATE INDEX IF NOT EXISTS idx_pages_doc_page ON pages(doc_id, page_num);

CREATE TABLE IF NOT EXISTS chunks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    page_num INTEGER NOT NULL,
    chunk_index INTEGER NOT NULL,
    heading TEXT NOT NULL DEFAULT '',
    filename TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL,
    char_count INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_chunks_doc_page ON chunks(doc_id, page_num);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
    text,
    heading,
    filename,
    content='chunks',
    content_rowid='id',
    tokenize='porter unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON chunks BEGIN
    INSERT INTO chunks_fts(rowid, text, heading, filename)
    VALUES (new.id, new.text, new.heading, new.filename);
END;

CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON chunks BEGIN
    INSERT INTO chunks_fts(chunks_fts, rowid, text, heading, filename)
    VALUES ('delete', old.id, old.text, old.heading, old.filename);
END;

CREATE TRIGGER IF NOT EXISTS chunks_au AFTER UPDATE ON chunks BEGIN
    INSERT INTO chunks_fts(chunks_fts, rowid, text, heading, filename)
    VALUES ('delete', old.id, old.text, old.heading, old.filename);
    INSERT INTO chunks_fts(rowid, text, heading, filename)
    VALUES (new.id, new.text, new.heading, new.filename);
END;

CREATE TABLE IF NOT EXISTS outlines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    level INTEGER NOT NULL,
    title TEXT NOT NULL,
    page_num INTEGER NOT NULL,
    seq INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_outlines_doc ON outlines(doc_id, seq);

CREATE TABLE IF NOT EXISTS figures (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    page_num INTEGER NOT NULL,
    kind TEXT NOT NULL,
    label TEXT DEFAULT '',
    caption TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_figures_doc ON figures(doc_id, page_num);
"""


def get_db_path(workspace_root: Path) -> Path:
    airlock_dir = Path(workspace_root).resolve() / ".airlock"
    airlock_dir.mkdir(parents=True, exist_ok=True)
    return airlock_dir / "notebook.db"


def connect_db(db_path: Path | str) -> sqlite3.Connection:
    conn = sqlite3.connect(str(db_path), timeout=10.0, check_same_thread=False)
    conn.row_factory = sqlite3.Row
    init_schema(conn)
    return conn


def init_schema(conn: sqlite3.Connection) -> None:
    conn.executescript(SCHEMA_SQL)
    conn.commit()


def extract_query_tokens(query: str) -> list[str]:
    """Extract clean alphanumeric/Unicode word tokens from a user query."""
    if not query:
        return []
    return [tok for tok in TOKEN_RE.findall(query) if tok]


def sanitize_fts5_query(query: str, *, use_or: bool = False) -> str:
    """Convert raw user query into a safe FTS5 MATCH expression.

    Quotes every extracted token so FTS5 special syntax (*, :, -, ^, (), quotes)
    cannot cause syntax errors.
    """
    tokens = extract_query_tokens(query)
    if not tokens:
        return ""
    escaped = ['"' + tok.replace('"', '""') + '"' for tok in tokens]
    joiner = " OR " if use_or else " AND "
    return joiner.join(escaped)


def search_fts(
    conn: sqlite3.Connection,
    query: str,
    *,
    limit: int = 8,
    doc_id: int | None = None,
    ext: str | None = None,
) -> list[dict[str, Any]]:
    """Run weighted BM25 FTS5 search with automatic AND -> OR fallback."""
    if limit <= 0:
        return []
    tokens = extract_query_tokens(query)
    if not tokens:
        return []

    def _run(fts_expr: str) -> list[sqlite3.Row]:
        where_clauses = ["chunks_fts MATCH ?"]
        params: list[Any] = [fts_expr]
        if doc_id is not None:
            where_clauses.append("c.doc_id = ?")
            params.append(int(doc_id))
        if ext:
            norm_ext = ext if ext.startswith(".") else f".{ext}"
            where_clauses.append("LOWER(d.ext) = LOWER(?)")
            params.append(norm_ext)
        params.append(int(limit))

        sql = f"""
            SELECT
                c.id AS chunk_id,
                c.doc_id AS doc_id,
                c.page_num AS page_num,
                c.heading AS heading,
                c.text AS text,
                d.filename AS filename,
                d.rel_path AS rel_path,
                d.title AS title,
                d.ext AS ext,
                bm25(chunks_fts, 1.0, 2.0, 1.5) AS bm25_score
            FROM chunks_fts
            JOIN chunks c ON c.id = chunks_fts.rowid
            JOIN documents d ON d.id = c.doc_id
            WHERE {' AND '.join(where_clauses)}
            ORDER BY bm25_score ASC, c.id ASC
            LIMIT ?
        """
        return conn.execute(sql, params).fetchall()

    fts_and = sanitize_fts5_query(query, use_or=False)
    rows = _run(fts_and)
    match_mode = "fts_and"

    if not rows and len(tokens) > 1:
        fts_or = sanitize_fts5_query(query, use_or=True)
        rows = _run(fts_or)
        match_mode = "fts_or"

    results: list[dict[str, Any]] = []
    for row in rows:
        results.append(
            {
                "chunk_id": int(row["chunk_id"]),
                "doc_id": int(row["doc_id"]),
                "filename": row["filename"],
                "rel_path": row["rel_path"],
                "title": row["title"] or row["filename"],
                "ext": row["ext"],
                "page_num": int(row["page_num"]),
                "heading": row["heading"] or "",
                "text": row["text"],
                "score": round(float(-row["bm25_score"]), 6),
                "match_type": match_mode,
            }
        )
    return results


def _has_semantic_vectors(conn: sqlite3.Connection) -> bool:
    for table in ("vec_chunks", "vec_chunks_fallback"):
        row = conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?",
            (table,),
        ).fetchone()
        if row is not None:
            try:
                cnt = conn.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone()
                if cnt is not None:
                    return True
            except sqlite3.Error:
                continue
    return False


def try_hybrid_search(
    conn: sqlite3.Connection,
    query: str,
    *,
    limit: int = 8,
    query_vec: Sequence[float] | None = None,
    doc_id: int | None = None,
    ext: str | None = None,
) -> list[dict[str, Any]]:
    """Optional hook to `enrichment.semantic.hybrid_rrf_search` with safe FTS5 fallback."""
    if limit <= 0 or not extract_query_tokens(query):
        return []

    hybrid_fn = None
    try:
        from enrichment.semantic import hybrid_rrf_search as _hybrid  # type: ignore

        hybrid_fn = _hybrid
    except Exception:
        try:
            from server.enrichment.semantic import hybrid_rrf_search as _hybrid  # type: ignore

            hybrid_fn = _hybrid
        except Exception:
            hybrid_fn = None

    if hybrid_fn is not None and (query_vec is not None or _has_semantic_vectors(conn)):
        try:
            fts_expr = sanitize_fts5_query(query, use_or=False)
            raw_hits = hybrid_fn(
                conn,
                query,
                query_vec,
                fts_expr,
                limit=max(limit * 3, limit) if (doc_id is not None or ext) else limit,
            )
            if not raw_hits and len(extract_query_tokens(query)) > 1:
                fts_or = sanitize_fts5_query(query, use_or=True)
                raw_hits = hybrid_fn(
                    conn,
                    query,
                    query_vec,
                    fts_or,
                    limit=max(limit * 3, limit) if (doc_id is not None or ext) else limit,
                )

            if raw_hits:
                chunk_ids = [int(item["chunk_id"]) for item in raw_hits]
                placeholders = ",".join("?" for _ in chunk_ids)
                meta_rows = conn.execute(
                    f"""
                    SELECT c.id AS chunk_id, c.heading, d.filename, d.rel_path, d.title, d.ext
                    FROM chunks c
                    JOIN documents d ON d.id = c.doc_id
                    WHERE c.id IN ({placeholders})
                    """,
                    chunk_ids,
                ).fetchall()
                meta_map = {int(r["chunk_id"]): dict(r) for r in meta_rows}

                norm_ext = (ext if ext.startswith(".") else f".{ext}").lower() if ext else None
                enriched: list[dict[str, Any]] = []
                for item in raw_hits:
                    cid = int(item["chunk_id"])
                    meta = meta_map.get(cid, {})
                    if doc_id is not None and item.get("doc_id") != int(doc_id):
                        continue
                    if norm_ext and str(meta.get("ext", "")).lower() != norm_ext:
                        continue
                    enriched.append(
                        {
                            "chunk_id": cid,
                            "doc_id": int(item.get("doc_id") or 0),
                            "filename": meta.get("filename", ""),
                            "rel_path": meta.get("rel_path", ""),
                            "title": meta.get("title") or meta.get("filename", ""),
                            "ext": meta.get("ext", ""),
                            "page_num": int(item.get("page_num") or 1),
                            "heading": meta.get("heading", ""),
                            "text": item.get("text", ""),
                            "score": round(float(item.get("rrf_score", 0.0)), 6),
                            "match_type": "hybrid_rrf",
                        }
                    )
                    if len(enriched) >= limit:
                        break
                if enriched:
                    return enriched
        except Exception:
            pass

    return search_fts(conn, query, limit=limit, doc_id=doc_id, ext=ext)
