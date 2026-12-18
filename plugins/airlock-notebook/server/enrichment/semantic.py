"""Semantic indexing, pluggable embedders, and hybrid RRF search for AirLock Notebook.

Designed for additive, zero-downtime migration over existing SQLite + FTS5 notebook
databases (`documents`, `chunks`, `chunks_fts`). When `sqlite_vec` is unavailable on
the host, gracefully degrades to a pure-Python cosine fallback table (`vec_chunks_fallback`)
or FTS5-only retrieval.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import re
import sqlite3
import struct
import urllib.error
import urllib.request
from abc import ABC, abstractmethod
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Literal, Sequence

from http_safety import MAX_HTTP_BYTES, UnsafeUrlError, safe_http_request

DEFAULT_EMBEDDING_MODEL = "google/embeddinggemma-300m"
DEFAULT_EMBEDDING_DIM = 768

BackendKind = Literal["sqlite_vec", "python_cosine", "fts5_only"]

_TOKEN_RE = re.compile(r"[0-9A-Za-z\u00C0-\u024F\u0400-\u04FF]+")


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def l2_normalize(vec: Sequence[float]) -> list[float]:
    """Return an L2-normalized copy of `vec` (zero vector returned unchanged)."""
    norm_sq = sum(float(x) * float(x) for x in vec)
    if norm_sq <= 0.0:
        return [0.0 for _ in vec]
    inv = 1.0 / math.sqrt(norm_sq)
    return [float(x) * inv for x in vec]


def cosine_similarity(a: Sequence[float], b: Sequence[float]) -> float:
    """Compute cosine similarity between two equal-length vectors."""
    if len(a) != len(b) or not a:
        raise ValueError(f"Vector dimension mismatch or empty: {len(a)} vs {len(b)}")
    dot = 0.0
    na = 0.0
    nb = 0.0
    for x, y in zip(a, b):
        fx = float(x)
        fy = float(y)
        dot += fx * fy
        na += fx * fx
        nb += fy * fy
    if na <= 0.0 or nb <= 0.0:
        return 0.0
    return dot / (math.sqrt(na) * math.sqrt(nb))


def serialize_f32(vec: Sequence[float]) -> bytes:
    """Pack a float sequence as little-endian float32 bytes (sqlite-vec compatible)."""
    return struct.pack(f"<{len(vec)}f", *(float(x) for x in vec))


def deserialize_f32(blob: bytes) -> list[float]:
    """Unpack little-endian float32 bytes back into a Python list of floats."""
    if len(blob) % 4 != 0:
        raise ValueError(f"Invalid float32 blob length: {len(blob)}")
    count = len(blob) // 4
    return list(struct.unpack(f"<{count}f", blob))


@dataclass(frozen=True)
class SemanticSchemaStatus:
    """Result of running `ensure_semantic_schema`."""

    backend: BackendKind
    vec_table: str | None
    dimensions: int
    model_id: str
    chunks_column_added: bool
    sqlite_vec_available: bool
    status_note: str = ""


def is_eco_perf_tier() -> bool:
    """Return True when AirLock is running in Eco (low-RAM) performance tier."""
    return os.environ.get("AIRLOCK_PERF_TIER", "").strip().lower() == "eco"


def _has_external_embedder_configured() -> bool:
    """Return True when an external embedding API key or endpoint is configured."""
    return bool(
        os.environ.get("GEMINI_API_KEY", "").strip()
        or os.environ.get("GOOGLE_API_KEY", "").strip()
        or os.environ.get("AIRLOCK_EMBEDDING_API_URL", "").strip()
    )


def _table_exists(conn: sqlite3.Connection, table_name: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?",
        (table_name,),
    ).fetchone()
    return row is not None


def _table_columns(conn: sqlite3.Connection, table_name: str) -> set[str]:
    rows = conn.execute(f"PRAGMA table_info({table_name})").fetchall()
    return {row[1] for row in rows}


def _try_load_sqlite_vec(conn: sqlite3.Connection) -> bool:
    """Attempt to load sqlite-vec extension into `conn`. Never raises."""
    try:
        import sqlite_vec  # type: ignore[import-not-found]
    except Exception:
        return False

    try:
        conn.enable_load_extension(True)
        try:
            sqlite_vec.load(conn)
        finally:
            conn.enable_load_extension(False)
        return True
    except Exception:
        return False


def ensure_semantic_schema(
    conn: sqlite3.Connection,
    dimensions: int = DEFAULT_EMBEDDING_DIM,
    model_id: str = DEFAULT_EMBEDDING_MODEL,
    *,
    allow_python_fallback: bool = True,
    force_disable_sqlite_vec: bool = False,
) -> SemanticSchemaStatus:
    """Apply additive, zero-downtime semantic indexing schema migrations.

    1. Creates `embedding_meta` metadata table and upserts the active model config.
    2. Adds nullable `chunks.embedded_model TEXT` column if `chunks` exists and lacks it.
    3. If `sqlite_vec` is available, creates virtual table
       `vec_chunks USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[dim] distance_metric=cosine)`.
    4. Otherwise gracefully degrades to `vec_chunks_fallback` (pure-Python cosine) or
       `fts5_only` if `allow_python_fallback=False`.
    """
    if dimensions <= 0:
        raise ValueError("dimensions must be a positive integer")

    now = _utc_now()
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS embedding_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            model_id TEXT NOT NULL,
            dimensions INTEGER NOT NULL,
            distance_metric TEXT NOT NULL DEFAULT 'cosine',
            backend TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )
        """
    )

    chunks_column_added = False
    if _table_exists(conn, "chunks"):
        cols = _table_columns(conn, "chunks")
        if "embedded_model" not in cols:
            conn.execute("ALTER TABLE chunks ADD COLUMN embedded_model TEXT")
            chunks_column_added = True

    eco_fts_fallback = (
        is_eco_perf_tier()
        and not _has_external_embedder_configured()
        and not str(model_id).startswith("mock/")
    )
    status_note = ""
    backend: BackendKind
    vec_table: str | None

    if eco_fts_fallback:
        sqlite_vec_available = False
        backend = "fts5_only"
        vec_table = None
        status_note = (
            "Eco mode active (AIRLOCK_PERF_TIER=eco) without an external embedding API; "
            "skipped heavy local embedding model and fell back to fts5_only."
        )
    else:
        sqlite_vec_available = False if force_disable_sqlite_vec else _try_load_sqlite_vec(conn)
        if sqlite_vec_available:
            try:
                conn.execute(
                    f"""
                    CREATE VIRTUAL TABLE IF NOT EXISTS vec_chunks USING vec0(
                        chunk_id INTEGER PRIMARY KEY,
                        embedding float[{int(dimensions)}] distance_metric=cosine
                    )
                    """
                )
                backend = "sqlite_vec"
                vec_table = "vec_chunks"
            except sqlite3.OperationalError:
                sqlite_vec_available = False
                backend = "python_cosine" if allow_python_fallback else "fts5_only"
                vec_table = "vec_chunks_fallback" if allow_python_fallback else None
        elif allow_python_fallback:
            backend = "python_cosine"
            vec_table = "vec_chunks_fallback"
        else:
            backend = "fts5_only"
            vec_table = None

    if backend == "python_cosine":
        conn.execute(
            """
            CREATE TABLE IF NOT EXISTS vec_chunks_fallback (
                chunk_id INTEGER PRIMARY KEY,
                embedding BLOB NOT NULL,
                norm REAL NOT NULL,
                model_id TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            """
        )

    conn.execute(
        """
        INSERT INTO embedding_meta (id, model_id, dimensions, distance_metric, backend, created_at, updated_at)
        VALUES (1, ?, ?, 'cosine', ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            model_id = excluded.model_id,
            dimensions = excluded.dimensions,
            backend = excluded.backend,
            updated_at = excluded.updated_at
        """,
        (model_id, int(dimensions), backend, now, now),
    )
    conn.commit()

    return SemanticSchemaStatus(
        backend=backend,
        vec_table=vec_table,
        dimensions=int(dimensions),
        model_id=model_id,
        chunks_column_added=chunks_column_added,
        sqlite_vec_available=sqlite_vec_available,
        status_note=status_note,
    )


