# Execution Plan 16 — Audit Hardening & Feature Expansion

- **Blueprint Ref:** `.gemini/Blueprints/16-audit-hardening-and-feature-roadmap-blueprint.md`
- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`, baseline `eebd3b8` / `v0.3.3`)
- **Strategy:** Risk-first phased execution (Security P0 -> Protocol Stability -> UI Fixes -> Quick-Win Feature -> Core Features -> High-Effort Worktree Isolation).

---

## Ringkasan Urutan Eksekusi (6 Batch)

| Batch | Item | Fokus | Estimasi Risiko | Status |
| :---: | :--- | :--- | :---: | :---: |
| **Batch 1** | A-01, A-03, A-04, A-07 | Security & Data-Loss Hardening (Rust Backend) | Rendah-Sedang | `[ ] Pending` |
| **Batch 2** | A-02 | WebMCP Timeout vs. Downstream MCP Elicitation Hygiene | Sedang | `[ ] Pending` |
| **Batch 3** | A-05, A-06 | Frontend Focus Preservation & Async Race Guard | Rendah | `[ ] Pending` |
| **Batch 4** | F-05, F-01 | Self-Update SHA-256 Verifier + OAuth Scoped Policy | Sedang | `[ ] Pending` |
| **Batch 5** | F-02, F-04 | Token/Cost Telemetry & Quota + MCP Resource Subscriptions (SSE) | Sedang | `[ ] Pending` |
| **Batch 6** | F-03 | Automatic Git Worktree Isolation + Final Adversarial Audit | Sedang-Tinggi | `[ ] Pending` |

---

## Detail Langkah Eksekusi per Batch

### Batch 1 — Security & Data-Loss Hardening (A-01, A-03, A-04, A-07)
- **Skills to Load:** `airlock-task-workflow`, `tdd-red-green`, `surgical-patch`
- **Files Touched:**
  - `src-tauri/src/mcp_server/mod.rs`, `src-tauri/src/mcp_server/rate_limit.rs`
  - `src-tauri/src/secrets.rs`, `src-tauri/src/state.rs`
  - `src-tauri/src/oauth.rs`
  - `src-tauri/src/commands/workspace.rs`
- **Step-by-Step:**
  1. **Pre-flight:** `batch_inspect` 5 file target untuk memastikan zero drift dari `eebd3b8`.
  2. **Red (Tests First):** Tambah unit tests gagal untuk: (a) header spoofing & >2048 keys di `rate_limit.rs`, (b) corrupted `secrets.dpapi` backup preservation di `secrets.rs`, (c) >128 clients / >10 redirect URIs di `oauth.rs`, (d) `resolve_vscode_executable` di `commands/workspace.rs`.
  3. **Green (Surgical Edits):** Terapkan implementasi A-01, A-03, A-04, A-07 dengan `multi_surgical_edit(post_check_lsp=true)`.
  4. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     ```
  5. **Checkpoint:** `session_checkpoint(op="save", stage="implement", ...)` + git commit batch 1.

---

### Batch 2 — WebMCP Timeout & Elicitation Stream Hygiene (A-02)
- **Skills to Load:** `airlock-task-workflow`, `mcp-builder`, `tdd-red-green`
- **Files Touched:**
  - `src-tauri/src/mcp_server/rpc.rs`
  - `src-tauri/src/mcp_hub.rs`
- **Step-by-Step:**
  1. **Pre-flight:** Inspect `handle_single_rpc_with_request_context` (L575–640) dan `StdioMcpProcess` di `mcp_hub.rs`.
  2. **Red:** Tambah test simulasi `pending_elicitations` melewati `rpc_timeout_secs` dan test `stream_dirty` respawn.
  3. **Green:** Implementasi `has_active_hitl` bounded deadline loop di `rpc.rs` + `stream_dirty` clean restart guard di `mcp_hub.rs`.
  4. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast mcp_hub
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast rpc
     ```
  5. **Checkpoint & Commit.**

---

### Batch 3 — Frontend Workspace Focus & Local Agent Race Guard (A-05, A-06)
- **Skills to Load:** `airlock-task-workflow`, `modern-web-guidance`, `surgical-patch`
- **Files Touched:**
  - `src/views/workspace.ts`
  - `src/views/agent.ts`
  - `src/__tests__/workspace.test.ts` *(baru/perluas)*, `src/__tests__/agent.test.ts` *(baru/perluas)*
- **Step-by-Step:**
  1. **Pre-flight:** Inspect `renderWorkspaceView` & `renderAgentView` serta existing tests di `src/__tests__/`.
  2. **Red:** Tambah Vitest `jsdom` tests untuk fokus `#ws-add-alias-input` dan out-of-order `loadWorkspaceSessions` + background `agent-chunk-v2`.
  3. **Green:** Terapkan `isEditingInsideDropdown` + deferred flush pada `focusout`, serta `workspaceLoadSeq++` + isolasi `session_id`/`run_id` pada `activeStreamState`.
  4. **Verify:**
     ```powershell
     npm run typecheck
     npm run test
     npm run build
     ```
  5. **Checkpoint & Commit.**

