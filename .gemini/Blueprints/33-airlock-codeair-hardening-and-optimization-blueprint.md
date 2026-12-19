# Blueprint 33 — Airlock & CodeAir Deep Hardening, Reliability & Optimization

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Audit Baseline Date:** 2026-12-17 (Two-Wave Read-Only Codebase Audit: 65 Verified Findings — 21 High, 30 Medium, 14 Low)
- **Series Position:** Follow-up Stabilization & Hardening Master Blueprint after BP-32 (`32-sota-airpacks-and-low-end-hardware-blueprint.md`)
- **Governing Skills:** `airlock-blueprint-workflow`, `surgical-patch`, `safe-refactor`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Master Blueprint (Ready for Phased Execution)

## 1. Executive Summary & Execution Principles

This blueprint consolidates every verified security, reliability, performance, token-efficiency, frontend, plugin, and build/CI gap identified across the Airlock host runtime and CodeAir code-intelligence subsystem.

### Execution Guardrails
- **Stabilization First (Feature Freeze):** Zero new MCP tools or speculative features; all changes harden existing contracts, eliminate data-loss/security edges, reduce memory/CPU/token overhead, and shrink release binaries.
- **Strict Scope Isolation:** Execute in small, phase-scoped commits; never stage unrelated WIP files from concurrent branches.
- **Verification Gates (`GEMINI.md`):**
  - Offload heavy Rust/Tauri checks (`cargo test`, `cargo clippy`, release builds) to GitHub Actions CI (`gh run watch`) rather than compiling locally on low-power hardware.
  - Any UI change MUST pass `npm run ui:audit` (0 console/page/overflow errors) and `npm test`.
  - Any change touching `plugins/airlock-notebook/**`, `plugins/airlock-image/**`, `src/dev/**`, `src-tauri/src/mcp_hub.rs`, `src-tauri/src/plugins/**`, or `src-tauri/tauri.conf.json` MUST pass `npm run pack:e2e`.

## 2. Phase 1 — P0 Security & Data-Loss Quick Wins (High Impact)

Execute first as minimal, surgical patches with immediate risk reduction.

### 2.1 Airlock Host Security (`mcp_server`, `oauth`, `tunnel`, `airlock_headless`, `plugins/install`)
1. **Remove Wildcard Tunnel CORS Allowlist** (`src-tauri/src/mcp_server/mod.rs` :: `is_allowed_origin`, L264–271)
   - *Issue:* Unconditionally allows any `https://*.ts.net` and `https://*.trycloudflare.com` origin even when `state.tunnel_url` differs or is `None`.
   - *Fix:* Delete the suffix wildcard check; allow only exact scheme+host+port match against `state.tunnel_url` (L272–284) plus explicit user-configured origins.
2. **Close OAuth Open-Redirect Wildcard** (`src-tauri/src/oauth.rs` :: `handle_oauth_register` L294, `handle_oauth_authorize` L536–537)
   - *Issue:* Clients registered with `redirect_uris: []` bypass redirect URI pinning and accept any `https://` URI.
   - *Fix:* Reject empty `redirect_uris` at registration (`400 invalid_redirect_uri`) and remove `client.redirect_uris.is_empty()` bypass in `handle_oauth_authorize`.
3. **Eliminate Unauthenticated OAuth Takeover in Headless Mode** (`src-tauri/src/bin/airlock_headless.rs` L151, L232; `src-tauri/src/oauth.rs` L551)
   - *Issue:* Headless sets `require_oauth_consent = false` while recommending Tailscale Funnel exposure, letting unauthenticated callers register and mint Bearer tokens via `/oauth/register` + `/oauth/authorize` without `/mcp/<token>`.
   - *Fix:* Keep OAuth consent/authorization enforced in headless mode; require a pre-configured admin/registration token or explicit pre-approved client list for `/oauth/register` and `/oauth/authorize`.
