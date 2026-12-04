# Blueprint 17 — Wave 2 Hardening & Platform Expansion (Technical Details Report)

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `main` @ `a75eabe` (`v0.3.4`, Blueprint 16 complete)
- **Source Reports Audited:**
  - Wave 1: `2026-12-02 - Audit & Feature Ideas` (Google Drive — 7 audit + 5 feature items)
  - Wave 2: `2026-12-04 - Audit & Feature Ideas` (Google Drive — 7 audit + 5 feature items)
- **Paired Execution Plan:** `.gemini/Blueprints/17-wave2-hardening-and-platform-expansion-plan.md`
- **Governing Skills & Harness:** `airlock-task-workflow`, `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`, `surgical-patch`, `ponytail-review`, `verify-and-stop`

---

## 1. Wave 1 vs. Wave 2 Reconciliation Matrix

Before designing Wave 2, every item from both Google Drive reports was verified against live `main` (`a75eabe` / `v0.3.4`).

### 1.1 Wave 1 (`2026-12-02`) — 12/12 Already Implemented & Shipped in v0.3.4

| Wave 1 ID | Item | Status in `v0.3.4` | Verified Commit / Batch |
| :---: | :--- | :---: | :--- |
| A-01 | Rate-limiter proxy header spoofing & unbounded key map | **Shipped** | `9658303` (BP-16 Batch 1) |
| A-02 | WebMCP `tools/call` timeout vs. MCP elicitation + `stream_dirty` | **Shipped** | `c946474` (BP-16 Batch 2) |
| A-03 | Silent DPAPI fallback deleting `secrets.dpapi` | **Shipped** | `9658303` (BP-16 Batch 1) |
| A-04 | Unbounded dynamic OAuth client registration (`auth.json`) | **Shipped** | `9658303` (BP-16 Batch 1) |
| A-05 | Workspace dropdown re-render losing `#ws-add-alias-input` focus | **Shipped** | `39db20a` (BP-16 Batch 3) |
| A-06 | Workspace switch during active Local Agent turn & async race guard | **Shipped** | `39db20a` (BP-16 Batch 3) |
| A-07 | Windows `cmd.exe /C code -g` metacharacter injection | **Shipped** | `9658303` (BP-16 Batch 1) |
| F-01 | Scoped Policy per OAuth client/token (`ClientScopePolicy`) | **Shipped** | `0994c7a` (BP-16 Batch 4) |
| F-02 | Token/Cost/Quota Telemetry per workspace & session (`usage_ledger.rs`) | **Shipped** | `29bf139` (BP-16 Batch 5) |
| F-03 | Automatic Git Worktree Isolation (`worktree.rs`, `AgentRunManager`) | **Shipped** | `d5af091` (BP-16 Batch 6) |
| F-04 | Real-time MCP Resource Subscriptions (`resource_watcher.rs`, SSE) | **Shipped** | `29bf139` (BP-16 Batch 5) |
| F-05 | In-App Self-Update Downloader with `SHA256SUMS.txt` verification | **Shipped** | `0994c7a` (BP-16 Batch 4) |

> **Action:** Zero re-implementation required for Wave 1. All 12 items are live and green in CI Run #32 (`561954c`) and tagged `v0.3.4` (`a75eabe`).

### 1.2 Wave 2 (`2026-12-04`) — 12/12 Active Scope for Blueprint 17

