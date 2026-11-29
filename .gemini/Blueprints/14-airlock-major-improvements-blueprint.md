# Blueprint 14 — AirLock Major Improvements (CI, Modularity, Hardening, Lifecycle & Resilience)

**Status:** Completed (Phases 1–6 implemented & verified via GitHub Actions CI)  
**Target Version:** `v0.3.0`  
**Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
**Recommended Skills:** `airlock-task-workflow`, `safe-refactor`, `tdd-red-green`, `mcp-builder`, `verify-and-stop`

---

## 1. Executive Summary & Goals

AirLock `v0.2.3` already delivers multi-workspace guardrails, WebMCP compact profiles, DPAPI secret storage, True Portable Mode, and the Theme & Effects Studio v2. This blueprint targets six **structural, reliability, and security upgrades** that harden AirLock for long-running daily use and future feature velocity without breaking existing MCP/WebMCP/OAuth contracts:

1. **Automated CI Quality Gate & Frontend Unit Tests** (`.github/workflows/ci.yml`, `package.json`)
2. **Backend & Frontend Modularity Split** (`src-tauri/src/main.rs`, `local_agent.rs`, `tools/fs_tools.rs`, `handoff.rs`, `src/views/bridge.ts`, `agent.ts`, `modals.ts`)
3. **Public HTTP & OAuth Endpoint Hardening** (`src-tauri/src/mcp_server/mod.rs`, `src-tauri/src/oauth.rs`)
4. **Desktop Lifecycle: Single-Instance Guard & Update Notifier** (`src-tauri/Cargo.toml`, `src-tauri/src/main.rs`, `src/main.ts`)
5. **Tunnel Resilience & Supervised Auto-Reconnect** (`src-tauri/src/tunnel.rs`)
6. **Portable & Cross-Platform Secret Vault** (`src-tauri/src/secrets.rs`, `src-tauri/src/main.rs`)

> **Build-Offload Note:** Heavy Rust release builds remain offloaded to GitHub Actions (`windows-latest`), while local verification uses fast `cargo check`, targeted `cargo test`, `tsc --noEmit`, and Vitest runs.

---

## 2. Workstream Specifications

### Phase 1 — Automated CI Quality Gate & Frontend Tests (P0)

**Problem:** `.github/workflows/` only contains `release-windows.yml` (tag-triggered), and `package.json` has no `typecheck` or `test` script. Regressions in Rust or TypeScript are only caught manually.

**Design:**
- Create `.github/workflows/ci.yml` triggered on `push` (to `main`) and `pull_request`:
  - **Job 1 (`frontend` on `ubuntu-latest`):** `npm ci` → `npm run typecheck` (`tsc --noEmit`) → `npm test` (`vitest run`) → `npm run build`.
  - **Job 2 (`rust-check` on `windows-latest`):** `Swatinem/rust-cache@v2` → `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` (or non-blocking initially if legacy warnings exist, then tighten) → `cargo test --manifest-path src-tauri/Cargo.toml`.
- Update `package.json`:
  - Add `"typecheck": "tsc --noEmit"` and `"test": "vitest run"`.
  - Add `vitest` (and `jsdom` if DOM helpers are tested) to `devDependencies`.
- Add initial high-value unit tests under `src/__tests__/`:
  - `markdown.test.ts` — XSS sanitization, fenced code blocks, tables, inline code.
  - `effects.test.ts` — theme/accent/FX state normalization, quick-mix presets, reset defaults.

**Acceptance Criteria:**
- `npm run typecheck` and `npm test` pass locally and in CI.
- `cargo test --manifest-path src-tauri/Cargo.toml` passes cleanly in CI.

---

### Phase 2 — Public HTTP & OAuth Hardening (`mcp_server/mod.rs`, `oauth.rs`) (P0)

**Problem:** AirLock exposes `/mcp`, `/oauth/register`, `/oauth/token`, and `/health` over Cloudflare Tunnel and Tailscale Funnel. Currently `build_router` (`src-tauri/src/mcp_server/mod.rs:93`) has no explicit `DefaultBodyLimit` and no per-IP rate limiter, and dynamic OAuth clients in `oauth.rs` do not have TTL pruning for stale unused registrations.

**Design:**
- **Explicit Body Size Caps (`src-tauri/src/mcp_server/mod.rs`):**
  - Apply `axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024)` (2 MiB) on `/mcp` routes and a tighter `64 * 1024` (64 KiB) cap on `/oauth/register` and `/oauth/token`.