4. **Remove Unpinned `npx -y cloudflared` Supply-Chain Fallback** (`src-tauri/src/tunnel.rs` :: `spawn_cloudflared`, L74–105)
   - *Issue:* Automatically downloads and executes unpinned third-party npm wrapper `cloudflared` when the official binary is absent.
   - *Fix:* Return an actionable error guiding the user to install the official `cloudflared` binary (or require explicit user opt-in with pinned version/checksum).
5. **Fail-Closed Plugin Security Scanner & Eliminate Local Install TOCTOU** (`src-tauri/src/plugins/install.rs` :: `confirm_install_plugin` L720–734, `apply_plugin_update_with_hook` L1057–1071)
   - *Issue:* `scan_directory(...).ok()` skips `evaluate_install_policy` on scanner error; `local` sources are scanned in place without staging and reused from cache at confirm time.
   - *Fix:* Propagate `scan_directory` errors (fail-closed) and always stage/re-scan the copied plugin directory right before enabling/committing.

### 2.2 CodeAir Security & Workspace Jail (`code_mode`, `dap_bridge`, `agy_bridge`)
6. **Enforce Sensitive-File Guard in Rhai `code_mode`** (`src-tauri/src/code_mode.rs` :: `host_read_slice` L233–253, `host_outline` L255–274, `host_git_blame` L276–319)
   - *Issue:* Host closures resolve jailed paths but never call `check_sensitive_guard_parts`, exposing `.env` and keyfiles.
   - *Fix:* Pass `protected_files`, `effective_allow_sensitive`, and `effective_sensitive_patterns` into the closures and enforce `check_sensitive_guard_parts` before read/blame.
7. **Enforce Path Jail on DAP Launch Target** (`src-tauri/src/dap_bridge.rs` :: `spawn_dap_session`, L382–392)
   - *Issue:* Absolute `program` paths bypass `resolve_jailed_path`, and traversal errors silently fall back via `.unwrap_or_else(|_| prog.to_string())`.
   - *Fix:* Always validate `program` with `resolve_jailed_path(&ws.canon_root, prog)?` (returning `Err` on jail escape unless explicitly allowlisted in config).
8. **Stop Leaking `auth_token` in AGY CLI Args & Error Strings** (`src-tauri/src/agy_bridge.rs` :: `register_airlock_mcp_in_agy` L306–310, `run_agy_oneshot` L159, L192–195)
   - *Issue:* Passes `http://127.0.0.1:{port}/mcp/{token}` in OS process args and formats raw `args` into timeout/spawn errors.
   - *Fix:* Redact `/mcp/<token>` in `run_agy_oneshot` error formatting immediately; migrate token transport to env/header/stdin config supported by `agy mcp add`.

### 2.3 Silent Data-Loss Prevention (`config.rs`, `snapshots.rs`, `tools_extra.rs`)
9. **Backup Corrupt `config.json` Instead of Overwriting With Default** (`src-tauri/src/config.rs` :: `AppConfig::load`, L542–557)
   - *Issue:* Any JSON parse error returns `Self::default()`, which subsequent saves write over the user's real `config.json`.
   - *Fix:* Copy unreadable `config.json` to `config.json.corrupt.<timestamp>` and surface a clear warning/error before falling back.
10. **Stop `rollback_checkpoint` From Deleting `.env`, `.venv`, and Build Outputs** (`src-tauri/src/snapshots.rs` :: `ShadowGitStore::init_if_needed` L306–315, `rollback_checkpoint` L452–463)
    - *Issue:* `git clean -fd` omits `dist`, `build`, `.next`, `__pycache__`, `.env`, `.venv` from `-e` exclusions even though they are excluded from checkpoint trees.
    - *Fix:* Align `git clean -fd` `-e` flags with `info/exclude` plus `.env*` / `.venv`.
11. **Record Audit & Invalidate Verification Ledger on `shadow_rollback`** (`src-tauri/src/tools_extra.rs` :: `exec_git_ops_with_mode`, L523–577)
    - *Issue:* Early `return Ok(...)` at L576 skips `state.record_audit(...)` and `state.verification_tracker.record_mutated_paths(...)`, leaving stale `Pass` entries valid in Accuracy/Hardcore mode.
    - *Fix:* Record an `AuditEntry` and invalidate workspace verification entries immediately after `shadow_rollback` succeeds.