| BP-17 ID | Category | Title | Priority / Effort | Live `v0.3.4` Verification |
| :---: | :---: | :--- | :---: | :--- |
| **W2-A01** | Audit | Downstream MCP `namespace__tool` bypasses `guardrail_override` & `pinned_ws` | **High** | Confirmed (`rpc.rs:694`, `mcp_hub.rs:821,850`) |
| **W2-A02** | Audit | `airlock-headless --guardrail ask\|hitl` silently falls back to `autonomous` | **High** | Confirmed (`airlock_headless.rs:33`, `guardrail.rs:109-125`) |
| **W2-A03** | Audit | `kill_pid_tree` is a no-op on non-Windows & child processes not reaped | **High** | Confirmed (`process_util.rs:57-60`, `jobs.rs`, `lsp_bridge.rs`, `mcp_hub.rs`) |
| **W2-A04** | Audit | Per-line timeout reset & HoL mutex blocking in `request_with_elicitation` | **Medium** | Confirmed (`mcp_hub.rs:159,862-896`) |
| **W2-A05** | Audit | Non-atomic group rollback in `revert_audit_group` on `CONFLICT` | **Medium** | Confirmed (`tools/revert.rs:236-290`) |
| **W2-A06** | Audit | Overwriting `tunnel_child` without reaping during named tunnel reconnect | **Low** | Confirmed (`tunnel.rs:252-335`) |
| **W2-A07** | Audit | `is_tool_read_only` fails for `lazy: true` downstream MCP servers | **Low** | Confirmed (`mcp_hub.rs:849`, `tools/schemas.rs:991`) |
| **W2-F01** | Feature | Headless HITL Approval & MCP Elicitation Channel (HTTP API / Webhook / TTY) | **Medium** | New (`guardrail.rs`, `mcp_hub.rs`, `mcp_server/mod.rs`, `airlock_headless.rs`) |
| **W2-F02** | Feature | Per-Workspace Declarative Lifecycle Hooks Extension (`.airlock/hooks.json`) | **Medium** | **Drift Catch:** `hooks.rs` already reads `.airlock/hooks.json` with SHA-256 trust & `post_edit`/`pre_commit`/`post_turn`; extend (do not duplicate) with `on_handoff`, debounce, and `JobManager` async delegation |
| **W2-F03** | Feature | Semantic Symbol Impact & Call-Graph Mapper (`symbol_impact` / `lsp_query`) | **Medium** | New (`semantic.rs`, `lsp_bridge.rs`, `tools/schemas.rs`) |
| **W2-F04** | Feature | Interactive WebMCP Playground & 1-Click Benchmark Runner in Studio UI | **Small** | New UI + Tauri command seam (`webmcp_benchmark.rs`, `commands/bridge.rs`, `src/views/bridge/`) |
| **W2-F05** | Feature | Named Workspace Restore Points (Git-Independent Session Snapshots) | **Large** | New (`snapshots.rs`, `tools/revert.rs`, `commands/`, `src/views/audit.ts`) |

---

## 2. Part 1 — Technical Specifications for Audit Hardening (`W2-A01`..`W2-A07`)

### W2-A01: Propagate `pinned_ws` & Workspace Guardrail into Downstream MCP Tools
- **Verified Locations:**
  - `src-tauri/src/mcp_server/rpc.rs` (L691–696, `tools/call`)
  - `src-tauri/src/mcp_hub.rs` (`McpHubManager::call_downstream_tool`, L821–854 + audit entry creation)
  - `src-tauri/src/commands/bridge.rs` (L98), `src-tauri/src/mcp_tasks.rs` (L147), `src-tauri/src/providers/common.rs` (L1234)
- **Root Cause:** `call_downstream_tool` does not accept `pinned_ws: Option<&str>` and calls `enforce_guardrail_gate(state, source, namespaced_name, &args, is_ro)` with `ws = None`. On `/mcp/{token}/ws/{alias}` endpoints where global mode is `autonomous` and workspace `guardrail_override` is `read_only` or `safe_edit`, mutative downstream tools bypass workspace policy and record `workspace_id/alias/root = None` in `AuditEntry`.
- **Technical Design:**
  1. Update signature (keeping backward-compatible helper if needed for tests):
     ```rust
     pub async fn call_downstream_tool_for_workspace(
         &self,
         state: &AppState,
         source: &str,
         namespaced_name: &str,
         args: Value,
         pinned_ws: Option<&str>,
     ) -> ToolOutput
     ```
     and keep `call_downstream_tool` delegating with `None` (or update all 4 production call sites: `rpc.rs`, `mcp_tasks.rs`, `commands/bridge.rs`, `providers/common.rs`).
  2. Resolve effective workspace selector: `pinned_ws.or_else(|| args.get("workspace").and_then(|v| v.as_str()))` via `state.resolve_workspace(selector).await`.
     - If `pinned_ws.is_some()` and resolution fails, fail closed with an explicit error (never silently fall back to global `None`).
  3. Call `enforce_guardrail_gate_for_workspace(state, source, namespaced_name, &args, is_ro, ws_opt.as_ref()).await`.
  4. Populate `AuditEntry.workspace_id`, `workspace_alias`, and `workspace_root` from `ws_opt`.
