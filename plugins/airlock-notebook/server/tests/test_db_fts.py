"""Tests for SQLite WAL + FTS5 schema, sanitizer, BM25 weights, and hybrid hook."""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from db import connect_db, sanitize_fts5_query, search_fts, try_hybrid_search


def _seed_sample_db(tmp_path: Path) -> sqlite3.Connection:
    conn = connect_db(tmp_path / "notebook.db")
    with conn:
        c1 = conn.execute(
            """
            INSERT INTO documents (
                file_path, rel_path, filename, ext, title, author,
                size_bytes, mtime_ns, sha256, page_count, word_count, indexed_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (
                str(tmp_path / "service_quality.pdf"),
                "service_quality.pdf",
                "service_quality.pdf",
                ".pdf",
                "Digital Service Quality",
                "Santoso",
                1024,
                1000,
                "abc123",
                2,
                50,
                "2026-01-01T00:00:00Z",
            ),
        )
        doc1 = int(c1.lastrowid)
        conn.execute(
            """
            INSERT INTO chunks (doc_id, page_num, chunk_index, heading, filename, text, char_count)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            """,
            (
                doc1,
                1,
                0,
                "Customer Satisfaction",
                "service_quality.pdf",
                "Digital service quality strongly drives customer loyalty in Indonesian banking.",
                78,
            ),
        )
        conn.execute(
            """
            INSERT INTO chunks (doc_id, page_num, chunk_index, heading, filename, text, char_count)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            """,
            (
                doc1,
                2,
                0,
                "Methodology",
                "service_quality.pdf",
                "Partial least squares structural equation modeling (PLS-SEM) was applied.",
                74,
            ),
        )
    return conn


def test_schema_has_all_seven_tables_and_wal(tmp_path: Path) -> None:
    conn = connect_db(tmp_path / "notebook.db")
    try:
        mode = conn.execute("PRAGMA journal_mode").fetchone()[0]
        assert str(mode).lower() == "wal"

        tables = {
            r[0]
            for r in conn.execute(
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'view')"
            ).fetchall()
        }
        expected = {"sync_meta", "documents", "pages", "chunks", "chunks_fts", "outlines", "figures"}
        assert expected.issubset(tables)
    finally:
        conn.close()


def test_fts5_sanitizer_handles_special_chars() -> None:
    expr = sanitize_fts5_query('PLS-SEM: "customer" * (loyalty)^2?')
    assert expr == '"PLS" AND "SEM" AND "customer" AND "loyalty" AND "2"'
    expr_or = sanitize_fts5_query("alpha beta", use_or=True)
    assert expr_or == '"alpha" OR "beta"'
    assert sanitize_fts5_query("??? ***") == ""


def test_search_fts_weighted_and_or_fallback(tmp_path: Path) -> None:
    conn = _seed_sample_db(tmp_path)
    try:
        # Exact AND match
        hits = search_fts(conn, "digital loyalty")
        assert len(hits) == 1
        assert hits[0]["filename"] == "service_quality.pdf"
        assert hits[0]["match_type"] == "fts_and"

        # Heading weight (2.0) should match "Methodology" even if not in body text
        hits_heading = search_fts(conn, "methodology")
        assert len(hits_heading) == 1
        assert hits_heading[0]["page_num"] == 2

        # Fallback from AND to OR when second term is absent
        hits_or = search_fts(conn, "loyalty nonexistentterm")
        assert len(hits_or) == 1
        assert hits_or[0]["match_type"] == "fts_or"

        # Special characters must not raise sqlite3.OperationalError
        hits_special = search_fts(conn, 'PLS-SEM: (banking)* "2026"')
        assert len(hits_special) >= 1
    finally:
        conn.close()


def test_try_hybrid_search_falls_back_cleanly(tmp_path: Path) -> None:
    conn = _seed_sample_db(tmp_path)
    try:
        hits = try_hybrid_search(conn, "customer loyalty", limit=5)
        assert len(hits) == 1
        assert hits[0]["doc_id"] == 1
    finally:
        conn.close()