def upsert_chunk_embedding(
    conn: sqlite3.Connection,
    chunk_id: int,
    vector: Sequence[float],
    model_id: str,
    *,
    backend: BackendKind | None = None,
) -> None:
    """Persist a single chunk embedding into the active vector table and mark `chunks.embedded_model`."""
    if backend is None:
        if _table_exists(conn, "vec_chunks"):
            backend = "sqlite_vec"
        elif _table_exists(conn, "vec_chunks_fallback"):
            backend = "python_cosine"
        else:
            backend = "fts5_only"

    if backend == "fts5_only":
        return

    norm_vec = l2_normalize(vector)
    blob = serialize_f32(norm_vec)
    now = _utc_now()

    if backend == "sqlite_vec":
        conn.execute("DELETE FROM vec_chunks WHERE chunk_id = ?", (int(chunk_id),))
        conn.execute(
            "INSERT INTO vec_chunks (chunk_id, embedding) VALUES (?, ?)",
            (int(chunk_id), blob),
        )
    elif backend == "python_cosine":
        norm = math.sqrt(sum(x * x for x in norm_vec))
        conn.execute(
            """
            INSERT INTO vec_chunks_fallback (chunk_id, embedding, norm, model_id, updated_at)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(chunk_id) DO UPDATE SET
                embedding = excluded.embedding,
                norm = excluded.norm,
                model_id = excluded.model_id,
                updated_at = excluded.updated_at
            """,
            (int(chunk_id), blob, norm, model_id, now),
        )

    if _table_exists(conn, "chunks") and "embedded_model" in _table_columns(conn, "chunks"):
        conn.execute(
            "UPDATE chunks SET embedded_model = ? WHERE id = ?",
            (model_id, int(chunk_id)),
        )