### 2.4 Bundled Plugin Server Security (`agent-reach`, `airlock-image`)
12. **Allowlist CLI Flags in `agent-reach` `reach_action`** (`plugins/agent-reach/server/agent_reach_mcp.py` :: `handle_tool_call`, L406–423)
    - *Issue:* Unvalidated `extra` args are forwarded directly to `run_cli([channel, action, *extra])`, allowing arbitrary CLI flags that can bypass `BLOCKED_ACTIONS`.
    - *Fix:* Enforce per-channel/per-action flag allowlists and reject unexpected `--*`/`-*` or output-path flags.
13. **Jail `library_root` & Bound `_SERVICES_CACHE` in `airlock-image`** (`plugins/airlock-image/server/image_mcp.py` :: `_SERVICES_CACHE` L297, `_resolve_library_root` L300–307, `_get_services` L315–333)
    - *Issue:* Caller-supplied `library_root`/`workspace` has zero `is_relative_to` check against `AIRLOCK_WORKSPACE_DIR`/`AIRLOCK_IMAGE_LIBRARY`, and `_SERVICES_CACHE` grows unbounded with watchdog observers.
    - *Fix:* Enforce `Path.is_relative_to()` against configured roots for `library_root`, `downloads_dir`, `source_path`, and `dest_dir`; cap `_SERVICES_CACHE` with LRU eviction that closes DB/watchers.

## 3. Phase 2 — P1 Core Reliability, Atomic Edits & Build/CI Quick Wins

1. **Wire Graceful Shutdown on App Exit** (`src-tauri/src/main.rs` :: `on_window_event` L97–105, tray `"quit"` L225–238, `.run()` L379–380)
   - Extract `shutdown_all_subsystems(state)` and invoke it in `RunEvent::Exit` (bounded timeout) as well as tray `"quit"` so `tailscale funnel --bg`, LSP/DAP/PTY, and jobs never leak when `close_to_tray = false`.
2. **Validate Approval Decision Before Removing Pending Elicitation** (`src-tauri/src/approval_channel.rs` :: `handle_resolve_approval`, L114–130)
   - Parse and validate `payload.decision` before removing the entry from `state.pending_elicitations` so malformed `400` requests do not destroy active `oneshot::Sender` channels.
3. **Add Reverse-Order Rollback to Multi-File Edits** (`src-tauri/src/tools/fs_tools.rs` :: `exec_multi_surgical_edit` L2485–2506; `src-tauri/src/lsp_bridge.rs` :: `apply_workspace_edit_transactional` L2235–2265)
   - Track written `(target, original)` pairs; on any mid-loop `fs::write` error, restore all previously written files in reverse order (and prefer temp-file + `fs::rename`) before returning `Err`.
4. **Prune Exited LSP Servers Before LRU Eviction & Fix CRLF Offset** (`src-tauri/src/lsp_bridge.rs` :: `LspManager::get_or_spawn` L552–618, `send_request` L367, `lsp_line_col_to_byte_offset` L2052–2079)
   - Purge `exited == true` entries before computing `active_count` (and on channel close in `send_request`) to prevent evicting healthy warm servers in Eco mode.
   - Strip trailing `\r` from `line_str` in `lsp_line_col_to_byte_offset` so EOL edits never split `\r\n`.
5. **Preserve Rustc/Linker Error Context & `git show --stat` in Command Filters** (`src-tauri/src/command_filters.rs` :: `filter_cargo_check_clippy` L407–525, `filter_git_log` L709–759, `filter_git_diff` L657–663)
   - Keep `DiagBlock::Error` active across blank lines until the next `warning:`/`error:`/`Finished ` marker (preserving `note:`/`help:`/`panicked at`/linker errors), and include column or message hash in `WarningGroup`.
   - Bypass `filter_git_log` when diffstat (`|` + `files changed`) or `git show` output is detected, and preserve `cap[2]` enclosing function context on `@@` hunk headers.
