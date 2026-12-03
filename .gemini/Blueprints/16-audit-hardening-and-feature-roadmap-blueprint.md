# Blueprint 16 — Audit Hardening & Feature Expansion (AirLock v0.3.3+)

- **Status:** Approved (All 7 Audit Findings + All 5 Feature Ideas)
- **Source Report:** Google Drive `2026-12-02 - Audit & Feature Ideas` (`tauri-mcp-hub`)
- **Verified Baseline:** Branch `main`, commit `eebd3b8` (`v0.3.3`), clean working tree
- **Execution Plan:** `.gemini/Blueprints/16-audit-hardening-and-feature-roadmap-plan.md`
- **Design Discipline:** `lean-build` + `mcp-builder` + `tdd-red-green` + `modern-web-guidance`

---

## 1. Scope & Verified Baseline Summary

Seluruh 12 item dari laporan audit & riset fitur di Google Drive telah diverifikasi terhadap codebase live (`eebd3b8`) dan dipetakan ke 2 jalur:

| Track | ID | Ringkasan | Prioritas / Effort | File Utama (Terverifikasi) |
| :--- | :---: | :--- | :---: | :--- |
| **Audit** | **A-01** | Rate-Limiter Proxy Header Spoofing & Unbounded Map | Tinggi | `src-tauri/src/mcp_server/rate_limit.rs`, `mod.rs` |
| **Audit** | **A-02** | Timeout WebMCP `tools/call` Memutus MCP Elicitation | Tinggi | `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/src/mcp_hub.rs` |
| **Audit** | **A-03** | Silent Fallback Dekripsi DPAPI Berisiko Menghapus Secret | Tinggi | `src-tauri/src/secrets.rs`, `src-tauri/src/state.rs` |
| **Audit** | **A-04** | Dynamic OAuth Client Registration & `auth.json` Growth Cap | Sedang | `src-tauri/src/oauth.rs` |
| **Audit** | **A-05** | Re-render Dropdown Workspace Menghilangkan Fokus `#ws-add-alias-input` | Sedang | `src/views/workspace.ts` |
| **Audit** | **A-06** | Workspace Switch Saat Turn Local Agent Aktif & Async Race Guard | Sedang | `src/views/agent.ts` |
| **Audit** | **A-07** | Metakarakter Shell Windows pada `open_in_editor` (`cmd.exe /C`) | Sedang | `src-tauri/src/commands/workspace.rs` |
| **Feature** | **F-01** | Scoped Policy per Klien OAuth / Token | Sedang | `src-tauri/src/state.rs`, `oauth.rs`, `mcp_server/auth.rs`, `rpc.rs`, `tools/guardrail.rs` |
| **Feature** | **F-02** | Telemetri Token, Biaya, & Kuota per Workspace / Sesi | Sedang | `src-tauri/src/state.rs`, `local_agent/mod.rs`, `providers/`, `agent_manager.rs`, `src/views/agent.ts`, `bridge.ts` |
| **Feature** | **F-03** | Isolasi Git Worktree Otomatis untuk `AgentRunManager` Paralel | Besar | `src-tauri/src/agent_manager.rs`, `commands/`, `src/views/agent.ts` |
| **Feature** | **F-04** | Real-Time MCP Resource Subscriptions (`notifications/resources/updated`) | Sedang | `src-tauri/Cargo.toml`, `mcp_server/rpc.rs`, `mcp_server/http.rs`, `resource_watcher.rs` *(baru)* |
| **Feature** | **F-05** | In-App Self-Update Downloader + Verifikasi `SHA256SUMS.txt` | Kecil | `src-tauri/src/updater.rs`, `src/main.ts` |

---

## 2. Part A — Technical Specification: Audit Hardening (A-01 s.d. A-07)

### A-01: Rate-Limiter Proxy Trust & Hard Capacity Cap
- **Verified Locations:**
  - `src-tauri/src/mcp_server/mod.rs` (`start_server` L204–238)
  - `src-tauri/src/mcp_server/rate_limit.rs` (`MAX_TRACKED_KEYS` L12, `SlidingWindowLimiter::check_and_record` L29–70, `extract_client_key` L73–97, `rate_limit_middleware` L99–123)
- **Root Cause:**
  1. `axum::serve(listener, app)` tidak menyertakan `ConnectInfo<SocketAddr>`, sehingga `extract_client_key` langsung membaca `cf-connecting-ip`, `x-forwarded-for`, dan `x-real-ip` dari klien mana pun (spoofable).
  2. Ketika `guard.len() >= MAX_TRACKED_KEYS` (2048), `guard.retain(...)` tidak membebaskan slot jika seluruh 2048 key masih aktif, namun kode tetap melanjutkan ke `guard.entry(key).or_default()`.