- **Acceptance & Tests:**
  - Unit/integration test: global `autonomous` + workspace `@locked` with `guardrail_override = "read_only"` rejects mutative `ns__write_item` when `pinned_ws = Some("locked")`, and allows read-only `ns__get_item`.
  - Verify `AuditEntry` stores non-null `workspace_alias == Some("locked")`.

### W2-A02: Fix `airlock-headless --guardrail ask|hitl` Silent Fallback to `autonomous`
- **Verified Locations:**
  - `src-tauri/src/bin/airlock_headless.rs` (`parse_guardrail`, L29–36; `main` startup)
  - `src-tauri/src/tools/guardrail.rs` (`enforce_guardrail_gate_with_run_status`, L109–125)
- **Root Cause:** `parse_guardrail` maps `"ask" | "hitl"` to `"ask"`, whereas `enforce_guardrail_gate_with_run_status` only checks `"read_only"` and `"safe_edit"`. Any unrecognized string falls through as `autonomous`.
- **Technical Design:**
  1. In `airlock_headless.rs::parse_guardrail`, map `"ask" | "hitl" | "safe_edit" | "safe-edit"` deterministically to `Some("safe_edit".to_string())`.
  2. In `guardrail.rs::enforce_guardrail_gate_with_run_status`, fail-safe unknown guardrail strings: treat any unrecognized mode as `"safe_edit"` (never silently `autonomous`), and log a warning.
  3. On `airlock-headless` startup, if effective guardrail is `"safe_edit"` and no headless approval channel (W2-F01: HTTP approval API, webhook, or interactive TTY) is enabled, emit an explicit startup error and refuse to boot unless `--allow-unattended-safe-edit` or an approval channel is configured (fail-closed by default).
- **Acceptance & Tests:**
  - Unit tests for `parse_guardrail("ask") == Some("safe_edit")`, `parse_guardrail("hitl") == Some("safe_edit")`.
  - Unit test in `guardrail.rs` confirming unknown mode string does not fall back to `autonomous`.

### W2-A03: Unix Process-Group Tree Termination & Child Reaping (Zero Orphans / Zombies)
- **Verified Locations:**
  - `src-tauri/Cargo.toml` (add `[target.'cfg(unix)'.dependencies] libc = "0.2"`)
  - `src-tauri/src/process_util.rs` (`build_shell_command`, `kill_pid_tree`, `ChildTreeGuard`)
  - `src-tauri/src/jobs.rs` (L447, L454, L669, L676, L935)
  - `src-tauri/src/lsp_bridge.rs` (`LspClient::shutdown` L436, `Drop` L60, `get_or_spawn`)
  - `src-tauri/src/mcp_hub.rs` (`StdioMcpProcess::spawn`, `Drop` L47)
