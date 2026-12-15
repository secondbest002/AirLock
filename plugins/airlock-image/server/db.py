"""SQLite + FTS5 local database layer for ImageAir (.imageair/imageair.sqlite)."""

from __future__ import annotations

import json
import re
import sqlite3
import uuid
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import Iterator

SCHEMA_SQL = """
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS assets (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    rel_path TEXT NOT NULL UNIQUE,
    current_version_id TEXT,
    format TEXT NOT NULL,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    aspect_ratio TEXT NOT NULL DEFAULT 'unknown',
    has_alpha INTEGER NOT NULL DEFAULT 0,
    c2pa_status TEXT NOT NULL DEFAULT 'none',
    generator_tag TEXT NOT NULL DEFAULT 'manual',
    phash TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    notes TEXT NOT NULL DEFAULT '',
    bible_id TEXT,
    trashed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
    asset_id UNINDEXED,
    title,
    tags_json,
    prompt_text,
    notes,
    tokenize = 'unicode61'
);

CREATE TABLE IF NOT EXISTS versions (
    id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL,
    version_num INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    blob_path TEXT NOT NULL,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    format TEXT NOT NULL,
    generator_tag TEXT NOT NULL DEFAULT 'manual',
    prompt_id TEXT,
    prompt_snapshot TEXT NOT NULL DEFAULT '',
    pinned_refs_json TEXT NOT NULL DEFAULT '[]',
    note TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE(asset_id, version_num),
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS bibles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL DEFAULT 'character',
    canon_asset_id TEXT,
    ref_asset_ids_json TEXT NOT NULL DEFAULT '[]',
    locked_tokens_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS prompts (
    id TEXT PRIMARY KEY,
    target_generator TEXT NOT NULL DEFAULT 'nano-banana-3',
    job_mode TEXT NOT NULL DEFAULT 'create',
    bible_id TEXT,
    contact_sheet_id TEXT,
    blocks_json TEXT NOT NULL DEFAULT '{}',
    compiled_text TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 0,
    auto_bind_next INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ingest_inbox (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    staging_path TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    phash TEXT NOT NULL DEFAULT '',
    detected_generator TEXT NOT NULL DEFAULT 'manual',
    c2pa_summary TEXT NOT NULL DEFAULT '',
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending',
    bound_prompt_id TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS image_jobs (
    job_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    progress REAL NOT NULL DEFAULT 0.0,
    message TEXT NOT NULL DEFAULT '',
    result_json TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS asset_colors (
    asset_id TEXT NOT NULL,
    rank INTEGER NOT NULL,
    hex TEXT NOT NULL,
    l REAL NOT NULL,
    c REAL NOT NULL,
    h REAL NOT NULL,
    PRIMARY KEY (asset_id, rank),
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS asset_ai_metadata (
    asset_id TEXT PRIMARY KEY,
    generator_app TEXT NOT NULL DEFAULT '',
    positive_prompt TEXT NOT NULL DEFAULT '',
    negative_prompt TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    seed TEXT,
    steps INTEGER,
    cfg REAL,
    sampler TEXT NOT NULL DEFAULT '',
    raw_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL,
    FOREIGN KEY(asset_id) REFERENCES assets(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_assets_phash ON assets(phash);
CREATE INDEX IF NOT EXISTS idx_assets_bible ON assets(bible_id);
CREATE INDEX IF NOT EXISTS idx_assets_trashed ON assets(trashed_at);
CREATE INDEX IF NOT EXISTS idx_versions_asset ON versions(asset_id, version_num);
CREATE INDEX IF NOT EXISTS idx_ingest_status ON ingest_inbox(status, created_at);
CREATE INDEX IF NOT EXISTS idx_prompts_active ON prompts(is_active, created_at);
CREATE INDEX IF NOT EXISTS idx_image_jobs_updated ON image_jobs(updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_asset_colors_oklch ON asset_colors(h, l, c);
"""

_FTS_TOKEN_RE = re.compile(r"[0-9A-Za-z_]+", re.UNICODE)


def utc_now() -> str:
    """Return current UTC timestamp in ISO-8601 format."""
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def new_id(prefix: str) -> str:
    """Generate a compact prefixed identifier (e.g., ast_a1b2c3d4e5f6)."""
    return f"{prefix}_{uuid.uuid4().hex[:12]}"


def build_fts_query(raw_query: str) -> str:
    """Convert user search text into a safe FTS5 prefix MATCH expression."""
    tokens = _FTS_TOKEN_RE.findall(raw_query or "")
    if not tokens:
        return ""
    return " AND ".join(f'"{tok}"*' for tok in tokens)