- **Technical Design:**
  1. Di `mod.rs::start_server`: ubah `axum::serve(listener, app)` menjadi `axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())`.
  2. Buat wrapper state middleware:
     ```rust
     #[derive(Clone)]
     pub struct RateLimitLayerState {
         pub limiter: Arc<SlidingWindowLimiter>,
         pub app_state: Arc<AppState>,
     }
     ```
  3. Ubah signature `extract_client_key`:
     ```rust
     pub fn extract_client_key(
         headers: &HeaderMap,
         peer_addr: Option<std::net::SocketAddr>,
         trust_proxy_headers: bool,
     ) -> String
     ```
     - `trust_proxy_headers` hanya `true` jika `peer_addr.map(|a| a.ip().is_loopback()).unwrap_or(false)` **dan** tunnel sedang aktif (`state.tunnel_url.read().await.is_some()` atau flag `tunnel_running`).
     - Jika `trust_proxy_headers == false`, gunakan `peer_addr.map(|a| a.ip().to_string()).unwrap_or_else(|| "local".to_string())` dan abaikan seluruh header `cf-connecting-ip` / `x-forwarded-for` / `x-real-ip`.
     - Catatan kompatibilitas test router (`tower::ServiceExt::oneshot` tanpa `ConnectInfo`): ekstrak via `req.extensions().get::<ConnectInfo<SocketAddr>>().map(|ci| ci.0)` agar unit test in-memory tidak panik.
  4. Hard capacity cap di `SlidingWindowLimiter::check_and_record`:
     - Setelah `guard.retain(...)`, cek ulang `if guard.len() >= MAX_TRACKED_KEYS && !guard.contains_key(key)`:
       - Cari key dengan `q.back()` (aktivitas terakhir) paling tua lalu eviksi 1 entry (`guard.remove(&oldest_key)`), **atau** jika map masih penuh, kembalikan `Err(self.window.as_secs().max(1))` (fail-closed, tidak pernah melampaui `MAX_TRACKED_KEYS`).
- **Failure Modes & Edge Cases:**
  - Tunnel aktif di `127.0.0.1` tetapi header `x-forwarded-for` berisi list `client, proxy1`: tetap ambil IP pertama yang ter-trim dan dibatasi 64 char.
  - Burst 2.500 IP unik dalam 1 detik: ukuran `buckets` wajib `<= 2048`.
- **Verification:**
  - Unit tests di `rate_limit.rs`: (a) spoofing header saat `trust_proxy_headers=false` diabaikan, (b) `trust_proxy_headers=true` + loopback membaca `cf-connecting-ip`, (c) 2.500 key aktif tidak pernah membuat `buckets.len() > MAX_TRACKED_KEYS`.

---

### A-02: WebMCP `tools/call` Timeout vs. Downstream MCP Elicitation
- **Verified Locations:**
  - `src-tauri/src/mcp_server/rpc.rs` (`handle_single_rpc_with_request_context` L584–615)
  - `src-tauri/src/mcp_hub.rs` (`StdioMcpProcess::request_with_elicitation` L152, caller L878)
- **Root Cause:**
  - `rpc.rs` L596 hanya memperpanjang timeout (+70s, sekali) jika `!state.pending_tool_approvals.read().await.is_empty()`. `state.pending_elicitations` tidak dicek.
  - `request_with_elicitation` menunggu respons UI hingga 120s sambil memegang mutex stdio; jika `rpc.rs` men-drop future di detik ke-32, framing JSON-RPC pada stream downstream stdio menjadi tidak sinkron.
- **Technical Design:**
  1. Di `rpc.rs`: ganti single-shot extension dengan helper loop terikat batas maksimum (misal total max `180s` untuk interaksi HITL):
     ```rust
     async fn has_active_hitl(state: &AppState) -> bool {
         !state.pending_tool_approvals.read().await.is_empty()
             || !state.pending_elicitations.read().await.is_empty()
     }
     ```
     - Fase 1: `timeout(Duration::from_secs(rpc_timeout_secs), &mut fut)`.
     - Jika timeout dan `has_active_hitl(&state).await`: perpanjang dalam jendela bertahap (misal hingga 2x 70s = 140s ekstra, total cap 172s) selama `has_active_hitl` masih aktif atau sampai `fut` selesai setelah user merespons.
  2. Di `mcp_hub.rs`: tambahkan drop/cancellation hygiene pada `StdioMcpProcess`:
     - Tandai flag `stream_dirty: bool` sebelum `write_all` / saat menunggu response loop, dan bersihkan (`stream_dirty = false`) hanya setelah response frame lengkap diterima.
     - Jika pemanggilan sebelumnya dibatalkan (future di-drop saat `stream_dirty == true`), pemanggilan berikutnya otomatis menutup child process lama dan melakukan clean respawn sebelum mengirim request baru.