6. **Add `[profile.release]` to `src-tauri/Cargo.toml`** (L1–83)
   - Configure `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"` to shrink Windows NSIS/Portable and Linux headless binaries.
7. **Fix `agent-reach` Secret Manifest & Declarative Test Coverage** (`plugins/agent-reach/plugin.json`, `plugins/agent-reach/mcp.json` L14–15, `plugins/test_declarative_plugins.py` L11)
   - Add `"required_secrets": ["GROQ_API_KEY", "HTTPS_PROXY"]` to `plugins/agent-reach/plugin.json` and include `"agent-reach"` in `DECLARATIVE_SLUGS` (or auto-discover all `plugins/*/plugin.json`).
8. **Cache `uv` in CI/Release & Harden `build-release.ps1`** (`.github/workflows/ci.yml` L14–239, `release-windows.yml` L40–83, `build-release.ps1` L34–99)
   - Replace uncached `pip install uv` with `astral-sh/setup-uv@v5` (`enable-cache: true`).
   - Fail fast in `build-release.ps1` if `WebView2Loader.dll` is missing for `-Portable` builds, and wrap `Set-Location` in `Push-Location` / `try { ... } finally { Pop-Location }`.

## 4. Phase 3 — P1/P2 Performance, Token Efficiency & Frontend Hardening

### 4.1 CodeAir Engine Performance & Token Efficiency
1. **Bottom-Up Hashline Application** (`src-tauri/src/tools/fs_tools.rs` :: `prepare_surgical_edits` L905–951, `hashline_tag` L50–59)
   - Validate all hashline anchors against the unmodified `lines` snapshot, reject overlapping ranges, and splice in descending `start_line` order so line insertions/deletions do not break subsequent edits in the same file. Consider expanding `hashline_tag` collision margin if backwards-compatible.
2. **Bounded Text Readers & Binary Guards** (`fs_tools.rs` L810, L1819, L1902; `tools_extra.rs` L321; `ast_rewrite.rs` L93, L204, L796–849)
   - Use a shared `BufReader` line-window reader for `read_file_range` and `batch_inspect` slices; enforce `is_binary_extension` + max byte size (512 KB–2 MB) in `ast_rewrite::collect_candidate_files` and `exec_code_outline`.
3. **Wire Session Dedup into `batch_inspect` & Prioritize LSP Output** (`fs_tools.rs` L1803–1920; `probe_search.rs` L563–582; `lsp_bridge.rs` L1045–1099, L1268–1356)
   - Wire `probe_search` `UNCHANGED_IN_SESSION` cache into `batch_inspect` `read_slices`/`symbol_reads` (with `force_full` bypass).
   - Sort workspace-wide `exec_lsp_diagnostics` by severity (`Error` → `Warning` → `Info` → `Hint`) before `compress_output(..., 120)`, and default `exec_lsp_references` `max_results` to `25` under `source == "WebMCP"`.
4. **Optimize Leading-Metavariable AST Scans** (`src-tauri/src/ast_rewrite.rs` :: `find_matches_in_source`, L328–395)
   - When `first_lit` is `None` (e.g., `$EXPR.unwrap()`), advance `pos` by identifier/token boundaries or relative to `prefilter_anchor` matches instead of scanning every UTF-8 character offset.

### 4.2 Frontend Rendering, Queue State & Plugin UI/Server Hardening
5. **Active-Tab Dirty-Flag Rendering** (`src/main.ts` :: `renderSnapshot` L148–246, `scheduleSnapshotRender` L108–134)
   - Mark views dirty on `dashboard-updated`, render only `getActiveTab()` immediately, and flush stale inactive tabs lazily inside `onTabChange`.