---

### Batch 4 — Self-Update SHA-256 Verifier (F-05) & OAuth Scoped Policy (F-01)
- **Skills to Load:** `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`
- **Files Touched:**
  - `src-tauri/src/updater.rs`, `src-tauri/src/commands/` (registrasi command), `src/main.ts`
  - `src-tauri/src/state.rs`, `src-tauri/src/oauth.rs`, `src-tauri/src/mcp_server/auth.rs`, `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/src/tools/guardrail.rs`
- **Step-by-Step:**
  1. **F-05 (Quick Win):** Tambah `checksums_download_url`, `download_and_verify_update` (streaming SHA-256 + `subtle::ConstantTimeEq` + host allowlist + delete `.part` on fail), wire tombol `"Download & Verify Update"` di toast `src/main.ts`.
  2. **F-01 (Scoped Policy):** Tambah `ClientScopePolicy` (`#[serde(default)]`) di `OAuthClient`, upgrade `check_auth` -> `authenticate_request -> Option<AuthPrincipal>`, propagasi ke `RpcRequestContext`, enforce pada `tools/list`, `tools/call`, dan `guardrail.rs`, plus Tauri command & UI modal policy editor.
  3. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast --bin airlock-headless
     npm run typecheck && npm run test && npm run build
     ```
  4. **Checkpoint & Commit.**

---

### Batch 5 — Token/Cost Telemetry & Quota (F-02) + MCP Resource Subscriptions (F-04)
- **Skills to Load:** `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`
- **Files Touched:**
  - `src-tauri/Cargo.toml` (`notify`, `notify-debouncer-mini`)
  - `src-tauri/src/usage_ledger.rs` *(baru)*, `src-tauri/src/resource_watcher.rs` *(baru)*
  - `src-tauri/src/state.rs`, `src-tauri/src/providers/`, `src-tauri/src/local_agent/mod.rs`, `src-tauri/src/agent_manager.rs`
  - `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/src/mcp_server/http.rs`
  - `src/views/agent.ts`, `src/views/bridge.ts`
- **Step-by-Step:**
  1. **F-02:** Implementasi `usage_ledger.rs` (pricing table, cached token accounting, persistence `usage_ledger.json`), hook ke providers + `AgentRunManager` soft warn / hard cap, tampilkan ringkasan di `agent.ts` & `bridge.ts`.
  2. **F-04:** Implementasi `resource_watcher.rs` (debounced `notify` + `.gitignore` + `is_sensitive_path`), handler `resources/subscribe` & `resources/unsubscribe` di `rpc.rs`, upgrade `GET /mcp` SSE stream + 25s heartbeat di `http.rs`, dan cleanup di `DELETE /mcp`.
  3. **Verify:**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast --bin airlock-headless
     npm run typecheck && npm run test && npm run build
     ```
  4. **Checkpoint & Commit.**

---

### Batch 6 — Parallel Git Worktree Isolation (F-03) & Final Quality Gate
- **Skills to Load:** `airlock-task-workflow`, `lean-build`, `tdd-red-green`, `ponytail-review`, `verify-and-stop`
- **Files Touched:**
  - `src-tauri/src/worktree.rs` *(baru)*
  - `src-tauri/src/agent_manager.rs`, `src-tauri/src/commands/`
  - `src/views/agent.ts`
- **Step-by-Step:**
  1. Implementasi `worktree.rs`: create `.airlock/worktrees/<run_id>` (dengan `.git/info/exclude`), `get_worktree_diff`, `merge_worktree_run` (`git apply --check` atomik), `discard_worktree_run`, dan orphan worktree sweeper.
  2. Integrasikan `isolate_worktree` flag ke `AgentRunManager` sehingga run paralel terisolasi tidak memicu kontensi `workspace_write_locks`.
  3. Tambahkan toggle `"Isolate in Git Worktree"` + tombol `"Review & Merge Diff"` (`<dialog>` diff viewer) di `src/views/agent.ts`.
  4. **Final Adversarial Review & Full Verification Gate (`ponytail-review` + `verify-and-stop`):**
     ```powershell
     cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
     cargo check --manifest-path src-tauri/Cargo.toml --all-targets
     cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast --bin airlock-headless
     npm run typecheck
     npm run test
     npm run build
     ```
  5. Update `.gemini/Blueprints/README.md` (tambahkan entri Blueprint 16) dan simpan `session_checkpoint(op="save", stage="implement", status="ready_to_verify")`.