- **Verification:**
  - Unit/integration test: simulasi tool dengan `pending_elicitations` aktif melewati `rpc_timeout_secs` tetap selesai sukses saat elicitation di-resolve; simulasi cancellation memicu `stream_dirty` clean respawn tanpa framing corruption.

---

### A-03: DPAPI Decrypt Failure Safe-Guard (No Silent Wipe)
- **Verified Locations:**
  - `src-tauri/src/secrets.rs` (`SecretsStore::save` L196–231, `SecretsStore::load` L233–250)
  - `src-tauri/src/state.rs` (pemanggil `secrets_store.load()` di `build_state` & `DashboardSnapshot`)
- **Root Cause:**
  - `SecretsStore::load()` mengembalikan `ProviderSecrets` dengan `.unwrap_or_default()` pada `dpapi_decrypt` dan `serde_json::from_str`. Jika file `secrets.dpapi` ada tetapi gagal didekripsi (transient DPAPI error, korupsi parsial, atau portable dipindah ke mesin Windows lain), `load()` diam-diam mengembalikan struct kosong dan `save()` berikutnya menimpa file asli secara permanen.
- **Technical Design:**
  1. Tambahkan enum status / error terstruktur di `secrets.rs`:
     ```rust
     #[derive(Debug, Clone, Serialize)]
     pub struct SecretsLoadWarning {
         pub code: String,          // "dpapi_decrypt_failed" | "json_parse_failed" | "io_error"
         pub message: String,
         pub backup_path: Option<String>,
     }

     pub enum SecretsLoadOutcome {
         Loaded(ProviderSecrets),
         NotFound,
         Corrupted { error: String, backup_path: Option<PathBuf> },
     }
     ```
  2. Tambah metode `pub fn load_checked(&self) -> SecretsLoadOutcome`:
     - Bedakan `std::io::ErrorKind::NotFound` (`Ok(NotFound)`) dari error baca lainnya.
     - Jika file ada dan non-empty tetapi `dpapi_decrypt` atau `serde_json::from_str` gagal:
       - Jangan hapus/timpa file asli.
       - Simpan `load_locked: AtomicBool` (atau flag di `SecretsStore`) = `true` dan simpan warning di `AppState` (diekspos di `DashboardSnapshot.secrets_warning: Option<SecretsLoadWarning>`).
  3. Di `SecretsStore::save(&self, secrets: &ProviderSecrets)`:
     - Sebelum menimpa file yang sudah ada saat `load_locked == true`, buat backup otomatis `secrets.dpapi.bak-<YYYYMMDD-HHMMSS>` (jika belum dibackup pada sesi ini), lalu izinkan penulisan hanya setelah backup sukses (atau tolak dengan pesan error eksplisit jika backup gagal).
  4. Pertahankan `load(&self) -> ProviderSecrets` sebagai wrapper tipis hanya jika ada pemanggil test lama, sementara `AppState::build_state` wajib memanggil `load_checked()`.
  5. UI: tampilkan banner peringatan pemulihan (dengan tombol "Import Encrypted Vault") jika `snap.secrets_warning` non-null.
- **Verification:**
  - Unit test di `secrets.rs`: file `secrets.dpapi` berisi bytes rusak -> `load_checked()` mengembalikan `Corrupted`, dan `save()` membuat `.bak-*` sebelum menulis file baru (file rusak asli tetap terselamatkan).

---

### A-04: Hard Caps & Validation pada Dynamic OAuth Client Registration
- **Verified Locations:**
  - `src-tauri/src/oauth.rs` (`handle_oauth_register` L147–258, `valid_redirect_uri` L102–114)
- **Root Cause:**
  - Tidak ada batas maksimum jumlah klien di `state.oauth_clients`, batas jumlah `redirect_uris`, maupun panjang `client_name`. Setiap registrasi menulis ulang seluruh `auth.json`.