6. **Harden Approval/Elicitation Modal Queues** (`src/views/modals.ts` :: `submitElicitationDecision` L674–755, `submitOAuthDecision` L113–144, `submitToolDecision` L190–221)
   - Add an explicit `submitting` state per queue; keep dialogs open with a retryable inline error on transient IPC failures and reconcile queue state from `DashboardSnapshot` rather than string-matching localized error substrings.
7. **Fix CodeAir Search UX & Listener Leak** (`src/views/codeair.ts` :: `renderWorkspacesTab` L467–475, `initCodeAirView` L1235–1290, `resetCodeAirViewStateForTest` L1308–1326)
   - Filter workspace rows in-place without rebuilding the toolbar/input (eliminating cursor jump to end), and bind `initCodeAirView` listeners with an `AbortController` aborted on reset.
8. **Debounce Search, Chunk Diffs, Fix Log Append & IPC Error Handling**
   - `src/views/audit.ts` (L486–609, L700–705) & `src/views/plugins.ts` (L1711–1720): Add 150ms debounce on `audit-search-input` / `skills-search-input` and chunk/virtualize `renderDiffInspector` beyond 1,000 lines.
   - `src/views/bridge.ts` (L628–645): Replace O(N²) `pre.textContent` string concatenation in `appendTunnelLogIncremental` with capped DOM/Text node appends (120 lines).
   - `src/dom.ts` (L98): Initialize `currentActiveTab` to `"bridge"` (or read `.rail-btn.active` at startup) instead of obsolete `"agent"`.
   - `src/main.ts` (`buildPaletteActions` L375–463), `src/views/pack-host.ts` (L266–278), `src/views/plugins.ts` (L1350–1460): Wrap Command Palette `invoke` calls in `try/catch` + toast; surface non-preview errors instead of empty `catch {}`.
9. **Pin `postMessage` Origins, Fix Pack URLs & Harden Python Helpers**
   - `plugins/airlock-notebook/ui/app.js` (L72–77, L1343–1395) & `plugins/airlock-image/ui/app.js` (L151–154, L2672–2713): Validate `event.origin` on `airlock:init`, store `hostOrigin`, and replace `postMessage(payload, "*")` with `hostOrigin`.
   - `plugins/airlock-notebook/server/` (`bib.py` L29–32, `scholarly.py` L20–23, `enrichment/semantic.py` L548, `zotero.py` L320): Route outbound HTTP through a shared helper enforcing `https://`, blocking loopback/private/link-local IPs across redirects, and capping `resp.read(MAX_HTTP_BYTES + 1)`.
   - `plugins/airlock-image/server/` (`contact_sheet.py`, `hygiene.py`): Initialize `PIL.Image.MAX_IMAGE_PIXELS` once at server startup instead of mutating the module global per-call across threads.
   - `src/views/pack-host.ts` (`buildPackUiUrl` L204–235): Preserve nested relative paths below `ui/` (e.g., `ui/dist/index.html`).
   - `src-tauri/tauri.conf.json` (L42–77) vs `scripts/stage-bundled-plugins.ps1`: Point NSIS `bundle.resources` at a staged clean plugins directory so local `.venv`/`__pycache__`/`tests` can never leak into NSIS installers.

## 5. Phase 4 — P2 Resilience, Disk Hygiene & Parity

1. **OAuth Refresh Rotation, Resource Binding & Registration DoS Guard** (`src-tauri/src/oauth.rs` L338–401, L764–854, L961–973)
   - Rotate `smcp_rt_*` on use with reuse-triggered revocation; persist `resource` on `OAuthTokenRecord` and enforce RFC 8707 equality on refresh; throttle/gate `/oauth/register` and debounce `save_auth_state`.
2. **Rate-Limiter Proxy Header Verification** (`src-tauri/src/mcp_server/rate_limit.rs` L101–155)
   - Restrict trusting `CF-Connecting-IP`/`X-Forwarded-For` when `tunnel_running == true` so local `127.0.0.1` callers cannot spoof headers to bypass rate limits.
