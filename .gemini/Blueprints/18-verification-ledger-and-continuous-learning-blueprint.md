# Blueprint 18 — Verification Ledger, Evidence Gate & Local Continuous Learning

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.4.0` (`src-tauri/Cargo.toml`)
- **Series Scope (3-Blueprint Wave 3):**
  - **BP-18 (This File):** Verification Ledger & Evidence Gate + Local Procedural Memory / Continuous Learning
  - **BP-19 (Planned):** Plugin & Skill Security Scanner (*AgentShield* patterns) + Manifest-Driven Skill/Plugin Manager
  - **BP-20 (Planned):** Lazy Downstream Plugin Packs (`Scrapling` + `greenci`)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Architecture (Ready for Implementation — enriched with Laminar-style SQL Trace Spans)

## 1. Executive Summary & Lean Design Goals

AirLock already possesses high-signal runtime telemetry that most agent harnesses lack: deterministic SHA-256 file snapshots (`snapshots/`), *Revert Turn Group* events, structured command execution outcomes (`jobs.rs`), and persistent per-workspace session state (`checkpoints.rs`, `handoff.rs`).

Blueprint 18 connects two tightly coupled capabilities on top of those exact seams—without introducing cloud dependencies, Docker, graph databases, or heavy Python runtimes:

1. **Verification Ledger & Evidence Gate** *(adapted from `DeadInternetStudios/100x-engineer-skill`)*: Tracks verification claims against real file SHA-256 hashes and observed command exit codes, marking claims `stale` automatically when covered files change and flagging unverified milestones at `session_checkpoint(op="save")`.
2. **Local Procedural Memory / Continuous Learning** *(synthesizing `liza-studio/skillmem`, `zjunlp/MemP`, `getzep/graphiti`, and `vectorize-io/hindsight`)*: Extracts reusable `trigger -> steps -> outcome -> lesson` procedures from real AirLock work sessions into a portable local SQLite database (`airlock-data/memory.db`), scored by observed test/verification evidence, versioned bi-temporally (`valid_from`, `valid_until`, `supersedes_id`), decayed when unused, and strictly isolated by provenance/trust from user-authored rules (`GEMINI.md`).

### Explicit Non-Goals (Lean Guardrails)
- **No model fine-tuning or cloud memory sync.** Everything stays 100% local and portable under AirLock's resolved data directory (`~/.smart-tauri-hub/` or `airlock-data/`).
- **No external Graph DB (Neo4j) or vector server.** Full-text search uses SQLite FTS5; temporal superseding uses relational foreign keys (`supersedes_id`).
- **No replacing `egm-*` or `verify-and-stop`.** This blueprint strengthens AirLock's runtime harness beneath existing skills.
- **No autonomous self-modifying `GEMINI.md`.** Agent-extracted memories stay `candidate` or `verified_run` unless explicitly promoted by the user.

## 2. Pillar A — Verification Ledger & Evidence Gate

### 2.1 Core Data Model (`src-tauri/src/verification_ledger.rs`)
Persisted per-workspace (either inside `<workspace>/.airlock/verification-ledger.json` for git-portable branch tracking or mirrored into SQLite—**Discussion Point #1**).

```rust
pub struct VerificationEntry {
    pub id: String,                     // stable slug, e.g. "cargo-test-mcp-server"
    pub workspace_id: String,
    pub claim: String,                  // concise invariant / acceptance statement
    pub command: String,                // exact command executed via jobs.rs / run_command
    pub covered_paths: Vec<String>,     // relative paths guarded by this check
    pub covered_hashes: HashMap<String, String>, // path -> SHA-256 at verification time
    pub last_exit_code: Option<i32>,
    pub last_output_excerpt: String,    // compressed tail (<= 512 chars)
    pub status: VerificationStatus,     // Pass | Fail | Stale | Waived
    pub waiver_reason: Option<String>,  // explicit reason if intentionally waived
    pub verified_at: String,            // RFC3339
    pub git_head: Option<String>,
}
```

### 2.2 Automatic Stale Detection
- Whenever `verification_status` is queried, or when `session_checkpoint(op="save", status="ready_to_verify" | "completed")` is called:
  1. Recompute SHA-256 for every path in `covered_paths` (reusing existing `sha2` crate in `Cargo.toml`).
  2. If any file hash differs from `covered_hashes` (or file was deleted), transition status to **`Stale`** automatically.
  3. Any `multi_surgical_edit` or `write_file_jailed` touching a covered path also marks matching entries `Stale` in memory.

### 2.3 Evidence Gate Integration (`src-tauri/src/checkpoints.rs` & `handoff.rs`)
- Extend `SessionCheckpoint` with optional `evidence_summary`:
  - `passed_checks: Vec<String>`
  - `stale_checks: Vec<String>`
  - `failed_checks: Vec<String>`
  - `waived_checks: Vec<(String, String)>`
- **Soft Gate vs. Strict Gate (Discussion Point #2):**
  - Default (**Soft Gate**): `session_checkpoint(op="save")` succeeds but emits a prominent `[EVIDENCE_WARNING]` banner + records unverified/stale claims in `.airlock/HANDOFF.md` if `status == "ready_to_verify"` while checks are `Stale`/`Fail`.
  - Optional (**Strict Gate** per workspace): blocks `status="completed"` unless all touched-file checks are `Pass` or explicitly `Waived` with reason.

## 3. Pillar B — Local Procedural Memory (4-Repo Synthesis)

### 3.1 Synthesis Architecture

| Layer | Source Pattern | Concrete Design in AirLock |
| :--- | :--- | :--- |
| **Storage, Scoring, Trust** | `skillmem` | Local SQLite (`memory.db`) + FTS5; `strength` earned only via verified outcomes; strict `provenance` & `trust_level` separation |
| **2-Tier Abstraction** | `MemP` | `tier = recipe` (workspace/error-specific) auto-nominated to `tier = playbook` (cross-workspace) after `>= 3` verified reuses |
| **Bi-Temporal Superseding** | `Graphiti` | `valid_from`, `valid_until`, `supersedes_id`, `code_hash` prevent stale advice from conflicting with newer architecture |
| **Isolated Reflection** | `Hindsight` | Tool-less reflection pass at checkpoint/idle consolidates raw episodes into clean candidate lessons |

### 3.2 SQLite Schema (`airlock-data/memory.db`)

> **Dependency Trade-off (Discussion Point #3):** `src-tauri/Cargo.toml` does not yet include `rusqlite`. Adding `rusqlite = { version = "0.32", features = ["bundled"] }` adds ~1–1.5 MB to the release binary and compiles cleanly on `x86_64-pc-windows-gnu` (already used by AirLock), giving full FTS5 + ACID transactions with zero external DLLs.

```sql
CREATE TABLE episodes (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    kind TEXT NOT NULL,            -- 'error_fix_pass' | 'revert_group' | 'checkpoint_note'
    trigger_text TEXT NOT NULL,    -- failing command / error signature / edit summary
    resolution_text TEXT NOT NULL, -- edited paths + passing command
    linked_files_json TEXT NOT NULL,
    evidence_exit_code INTEGER,
    created_at TEXT NOT NULL,
    consolidated INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE memories (
    id TEXT PRIMARY KEY,
    workspace_id TEXT,             -- NULL for cross-workspace 'playbook'
    tier TEXT NOT NULL,            -- 'recipe' | 'playbook'
    trigger_pattern TEXT NOT NULL,
    steps TEXT NOT NULL,
    outcome TEXT NOT NULL,
    lesson TEXT NOT NULL,
    covered_paths_json TEXT NOT NULL,
    code_hash TEXT,                -- SHA-256 snapshot binding (links to Pillar A)
    strength REAL NOT NULL DEFAULT 1.0,
    reuse_count INTEGER NOT NULL DEFAULT 0,
    provenance TEXT NOT NULL,      -- 'user_rule' | 'verified_run' | 'agent_inferred'
    trust_level TEXT NOT NULL,     -- 'trusted' | 'candidate' | 'quarantined'
    valid_from TEXT NOT NULL,
    valid_until TEXT,              -- NULL = active; set when superseded/deprecated
    supersedes_id TEXT REFERENCES memories(id),
    last_used_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE VIRTUAL TABLE memories_fts USING fts5(
    trigger_pattern, steps, lesson, content='memories', content_rowid='rowid'
);

-- Adapted from lmnr-ai/lmnr (Laminar): compact SQL-queryable local trace spans
-- so coding agents can self-diagnose failed tool runs without Docker/ClickHouse.
CREATE TABLE trace_spans (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    parent_span_id TEXT,
    tool_name TEXT NOT NULL,
    status TEXT NOT NULL,           -- 'ok' | 'error' | 'reverted' | 'blocked'
    duration_ms INTEGER NOT NULL,
    tokens_est INTEGER NOT NULL DEFAULT 0,
    input_summary TEXT NOT NULL,    -- compressed <= 256 chars (redacted via BP-19 kingfisher)
    output_summary TEXT NOT NULL,   -- compressed <= 512 chars
    created_at TEXT NOT NULL
);
CREATE INDEX idx_trace_spans_ws_time ON trace_spans(workspace_id, created_at DESC);
```

### 3.3 Deterministic Lifecycle (Capture -> Reflect -> Recall -> Reinforce/Decay)

1. **Zero-Token Capture (`src-tauri/src/memory_store.rs`):**
   - Hooks into `jobs.rs` (command fail -> edit -> same command pass) and snapshot revert (`Revert Turn Group`).
   - Appends compact `episodes` rows locally with zero LLM calls and zero latency impact on WebMCP turns.
2. **Sandboxed Reflection (Anti-Recursion & Anti-Injection):**
   - Triggered manually (`memory_reflect`), optionally on `session_checkpoint(op="save")`, or via idle background job.
   - **Hard Security Rule (from `skillmem` v0.10):** The reflector prompt runs with **zero tools attached**, strict output JSON schema, and a per-workspace cooldown/rate-limit (prevents runaway recursion loops).
   - Output is always stored as `provenance = 'agent_inferred'`, `trust_level = 'candidate'` unless directly backed by a passing verification ledger entry (`provenance = 'verified_run'`).
3. **Token-Budgeted Recall (`batch_inspect`, `local_agent`, MCP Resource):**
   - New read-only MCP resource: `airlock://memory/relevant` (and optional `include_memory: bool` in `batch_inspect`, default `true` capped at **max 3–5 entries / <= 600 chars**).
   - Ranking formula: `bm25(memories_fts) * strength * recency_weight * trust_multiplier`, strictly filtered to `valid_until IS NULL` and `trust_level != 'quarantined'`.
   - Always prefixed with a provenance tag (`[VERIFIED_MEMORY]` vs `[CANDIDATE_MEMORY]`), never masquerading as `GEMINI.md`.
4. **Evidence-Based Reinforcement, Decay & Superseding:**
   - **Reinforce (`+0.5` strength):** When a recalled memory's workspace achieves a passing verification entry on overlapping files.
   - **Penalize (`-1.0` strength / mark `stale`):** When a turn using that memory triggers *Revert Turn Group* or a verification failure.
   - **Time Decay:** Gentle exponential decay (e.g., 30-day half-life for unused `candidate` memories; `trusted` user-approved memories never decay below floor `1.0`).
   - **Supersede:** When a newer `verified_run` memory resolves the same `trigger_pattern` / `covered_paths`, set `old.valid_until = now` and `new.supersedes_id = old.id`.

## 4. UI & MCP Surface (Obsidian Studio)

- **MCP Tools / Resources (Compact WebMCP Footprint):**
  - Avoid tool bloat: expose via **1 unified tool** `memory_ops(op: 'search' | 'record' | 'reinforce' | 'deprecate' | 'reflect' | 'ledger_status' | 'query_traces')` OR keep read access on `airlock://memory/relevant` + `airlock://verification/ledger` + `airlock://traces/recent` resources and attach verification fields directly to `session_checkpoint`.
- **Desktop UI (`Diff & Audit` or `Hub & Tools` sub-panel):**
  - Compact list of active memories with badges (`Verified`, `Candidate`, `Stale`, `Superseded`) and strength bar.
  - One-click human actions: **Trust**, **Promote to `SKILL.md`**, **Deprecate**, **Delete**.
  - Compact Verification Ledger strip showing `Pass / Stale / Fail` checks for the active workspace.

## 5. Phased Implementation Plan (Preview)

1. **Phase 1 — Verification Ledger Core:** `verification_ledger.rs`, SHA-256 stale detection, `jobs.rs` auto-recording hook, `checkpoints.rs` soft evidence gate + unit tests.
2. **Phase 2 — SQLite Procedural Memory Store:** Add bundled `rusqlite`, `memory_store.rs` schema + FTS5 + bi-temporal supersede + decay math + deterministic episode capture from `jobs.rs` & revert events.
3. **Phase 3 — Recall Injection & Sandboxed Reflector:** Inject top-K relevant memories into `batch_inspect` / `local_agent` / MCP resources with provenance tags + tool-less reflection trigger.
4. **Phase 4 — UI Controls & Promote-to-Skill:** Obsidian Studio panel for reviewing/trusting/promoting memories and viewing live ledger status.

## 6. Locked Architecture Decisions

1. **Ledger & Trace Storage Scope:** Stored inside `airlock-data/memory.db` (zero untracked files in target workspaces; optional on-demand export to `<workspace>/.airlock/verification-ledger.json` when sharing across Git branches).
2. **Evidence Gate Strictness:** **Soft Gate** by default (`[EVIDENCE_WARNING]` banner + recorded in `.airlock/HANDOFF.md`), with an opt-in **Strict Gate** toggle per workspace.
3. **SQLite Engine:** Add `rusqlite = { version = "0.32", features = ["bundled"] }` (~1.5 MB binary growth, zero external DLLs, native FTS5 + ACID transactions, compatible with `x86_64-pc-windows-gnu`).
4. **Reflection Trigger:** Runs **manually (`memory_ops(op="reflect")`) or on `session_checkpoint(op="save")`** (predictable token cost, zero surprise background LLM calls), strictly in tool-less sandboxed mode.
5. **Trace Retention:** Ring-buffer pruning on `trace_spans` (keep latest 5,000 spans or 30 days per workspace) so `memory.db` stays compact and portable.