- **Lightweight In-Memory Sliding-Window Rate Limiter (`src-tauri/src/mcp_server/rate_limit.rs`):**
  - Keyed by client IP (`CF-Connecting-IP` / `X-Forwarded-For` leftmost or peer `SocketAddr` when local).
  - Strict buckets on unauthenticated auth routes: e.g., `/oauth/register` (10 req/min), `/oauth/token` (30 req/min), `/oauth/authorize` (30 req/min).
  - Return HTTP `429 Too Many Requests` with `Retry-After` header and log a single throttled warning entry.
- **OAuth Dynamic Client Pruning (`src-tauri/src/oauth.rs`):**
  - Track `created_at` / `last_used_at` on dynamically registered clients and prune unapproved/unused clients older than 30 days during the existing 30s idle maintenance loop in `main.rs`.

**Acceptance Criteria:**
- Oversized JSON payloads to `/oauth/register` (>64 KiB) return `413 Payload Too Large`.
- Rapid burst >10 req/min to `/oauth/register` returns `429 Too Many Requests` with `Retry-After`.
- Existing OAuth & WebMCP integration tests in `src-tauri/src/mcp_server/tests.rs` continue to pass unchanged.

---

### Phase 3 — Tunnel Resilience & Auto-Reconnect Watchdog (`src-tauri/src/tunnel.rs`) (P1)

**Problem:** In `src-tauri/src/tunnel.rs:277-295`, when `cloudflared` exits unexpectedly (Wi-Fi switch, sleep/wake, transient edge drop), `stderr` EOF simply flips `tunnel_running` to `false` and stops. Named Tunnels—whose public URL is static—require manual restart.

**Design:**
- Introduce an explicit `tunnel_desired: AtomicBool` (set `true` on `start_tunnel`, `false` on `stop_tunnel`) alongside `tunnel_running`.
- For `cloudflare_named`:
  - When `cloudflared` exits while `tunnel_desired == true`, trigger a supervised restart with capped exponential backoff (`2s → 4s → 8s → 16s → 30s`, max 5 consecutive fast failures before pausing with an actionable status message).
  - Reset backoff counter once a connection stays alive for >60 seconds.
- For ephemeral `cloudflare` Quick Tunnels:
  - Do **not** silently rotate the public URL (which would invalidate connected clients without the user noticing); instead emit a `tunnel-dropped` Tauri event so the UI surfaces a clear toast with a **1-click Reconnect** action.

**Acceptance Criteria:**
- Manual `stop_tunnel` immediately cancels supervision (`tunnel_desired = false`) with zero orphan `cloudflared` processes.
- Simulated child exit on `cloudflare_named` logs backoff attempt and cleanly respawns.

---

### Phase 4 — Desktop Lifecycle: Single-Instance Guard & Update Notifier (P1)

**Problem:**
1. Launching `tauri-mcp-hub.exe` twice (common when close-to-tray is active) can spawn a second process that collides on port binding or data-file locks.
2. Users on NSIS or True Portable Mode have no in-app notification when a new GitHub Release (`secondbest002/AirLock`) is published.

**Design:**
- **Single-Instance Guard (`src-tauri/Cargo.toml`, `src-tauri/src/main.rs`):**
  - Add `tauri-plugin-single-instance = "2"`.
  - In the single-instance callback, unhide and focus the `"main"` window (`window.show()`, `window.unminimize()`, `window.set_focus()`).
  - Skip single-instance locking for CLI submodes (`--stdio`, `--acp`, `--benchmark-webmcp`), which exit before `tauri::Builder`.
- **Opt-In Release Update Checker (`src-tauri/src/updater.rs`, `src/main.ts`):**
  - Add a Tauri command `check_for_updates` that queries `https://api.github.com/repos/secondbest002/AirLock/releases/latest` using the shared `state.http_client` with a 5s timeout and `User-Agent: Airlock/<version>`.
  - Compare semver against `env!("CARGO_PKG_VERSION")`; return `{ update_available, latest_version, release_url, asset_name, portable_mode }` picking the `*-portable.zip` asset when `snapshots::is_portable_mode()` is true, or `*-setup.exe` otherwise.
  - Display a subtle dismissible badge in the statusbar/titlebar (never auto-downloading or blocking startup).

**Acceptance Criteria:**
- Launching a second GUI instance focuses the existing window and exits cleanly without port errors.
- CLI flags (`--stdio`, `--acp`, `--benchmark-webmcp`) remain unaffected while the GUI is running.
- Update checker gracefully handles offline/rate-limited states without surfacing noisy errors.