3. **Break Tunnel Watchdog Infinite Reconnect Loop** (`src-tauri/src/tunnel.rs` L153–243, L362–487)
   - Track consecutive watchdog kills (or require sustained *healthy* uptime rather than raw 60s wall-clock survival) before resetting `next_attempt = 1`; validate `normalize_public_url` against non-loopback `http`/`https`.
4. **Async Bounded Persistence & Watcher GC**
   - `src-tauri/src/usage_ledger.rs` (L89–165): Offload `usage_ledger.json` writes to debounced `spawn_blocking`; cap `sessions` (LRU ~200) and prune `daily_by_workspace` (>90 days).
   - `src-tauri/src/resource_watcher.rs` (L21–112) & `mcp_server/http.rs` (L250–291): Add SSE `Drop` guard + 30s GC to call `clear_session` and unwatch directories with zero subscribers.
   - `src-tauri/src/handoff.rs` (L97–102, L1473–1558): Fetch live secrets when `cached_ctx` is `None` in `sync_after_job_finished` so `.airlock/HANDOFF.md` and `latest.diff` are always redacted; prune `HandoffCoordinator` maps on workspace removal.
   - `src-tauri/src/handoff_bus.rs` (L142–149, L558–572): Serialize disk writes under lock and switch `save_handoffs_to_path` to atomic temp-file + rename.
   - `src-tauri/src/automations.rs` (L356–394, L1706): Wrap synchronous `rusqlite::Connection` calls in `spawn_blocking`.
   - `src-tauri/src/hooks.rs` (L66–97): Prune stale `HOOK_DEBOUNCE_STATE` entries when length > 256.
5. **Snapshots, Worktrees, Ledger & Bridge Edge Cases**
   - `src-tauri/src/snapshots.rs` (L100–122, L145–182, L320–359) & `verification_ledger.rs` (L135–147, L247–263): Use PID+nonce `.tmp` filenames without non-atomic `fs::write` fallback; GC unreferenced `snapshots/*.blob` files and cap/GC `refs/heads/shadow`; normalize Windows path casing in `normalize_rel_path`.
   - `src-tauri/src/worktree.rs` (L239–270) vs `tools_extra.rs` (L765–774): Separate manual `git_ops` worktrees from managed `run-*` worktrees so `prune_orphan_worktrees` cannot delete manual worktrees, and compare names case-insensitively on Windows.
   - `src-tauri/src/tools_extra.rs` (`exec_file_ops`, L899–905, L941–1000): Guard `delete` when `save_blob` returns `None`, and either reject directory `move` or record directory manifest metadata.
   - `src-tauri/src/agy_bridge.rs` (L164–177, L478–532): Cap stdout/stderr `read_to_end` with `.take(MAX_BYTES)` and bound `streamed`/`errors` buffers.
   - `src-tauri/src/dap_bridge.rs` (L151–175, L469–480, L523–699): Terminate and clear `DapSession` on mid-session `dap_roundtrip` errors; reply `success: false` to unsupported adapter reverse-requests (`type == "request"`).
6. **Headless & Non-Windows Security Parity**
   - `src-tauri/src/bin/airlock_headless.rs` (L133–266): Call `cleanup_stale_staging` and `sync_bundled_plugin_ui_assets` at startup, mask/gate stdout token printing, and handle Unix `SIGTERM`.
   - `src-tauri/src/secrets.rs` (L219–222): Encrypt `secrets.dpapi` on non-Windows via OS keyring or existing `argon2` + `aes-gcm` envelope.
   - `src-tauri/src/plugins/doctor.rs` (L116–120): Jail arbitrary `target` directory scans to registered workspace/plugin/skill roots.
   - `src-tauri/src/plugins/runtime.rs` (L40–63): Rename `remove_dir_jailed` to `remove_dir_jailed_blocking` to prevent accidental async-thread invocation.
   - `src-tauri/src/plugins/pack_ui.rs` (L351–368, L484–501): Stream large `_media/` responses (up to 50 MB) instead of full `fs::read` into RAM.

