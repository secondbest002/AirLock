# Execution Plan 17 — Wave 2 Hardening & Platform Expansion

- **Blueprint Ref:** `.gemini/Blueprints/17-wave2-hardening-and-platform-expansion-blueprint.md`
- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`, baseline `a75eabe` / `v0.3.4`)
- **Wave 1 Status:** All 12 items from `2026-12-02 - Audit & Feature Ideas` are already shipped in `v0.3.4` (Blueprint 16).
- **Wave 2 Scope:** All 12 items from `2026-12-04 - Audit & Feature Ideas` (`W2-A01`..`W2-A07` + `W2-F01`..`W2-F05`).
- **Strategy:** Risk-first, dependency-ordered 6-batch execution:
  1. Security perimeter & guardrail bypasses (`W2-A01`, `W2-A02`, `W2-A07`)
  2. OS process lifecycle & downstream stdio reliability (`W2-A03`, `W2-A04`, `W2-A06`)
  3. Atomic rollback foundation (`W2-A05`) + Headless HITL/Elicitation channels (`W2-F01`)
  4. Lifecycle hooks extension (`W2-F02`) + Semantic `symbol_impact` mapper (`W2-F03`)
  5. Studio UI WebMCP Playground & 1-Click Benchmark Runner (`W2-F04`)
  6. Git-Independent Named Workspace Restore Points (`W2-F05`) + Final Adversarial Gate (`v0.3.5` ready)

---

## 1. Execution Roadmap (6 Batches)

| Batch | Items | Primary Focus | Risk | Required AirLock Skills | Status |
| :---: | :--- | :--- | :---: | :--- | :---: |
| **Batch 1** | `W2-A01`, `W2-A02`, `W2-A07` | Downstream Guardrail Isolation, Headless Guardrail Fix & Lazy Discovery | Medium | `airlock-task-workflow`, `surgical-patch`, `tdd-red-green` | `[ ] Pending` |
| **Batch 2** | `W2-A03`, `W2-A04`, `W2-A06` | Unix Process-Group Reaping, Stdio Overall Deadline & Tunnel Reconnect Hygiene | Medium | `airlock-task-workflow`, `surgical-patch`, `mcp-builder`, `tdd-red-green` | `[ ] Pending` |
| **Batch 3** | `W2-A05`, `W2-F01` | Atomic Two-Phase `revert_audit_group` + Headless HITL/Elicitation Channel | Medium | `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green` | `[ ] Pending` |
| **Batch 4** | `W2-F02`, `W2-F03` | `.airlock/hooks.json` (`on_handoff`, debounce, async jobs) + `lsp_query(op="impact")` | Medium | `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green` | `[ ] Pending` |
| **Batch 5** | `W2-F04` | Studio UI Interactive WebMCP Playground & 1-Click Benchmark Runner | Low | `airlock-task-workflow`, `lean-build`, `ui-ux-pro-max`, `tdd-red-green` | `[ ] Pending` |
| **Batch 6** | `W2-F05` | Named Workspace Restore Points + Final Review & Release Prep (`v0.3.5`) | Med-High | `airlock-task-workflow`, `lean-build`, `tdd-red-green`, `ponytail-review`, `verify-and-stop` | `[ ] Pending` |

> **Why this order matters:**
> - `W2-A01` + `W2-A02` close active security bypasses first and establish the workspace-aware downstream call signature that `W2-F04` (Playground) relies on.
> - `W2-A03` (process-group reaping) lands before `W2-F02` (JobManager-backed hooks) so background hooks never leak processes on Linux/macOS.
> - `W2-A05` (two-phase atomic rollback) lands before `W2-F05` (Named Restore Points) so Restore Points reuse the exact same validated two-phase rollback engine.

---

## 2. Batch-by-Batch Execution Playbook

### Batch 1 — Security Perimeter & Downstream Guardrail Integrity (`W2-A01`, `W2-A02`, `W2-A07`)
- **Load Skills:** `airlock-task-workflow`, `surgical-patch`, `tdd-red-green`
- **Target Files:**
  - `src-tauri/src/mcp_server/rpc.rs`
  - `src-tauri/src/mcp_hub.rs`
  - `src-tauri/src/tools/guardrail.rs`
  - `src-tauri/src/tools/schemas.rs`
  - `src-tauri/src/bin/airlock_headless.rs`
  - `src-tauri/src/commands/bridge.rs`, `src-tauri/src/mcp_tasks.rs`, `src-tauri/src/providers/common.rs`
- **Steps:**
  1. **Pre-flight:** `batch_inspect` target symbols to verify zero drift from `a75eabe`.
  2. **Red (Tests First):** Add failing tests for: (a) pinned `read_only` workspace blocking mutative `namespace__tool` when global is `autonomous`, (b) `parse_guardrail("ask"|"hitl") == Some("safe_edit")` + unknown guardrail fail-safe, (c) `lazy: true` server read-only tool discovery before guardrail check & `destructiveHint` HITL enforcement.
  3. **Green:** Apply edits via `multi_surgical_edit(post_check_lsp=true)`.
  4. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast --bin airlock-headless
     ```
  5. **Checkpoint & Commit:** `session_checkpoint(op="save", stage="implement", ...)` + commit `fix(security,mcp): enforce workspace guardrail on downstream tools, headless ask mode, and lazy discovery (BP-17 Batch 1)`.