- **Root Cause:** `kill_pid_tree` is a no-op on `#[cfg(not(target_os = "windows"))]`; Unix child processes are not placed in their own process group (`process_group(0)`), and `start_kill()` is called without `wait().await` / `try_wait()`, leaving orphan subtrees and `<defunct>` zombies.
- **Technical Design:**
  1. Add `libc = "0.2"` under `[target.'cfg(unix)'.dependencies]` in `src-tauri/Cargo.toml`.
  2. Create a shared helper `configure_child_process_group(cmd: &mut tokio::process::Command)` in `process_util.rs`:
     - On `#[cfg(unix)]`: `cmd.process_group(0);`
     - On `#[cfg(target_os = "windows")]`: `cmd.creation_flags(0x08000000);`
     - Apply in `build_shell_command`, `LspManager::get_or_spawn`, `StdioMcpProcess::spawn`, and `tunnel.rs`.
  3. Implement `#[cfg(unix)]` in `kill_pid_tree(pid: u32)`:
     - Guard `pid > 1 && pid <= i32::MAX as u32`.
     - Send `unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };` (and fallback `libc::kill(pid as libc::pid_t, libc::SIGKILL)`).
  4. Reaping:
     - In `jobs.rs` kill/timeout branches and `LspClient::shutdown`, follow `kill_pid_tree(pid)` + `child.start_kill()` with bounded `tokio::time::timeout(Duration::from_secs(2), child.wait()).await`.
     - In synchronous `Drop` impls (`ChildTreeGuard`, `LspClient`, `StdioMcpProcess`), call `kill_pid_tree`, `child.start_kill()`, and `let _ = child.try_wait();` (plus best-effort non-blocking reap task via `tokio::runtime::Handle::try_current()` if available).
- **Acceptance & Tests:**
  - Verify `cargo check --no-default-features --features semantic-ast --bin airlock-headless` compiles cleanly on both Windows and Linux CI runners.
  - Unix-gated integration test spawning `sh -c "sleep 30 & wait"`, calling `kill_pid_tree`, and asserting neither parent nor grandchild survives.

### W2-A04: Overall Deadline Budget & Concurrency Hygiene in `StdioMcpProcess::request_with_elicitation`
- **Verified Locations:**
  - `src-tauri/src/mcp_hub.rs` (`StdioMcpProcess::request_with_elicitation`, L159–260; `call_downstream_tool`, L862–896)
- **Root Cause:** `tokio::time::timeout(Duration::from_secs(timeout_secs), self.stdout_lines.next_line())` resets on every stdout line (notifications, progress, blank lines, non-JSON noise), allowing a chatty/hung downstream process to stall indefinitely while holding `stdio_arc.lock().await` (head-of-line blocking).
- **Technical Design:**
  1. **Phase 1 (Immediate, Low-Risk):** Compute `let mut overall_deadline = Instant::now() + Duration::from_secs(timeout_secs);` before the read loop.
     - Use `tokio::time::timeout_at(overall_deadline, self.stdout_lines.next_line())` on every iteration.
     - Pause/extend `overall_deadline` ONLY when an active `elicitation/create` UI/channel wait is running (add elapsed elicitation wait duration, capped at 180s max total wall time).
     - Enforce a max noise-line cap (e.g., 512 non-response lines per request) to prevent stdout flooding.
     - Mark `self.stream_dirty = true` on any timeout/cancellation so the next call cleanly respawns.
  2. **Phase 2 (Optional Follow-On Seam):** Separate `StdioMcpProcess` into a dedicated background reader task with `Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>` pending-request map so concurrent calls to the same downstream server do not experience HoL mutex blocking during a 120s elicitation pause. (Design the struct boundary cleanly in Batch 2 so Phase 2 is either completed inline if tests stay small or cleanly isolated.)
- **Acceptance & Tests:**
  - Deterministic mock stdio test emitting a progress notification every 200ms with a 1s overall timeout: must fail with timeout at ~1s (proving per-line reset is eliminated).
  - Test that active elicitation extends the deadline without premature abort.

### W2-A05: Two-Phase Atomic Group Rollback in `revert_audit_group`
- **Verified Locations:**
  - `src-tauri/src/tools/revert.rs` (`revert_audit_group`, L236–290; `revert_audit_entry_inner`, L103–234)