## 6. Phase 5 — P3 Structural Refactoring, Testing & Tech Debt

1. **Consolidate `git` Command Builders:** Migrate ad-hoc `Command::new("git")` in `checkpoints.rs` (L1255), `snapshots.rs` (L239, L284), `worktree.rs` (L27), `code_mode.rs` (L280), and `verification_ledger.rs` (L1076) onto `process_util::build_git_command` / `run_git_command_bounded`.
2. **Decompose Rust Mega-Files:** Split `fs_tools.rs` (122 KB), `lsp_bridge.rs` (113 KB), `handoff.rs` (97 KB), `mcp_hub.rs` (85 KB), `mcp_server/rpc.rs` (84 KB), `state.rs` (76 KB), `automations.rs` (75 KB), `checkpoints.rs` (72 KB), `jobs.rs` (59 KB), and `command_filters.rs` (59 KB) into cohesive submodules (`model.rs`, `store.rs`, `runner.rs`, `queries.rs`, `tests.rs`), and unify symbol extraction fallback between `repo_map.rs` and `tools_extra.rs`.
3. **Optional Stdio JSON-RPC Multiplexing (`src-tauri/src/mcp_hub.rs` L222–363, L1200–1240):** Decouple stdio reader/writer tasks with a `HashMap<u64, oneshot::Sender<Value>>` dispatcher so long user elicitations (up to 3+ min) do not head-of-line block concurrent read-only tool calls on multiplexing downstream servers.
4. **Frontend Modularity & Design-System Hygiene:**
   - Lazy-mount `<dialog>` templates and inactive view panels out of the 158 KB `index.html` monolith (L1–2583).
   - Sync `design-system/airlock/tokens.css` (v3) with live `src/tokens.css` (v4).
   - Remove obsolete counter elements hidden via `display: none !important` in `src/styles/04e-precision-overrides.css` and centralize `--z-*` tokens in `01-base-shell.css`.
5. **Close Test & E2E Coverage Gaps:**
   - Add Vitest unit tests in `src/__tests__/` for `main.ts` (`scheduleSnapshotRender`), `dom.ts` (`switchTab`, `closeTopLayer`), `bridge.ts` (incremental traffic/tunnel log), `modals.ts` (OAuth/tool/elicitation queues), and `workspace.ts`.
   - Extend `scripts/pack-e2e.mjs` (`main`, L753–768) with manifest + stdio `initialize`/`tools/list` smoke tests for `agent-reach`, `scrapling`, and `greenci`.
   - Extend `scripts/ui-audit.mjs` (L566–590) with basic modal open/close and keyboard/ARIA assertions.

## 7. Verification Matrix & Rollout Checklist

| Phase | Required Local Verification | CI / Remote Verification |
| --- | --- | --- |
| Phase 1 (P0 Security & Data-Loss) | Targeted Python tests (`pytest` on `agent-reach`, `airlock-image`, `test_declarative_plugins.py`), `npm run pack:e2e` | GitHub Actions `ci.yml` (`cargo test`, `cargo clippy`, `pack-e2e-windows`) |
| Phase 2 (P1 Reliability & Build/CI) | `npm test`, `npm run pack:e2e`, PowerShell syntax check on `build-release.ps1` | GitHub Actions `ci.yml` + release dry-run confirming stripped/LTO binary size |
| Phase 3 (Perf, Token & Frontend) | `npm test`, `npm run ui:audit` (0 console/page/overflow errors), `npm run pack:e2e` | GitHub Actions `ci.yml` (`frontend`, `ui-audit-windows`, `pack-e2e-windows`) |
| Phase 4 (P2 Resilience & Parity) | `npm test`, `npm run pack:e2e` | GitHub Actions `ci.yml` (Rust unit/integration tests + Linux headless build) |
| Phase 5 (P3 Refactor & Coverage) | `npm test`, `npm run ui:audit`, `npm run pack:e2e` | Full GitHub Actions `ci.yml` matrix green |