---

### Batch 2 — Process Lifecycle, Stdio Deadlines & Tunnel Reaping (`W2-A03`, `W2-A04`, `W2-A06`)
- **Load Skills:** `airlock-task-workflow`, `surgical-patch`, `mcp-builder`, `tdd-red-green`
- **Target Files:**
  - `src-tauri/Cargo.toml` (`[target.'cfg(unix)'.dependencies] libc = "0.2"`)
  - `src-tauri/src/process_util.rs`
  - `src-tauri/src/jobs.rs`
  - `src-tauri/src/lsp_bridge.rs`
  - `src-tauri/src/mcp_hub.rs`
  - `src-tauri/src/tunnel.rs`
- **Steps:**
  1. **Pre-flight:** Inspect `process_util.rs`, `jobs.rs` kill branches, `mcp_hub.rs::request_with_elicitation`, and `tunnel.rs::start_cloudflare_named_attempt`.
  2. **Red:** Add tests for: (a) overall deadline enforcement under continuous stdout notifications in `mcp_hub.rs`, (b) Unix process-group kill test (`#[cfg(unix)]`), (c) `tunnel_child` replacement reaping helper.
  3. **Green:** Implement `configure_child_process_group`, Unix `libc::killpg` in `kill_pid_tree`, bounded `wait().await` reaping in `jobs.rs` / `lsp_bridge.rs` / `tunnel.rs`, and `Instant` overall deadline + noise-line cap in `request_with_elicitation`.
  4. **Verify:** Run Rust test + desktop/headless checks (same commands as Batch 1).
  5. **Checkpoint & Commit:** `session_checkpoint` + commit `fix(process,mcp,tunnel): add Unix killpg reaping, stdio overall deadline, and tunnel child cleanup (BP-17 Batch 2)`.

---

### Batch 3 — Atomic Group Rollback & Headless HITL/Elicitation Channel (`W2-A05`, `W2-F01`)
- **Load Skills:** `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`
- **Target Files:**
  - `src-tauri/src/tools/revert.rs`
  - `src-tauri/src/approval_channel.rs` *(new)*
  - `src-tauri/src/tools/guardrail.rs`
  - `src-tauri/src/mcp_hub.rs`
  - `src-tauri/src/mcp_server/mod.rs`
  - `src-tauri/src/bin/airlock_headless.rs`
  - `src-tauri/src/config.rs`, `src-tauri/src/state.rs`
- **Steps:**
  1. **W2-A05:** Refactor `revert_audit_group` into Phase 1 (`validate_revert_entry` over all entries) + Phase 2 (apply all). Add conflict atomicity unit test proving zero partial writes on `CONFLICT`.
  2. **W2-F01:** Implement `approval_channel.rs` with authenticated `GET /api/approvals/pending` & `POST /api/approvals/{id}/resolve`, optional outbound JSON webhook notifier (HMAC-signed if secret set), and opt-in TTY prompt for `airlock-headless`. Wire into `guardrail.rs` and `mcp_hub.rs::request_user_elicitation`.
  3. **Verify:** Full Rust tests + headless binary check + HTTP approval endpoint integration test.
  4. **Checkpoint & Commit:** `session_checkpoint` + commit `feat(revert,headless): make group rollback atomic and add headless HITL/elicitation channel (BP-17 Batch 3)`.

---

### Batch 4 — Lifecycle Hooks Extension & Semantic `symbol_impact` (`W2-F02`, `W2-F03`)
- **Load Skills:** `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`
- **Target Files:**
  - `src-tauri/src/hooks.rs`, `src-tauri/src/checkpoints.rs`, `src-tauri/src/state.rs`
  - `src-tauri/src/semantic.rs`, `src-tauri/src/lsp_bridge.rs`, `src-tauri/src/tools/schemas.rs`, `src-tauri/src/tools/mod.rs`