- **Technical Design:**
  1. Konstanta batas keras di `oauth.rs`:
     ```rust
     pub const MAX_OAUTH_CLIENTS: usize = 128;
     pub const MAX_REDIRECT_URIS_PER_CLIENT: usize = 10;
     pub const MAX_CLIENT_NAME_CHARS: usize = 128;
     pub const MAX_REDIRECT_URI_CHARS: usize = 512;
     ```
  2. Di `handle_oauth_register`:
     - Validasi `redirect_uris.len() <= MAX_REDIRECT_URIS_PER_CLIENT`, setiap URI `<= MAX_REDIRECT_URI_CHARS` dan lolos `valid_redirect_uri` (hanya `https://`, `http://127.0.0.1`, `http://localhost`, atau custom app scheme non-`javascript:`/`data:`).
     - Sanitasi & trim `client_name`: tolak atau truncate ke `MAX_CLIENT_NAME_CHARS` (strip control chars).
     - Setelah `prune_stale_oauth_clients`: jika `clients.len() >= MAX_OAUTH_CLIENTS`:
       - Eviksi klien **untrusted** dengan `last_used_epoch.unwrap_or(created_at_epoch)` paling lama.
       - Jika seluruh 128 klien berstatus `trusted == true`, tolak dengan `StatusCode::TOO_MANY_REQUESTS` (`invalid_client_metadata` / `client_limit_reached`) agar klien trusted tidak tergusur.
- **Verification:**
  - Unit tests di `oauth.rs`: >10 redirect URIs ditolak `400`, >128 untrusted clients mengeviksi oldest untrusted, 128 trusted clients menolak registrasi baru dengan `429`.

---

### A-05: Fokus Input `#ws-add-alias-input` saat Background `dashboard-updated`
- **Verified Locations:**
  - `src/views/workspace.ts` (`renderWorkspaceView` L368–374)
- **Root Cause:**
  - Kondisi `if (!$("workspace-dropdown").contains(document.activeElement) || document.activeElement?.tagName !== "SELECT")` bernilai `true` saat pengguna mengetik di `#ws-add-alias-input` (`INPUT`), sehingga `renderWorkspaceDropdown` menghancurkan input aktif.
- **Technical Design:**
  1. Ganti pengecekan fokus menjadi:
     ```ts
     const dropdownEl = $("workspace-dropdown");
     const activeEl = document.activeElement;
     const isEditingInsideDropdown =
       !!activeEl &&
       dropdownEl.contains(activeEl) &&
       (activeEl.tagName === "SELECT" ||
         activeEl.tagName === "INPUT" ||
         activeEl.tagName === "TEXTAREA");
     if (!isEditingInsideDropdown) {
       renderWorkspaceDropdown(snap, onSnapshot);
     }
     ```
  2. Jika snapshot berubah saat `isEditingInsideDropdown` true, tandai `pendingDropdownSnap = snap` dan flush pada event `focusout` dari `dropdownEl` ketika fokus keluar dari dropdown.
- **Verification:**
  - Vitest (`jsdom`) test di `src/__tests__/workspace.test.ts`: fokus pada `#ws-add-alias-input`, ketik `"my-alias"`, panggil `renderWorkspaceView(newSnap, cb)`, pastikan nilai input & `document.activeElement` tetap utuh.

---

### A-06: Workspace Switch Protection & Async Race Guard di Local Agent UI
- **Verified Locations:**
  - `src/views/agent.ts` (`renderAgentView` L895–925, `loadWorkspaceSessions` L737–745, `loadWorkspaceWorkflows` L747–753, `loadSessionArtifacts`)
- **Root Cause:**
  1. Perubahan `snap.workspace_root` langsung mereset `currentSessionId`, mengosongkan `chatHistory`, dan memanggil `renderChat()` meskipun `isTurnActive` true — menghancurkan DOM target `activeStreamState`.
  2. Async IPC loaders tidak memiliki monotonic sequence token, sehingga response workspace lama bisa menimpa state workspace baru.
- **Technical Design:**
  1. Tambahkan monotonic counter:
     ```ts
     let workspaceLoadSeq = 0;
     let activeTurnWorkspaceRoot: string | null = null;
     let activeTurnSessionId: string | null = null;
     ```
  2. Isolasi `activeStreamState` dengan `session_id` dan `run_id`:
     - Pada `appendAgentTextChunkV2`, `appendAgentThoughtChunkV2`, `updateAgentStepStatusV2`: hanya render ke DOM aktif jika `payload.session_id === currentSessionId` (atau jika `activeStreamState?.runId === payload.run_id`). Event dari run latar belakang tetap aman di-ignore untuk DOM aktif tanpa merusak view workspace baru (history lengkap tetap tersimpan di backend `ChatStore`).
  3. Saat `snap.workspace_root` berubah:
     - Increment `const seq = ++workspaceLoadSeq;`.
     - Jika `isTurnActive` sedang berjalan di workspace lama: tampilkan banner/pill info ringan di runs strip ("Turn berjalan di latar belakang pada workspace sebelumnya"), lepaskan binding `activeStreamState = null` dari DOM aktif tanpa membatalkan backend run, lalu muat sesi workspace baru.
     - Di `loadWorkspaceSessions(seq)`, `loadWorkspaceWorkflows(seq)`, dan `loadSessionArtifacts(seq)`: setelah setiap `await invoke(...)`, cek `if (seq !== workspaceLoadSeq) return;` sebelum memutasi state/DOM.