def upsert_asset_fts(
    conn: sqlite3.Connection,
    asset_id: str,
    title: str,
    tags: list[str] | str,
    prompt_text: str = "",
    notes: str = "",
) -> None:
    """Replace the FTS5 index row for a given asset_id."""
    if isinstance(tags, list):
        tags_text = " ".join(str(t) for t in tags)
    else:
        try:
            parsed = json.loads(tags)
            tags_text = " ".join(str(t) for t in parsed) if isinstance(parsed, list) else str(tags)
        except Exception:
            tags_text = str(tags)

    conn.execute("DELETE FROM assets_fts WHERE asset_id = ?", (asset_id,))
    conn.execute(
        "INSERT INTO assets_fts (asset_id, title, tags_json, prompt_text, notes) VALUES (?, ?, ?, ?, ?)",
        (asset_id, title or "", tags_text, prompt_text or "", notes or ""),
    )


def delete_asset_fts(conn: sqlite3.Connection, asset_id: str) -> None:
    """Remove an asset's entry from the FTS5 index."""
    conn.execute("DELETE FROM assets_fts WHERE asset_id = ?", (asset_id,))


def upsert_asset_colors(
    conn: sqlite3.Connection,
    asset_id: str,
    palette: list[dict[str, object]],
) -> None:
    """Replace the OKLCH dominant color palette rows for a given asset_id."""
    conn.execute("DELETE FROM asset_colors WHERE asset_id = ?", (asset_id,))
    if not palette:
        return
    rows = []
    for idx, swatch in enumerate(palette, start=1):
        rank = int(swatch.get("rank", idx))
        rows.append(
            (
                asset_id,
                rank,
                str(swatch.get("hex", "#000000")).lower(),
                float(swatch.get("l", 0.0)),
                float(swatch.get("c", 0.0)),
                float(swatch.get("h", 0.0)),
            )
        )
    conn.executemany(
        "INSERT INTO asset_colors (asset_id, rank, hex, l, c, h) VALUES (?, ?, ?, ?, ?, ?)",
        rows,
    )


def upsert_asset_ai_metadata(
    conn: sqlite3.Connection,
    asset_id: str,
    ai_meta: dict[str, object],
) -> None:
    """Store normalized zero-decode AI generation metadata for an asset."""
    if not ai_meta or not any(
        ai_meta.get(k) not in (None, "", {})
        for k in ("generator_app", "positive_prompt", "negative_prompt", "model", "seed", "steps", "cfg", "sampler")
    ):
        return
    seed_val = ai_meta.get("seed")
    steps_val = ai_meta.get("steps")
    cfg_val = ai_meta.get("cfg")
    conn.execute(
        """
        INSERT INTO asset_ai_metadata (
            asset_id, generator_app, positive_prompt, negative_prompt,
            model, seed, steps, cfg, sampler, raw_json, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(asset_id) DO UPDATE SET
            generator_app = excluded.generator_app,
            positive_prompt = excluded.positive_prompt,
            negative_prompt = excluded.negative_prompt,
            model = excluded.model,
            seed = excluded.seed,
            steps = excluded.steps,
            cfg = excluded.cfg,
            sampler = excluded.sampler,
            raw_json = excluded.raw_json,
            updated_at = excluded.updated_at
        """,
        (
            asset_id,
            str(ai_meta.get("generator_app") or ""),
            str(ai_meta.get("positive_prompt") or ""),
            str(ai_meta.get("negative_prompt") or ""),
            str(ai_meta.get("model") or ""),
            str(seed_val) if seed_val is not None else None,
            int(steps_val) if steps_val is not None else None,
            float(cfg_val) if cfg_val is not None else None,
            str(ai_meta.get("sampler") or ""),
            json.dumps(ai_meta, ensure_ascii=False),
            utc_now(),
        ),
    )


class ImageAirDB:
    """Manages `.imageair/` directories and SQLite FTS5 connections for a library root."""

    def __init__(self, library_root: Path | str) -> None:
        self.library_root = Path(library_root).resolve()
        self.meta_dir = self.library_root / ".imageair"
        self.db_path = self.meta_dir / "imageair.sqlite"
        self.blobs_dir = self.meta_dir / "blobs"
        self.thumbs_dir = self.meta_dir / "thumbs"
        self.trash_dir = self.meta_dir / "trash"
        self.handoff_dir = self.meta_dir / "handoff"
        self.init_schema()

    def ensure_dirs(self) -> None:
        self.library_root.mkdir(parents=True, exist_ok=True)
        for directory in (
            self.meta_dir,
            self.blobs_dir,
            self.thumbs_dir,
            self.trash_dir,
            self.handoff_dir,
        ):
            directory.mkdir(parents=True, exist_ok=True)

    @contextmanager
    def connect(self) -> Iterator[sqlite3.Connection]:
        self.ensure_dirs()
        conn = sqlite3.connect(str(self.db_path), timeout=15.0)
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA foreign_keys = ON;")
        try:
            yield conn
            conn.commit()
        except Exception:
            conn.rollback()
            raise
        finally:
            conn.close()

    def init_schema(self) -> None:
        self.ensure_dirs()
        conn = sqlite3.connect(str(self.db_path), timeout=15.0)
        try:
            conn.executescript(SCHEMA_SQL)
            conn.commit()
        finally:
            conn.close()
