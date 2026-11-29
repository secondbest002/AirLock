# Blueprint 15 — AirLock Minor Improvements (Release Hygiene, Config Portability & UX Polish)

**Status:** Completed (All 6 Minor Improvements implemented & verified via GitHub Actions CI)  
**Target Version:** `v0.2.4` (or bundled into `v0.3.0`)  
**Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
**Recommended Skills:** `airlock-task-workflow`, `surgical-patch`, `safe-refactor`, `verify-and-stop`

---

## 1. Executive Summary & Goals

This blueprint collects six low-risk, high-value quick wins that tighten release integrity, shrink compile times, improve True Portable Mode ergonomics, and add everyday safety & keyboard polish without major architectural churn:

1. **Pre-Release Verification Gate & SHA-256 Checksums** (`.github/workflows/release-windows.yml`)
2. **Trim Tokio Feature Flags** (`src-tauri/Cargo.toml`)
3. **Config Schema Versioning & Settings Export/Import** (`src-tauri/src/config.rs`, `src-tauri/src/main.rs`)
4. **Centralized UI Storage & Portable Preference Sync** (`src/storage.ts`, `src/effects.ts`, `src/dom.ts`)
5. **Versioned `/health` Endpoint & Brand Alignment** (`src-tauri/src/mcp_server/mod.rs`)
6. **Titlebar Guardrail Indicator & `?` Shortcut Cheat-Sheet Modal** (`src/main.ts`, `src/views/modals.ts`, `index.html`)

---

## 2. Workstream Specifications

### Item 1 — Pre-Release Verification & Checksums (`.github/workflows/release-windows.yml`)
- **Current State:** `release-windows.yml` runs `npm ci` and immediately invokes `tauri-apps/tauri-action@v1` without running `cargo test` or `tsc --noEmit`, and uploads the NSIS installer and Portable ZIP without checksums.
- **Change:**
  - Add a `Run Verification Checks` step before `Build & Upload NSIS Installer`:
    - `npx tsc --noEmit`
    - `cargo test --manifest-path src-tauri/Cargo.toml`
  - After generating `Airlock-v$version-windows-x64-portable.zip`, compute SHA-256 hashes for both the NSIS `*-setup.exe` and the Portable `.zip`, write `SHA256SUMS.txt`, and upload it via `gh release upload "v$version" SHA256SUMS.txt --clobber`.
- **Verification:** Dry-run PowerShell checksum snippet locally and validate YAML syntax.

### Item 2 — Trim Tokio Feature Flags (`src-tauri/Cargo.toml`)
- **Current State:** Line 17 uses `tokio = { version = "1", features = ["full"] }`, pulling in unused subsystems (`parking_lot`, `test-util`, `io-std` extras, etc.) and slowing clean/incremental builds.
- **Change:** Replace `"full"` with the minimal required feature set:
  ```toml
  tokio = { version = "1", features = ["rt-multi-thread", "macros", "net", "process", "io-util", "sync", "time", "fs", "signal"] }
  ```
  (Add `"io-std"` if `stdio_bridge.rs` / `acp_server.rs` use `tokio::io::stdin/stdout`.)
- **Verification:** `cargo check --manifest-path src-tauri/Cargo.toml --all-targets` and `cargo test`.

### Item 3 — Config Schema Versioning & Settings Export/Import (`src-tauri/src/config.rs`)
- **Current State:** `AppConfig` deserializes with `#[serde(default)]` fields, but has no `schema_version` or automatic pre-upgrade backup.
- **Change:**
  - Add `#[serde(default = "default_schema_version")] pub schema_version: u32` (current: `1`).
  - When loading a config whose `schema_version < CURRENT_SCHEMA_VERSION`, write a one-time `config.json.bak` copy before saving the upgraded format.
  - Add IPC commands `export_settings_json` and `import_settings_json` (explicitly excluding `ProviderSecrets`) so users can back up or share workspace/WebMCP/guardrail profiles safely.
- **Verification:** Unit test in `config.rs` verifying legacy JSON without `schema_version` migrates cleanly and creates `.bak`.

### Item 4 — Centralized UI Storage & Portable Preference Sync (`src/storage.ts`, `src/effects.ts`, `src/dom.ts`)
- **Current State:** Theme (`obsidian`..`noir`), accent, 7 `fx-*` toggles, and Studio Tuning (`density`, `intensity`, `radius`) are stored in WebView2 `localStorage`. If a user clears `airlock-data/webview2` cache in True Portable Mode, all UI preferences reset.
- **Change:**
  - Create a typed `src/storage.ts` wrapper centralizing all `airlock.*` storage keys with `exportUiPrefs()` / `importUiPrefs()` helpers.
  - Optionally mirror UI Studio preferences into a lightweight `ui_preferences` JSON object inside `config.json` (or `ui-prefs.json` inside `airlock-data/`) on save, hydrating from disk when `localStorage` is empty.
- **Verification:** `npm run build` (`tsc && vite build`) + manual check that clearing `localStorage` restores saved theme/accent on reload.

### Item 5 — Versioned `/health` Telemetry (`src-tauri/src/mcp_server/mod.rs`)
- **Current State:** `handle_health` (`src-tauri/src/mcp_server/mod.rs:44-47`) returns:
  `{ "status": "ok", "service": "smart-tauri-hub", "tools": tools }`
- **Change:** Enrich the response while preserving backwards-compatible keys:
  ```json
  {
    "status": "ok",
    "service": "airlock",
    "legacy_service": "smart-tauri-hub",
    "version": "0.2.3",
    "portable": true,
    "tools": 28
  }
  ```
  (Keep `"service": "smart-tauri-hub"` if any existing test asserts on it, or update the corresponding test in `src-tauri/src/mcp_server/tests.rs` atomically.)
- **Verification:** `cargo test --manifest-path src-tauri/Cargo.toml handle_health`.

### Item 6 — Titlebar Guardrail Badge & `?` Keyboard Shortcut Modal (`src/main.ts`, `src/views/modals.ts`)
- **Current State:** Active workspace and guardrail mode (`autonomous` / `hitl` / `read_only`) are visible inside specific views, and keyboard shortcuts (`Ctrl+K`, etc.) are discoverable only by opening the Command Palette.
- **Change:**
  - Render a compact, clickable pill in the custom frameless titlebar showing `@<active-workspace> · <GUARDRAIL>` (color-coded: mint for `read_only`, amber for `hitl`, rose/accent for `autonomous`) that opens the Workspace selector on click.
  - Bind `?` (when focus is not inside `<input>`, `<textarea>`, or `[contenteditable]`) to open a clean `<dialog>` Keyboard Shortcuts cheat-sheet modal (also accessible from the Command Palette).
- **Verification:** `npm run build` and verify zero interference while typing `?` in chat or search inputs.

---

## 3. Execution Batches (Recommended)

| Batch | Items | Files Touched | Risk |
| :---: | :--- | :--- | :---: |
| **A (Backend & CI Quick Wins)** | Items 1, 2, 5 | `.github/workflows/release-windows.yml`, `src-tauri/Cargo.toml`, `src-tauri/src/mcp_server/mod.rs` (+ test) | Very Low |
| **B (Config & Portable Prefs)** | Items 3, 4 | `src-tauri/src/config.rs`, `src/storage.ts`, `src/effects.ts`, `src/dom.ts` | Low |
| **C (Titlebar & Shortcuts UX)** | Item 6 | `index.html`, `src/main.ts`, `src/views/modals.ts`, `src/styles/01-base-shell.css` | Low |