- **Root Cause:** `revert_audit_group` mutates files and sets `entry.reverted = true` sequentially per entry; if entry 3/5 fails with `CONFLICT` (`force == false`), entries 1–2 are already mutated on disk and marked reverted, leaving partial rollback and breaking subsequent Force Revert.
- **Technical Design:**
  1. Extract a read-only pre-flight validator `validate_revert_entry(state, entry, force) -> Result<PreparedRevert, String>` that checks:
     - Entry is not already reverted.
     - Workspace root resolves cleanly and path passes `resolve_jailed_path`.
     - Original snapshot blob exists in `SnapshotStore` (when `before_hash` is present).
     - Current on-disk file hash matches `entry.post_edit_hash` when `!force`.
  2. In `revert_audit_group`:
     - **Phase 1 (Validate All):** Collect target entries in reverse chronological order and run `validate_revert_entry` on **all** of them. If any entry returns `Err` (including `CONFLICT`), return `Err` immediately with zero disk writes and zero `entry.reverted` mutations.
     - **Phase 2 (Apply All):** Execute disk restores and mark `entry.reverted = true` only after Phase 1 succeeds for 100% of entries. Persist audit log once at the end of the group.
- **Acceptance & Tests:**
  - Unit test: 3-file audit group where file #2 was externally modified. Calling `revert_audit_group(..., force=false)` returns `CONFLICT`, leaves file #1 and file #3 untouched on disk, and keeps all 3 entries `reverted == false`. Subsequent `force=true` reverts all 3 cleanly.

### W2-A06: Reap Previous `tunnel_child` Before Overwriting on Named Tunnel Reconnect
- **Verified Locations:**
  - `src-tauri/src/tunnel.rs` (`start_cloudflare_named_attempt`, L252–335)
- **Root Cause:** `*guard = Some(child)` overwrites the previous `Option<Child>` without terminating or reaping the old `cloudflared` process.
- **Technical Design:**
  - Before assigning `*guard = Some(child)`, extract and reap any existing child:
    ```rust
    if let Some(mut old_child) = guard.take() {
        if let Some(pid) = old_child.id() {
            kill_pid_tree(pid);
        }
        let _ = old_child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), old_child.wait()).await;
    }
    *guard = Some(child);
    ```
  - Apply `configure_child_process_group` when spawning `cloudflared`.
- **Acceptance & Tests:**
  - Unit/regression check verifying `tunnel_child` cleanup helper kills and awaits any prior child handle before replacement.

### W2-A07: Lazy Downstream Tool Discovery Before `is_tool_read_only` Guardrail Evaluation
- **Verified Locations:**
  - `src-tauri/src/mcp_hub.rs` (`McpHubManager::is_tool_read_only`, `call_downstream_tool`, L849)
  - `src-tauri/src/tools/schemas.rs` (`requires_hitl_in_safe_edit`, L991)
- **Root Cause:** For `lazy: true` downstream servers with empty runtime `tools` and cold cache, `is_tool_read_only` returns `false` before handshake/discovery runs, falsely blocking read-only tools in `read_only` mode or triggering unnecessary HITL in `safe_edit`. Also, `requires_hitl_in_safe_edit` ignores `annotations.destructiveHint`.
- **Technical Design:**
  1. In `call_downstream_tool`, if `cfg.lazy` and runtime `tools.is_empty()`, first check persisted `tool_cache.json`; if still absent, perform a read-only handshake + `tools/list` discovery (spawning the server and populating `rt.tools` + cache) **before** calling `is_tool_read_only` and `enforce_guardrail_gate_for_workspace`.
  2. Expose a helper `downstream_tool_annotations(&self, configs, namespaced_name) -> Option<(bool /*read_only*/, bool /*destructive*/)>`:
     - In `read_only` mode: allow only when `read_only_hint == true`.
     - In `safe_edit` mode: trigger HITL when `!read_only_hint || destructive_hint` (explicitly honoring `annotations.destructiveHint == Some(true)` even if `readOnlyHint` is omitted/ambiguous).
- **Acceptance & Tests:**
  - Unit test: `lazy: true` server with a tool annotated `readOnlyHint: true` succeeds on first call in `read_only` mode without false rejection.
  - Unit test: downstream tool with `destructiveHint: true` triggers HITL in `safe_edit`.

---

