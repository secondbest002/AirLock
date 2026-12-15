# Blueprint 31 — CodeAir Evidence-Gated Workflow & Escalating Circuit Breaker

> **Status:** Phase 1 Implemented · Phase 2 & 3 Implementation Target  
> **Scope:** `src-tauri/src/` (`verification_ledger.rs`, `checkpoints.rs`, `tools_extra.rs`, `tools/guardrail.rs`, `tools/schemas.rs`, `tools/mod.rs`, `tools/revert.rs`, `webmcp_harness.rs`, `commands/memory.rs`, `main.rs`)

---

## 1. Phase 1 Summary (Baseline Implemented)
- `VerificationTracker` passively tracks mutated workspace paths (`dirty_paths`), snapshots `covered_paths` + SHA-256 `covered_hashes` + `git_head` at command start (`t=0`), and writes `.airlock/verification-ledger.json` deterministically (`cmd:<slug>`) on completion (`t=1`), immediately running `refresh_stale_entries` (anti-TOCTOU).
- Pure edits only invalidate existing ledger entries (`Pass -> Stale`) and never spam empty `.airlock/` files.

---

## 2. Phase 2 — Evidence-Gated Workflow Hardening

### 2.1 Verifiable Code Filter & Coverage Gate
- **`is_verifiable_code_path(rel_path)`**: Excludes ignored paths (`.airlock/`, `.git/`, `target/`, `node_modules/`, `dist/`, `.venv/`) and non-code assets (`.md`, `.txt`, images, fonts, `.lock`, `.log`); includes source/script extensions (`.rs`, `.ts`, `.tsx`, `.js`, `.jsx`, `.py`, `.go`, `.css`, `.html`, `.sql`, `.sh`, `.ps1`, etc.) and build/CI manifests (`Cargo.toml`, `package.json`, `tsconfig.json`, `pyproject.toml`, `tauri.conf.json`, `vite.config.*`, `.github/workflows/*`).
- **`evaluate_evidence_gate_for_paths(strict, required_code_paths, require_coverage)`**: Fixes the empty-ledger bypass. When `require_coverage=true`, every required verifiable code path must appear in at least one `Pass` or `Waived` entry; otherwise missing paths trigger `Block` (strict) or `Warn` (soft).

### 2.2 Mode Enforcement Matrix
| Operation | `Efficiency` / `Chat` / `Task` | `Accuracy` | `Hardcore` |
| :--- | :--- | :--- | :--- |
| `session_checkpoint(op="save", status="completed")` | Soft `[EVIDENCE_WARNING]` (unless `strict_evidence_gate=true`) | Strict `Block` on `Fail` or `Stale` | Strict `Block` on `Fail`, `Stale`, or uncovered `dirty_code_files` |
| `git_ops(op="commit")` (staged verifiable code > 0) | Existing `pre_commit` hooks only | Strict `Block` on `Fail` or `Stale` | Strict `Block` on `Fail`, `Stale`, or uncovered staged code files |

### 2.3 Anti-Reward-Hacking Waiver (`memory_ops(op="ledger_waive")`)
- Adds `op="ledger_waive"` (`id`, `reason`, optional `covered_paths`) backed by `VerificationLedger::record_waived_check`.
- Enforces **Always-HITL** in `guardrail.rs` (bypasses `session_approved_tools` lookup and never caches `ApproveForSession`), ensuring every CI-deferred or manual waiver requires explicit human confirmation.

---

## 3. Phase 3 — Escalating Circuit Breaker (`WebMcpHarnessManager`)

### 3.1 4-State Per-Workspace State Machine
```text
Closed ──(2x warn)──► Warning ──(loop/blast threshold)──► Tripped ──(>=2 resets w/o Pass)──► HardLocked
  ▲                                                          │                                    │
  └────(Pass check / TTL 20m / Revert / UI Reset)────────────┴────(LSP diag increments resets)────┘
                                                             (HardLocked requires Revert / UI Reset / TTL)
```

### 3.2 Thresholds & Enforcement Scope (`Accuracy` & `Hardcore`)
- Applies across **`WebMCP`**, **`Stdio`**, and local calls running in `Accuracy` or `Hardcore` modes (`session_id` or `stdio:<pack>:<ws>` / `webmcp_stateless:<pack>:<ws>` / `local:<source>:<pack>:<ws>`).
- **Trip triggers:**
  - `Accuracy`: per-file edit count >= `4` OR consecutive identical error >= `3`.
  - `Hardcore`: per-file edit count >= `3` OR consecutive identical error >= `3` OR `unverified_edits >= 4` OR distinct unverified touched files >= `5`.
- **`before_tool_call` Pre-Gate:** When `Tripped` or `HardLocked`, blocks mutative tools (`surgical_edit`, `multi_surgical_edit`, `patch_and_verify`, `write_file_jailed`, `file_ops`, `git_ops(commit)`) with structured `CIRCUIT_BREAKER_TRIPPED` / `CIRCUIT_BREAKER_HARD_LOCKED` recovery instructions, while keeping read-only inspection, `lsp_query`, `run_command` verification, `session_checkpoint`, and `revert` unlocked.
- **Anti-Gaming Recovery:** Calling `lsp_query` (`diagnostics` / `references`) resets `Tripped -> Closed` but increments `trip_resets_without_pass`. Reaching `MAX_RESETS_WITHOUT_PASS = 2` without any passing check escalates to `HardLocked`. A passing classified check (`run_command`, `multi_surgical_edit` / `patch_and_verify` verify), `revert`, 20-minute idle TTL, or Tauri command `reset_circuit_breaker` clears lock & counter.

---

## 4. Edge Cases & Verification Strategy
- **Docs-only edits:** Filtered out by `is_verifiable_code_path`, so Markdown/blueprint edits never block completion.
- **CI-deferred Rust checks (`GEMINI.md`):** Users can approve via `memory_ops(op="ledger_waive")` when `cargo test` / `cargo clippy` is intentionally deferred to GitHub Actions CI.
- **Verification:** Local fast no-link sanity check (`cargo check --lib --no-default-features --features semantic-ast`) followed by full Rust tests, `cargo clippy --all-targets -- -D warnings`, and release smoke checks on **GitHub Actions CI** (`gh run watch`).