---

### Phase 5 — Backend & Frontend Modularity Refactor (`safe-refactor`) (P1)

**Problem:** Several files exceed 50–95 KB and mix unrelated responsibilities:
- `src-tauri/src/main.rs` (65 KB, ~1,952 lines, 100+ `#[tauri::command]` functions)
- `src-tauri/src/local_agent.rs` (95 KB)
- `src-tauri/src/tools/fs_tools.rs` (89 KB)
- `src-tauri/src/handoff.rs` (80 KB)
- `src/views/bridge.ts` (63 KB), `src/views/agent.ts` (52 KB), `src/views/modals.ts` (46 KB)

**Design (Strict `safe-refactor` discipline — zero behavior changes mixed in):**
1. **Batch 5A (`main.rs` → `src-tauri/src/commands/`):**
   - Move `#[tauri::command]` handlers into `commands/{workspace,agent,bridge,oauth,plugins,settings}.rs`, re-exporting them in `commands/mod.rs` so `tauri::generate_handler![...]` stays clean and `main.rs` shrinks to <350 lines (bootstrap, tray, CLI dispatch, idle watcher).
2. **Batch 5B (`local_agent.rs` → `src-tauri/src/local_agent/`):**
   - Split into `mod.rs`, `delegation.rs`, `runner.rs`, `compaction.rs`, and `tests.rs` preserving all public exports.
3. **Batch 5C (`src/views/bridge.ts` → `src/views/bridge/`):**
   - Split into `index.ts`, `tunnel.ts`, `jobs.ts`, `traffic.ts`, and `downstream.ts` while keeping `initBridgeView`, `renderBridgeView`, `updateJobIncremental`, `appendTrafficIncremental`, and `appendTunnelLogIncremental` exported from `src/views/bridge.ts` (barrel re-export).

**Acceptance Criteria:**
- Every batch keeps `cargo check`, `cargo test`, `npm run typecheck`, and `npm run build` green with zero public IPC or TypeScript contract regressions.

---

### Phase 6 — Portable & Cross-Platform Secret Vault (`src-tauri/src/secrets.rs`) (P2)

**Problem:** On Windows, DPAPI binds `secrets.dpapi` to the current Windows user/machine (moving a True Portable folder to another PC requires re-entering keys). On non-Windows (`src-tauri/src/secrets.rs:209-210`), `secrets.dpapi` is stored as plaintext JSON (`0o600`).

**Design:**
- Keep Windows DPAPI as the zero-friction default.
- Add an **Encrypted Vault Export / Import** command (`export_encrypted_vault`, `import_encrypted_vault`) using Argon2id + AES-256-GCM (or `chacha20poly1305`) with a user-supplied passphrase so True Portable users can securely transfer all API keys, tunnel tokens, and downstream secrets between PCs in 1 file (`airlock-vault.enc`).
- On macOS/Linux, add an optional `keyring` feature flag (or passphrase-backed vault fallback) so secrets are never stored in plaintext by default.

**Acceptance Criteria:**
- Round-trip test verifies encrypt → export → decrypt → import restores all `ProviderSecrets` fields intact, and wrong passphrase returns a clean error without corrupting the active vault.

---

## 3. Recommended Execution Order & Risk Matrix

| Order | Phase | Risk | Effort | Dependencies |
| :---: | :--- | :---: | :---: | :--- |
| **1** | Phase 1: CI Quality Gate & Frontend Tests | Low | Small | None (establishes safety net first) |
| **2** | Phase 2: HTTP/OAuth Body Limits & Rate Limiting | Low–Med | Medium | Phase 1 |
| **3** | Phase 3: Tunnel Resilience & Auto-Reconnect | Medium | Medium | None |
| **4** | Phase 4: Single-Instance Guard & Update Notifier | Low | Small–Med | `tauri-plugin-single-instance` crate |
| **5** | Phase 5: Modularity Split (`main.rs` → `commands/`, etc.) | Medium | Medium–Large | Phase 1 (regression suite) |
| **6** | Phase 6: Portable Encrypted Vault Export/Import | Medium | Medium | Crypto crate approval (`argon2` + `aes-gcm`) |

---

## 4. Verification Checklist (Per Phase)

- `npm run typecheck` (`tsc --noEmit`)
- `npm test` (`vitest run`)
- `npm run build` (`tsc && vite build`)
- `cargo check --manifest-path src-tauri/Cargo.toml`
- `cargo test --manifest-path src-tauri/Cargo.toml`
- `git status` & `git diff --stat` review before commit