- **Verification:**
  - Vitest test: simulasi 2 pemanggilan `loadWorkspaceSessions` yang selesai out-of-order -> hanya hasil sequence terbaru yang diterapkan; simulasi `agent-chunk-v2` dari `session_id` lama tidak merusak chat workspace aktif.

---

### A-07: Eliminasi `cmd.exe /C` pada `open_in_editor` (Windows Shell Metacharacters)
- **Verified Locations:**
  - `src-tauri/src/commands/workspace.rs` (`open_in_editor` L379–430)
- **Root Cause:**
  - `Command::new("cmd.exe").args(["/C", "code", "-g", &clean_path])` menafsirkan `&`, `|`, `^`, `(`, `)`, `%VAR%` pada path Windows valid (misal `D:\Projects\R&D\app.ts`).
- **Technical Design:**
  1. Tambah helper `resolve_vscode_executable() -> Option<PathBuf>` khusus `#[cfg(target_os = "windows")]`:
     - Urutan resolusi:
       1. Cari `Code.exe` di lokasi standar: `%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe`, `%ProgramFiles%\Microsoft VS Code\Code.exe`, `%ProgramFiles(x86)%\Microsoft VS Code\Code.exe`.
       2. Scan `PATH` mencari `Code.exe` (atau `code.cmd` lalu resolve sibling `..\Code.exe`).
     - Jalankan `Command::new(&code_exe).args(["-g", &clean_path]).creation_flags(0x08000000)` **langsung tanpa `cmd.exe`**.
     - Jika hanya `code.cmd` yang ditemukan (fallback ekstrem), gunakan escaping ketat atau tolak/beri pesan error jelas alih-alih melewatkan argumen mentah ke `cmd.exe /C`.
- **Verification:**
  - Unit test: verifikasi `resolve_vscode_executable` memilih `Code.exe` dari direktori mock `bin/code.cmd` -> `../Code.exe`, dan path berisi `&` / `%TEMP%` tidak pernah melewati `cmd.exe /C`.

---

## 3. Part B — Technical Specification: Approved Features (F-01 s.d. F-05)

### F-01: Scoped Policy per Klien OAuth / Token
- **Goal:** Least-privilege isolation bagi klien MCP eksternal (Cursor, Claude Desktop, skrip tunnel) agar tiap klien dapat dibatasi ke subset `@workspace`, mode `read_only`, dan tool allowlist/denylist.
- **Data Model (`src-tauri/src/state.rs`):**
  ```rust
  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  pub struct ClientScopePolicy {
      #[serde(default)]
      pub allowed_workspaces: Vec<String>, // kosong = semua workspace enabled
      #[serde(default)]
      pub force_read_only: bool,
      #[serde(default)]
      pub tool_allowlist: Vec<String>,     // kosong = semua tool diizinkan kecuali denylist
      #[serde(default)]
      pub tool_denylist: Vec<String>,
  }
  ```
  - Tambahkan `#[serde(default)] pub policy: ClientScopePolicy` pada `OAuthClient` (100% backward-compatible dengan `auth.json` eksisting).
- **Auth & Enforcement Flow:**
  1. `src-tauri/src/mcp_server/auth.rs`: ubah `check_auth` -> `authenticate_request(...) -> Option<AuthPrincipal>`:
     ```rust
     #[derive(Debug, Clone)]
     pub enum AuthPrincipal {
         MasterToken,
         OAuthClient { client_id: String, policy: ClientScopePolicy },
     }
     ```
  2. `src-tauri/src/mcp_server/rpc.rs`: simpan `principal: Option<&'a AuthPrincipal>` di `RpcRequestContext`.
     - Pada `tools/list`: filter tool sesuai `policy.tool_allowlist` / `policy.tool_denylist` dan sembunyikan tool mutating jika `policy.force_read_only == true`.
     - Pada `tools/call`: validasi `tool_name` terhadap policy **sebelum** eksekusi; validasi parameter `workspace` (atau default workspace) terhadap `policy.allowed_workspaces`; paksa `effective_guardrail = ReadOnly` di `tools/guardrail.rs` jika `policy.force_read_only == true`.
  3. Tauri command `update_oauth_client_policy(client_id, policy)` + UI editor ringkas pada kartu OAuth client (popover/modal `<dialog>`).