# ---------------------------------------------------------------------------
# Pluggable Embedder Interface
# ---------------------------------------------------------------------------


class BaseEmbedder(ABC):
    """Abstract interface for notebook chunk and query embedders."""

    model_id: str
    dimensions: int

    @abstractmethod
    def embed_query(self, text: str) -> list[float]:
        """Generate a normalized embedding vector for a search query."""

    @abstractmethod
    def embed_passage(self, text: str, title: str | None = None) -> list[float]:
        """Generate a normalized embedding vector for a document chunk/passage."""

    def embed_passages(
        self,
        texts: Sequence[str],
        titles: Sequence[str | None] | None = None,
    ) -> list[list[float]]:
        """Batch embed passages (default implementation loops over `embed_passage`)."""
        if titles is not None and len(titles) != len(texts):
            raise ValueError("titles length must match texts length")
        out: list[list[float]] = []
        for idx, text in enumerate(texts):
            title = titles[idx] if titles is not None else None
            out.append(self.embed_passage(text, title=title))
        return out


class LocalOnnxEmbedder(BaseEmbedder):
    """Local ONNX embedder supporting EmbeddingGemma-300m and Multilingual-E5-Small.

    Applies model-specific retrieval prefixes automatically:
    - `google/embeddinggemma-300m`:
      - query:   `"task: search result | query: <text>"`
      - passage: `"title: <title|none> | text: <text>"`
    - `intfloat/multilingual-e5-small`:
      - query:   `"query: <text>"`
      - passage: `"passage: <text>"`
    """

    MODEL_DEFAULTS: dict[str, int] = {
        "google/embeddinggemma-300m": 768,
        "intfloat/multilingual-e5-small": 384,
    }

    def __init__(
        self,
        model_id: str = DEFAULT_EMBEDDING_MODEL,
        model_dir: str | Path | None = None,
        dimensions: int | None = None,
        *,
        onnx_file: str = "model.onnx",
        tokenizer_file: str = "tokenizer.json",
        max_length: int = 512,
        inference_fn: Callable[[list[str]], list[list[float]]] | None = None,
    ) -> None:
        self.model_id = model_id
        self.model_dir = Path(model_dir) if model_dir is not None else None
        self.dimensions = (
            int(dimensions)
            if dimensions is not None
            else self.MODEL_DEFAULTS.get(model_id, DEFAULT_EMBEDDING_DIM)
        )
        self.onnx_file = onnx_file
        self.tokenizer_file = tokenizer_file
        self.max_length = max_length
        self._inference_fn = inference_fn
        self._session: Any = None
        self._tokenizer: Any = None

    def format_query(self, text: str) -> str:
        clean = (text or "").strip()
        lower = self.model_id.lower()
        if "embeddinggemma" in lower:
            return f"task: search result | query: {clean}"
        if "e5" in lower:
            return f"query: {clean}"
        return clean

    def format_passage(self, text: str, title: str | None = None) -> str:
        clean = (text or "").strip()
        lower = self.model_id.lower()
        if "embeddinggemma" in lower:
            clean_title = (title or "").strip() or "none"
            return f"title: {clean_title} | text: {clean}"
        if "e5" in lower:
            return f"passage: {clean}"
        return clean

    def _ensure_loaded(self) -> None:
        if self._inference_fn is not None or self._session is not None:
            return
        if is_eco_perf_tier() and not _has_external_embedder_configured():
            raise RuntimeError(
                f"LocalOnnxEmbedder({self.model_id}) is disabled in Eco mode "
                "(AIRLOCK_PERF_TIER=eco) when no external embedding API is configured; "
                "use fts5_only retrieval or configure an external embedding API."
            )
        if self.model_dir is None:
            raise RuntimeError(
                f"LocalOnnxEmbedder({self.model_id}) requires model_dir pointing to ONNX weights."
            )
        model_path = self.model_dir / self.onnx_file
        tok_path = self.model_dir / self.tokenizer_file
        if not model_path.exists():
            raise RuntimeError(f"ONNX model file not found: {model_path}")
        if not tok_path.exists():
            raise RuntimeError(f"Tokenizer file not found: {tok_path}")

        try:
            import onnxruntime as ort  # type: ignore[import-not-found]
            from tokenizers import Tokenizer  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "LocalOnnxEmbedder requires 'onnxruntime' and 'tokenizers' packages installed."
            ) from exc

        self._tokenizer = Tokenizer.from_file(str(tok_path))
        self._tokenizer.enable_truncation(max_length=self.max_length)
        self._tokenizer.enable_padding(pad_id=0, pad_token="[PAD]")
        self._session = ort.InferenceSession(str(model_path), providers=["CPUExecutionProvider"])

    def _run_raw(self, formatted_texts: list[str]) -> list[list[float]]:
        if self._inference_fn is not None:
            vectors = self._inference_fn(formatted_texts)
            return [l2_normalize(v[: self.dimensions]) for v in vectors]

        self._ensure_loaded()
        import numpy as np  # type: ignore[import-not-found]

        encodings = self._tokenizer.encode_batch(formatted_texts)
        input_ids = np.array([e.ids for e in encodings], dtype=np.int64)
        attention_mask = np.array([e.attention_mask for e in encodings], dtype=np.int64)

        input_names = {inp.name for inp in self._session.get_inputs()}
        feed: dict[str, Any] = {"input_ids": input_ids}
        if "attention_mask" in input_names:
            feed["attention_mask"] = attention_mask
        if "token_type_ids" in input_names:
            feed["token_type_ids"] = np.zeros_like(input_ids, dtype=np.int64)

        outputs = self._session.run(None, feed)
        arr = outputs[0]
        if arr.ndim == 3:
            # Mean pooling masked by attention_mask
            mask_f = attention_mask[:, :, None].astype(np.float32)
            pooled = (arr * mask_f).sum(axis=1) / np.clip(mask_f.sum(axis=1), 1e-9, None)
        else:
            pooled = arr

        results: list[list[float]] = []
        for row in pooled:
            sliced = [float(x) for x in row[: self.dimensions]]
            results.append(l2_normalize(sliced))
        return results

    def embed_query(self, text: str) -> list[float]:
        return self._run_raw([self.format_query(text)])[0]

    def embed_passage(self, text: str, title: str | None = None) -> list[float]:
        return self._run_raw([self.format_passage(text, title=title)])[0]

    def embed_passages(
        self,
        texts: Sequence[str],
        titles: Sequence[str | None] | None = None,
    ) -> list[list[float]]:
        if not texts:
            return []
        if titles is not None and len(titles) != len(texts):
            raise ValueError("titles length must match texts length")
        formatted = [
            self.format_passage(t, title=(titles[i] if titles is not None else None))
            for i, t in enumerate(texts)
        ]
        return self._run_raw(formatted)