## 3. Part 2 — Technical Specifications for New Features (`W2-F01`..`W2-F05`)

### W2-F01: Headless HITL Approval & MCP Elicitation Channel (HTTP API / Webhook / TTY)
- **Architecture Seam:** `src-tauri/src/approval_channel.rs` *(new)*, wired into `src-tauri/src/tools/guardrail.rs`, `src-tauri/src/mcp_hub.rs` (`request_user_elicitation`), `src-tauri/src/mcp_server/mod.rs`, `src-tauri/src/bin/airlock_headless.rs`, and `src-tauri/src/config.rs`.
- **Design (`lean-build` compliant):**
  1. **Unified Channel Dispatcher (`ApprovalChannelConfig` in `AppConfig`):**
     - `http_api_enabled: bool` (default `true` on `airlock-headless`)
     - `webhook_url: Option<String>` (stored/referenced safely; optional `webhook_secret` in `SecretsStore`)
     - `tty_prompt_enabled: bool` (auto-enabled only when `std::io::stdin().is_terminal()` and `--tty-approvals` is set)
  2. **Authenticated HTTP Approval Endpoints (in `mcp_server/mod.rs`, behind existing Bearer auth):**
     - `GET /api/approvals/pending` -> returns pending `ToolApprovalRequest` + `ElicitationRequest` items with IDs, workspace alias, tool name, summarized args, and remaining TTL.
     - `POST /api/approvals/{id}/resolve` -> body `{ "decision": "allow_once" | "allow_session" | "deny", "content"?: Value }` (supports both HITL approvals and MCP elicitations).
  3. **Outbound Webhook Notifier:**
     - Non-blocking `tokio::spawn` POST via existing `reqwest` client with signed JSON payload (`X-AirLock-Signature` HMAC-SHA256 if secret configured), containing request ID, workspace, tool summary, and resolve URL hint. Compatible with Slack/Discord/Telegram webhook relays.
  4. **Interactive TTY Fallback:**
     - When `tty_prompt_enabled` is active on `airlock-headless`, prints a concise prompt `[HITL] Allow <tool> on @<ws>? [y]es / [s]ession / [n]o:` on stderr/tty and resolves via the same `resolve_tool_approval` / `resolve_elicitation` path (racing cleanly with HTTP resolution via `oneshot`).
- **Non-Goals:** No new third-party Telegram/Discord bot SDKs; standard HTTP JSON webhook only.

### W2-F02: Per-Workspace Declarative Lifecycle Hooks Extension (`.airlock/hooks.json`)
- **Live Drift Catch:** `src-tauri/src/hooks.rs` **already implements** `.airlock/hooks.json` parsing (`HooksFile`, `HookDefinition`), SHA-256 trust pinning (`trusted_hook_hashes`), and `post_edit`, `pre_commit`, `post_turn` execution.
- **Targeted Extensions (Reuse Existing Seam, Zero Duplication):**
  1. **Add `on_handoff` Event:**
     - Support `event: "on_handoff"` in `HookDefinition` and add `pub async fn run_on_handoff_hooks(state: &AppState, ws: &ResolvedWorkspace) -> Option<String>`.
     - Wire `run_on_handoff_hooks` into `checkpoints.rs` when `session_checkpoint(op="save")` writes `.airlock/HANDOFF.md`.
  2. **Per-Hook Debounce (`debounce_ms`):**
     - Add `#[serde(default)] pub debounce_ms: u64` (default `0`, recommended `1500` for formatters) to `HookDefinition`.
     - Track `last_hook_run: Mutex<HashMap<(String /*ws_key*/, String /*hook_id*/), Instant>>` in `AppState` (or `hooks.rs` state) to skip duplicate runs within the debounce window.
  3. **JobManager Delegation for Slow/Async Hooks (`run_in_background: bool`):**
     - Add `#[serde(default)] pub run_in_background: bool` to `HookDefinition`.
     - When `true`, dispatch via `jobs::start_job_for_source` (inheriting timeout, non-interactive env, process-group cleanup from W2-A03, and UI job observability) instead of blocking `run_shell_raw`.
  4. **Strict Security Invariants:**
     - Keep existing `MAX_HOOKS_JSON_BYTES` (64 KB), symlink jail check, `validate_command`, and SHA-256 `trusted_hook_hashes` verification unchanged. Any edit to `.airlock/hooks.json` revokes trust until explicitly re-trusted.