- **Verification:** Unit test RPC: klien dengan `allowed_workspaces: ["@docs"]` & `force_read_only: true` ditolak (`-32003` / tool error) saat memanggil `multi_surgical_edit` atau mengakses `@prod`.

---

### F-02: Telemetri Token, Biaya, & Kuota per Workspace dan Sesi Agent
- **Goal:** Visibilitas biaya real-time, efektivitas prompt caching, serta soft budget alert & hard cap per sesi agar parallel subagents tidak memicu lonjakan biaya API.
- **Data Model (`src-tauri/src/usage_ledger.rs` *baru* + `state.rs`):**
  ```rust
  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  pub struct UsageBucket {
      pub prompt_tokens: u64,
      pub completion_tokens: u64,
      pub cached_tokens: u64,
      pub estimated_cost_usd: f64,
      pub request_count: u64,
  }

  #[derive(Debug, Clone, Serialize, Deserialize)]
  pub struct QuotaConfig {
      pub session_soft_warn_usd: Option<f64>,
      pub session_hard_cap_usd: Option<f64>,
      pub daily_workspace_cap_usd: Option<f64>,
  }
  ```
  - Persistensi ringan ke `usage_ledger.json` (keyed by `YYYY-MM-DD` -> `workspace_alias` -> `UsageBucket`, plus in-memory map `session_id -> UsageBucket`).
  - Pricing table statis per model prefix (`gemini-2.5-*`, `claude-*`, `gpt-*`, `o3-*`) dengan fallback `$0.00` (ditandai `unpriced`) agar tidak pernah menghalangi model custom/lokal.
- **Integration Points:**
  - Tangkap `TokenUsage` dari `providers/openai.rs`, `providers/anthropic.rs`, dan `local_agent/mod.rs` (termasuk `cached_content_token_count` / `cache_read_input_tokens`).
  - Sebelum setiap LLM step di `AgentRunManager`: cek `session_hard_cap_usd` dan `daily_workspace_cap_usd`; jika terlampaui, hentikan run secara bersih dengan status `BudgetExceeded` dan emit event `agent-budget-alert`.
  - UI: chip ringkasan token/biaya/cache-hit% pada `src/views/agent.ts` header + ringkasan harian per workspace di `src/views/bridge.ts`.
- **Verification:** Unit test perhitungan biaya (cached vs uncached), persistence roundtrip, dan hard-cap stop di step berikutnya.

---

### F-03: Isolasi Git Worktree Otomatis untuk Eksekusi Paralel `AgentRunManager`
- **Goal:** Menghilangkan race condition / file collision saat 2–4 local agent berjalan paralel pada repo yang sama, dilengkapi alur Review & Merge Diff yang aman.
- **Architecture (`src-tauri/src/worktree.rs` *baru* + `src-tauri/src/agent_manager.rs`):**
  ```rust
  #[derive(Debug, Clone, Serialize, Deserialize)]
  pub struct WorktreeHandle {
      pub run_id: String,
      pub base_repo_root: PathBuf,
      pub worktree_path: PathBuf, // <repo>/.airlock/worktrees/<run_id>
      pub branch_name: String,    // airlock/run-<run_id>
      pub base_head: String,
  }
  ```
  1. **Creation:** Saat `isolate_worktree: true` diminta:
     - Verifikasi repo adalah Git repo valid (`git rev-parse --is-inside-work-tree`) dan memiliki minimal 1 commit (`HEAD` valid).
     - Pastikan `.airlock/worktrees/` diabaikan via `.git/info/exclude` (tanpa mengotori `.gitignore` repo user).
     - Jalankan `git worktree add -b airlock/run-<run_id> <worktree_path> HEAD`.
     - Simpan `WorktreeHandle` di `AgentRunHandle`, dan arahkan `effective_workspace_root` tool execution untuk run tersebut ke `worktree_path`.
     - Run terisolasi menggunakan lock key `worktree_path` (tidak saling blokir dengan run lain di `base_repo_root`).
  2. **Review, Merge & Cleanup Commands:**
     - `get_worktree_diff(run_id)` -> `git diff <base_head>..HEAD` + uncommitted diff di worktree.
     - `merge_worktree_run(run_id, strategy: "patch" | "merge")`:
       - Default `"patch"`: apply diff secara atomik ke `base_repo_root` dengan `git apply --check` terlebih dahulu (fail-safe tanpa merusak working tree jika ada konflik).
       - Cleanup worktree + branch sementara hanya setelah merge sukses atau saat user klik `discard_worktree_run(run_id)`.
     - **Orphan Sweeper:** saat startup / `prune_orphan_worktrees`, bersihkan worktree lama (`> 24 jam`) yang sudah tidak punya run aktif.
  3. **UI (`src/views/agent.ts`):**
     - Toggle `"Isolate in Git Worktree"` di composer/delegation bar.
     - Badge `worktree` pada runs strip + tombol `"Review & Merge Diff"` dan `"Discard"` yang membuka `<dialog>` diff viewer native.
