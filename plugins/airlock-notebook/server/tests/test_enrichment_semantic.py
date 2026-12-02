"""Unit tests for `enrichment.semantic` (schema migration, embedders, hybrid RRF search)."""

from __future__ import annotations

import math
import sqlite3
import sys
from pathlib import Path

import pytest

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from enrichment.semantic import (
    GeminiEmbedder,
    HashMockEmbedder,
    LocalOnnxEmbedder,
    cosine_similarity,
    deserialize_f32,
    ensure_semantic_schema,
    hybrid_rrf_search,
    serialize_f32,
    upsert_chunk_embedding,
)


def _create_base_notebook_db(db_path: Path) -> sqlite3.Connection:
    conn = sqlite3.connect(str(db_path))
    conn.execute(
        """
        CREATE TABLE documents (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_path TEXT NOT NULL,
            title TEXT
        )
        """
    )
    conn.execute(
        """
        CREATE TABLE chunks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL,
            page_num INTEGER NOT NULL,
            text TEXT NOT NULL
        )
        """
    )
    conn.execute(
        """
        CREATE VIRTUAL TABLE chunks_fts USING fts5(
            text,
            content='chunks',
            content_rowid='id'
        )
        """
    )
    conn.commit()
    return conn


def _insert_chunk(conn: sqlite3.Connection, doc_id: int, page_num: int, text: str) -> int:
    cur = conn.execute(
        "INSERT INTO chunks (doc_id, page_num, text) VALUES (?, ?, ?)",
        (doc_id, page_num, text),
    )
    chunk_id = int(cur.lastrowid)
    conn.execute("INSERT INTO chunks_fts (rowid, text) VALUES (?, ?)", (chunk_id, text))
    conn.commit()
    return chunk_id


def test_ensure_semantic_schema_additive_idempotent_fallback(tmp_path: Path) -> None:
    conn = _create_base_notebook_db(tmp_path / "notebook.db")
    try:
        status1 = ensure_semantic_schema(
            conn,
            dimensions=64,
            model_id="google/embeddinggemma-300m",
            force_disable_sqlite_vec=True,
        )
        assert status1.backend == "python_cosine"
        assert status1.vec_table == "vec_chunks_fallback"
        assert status1.chunks_column_added is True
        assert status1.dimensions == 64

        # Second call is idempotent and does not re-add chunks.embedded_model
        status2 = ensure_semantic_schema(
            conn,
            dimensions=64,
            model_id="google/embeddinggemma-300m",
            force_disable_sqlite_vec=True,
        )
        assert status2.chunks_column_added is False

        meta_row = conn.execute(
            "SELECT model_id, dimensions, distance_metric, backend FROM embedding_meta WHERE id = 1"
        ).fetchone()
        assert meta_row == ("google/embeddinggemma-300m", 64, "cosine", "python_cosine")

        # FTS5-only degradation mode
        status_fts = ensure_semantic_schema(
            conn,
            dimensions=64,
            model_id="google/embeddinggemma-300m",
            allow_python_fallback=False,
            force_disable_sqlite_vec=True,
        )
        assert status_fts.backend == "fts5_only"
        assert status_fts.vec_table is None
    finally:
        conn.close()


def test_f32_roundtrip_and_cosine_similarity() -> None:
    vec = [0.25, -0.5, 0.75, 1.0]
    blob = serialize_f32(vec)
    assert len(blob) == 16
    unpacked = deserialize_f32(blob)
    assert all(math.isclose(a, b, rel_tol=1e-6) for a, b in zip(vec, unpacked))
    assert math.isclose(cosine_similarity(vec, unpacked), 1.0, rel_tol=1e-6)


def test_local_onnx_embedder_prefixes_and_mrl_truncation() -> None:
    seen_inputs: list[list[str]] = []

    def fake_infer(texts: list[str]) -> list[list[float]]:
        seen_inputs.append(list(texts))
        return [[float(i + 1) for i in range(16)] for _ in texts]

    gemma = LocalOnnxEmbedder(
        model_id="google/embeddinggemma-300m",
        dimensions=8,
        inference_fn=fake_infer,
    )
    q_vec = gemma.embed_query("pengaruh kualitas layanan terhadap kepuasan")
    p_vec = gemma.embed_passage("Hasil regresi menunjukkan p < 0.05", title="Bab IV")
    assert len(q_vec) == 8
    assert len(p_vec) == 8
    assert seen_inputs[0] == ["task: search result | query: pengaruh kualitas layanan terhadap kepuasan"]
    assert seen_inputs[1] == ["title: Bab IV | text: Hasil regresi menunjukkan p < 0.05"]

    e5 = LocalOnnxEmbedder(
        model_id="intfloat/multilingual-e5-small",
        dimensions=8,
        inference_fn=fake_infer,
    )
    assert e5.format_query("metode penelitian") == "query: metode penelitian"
    assert e5.format_passage("sampel 120 responden") == "passage: sampel 120 responden"