### W2-F03: Semantic Symbol Impact & Call-Graph Mapper (`symbol_impact`)
- **Architecture Seam:** `src-tauri/src/semantic.rs`, `src-tauri/src/lsp_bridge.rs`, `src-tauri/src/tools/schemas.rs`, `src-tauri/src/tools/mod.rs`.
- **Design (`mcp-builder` + `lean-build` compliant):**
  - Expose as **`op = "impact"`** inside the existing unified **`lsp_query`** tool (avoiding WebMCP tool-list bloat in `compact` profile!) **and** optionally as `symbol_impact` alias in `full` profile.
  - **Inputs:** `path: String`, `symbol?: String` (or `line` + `character` 1-based), `max_references?: usize` (default `40`, cap `100`), `workspace?: String`.
  - **Execution Pipeline:**
    1. If `symbol` is provided without `line/character`, locate exact declaration line/column via Tree-sitter `semantic::extract_ast_symbols` (zero extra round-trip).
    2. Query `LspManager` for `textDocument/definition` + `textDocument/references` (fallback to `smart_search` identifier scan when LSP server is unavailable, clearly labeled `[fallback: ripgrep]`).
    3. Group callers into **Implementation Files** vs. **Test Files** (by path/filename heuristics: `tests/`, `_test.`, `.test.`, `.spec.`, `#[cfg(test)]`), deduplicating by file + enclosing AST symbol (`semantic::extract_ast_symbols` enclosing span).
    4. Emit a compact, token-efficient blast-radius report:
       - Definition signature & location
       - Direct caller count, affected file count, affected test file count
       - Top callers grouped by file with enclosing symbol name + line number
       - Suggested verification command hint (if test files are impacted).
- **Acceptance & Tests:**
  - Unit tests for AST enclosing-symbol mapping, test-vs-impl partitioning, and token-capped output formatting.
  - Fallback test verifying deterministic ripgrep-backed impact output when LSP is absent.

### W2-F04: Interactive WebMCP Playground & 1-Click Benchmark Runner in Studio UI
- **Architecture Seam:** `src-tauri/src/webmcp_benchmark.rs`, `src-tauri/src/commands/bridge.rs`, `src-tauri/src/main.rs`, `src/views/bridge.ts`, `src/views/bridge/simulator-presets.ts`.
- **Design:**
  1. **Backend Tauri Commands (`commands/bridge.rs`):**
     - `run_webmcp_benchmark_ui()` -> invokes `webmcp_benchmark::run_webmcp_deterministic_benchmark().await` and returns serialized `WebMcpBenchmarkReport` (per-scenario pass/fail, duration ms, token savings, harness nudges).
     - Enhance existing Simulator command (`simulate_mcp_tool_call`) to accept `workspace?: string`, `schema_profile?: "compact" | "full"`, and `execution_mode?: "default" | "task"`, passing `pinned_ws` (leveraging W2-A01) and returning raw bytes vs. guarded output bytes (live token-saving delta) + guardrail verdict.
  2. **Frontend Studio UI (`src/views/bridge.ts` + new modular `src/views/bridge/playground.ts`):**
     - Add workspace selector, schema profile toggle (`compact` / `full`), tool picker (including `namespace__tool` downstream tools), JSON args editor with presets, and live result pane showing guardrail status + output-guard token savings.
     - Add **"Run WebMCP Benchmark"** 1-click button with spinner, scenario pass/fail badges, and expandable Markdown report copy button.
- **Acceptance & Tests:**
  - `npm run typecheck`, `npm run test`, `npm run build` pass.
  - Unit test for Tauri command serialization of `WebMcpBenchmarkReport`.