- **Failure Modes:**
  - Repo non-Git atau detached/unborn HEAD: kembalikan error deskriptif sebelum start run (tidak fallback diam-diam ke shared root!).
  - Windows file lock saat `git worktree remove`: retry dengan `--force` + `git worktree prune`.
- **Verification:** Integration test menggunakan `tempdir` git repo: buat 2 worktree paralel, edit file berbeda, cek diff, apply/merge bersih, dan verifikasi cleanup `git worktree list`.

---

### F-04: Real-Time MCP Resource Subscriptions (`notifications/resources/updated`)
- **Goal:** Mendukung MCP 2026 resource subscriptions + SSE stream pada `GET /mcp` agar klien MCP eksternal mendapat update real-time saat file penting atau `.airlock/HANDOFF.md` berubah.
- **Dependencies (`src-tauri/Cargo.toml`):**
  - Tambahkan `notify = "6"` dan `notify-debouncer-mini = "0.4"` (ringan, lintas Windows/Linux/macOS, kompatibel dengan `airlock-headless`).
- **Architecture:**
  1. **New Module `src-tauri/src/resource_watcher.rs`:**
     - `ResourceSubscriptionManager` menyimpan:
       - `subscriptions: RwLock<HashMap<String, HashSet<String>>>` (`session_id -> Set<resource_uri>`)
       - `broadcast_tx: tokio::sync::broadcast::Sender<ResourceUpdateEvent>` (capacity 256)
     - Debounced watcher (`300ms`):
       - Menghormati `.gitignore` (memanfaatkan crate `ignore` yang sudah ada di `Cargo.toml`) dan menolak path sensitif via `security::is_sensitive_path`.
       - Mengizinkan `.airlock/HANDOFF.md` dan URI `airlock://handoff` / `file://...` yang secara eksplisit di-subscribe.
  2. **MCP Protocol (`src-tauri/src/mcp_server/rpc.rs`):**
     - Di `initialize` response: set `capabilities.resources = { "subscribe": true, "listChanged": false }`.
     - Tambahkan handler `"resources/subscribe"` dan `"resources/unsubscribe"`:
       - Validasi `uri` dan `session_id` (serta `ClientScopePolicy` dari F-01!).
       - Kembalikan `{}` sesuai spesifikasi MCP JSON-RPC 2.0.
  3. **Streamable HTTP SSE (`src-tauri/src/mcp_server/http.rs`):**
     - Ubah `process_mcp_get` (L164–182): jika `Accept: text/event-stream` **dan** request terautentikasi:
       - Buka `axum::response::sse::Sse` stream yang berlangganan `broadcast_tx` dan hanya meneruskan event untuk URI yang di-subscribe oleh `Mcp-Session-Id` tersebut (plus heartbeat comment setiap 25 detik agar Cloudflare/Tailscale tunnel tidak memutus idle stream).
       - Tetap kirim JSON-RPC notification payload:
         ```json
         {"jsonrpc":"2.0","method":"notifications/resources/updated","params":{"uri":"..."}}
         ```
       - Klien stateless tanpa `Accept: text/event-stream` tetap bekerja identik (zero breaking change).
     - Pada `DELETE /mcp` (`process_mcp_delete`): bersihkan seluruh subscription milik `session_id` tersebut.
- **Verification:** Unit test subscribe -> ubah file sementara -> terima event `notifications/resources/updated` di channel; test path sensitif (`.env`) tidak pernah memancarkan notifikasi.

---