def test_gemini_embedder_payload_and_mrl_768() -> None:
    captured: list[tuple[str, dict, dict]] = []

    def fake_transport(url: str, payload: dict, headers: dict) -> dict:
        captured.append((url, payload, headers))
        return {"embedding": {"values": [0.1] * 768}}

    embedder = GeminiEmbedder(
        model_id="gemini-embedding-2",
        dimensions=768,
        api_key="test-key",
        transport=fake_transport,
    )
    qv = embedder.embed_query("validitas konstruk")
    pv = embedder.embed_passage("Cronbach alpha = 0.87", title="Instrumen")

    assert len(qv) == 768
    assert len(pv) == 768
    assert "gemini-embedding-2:embedContent" in captured[0][0]
    assert captured[0][1]["taskType"] == "RETRIEVAL_QUERY"
    assert captured[0][1]["outputDimensionality"] == 768
    assert captured[1][1]["taskType"] == "RETRIEVAL_DOCUMENT"
    assert captured[1][1]["title"] == "Instrumen"


def test_hash_mock_embedder_determinism_and_overlap() -> None:
    emb = HashMockEmbedder(dimensions=128)
    v1 = emb.embed_query("regresi linear berganda kepuasan mahasiswa")
    v2 = emb.embed_query("regresi linear berganda kepuasan mahasiswa")
    v_rel = emb.embed_passage("Analisis regresi linear berganda mengukur kepuasan mahasiswa.")
    v_unrel = emb.embed_passage("Quantum chromodynamics lattice gauge theory simulation.")

    assert v1 == v2
    assert len(v1) == 128
    assert cosine_similarity(v1, v_rel) > cosine_similarity(v1, v_unrel)


def test_hybrid_rrf_search_partial_backfill_and_fusion(tmp_path: Path) -> None:
    conn = _create_base_notebook_db(tmp_path / "hybrid.db")
    try:
        ensure_semantic_schema(
            conn,
            dimensions=128,
            model_id="mock/hash-embedder-v1",
            force_disable_sqlite_vec=True,
        )
        conn.execute("INSERT INTO documents (id, file_path, title) VALUES (1, 'skripsi.pdf', 'Skripsi')")

        c1 = _insert_chunk(conn, 1, 12, "Metode regresi linear berganda untuk kepuasan pelanggan bank syariah.")
        c2 = _insert_chunk(conn, 1, 15, "Kepuasan pelanggan meningkat signifikan setelah digitalisasi layanan mobile.")
        c3 = _insert_chunk(conn, 1, 20, "Arsitektur jaringan saraf tiruan untuk klasifikasi citra medis.")
        c4 = _insert_chunk(conn, 1, 25, "Regresi linear sederhana pada data panel ekonomi makro tanpa backfill vektor.")

        emb = HashMockEmbedder(dimensions=128)
        # Partial backfill: embed ONLY c1, c2, c3 (intentionally leave c4 unembedded!)
        for cid, txt in [
            (c1, "Metode regresi linear berganda untuk kepuasan pelanggan bank syariah."),
            (c2, "Kepuasan pelanggan meningkat signifikan setelah digitalisasi layanan mobile."),
            (c3, "Arsitektur jaringan saraf tiruan untuk klasifikasi citra medis."),
        ]:
            upsert_chunk_embedding(conn, cid, emb.embed_passage(txt), emb.model_id)
        conn.commit()

        # Verify c4 still has embedded_model IS NULL
        c4_model = conn.execute("SELECT embedded_model FROM chunks WHERE id = ?", (c4,)).fetchone()[0]
        assert c4_model is None

        query = "regresi linear kepuasan pelanggan"
        q_vec = emb.embed_query(query)
        hits = hybrid_rrf_search(
            conn,
            query=query,
            query_vec=q_vec,
            fts_query="regresi OR kepuasan",
            limit=5,
            candidate_k=20,
            rrf_k=60,
        )

        assert len(hits) >= 3
        # c1 matches both FTS and vector strongly -> should rank #1
        assert hits[0]["chunk_id"] == c1
        assert set(hits[0]["sources"]) == {"fts", "vec"}
        assert hits[0]["fts_rank"] is not None
        assert hits[0]["vec_rank"] is not None

        # c4 (unembedded) must still surface via FTS5 during partial backfill
        by_id = {h["chunk_id"]: h for h in hits}
        assert c4 in by_id
        assert by_id[c4]["sources"] == ["fts"]
        assert by_id[c4]["vec_rank"] is None
        assert by_id[c4]["embedded_model"] is None

        # FTS5-only degradation when query_vec is None
        fts_only = hybrid_rrf_search(
            conn,
            query="regresi",
            query_vec=None,
            fts_query="regresi",
            limit=4,
        )
        assert len(fts_only) == 2
        assert all(h["sources"] == ["fts"] for h in fts_only)
    finally:
        conn.close()