### W2-F05: Named Workspace Restore Points (Git-Independent Session Snapshots)
- **Architecture Seam:** `src-tauri/src/snapshots.rs`, `src-tauri/src/tools/revert.rs`, `src-tauri/src/commands/`, `src/views/audit.ts`, `src-tauri/src/tools/schemas.rs` (optional `restore_point` MCP tool or `session_checkpoint` link).
- **Design:**
  1. **Data Model (`RestorePoint` persisted in `SnapshotStore` -> `restore_points.json`):**
     ```rust
     #[derive(Debug, Clone, Serialize, Deserialize)]
     pub struct RestorePointFileEntry {
         pub rel_path: String,
         pub existed_before: bool,
         pub blob_hash: Option<String>, // SHA-256 blob in snapshots/
     }

     #[derive(Debug, Clone, Serialize, Deserialize)]
     pub struct RestorePoint {
         pub id: String,
         pub name: String,              // sanitized slug/label e.g. "before-router-refactor"
         pub workspace_id: String,
         pub workspace_alias: String,
         pub workspace_root: String,
         pub created_at: String,
         pub audit_watermark_id: Option<String>, // latest AuditEntry id at creation
         pub files: Vec<RestorePointFileEntry>,  // lazily populated as files are mutated after watermark, or captured explicitly for dirty files
     }
     ```
  2. **Zero-Overhead Capture Strategy (Git-Independent):**
     - Creating a Named Restore Point records the `audit_watermark_id` + optional explicit file list snapshot (capturing current on-disk content into content-addressed `SnapshotStore::save_blob`).
     - As subsequent edits occur in that workspace, the audit trail already stores `before_hash` blobs in `SnapshotStore`! Cumulative diff from a Restore Point to current disk compares the earliest `before_hash` after `audit_watermark_id` (or captured baseline blob) against live disk via `similar::TextDiff`.
  3. **Atomic Two-Phase Restore (`restore_workspace_to_point`):**
     - Reuses W2-A05's two-phase pre-flight validation: verifies workspace jail, checks all required blobs exist in `SnapshotStore`, and detects external post-edit conflicts (unless `force = true`).
     - Restores all files modified since the Restore Point (and removes files newly created after the Restore Point if `existed_before == false`) atomically in Phase 2, recording a single grouped `AuditEntry` so the restore itself is reversible!
  4. **UI (`src/views/audit.ts`):**
     - Add **"Create Restore Point"** bar (label input + button), Restore Points list with timestamp & modified-file count, **"View Cumulative Diff"** modal, and 1-click **"Restore"** (with conflict warning + Force option).
- **Acceptance & Tests:**
  - Works in a temp directory with **no `.git` folder** (pure Git-independent test).
  - Create restore point -> edit file A, create file B, delete file C -> verify cumulative diff -> restore -> assert file A restored, file B removed, file C recreated, and restore action recorded in audit log.

---

## 4. Harness & Skills Governance Matrix

To prevent context rot, redundant re-reads, and partial regressions across multi-turn execution:

| Discipline | Rule |
| :--- | :--- |
| **Skill Discovery First** | Load the batch's listed skills via `load_skill` at the start of every implementation batch before editing code. |
| **WebMCP Efficiency** | Always batch independent reads via `batch_inspect`; apply edits via `multi_surgical_edit(post_check_lsp=true)`. |
| **TDD Red-Green** | Write failing unit/integration tests for each audit fix before patching production code (`tdd-red-green`). |
| **Dual-Target Build Gate** | Every Rust batch must verify BOTH desktop (`--all-targets`) AND headless (`--no-default-features --features semantic-ast --bin airlock-headless`) targets. |
| **Checkpoint Cadence** | Run `session_checkpoint(op="save", stage="implement", ...)` + atomic Git commit at the end of every batch to keep `.airlock/HANDOFF.md` synchronized. |
| **Final Quality Gate** | Run `ponytail-review` + `verify-and-stop` on the full diff before bumping version to `v0.3.5`. |