class GeminiEmbedder(BaseEmbedder):
    """Gemini Embeddings API client targeting `gemini-embedding-2` with MRL 768-d output."""

    DEFAULT_ENDPOINT = "https://generativelanguage.googleapis.com/v1beta/models/{model}:embedContent"

    def __init__(
        self,
        model_id: str = "gemini-embedding-2",
        dimensions: int = DEFAULT_EMBEDDING_DIM,
        api_key: str | None = None,
        timeout: float = 15.0,
        transport: Callable[[str, dict[str, Any], dict[str, str]], dict[str, Any]] | None = None,
    ) -> None:
        self.model_id = model_id
        self.dimensions = int(dimensions)
        self.api_key = api_key if api_key is not None else os.environ.get("GEMINI_API_KEY", "")
        self.timeout = timeout
        self._transport = transport

    def _call_api(
        self,
        text: str,
        *,
        task_type: str,
        title: str | None = None,
    ) -> list[float]:
        if not self.api_key and self._transport is None:
            raise ValueError("GEMINI_API_KEY is required for GeminiEmbedder.")

        url = self.DEFAULT_ENDPOINT.format(model=self.model_id)
        payload: dict[str, Any] = {
            "model": f"models/{self.model_id}",
            "content": {"parts": [{"text": text}]},
            "taskType": task_type,
            "outputDimensionality": self.dimensions,
        }
        if title and task_type == "RETRIEVAL_DOCUMENT":
            payload["title"] = title

        headers = {
            "Content-Type": "application/json",
            "x-goog-api-key": self.api_key,
        }

        if self._transport is not None:
            data = self._transport(url, payload, headers)
        else:
            try:
                body, _ = safe_http_request(
                    url,
                    data=json.dumps(payload).encode("utf-8"),
                    headers=headers,
                    method="POST",
                    timeout=self.timeout,
                    max_bytes=MAX_HTTP_BYTES,
                )
                data = json.loads(body.decode("utf-8"))
            except (urllib.error.URLError, UnsafeUrlError, ValueError) as exc:
                raise RuntimeError(f"Gemini embedding request failed: {exc}") from exc

        values = data.get("embedding", {}).get("values")
        if not isinstance(values, list) or not values:
            raise RuntimeError(f"Unexpected Gemini embedding response shape: {data!r}")
        return l2_normalize([float(x) for x in values[: self.dimensions]])

    def embed_query(self, text: str) -> list[float]:
        return self._call_api(text, task_type="RETRIEVAL_QUERY")

    def embed_passage(self, text: str, title: str | None = None) -> list[float]:
        return self._call_api(text, task_type="RETRIEVAL_DOCUMENT", title=title)


