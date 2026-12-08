# Blueprint 21 — Wave 4: Code Intelligence & Token Efficiency 2.0

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.4.0` (`src-tauri/src/jobs.rs`, `src-tauri/src/lsp_bridge.rs`, `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/Cargo.toml`)
- **Wave 4 Series Scope (After Wave 3 BP-18/19/20):**
  - **BP-21 (This File):** Command-Aware Token Compression (`rtk-oss` Apache-2.0) + Structural AST Search/Rewrite (`ast-grep-core`) + Zero-Index AST Block-Snapping & Session Dedup (`probe` patterns) + Native Repo-Map (`code2prompt-core`)
  - **BP-22 (Planned):** Kernel OS Sandbox (`microsoft/mxc`), Phantom Credentials (`nono-proxy` patterns), Parallel Worktree 2.0 (`worktrunk` patterns), and ACP v2 Conductor (`agentclientprotocol/rust-sdk`)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Architecture (Wave 4 — Scheduled After Wave 3)

## 1. Executive Summary & Lean Design Goals

AirLock already saves significant tokens via `batch_inspect`, `tree-sitter` symbol outlines, `lsp_bridge.rs`, and generic log truncation. Blueprint 21 pushes AirLock's **in-process Rust code intelligence and token compression** to 2026 SOTA without adding Python runtimes, local LLM/ONNX embedding models, or external daemons:

1. **Command-Aware Semantic Log Compression (`src-tauri/src/command_filters.rs`)** *(adapted strictly from Apache-2.0 `rtk-oss` in [rtk-ai/rtk](https://github.com/rtk-ai/rtk))*: Replaces blind tail-truncation in `jobs.rs` / `run_command` with `<25 ms` command-specific semantic filters (`cargo test/check/clippy`, `git status/diff/log`, `npm/vitest/tsc`), preserving every failure assertion while compressing passing noise by 60–90%.
2. **In-Process Structural AST Search & Safe Codemods (`src-tauri/src/ast_rewrite.rs`)** *(using MIT crates from [ast-grep/ast-grep](https://github.com/ast-grep/ast-grep))*: Embeds `ast-grep-core` + `ast-grep-language` behind AirLock's existing `semantic-ast` Cargo feature so agents can search and refactor code with readable code patterns (`$VAR`, `$$$`) instead of fragile regex or text blocks.
3. **Zero-Index Boolean Search, AST Block-Snapping & Session Dedup (`batch_inspect`)** *(adapted from Apache-2.0 [probelabs/probe](https://github.com/probelabs/probe))*: Upgrades `smart_search` inside `batch_inspect` with boolean operators (`AND`/`OR`/`NOT`), automatic enclosing `tree-sitter` block-snapping, and per-session `(path, symbol_hash)` deduplication so agents stop wasting tokens re-reading unchanged functions across turns.
4. **Native Repo-Map & Pre-Flight Token Estimator** *(optional `code2prompt-core` MIT crate from [mufeedvh/code2prompt](https://github.com/mufeedvh/code2prompt))*: Fast `.gitignore`-aware repo skeleton with token budget awareness.

### Explicit Non-Goals & License Hygiene
- **Strict OSI-Only Boundary for `rtk`:** Only port/adapt filters from the **Apache-2.0 `rtk-oss`** boundary. Never copy `BUSL-1.1` engine/daemon code from `rtk`.
- **No Local ONNX Embedding Models (`BeaconBay/ck` deferred):** Keeps AirLock's binary lightweight and avoids gigabyte model downloads or CPU spikes on laptops.
- **Zero New MCP Tool Bloat:** Wire structural search/rewrite and session-dedup into existing `batch_inspect` / `multi_surgical_edit` seams (or 1 focused `ast_ops` tool) rather than proliferating 10+ overlapping tools.

## 2. Pillar 1 — Command-Aware Token Compression (`rtk-oss` Filters)

### 2.1 Integration Seam (`src-tauri/src/jobs.rs`)
Every command executed via `run_command` / `verify_command` currently passes raw stdout/stderr through generic line capping. Insert a deterministic filter stage before returning to MCP/LocalAgent:

```rust
pub struct FilteredCommandOutput {
    pub summary: String,            // semantically compressed output
    pub raw_log_path: PathBuf,      // full uncompressed output on disk (fail-open pointer)
    pub raw_bytes: usize,
    pub compressed_bytes: usize,
    pub filter_name: &'static str,  // e.g. "cargo_test" | "cargo_clippy" | "git_diff" | "vitest" | "raw"
}
```

### 2.2 Initial High-Value Filter Set (AirLock + General Dev)
1. **`cargo test`:** Collapse passing test lines into `PASS: N passed, 0 failed (elapsed)`; keep **100%** of failing test names, panic messages, and backtrace frames.
2. **`cargo check` / `cargo clippy`:** Group duplicate warnings by lint rule + file:line, strip repetitive `note:` / help ASCII boxes unless error-level.
3. **`vitest` / `npm test` / `tsc`:** Collapse passed test files into summary counts; retain full failure diffs and exact TS error codes (`TS2345`).
4. **`git status` / `git diff` / `git log`:** Compact hunk headers, collapse lockfile/generated diffs (`Cargo.lock`, `package-lock.json`) to `+X/-Y lines` summary lines.
5. **Fail-Open Guarantee:** If a filter encounters unexpected format or panics, fall back immediately to existing Token Guard truncation and always emit `[FULL_LOG: <rel_path>]` so the agent can inspect raw lines if needed.
6. **Telemetry Hook:** Record `raw_bytes - compressed_bytes` into `usage_ledger.rs` so the Obsidian Studio dashboard displays real cumulative token savings.

## 3. Pillar 2 — Structural AST Search & Safe Rewriting (`ast-grep-core`)

### 3.1 Cargo Feature Wiring (`src-tauri/Cargo.toml`)
Attach `ast-grep-core` and `ast-grep-language` under the existing `semantic-ast` feature flag (reusing AirLock's `tree-sitter` foundation):
- Supports Rust, TypeScript, JavaScript, Python, Go, C/C++ (directly benefiting both `@tauri-mcp-hub` and `@cs16`).
- Zero subprocess spawning—runs in-process across parallel file walks (`ignore` crate already in `Cargo.toml`).

### 3.2 Safety & Rollback Integration
- **Read mode (`structural_search`):** Pattern with metavariables (e.g., `state.resolve_workspace($ARG)`) returns compact `file:line` + matched AST node without regex false positives in comments/strings.
- **Write mode (`structural_rewrite`):**
  1. Dry-run preview returns affected file count and unified diff.
  2. Apply mode executes through AirLock's **existing group SHA-256 snapshot** (supporting 1-click *Revert Turn Group*), guardrail gate, and optional warm LSP diagnostics (`post_check_lsp: true`).

## 4. Pillar 3 — Zero-Index AST Block-Snapping & Session Dedup (`probe` Patterns)

### 4.1 Upgrades Inside `batch_inspect` (`searches` & `symbol_reads`)
1. **Boolean Query Support:** Parse `AND`, `OR`, `NOT`, and `ext:rs` in `smart_search` before scoring hits with lightweight BM25.
2. **AST Block-Snapping (`snap_to_ast: true`):** Instead of returning arbitrary `±3` surrounding lines that cut functions in half, snap each match to its enclosing `tree-sitter` function/struct/impl node (capped by `max_lines`).
3. **Per-Session Deduplication (`session_seen_blocks`):**
   - Track `(rel_path, node_start_byte, sha256(block))` per active MCP/LocalAgent session.
   - If the agent requests or matches an identical unchanged AST block already returned earlier in the same session, return a 1-line stub `[UNCHANGED_IN_SESSION: path:L10-L42 (hash: a1b2c3)]` (with `force_full: true` escape hatch).
   - Automatically invalidated whenever `multi_surgical_edit`, `write_file_jailed`, or external file watcher (`notify`) modifies the file.

## 5. Pillar 4 — Native Repo-Map (`code2prompt-core`)

- Add `code2prompt-core` (MIT) to power an optional `repo_map` operation in `batch_inspect` / `workspace://repo-map` resource:
  - Generates a `.gitignore`-respecting compact entity map (key files, exported symbols, and token estimates) bounded to a configurable `max_tokens` budget (default `1500` tokens).

## 6. Phased Implementation Plan (Wave 4)

1. **Phase 1 — `rtk-oss` Semantic Command Filters:** Implement `command_filters.rs` (`cargo`, `vitest/tsc`, `git`) + fail-open tests + `usage_ledger.rs` savings counter.
2. **Phase 2 — `probe` AST Block-Snapping & Session Dedup:** Upgrade `batch_inspect` search/read pipeline + invalidation tests on file edits.
3. **Phase 3 — `ast-grep-core` Structural Search & Rewrite:** Add crates under `semantic-ast`, wire through group snapshot rollback + warm LSP check.
4. **Phase 4 — `code2prompt-core` Repo-Map:** Expose bounded `workspace://repo-map` resource and pre-flight token estimator.