### F-05: In-App Self-Update Downloader + Verifikasi `SHA256SUMS.txt`
- **Goal:** Memangkas langkah manual update dengan unduhan in-app yang terverifikasi SHA-256 terhadap `SHA256SUMS.txt` (selaras dengan Blueprint 15).
- **Backend (`src-tauri/src/updater.rs`):**
  1. Perluas `UpdateCheckResult`:
     ```rust
     pub checksums_download_url: Option<String>,
     ```
     - Saat loop `assets` di `check_for_updates`, tangkap asset dengan `name == "SHA256SUMS.txt"` (case-insensitive).
  2. Tambah fungsi `pub async fn download_and_verify_update(state: &AppState, asset_name: &str, asset_url: &str, checksums_url: &str) -> Result<UpdateDownloadResult, String>`:
     - Validasi host URL (`github.com` / `objects.githubusercontent.com`) untuk mencegah SSRF/redirect ke domain tak dikenal.
     - Unduh `SHA256SUMS.txt` dan parse baris `<64-hex-sha256>  <filename>` untuk menemukan expected hash `asset_name`. Jika tidak ditemukan -> **fail closed** (return `Err`).
     - Stream unduhan asset ke `<temp_dir>/airlock-updates/<asset_name>.part` sambil menghitung `sha2::Sha256` dan emit progress event `updater-progress` (`downloaded_bytes`, `total_bytes`).
     - Bandingkan hash dengan `subtle::ConstantTimeEq` (crate `subtle` sudah ada di `Cargo.toml`).
     - Jika mismatch -> hapus file `.part` segera dan return `Err("Verifikasi SHA-256 gagal...")`.
     - Jika valid -> rename ke `<asset_name>` dan kembalikan path lokal + status `verified: true`.
  3. Expose Tauri command `download_and_verify_update` & `launch_verified_update(path, portable_mode)` (membuka folder untuk Portable ZIP atau menjalankan installer NSIS).
- **Frontend (`src/main.ts`):**
  - Pada toast update tersedia: tambahkan tombol `"Download & Verify Update"` + indikator progres inline dan tombol `"Open Folder / Run Installer"` setelah verifikasi SHA-256 hijau.
- **Verification:** Unit test parser `SHA256SUMS.txt` (format GNU 2-spasi & 1-spasi), test validasi mismatch menghapus file `.part`, dan test allowlist host GitHub.

---

## 4. Harness & Skills Governance Matrix

Sesuai aturan repo (`GEMINI.md`) dan ekosistem AirLock, setiap sesi implementasi wajib memuat skill berikut sebelum menyentuh kode:

| Batch | Domain | Wajib `load_skill` | Harness & Verification Gate |
| :---: | :--- | :--- | :--- |
| **1** | Security Core (A-01, A-03, A-04, A-07) | `airlock-task-workflow`, `tdd-red-green`, `surgical-patch` | `multi_surgical_edit(post_check_lsp=true)` + `cargo test --no-default-features --features semantic-ast` |
| **2** | MCP Runtime & Elicitation (A-02) | `airlock-task-workflow`, `mcp-builder`, `tdd-red-green` | `cargo test --no-default-features --features semantic-ast mcp_hub` + `rpc` |
| **3** | Frontend Stability (A-05, A-06) | `airlock-task-workflow`, `modern-web-guidance`, `surgical-patch` | `npm run typecheck && npm run test && npm run build` |
| **4** | Quick Win & Governance (F-05, F-01) | `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green` | `cargo test --no-default-features --features semantic-ast` + `cargo check --all-targets` + `npm run build` |
| **5** | Observability & Real-Time MCP (F-02, F-04) | `airlock-task-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green` | `cargo test --no-default-features --features semantic-ast` + `cargo check --bin airlock-headless` + `npm run test` |
| **6** | Parallel Worktree Isolation (F-03) | `airlock-task-workflow`, `lean-build`, `tdd-red-green`, `ponytail-review`, `verify-and-stop` | Full suite: `cargo test --no-default-features --features semantic-ast` + `cargo check --all-targets` + `npm run typecheck && npm run test && npm run build` |

### Mandatory Invariants (Berlaku di Semua Batch)
1. **Windows CI Test Command:** Selalu gunakan `cargo test --no-default-features --features semantic-ast` untuk unit/integration test Rust (menghindari `0xc0000139` ComCtl32 v6 manifest error pada lib test harness Windows, sesuai commit `81bac11`), lalu jalankan `cargo check --all-targets` untuk memastikan binary desktop `tauri-mcp-hub` dan `airlock-headless` sama-sama kompilasi bersih.
2. **Headless Compatibility:** Fitur baru (F-01, F-02, F-03, F-04) wajib kompilasi tanpa feature `desktop` (`cargo check --no-default-features --features semantic-ast --bin airlock-headless`).
3. **Backward Compatibility:** Semua field struct baru di `auth.json` / `config.json` wajib memakai `#[serde(default)]` agar instalasi existing tidak pernah gagal deserialisasi.
4. **Checkpoint Discipline:** Akhiri setiap batch dengan `session_checkpoint(op="save", stage="implement", ...)` dan commit terpisah per batch (`caveman-commit` style) setelah seluruh tes hijau.