class HashMockEmbedder(BaseEmbedder):
    """Deterministic offline feature-hashing embedder for unit tests.

    Preserves lexical overlap so passages sharing terms with a query receive
    meaningfully higher cosine similarity than unrelated passages.
    """

    def __init__(
        self,
        dimensions: int = DEFAULT_EMBEDDING_DIM,
        model_id: str = "mock/hash-embedder-v1",
    ) -> None:
        if dimensions <= 0:
            raise ValueError("dimensions must be positive")
        self.dimensions = int(dimensions)
        self.model_id = model_id

    def _embed(self, text: str) -> list[float]:
        tokens = [t.lower() for t in _TOKEN_RE.findall(text or "")]
        vec = [0.0] * self.dimensions
        if not tokens:
            return vec

        features: list[str] = list(tokens)
        # Add character 3-grams for mild morphological tolerance (e.g. Indonesian affixes)
        for tok in tokens:
            if len(tok) >= 4:
                for i in range(len(tok) - 2):
                    features.append(f"3g:{tok[i : i + 3]}")

        for feat in features:
            digest = hashlib.sha256(feat.encode("utf-8")).digest()
            bucket = int.from_bytes(digest[:4], "little") % self.dimensions
            sign = 1.0 if (digest[4] & 1) == 0 else -1.0
            weight = 1.0 if not feat.startswith("3g:") else 0.35
            vec[bucket] += sign * weight

        return l2_normalize(vec)

    def embed_query(self, text: str) -> list[float]:
        return self._embed(text)

    def embed_passage(self, text: str, title: str | None = None) -> list[float]:
        combined = f"{title} {text}" if title else text
        return self._embed(combined)