- **Steps:**
  1. **W2-F02:** Extend existing `hooks.rs` (do not duplicate `.airlock/hooks.json` loader/trust logic): add `on_handoff` event triggered from `checkpoints.rs`, `debounce_ms` deduplication map, and `run_in_background` delegation to `jobs::start_job_for_source`.
  2. **W2-F03:** Implement `exec_lsp_symbol_impact` in `lsp_bridge.rs` (combining Tree-sitter `semantic.rs` symbol locator + LSP references + ripgrep fallback + test-vs-impl grouping). Expose via `lsp_query(op="impact")` (and `symbol_impact` in full schema profile).
  3. **Verify:** Full Rust tests including `hooks.rs` debounce/`on_handoff` tests and `lsp_bridge.rs` symbol-impact formatting/fallback tests.
  4. **Checkpoint & Commit:** `session_checkpoint` + commit `feat(hooks,lsp): add on_handoff/debounce/async hooks and semantic symbol_impact mapper (BP-17 Batch 4)`.

---

### Batch 5 — Interactive WebMCP Playground & 1-Click Benchmark Runner (`W2-F04`)
- **Load Skills:** `airlock-task-workflow`, `lean-build`, `ui-ux-pro-max`, `tdd-red-green`
- **Target Files:**
  - `src-tauri/src/commands/bridge.rs`, `src-tauri/src/main.rs`
  - `src/views/bridge.ts`, `src/views/bridge/playground.ts` *(new)*, `src/views/bridge/simulator-presets.ts`
  - `src/types.ts`, `src/__tests__/`
- **Steps:**
  1. Add `run_webmcp_benchmark_ui` Tauri command and upgrade `simulate_mcp_tool_call` to accept `workspace`, `schema_profile`, `execution_mode`, returning output-guard token-saving stats + guardrail verdict.
  2. Build modular `src/views/bridge/playground.ts` matching existing Obsidian Airlock design tokens (`src/tokens.css`), featuring workspace/profile selectors, downstream tool picker, live token-delta badge, and 1-click Benchmark Runner panel.
  3. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     npm run typecheck
     npm run test
     npm run build
     ```
  4. **Checkpoint & Commit:** `session_checkpoint` + commit `feat(ui,bridge): add interactive WebMCP playground and 1-click benchmark runner (BP-17 Batch 5)`.

---

### Batch 6 — Named Workspace Restore Points & Final Quality Gate (`W2-F05`)
- **Load Skills:** `airlock-task-workflow`, `lean-build`, `tdd-red-green`, `ponytail-review`, `verify-and-stop`
- **Target Files:**
  - `src-tauri/src/snapshots.rs`
  - `src-tauri/src/tools/revert.rs`
  - `src-tauri/src/commands/` (restore point CRUD + diff + restore Tauri commands)
  - `src-tauri/src/main.rs`
  - `src/views/audit.ts`, `src/types.ts`
  - `.gemini/Blueprints/README.md`
- **Steps:**
  1. Implement `RestorePoint` persistence in `snapshots.rs` (`restore_points.json`) reusing content-addressed `SnapshotStore` blobs.
  2. Implement `get_restore_point_diff` (`similar::TextDiff`) and atomic two-phase `restore_workspace_to_point` in `tools/revert.rs` (Git-independent; handles modified, created, and deleted files; logs grouped `AuditEntry`).
  3. Add Restore Points UI controls + cumulative diff modal in `src/views/audit.ts`.
  4. **Final Adversarial Review & Full Verification Gate (`ponytail-review` + `verify-and-stop`):**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast --bin airlock-headless
     npm run typecheck
     npm run test
     npm run build
     ```
  5. Update `.gemini/Blueprints/README.md` with Blueprint 17, commit Batch 6, and save final `session_checkpoint(op="save", stage="implement", status="ready_to_verify")`.

---

## 3. Harness & Multi-Session Handoff Protocol

- **WebMCP Mode (`airlock-blueprint-workflow`):** Execute **at most 1 batch per turn** when running interactively in Gemini Web, stopping after tests pass + `session_checkpoint(op="save")` to prevent context bloat.
- **Autonomous Task / Antigravity Mode (`airlock-task-workflow`):** Can execute batches sequentially in autonomous milestone mode, committing and checkpointing after every green batch, pausing only on unresolved design ambiguity or destructive risk.
- **Zero-Drift Rule:** Always start each batch with a targeted `batch_inspect` on the batch's target files before applying `multi_surgical_edit`.