# ---------------------------------------------------------------------------
# Hybrid Reciprocal Rank Fusion (RRF) Search
# ---------------------------------------------------------------------------


def _sanitize_fts_fallback(raw_query: str) -> str:
    tokens = _TOKEN_RE.findall(raw_query or "")
    if not tokens:
        return ""
    return " OR ".join(f'"{t}"' for t in tokens[:12])


def _run_fts_candidates(
    conn: sqlite3.Connection,
    fts_query: str,
    candidate_k: int,
) -> list[tuple[int, float]]:
    """Return ordered list of `(chunk_id, bm25_score)` from `chunks_fts`."""
    if not fts_query or not fts_query.strip():
        return []
    if not _table_exists(conn, "chunks_fts"):
        return []

    sql = """
        SELECT rowid AS chunk_id, bm25(chunks_fts) AS score
        FROM chunks_fts
        WHERE chunks_fts MATCH ?
        ORDER BY score ASC, rowid ASC
        LIMIT ?
    """
    try:
        rows = conn.execute(sql, (fts_query.strip(), int(candidate_k))).fetchall()
    except sqlite3.OperationalError:
        sanitized = _sanitize_fts_fallback(fts_query)
        if not sanitized:
            return []
        try:
            rows = conn.execute(sql, (sanitized, int(candidate_k))).fetchall()
        except sqlite3.OperationalError:
            return []
    return [(int(r[0]), float(r[1])) for r in rows]


def _run_vec_candidates(
    conn: sqlite3.Connection,
    query_vec: Sequence[float] | None,
    candidate_k: int,
) -> list[tuple[int, float]]:
    """Return ordered list of `(chunk_id, cosine_distance)` using sqlite-vec or Python fallback."""
    if query_vec is None or len(query_vec) == 0:
        return []

    norm_q = l2_normalize(query_vec)

    if _table_exists(conn, "vec_chunks"):
        try:
            blob = serialize_f32(norm_q)
            rows = conn.execute(
                """
                SELECT chunk_id, distance
                FROM vec_chunks
                WHERE embedding MATCH ? AND k = ?
                ORDER BY distance ASC, chunk_id ASC
                """,
                (blob, int(candidate_k)),
            ).fetchall()
            return [(int(r[0]), float(r[1])) for r in rows]
        except sqlite3.OperationalError:
            pass

    if _table_exists(conn, "vec_chunks_fallback"):
        rows = conn.execute(
            "SELECT chunk_id, embedding FROM vec_chunks_fallback"
        ).fetchall()
        scored: list[tuple[float, int]] = []
        q_len = len(norm_q)
        for chunk_id, blob in rows:
            vec = deserialize_f32(blob)
            if len(vec) != q_len:
                continue
            sim = cosine_similarity(norm_q, vec)
            dist = max(0.0, 1.0 - sim)
            scored.append((dist, int(chunk_id)))
        scored.sort(key=lambda item: (item[0], item[1]))
        return [(cid, dist) for dist, cid in scored[: int(candidate_k)]]

    return []


def _fetch_chunk_metadata(
    conn: sqlite3.Connection,
    chunk_ids: Sequence[int],
) -> dict[int, dict[str, Any]]:
    if not chunk_ids or not _table_exists(conn, "chunks"):
        return {}

    cols = _table_columns(conn, "chunks")
    select_cols = ["id"]
    for col in ("doc_id", "page_num", "page_start", "page_end", "text", "content", "embedded_model"):
        if col in cols:
            select_cols.append(col)

    placeholders = ",".join("?" for _ in chunk_ids)
    sql = f"SELECT {', '.join(select_cols)} FROM chunks WHERE id IN ({placeholders})"
    rows = conn.execute(sql, [int(cid) for cid in chunk_ids]).fetchall()

    meta: dict[int, dict[str, Any]] = {}
    for row in rows:
        record = dict(zip(select_cols, row))
        cid = int(record["id"])
        text_val = record.get("text") if "text" in record else record.get("content", "")
        page_num = (
            record.get("page_num")
            if "page_num" in record
            else record.get("page_start")
        )
        meta[cid] = {
            "doc_id": record.get("doc_id"),
            "page_num": page_num,
            "text": text_val or "",
            "embedded_model": record.get("embedded_model"),
        }
    return meta


def hybrid_rrf_search(
    conn: sqlite3.Connection,
    query: str,
    query_vec: Sequence[float] | None,
    fts_query: str | None,
    *,
    limit: int = 8,
    candidate_k: int = 40,
    rrf_k: int = 60,
    weight_fts: float = 1.0,
    weight_vec: float = 1.0,
) -> list[dict[str, Any]]:
    """Reciprocal Rank Fusion over FTS5 BM25 + vector nearest neighbors.

    Works cleanly during partial backfill (where only a subset of chunks have
    vectors) and degrades to FTS5-only when `query_vec` is None or no vector
    table is populated.
    """
    if limit <= 0:
        return []
    if rrf_k <= 0:
        raise ValueError("rrf_k must be positive")

    effective_fts = fts_query if fts_query is not None else query
    fts_hits = _run_fts_candidates(conn, effective_fts, candidate_k) if weight_fts > 0 else []
    vec_hits = _run_vec_candidates(conn, query_vec, candidate_k) if weight_vec > 0 else []

    fused: dict[int, dict[str, Any]] = {}

    for rank, (chunk_id, bm25_score) in enumerate(fts_hits, start=1):
        entry = fused.setdefault(
            chunk_id,
            {
                "chunk_id": chunk_id,
                "rrf_score": 0.0,
                "fts_rank": None,
                "vec_rank": None,
                "bm25_score": None,
                "vec_distance": None,
                "sources": [],
            },
        )
        entry["rrf_score"] += float(weight_fts) / (rrf_k + rank)
        entry["fts_rank"] = rank
        entry["bm25_score"] = bm25_score
        entry["sources"].append("fts")

    for rank, (chunk_id, vec_dist) in enumerate(vec_hits, start=1):
        entry = fused.setdefault(
            chunk_id,
            {
                "chunk_id": chunk_id,
                "rrf_score": 0.0,
                "fts_rank": None,
                "vec_rank": None,
                "bm25_score": None,
                "vec_distance": None,
                "sources": [],
            },
        )
        entry["rrf_score"] += float(weight_vec) / (rrf_k + rank)
        entry["vec_rank"] = rank
        entry["vec_distance"] = vec_dist
        entry["sources"].append("vec")

    ranked = sorted(
        fused.values(),
        key=lambda item: (-item["rrf_score"], item["chunk_id"]),
    )[: int(limit)]

    chunk_meta = _fetch_chunk_metadata(conn, [item["chunk_id"] for item in ranked])
    for item in ranked:
        meta = chunk_meta.get(item["chunk_id"], {})
        item["doc_id"] = meta.get("doc_id")
        item["page_num"] = meta.get("page_num")
        item["text"] = meta.get("text", "")
        item["embedded_model"] = meta.get("embedded_model")

    return ranked
