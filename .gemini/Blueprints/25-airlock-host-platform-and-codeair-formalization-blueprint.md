# Blueprint 25 — AirLock Host Platform & CodeAir Formalization (AirPack v2 + Unified Workspace Registry)

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.10.0` (post BP-24 `PackPolicyKind`, `airlock-pack://`, `NotebookAir`)
- **Series Position:** Wave 7 — Formalisasi Host Platform (`BP-25`, berpasangan dengan `BP-26` Cross-Pack Handoff Bus & `BP-27` Core/Apps UI Studio)
- **Keputusan Desain Terkunci:**
  1. `1 Workspace = 1 Primary Pack` (isolasi folder ketat; kolaborasi lintas domain wajib lewat `BP-26` Cross-Pack Handoff Bus).
  2. `CodeAir` diformalisasi sebagai **First-Party Native Pack** (**Opsi A: Native Shell View** di UI + engine Rust zero-overhead di backend).
  3. `ImageAir` ditunda ke wave berikutnya; blueprint ini hanya menyiapkan *extension point* kontraknya.
- **Status:** Draft Architecture (Ready for Phased Implementation)

---

## 1. Masalah Saat Ini & Tujuan Arsitektur

Saat ini AirLock berada dalam kondisi **asimetris**:
- `NotebookAir` (`pack=notebook`) sudah berjalan sebagai Domain Pack terisolasi lewat `PackPolicyKind::Domain`, `StoredPackWorkspacesFile` (`src-tauri/src/plugins.rs` L3500–3665), dan sandboxed Micro-UI (`src/views/pack-host.ts`).
- Sebaliknya, kapabilitas *software engineering* (`pack=code`) masih menempel langsung pada tubuh Core: workspace-nya terpisah di `src-tauri/src/commands/workspace.rs`, UI-nya bercampur di tab Core (`MCP Bridge` & topbar global), dan `AuditEntry` (`src-tauri/src/state.rs` L243–272) belum memiliki `pack_id`.

**Tujuan BP-25:**
1. Memposisikan **AirLock** murni sebagai **Core Host / Control Plane & Security Runtime** (Transport MCP Bridge, Tunnel, OAuth, Pack Registry, Guardrail Seal, Unified Audit Ledger, Automations, Shared Memory, dan Handoff Bus).
2. Memformalisasi **CodeAir (`pack=code`)** sebagai **First-Party Native AirPack** yang tunduk pada kontrak registry, workspace scoping, WebMCP endpoint, dan audit tagging yang setara dengan `NotebookAir` tanpa mengorbankan performa Rust native (LSP, AST rewrite, Git, Jobs).
3. Menyatukan dua sistem penyimpanan workspace yang terpisah menjadi satu **Unified Workspace Registry** berbasis aturan keras `1 Workspace = 1 Primary Pack`.

### Explicit Non-Goals
- Tidak memindahkan engine Rust `CodeAir` (LSP, Git, surgical edit) ke proses eksternal Python/Node.
- Tidak membungkus UI `CodeAir` ke dalam `<iframe>` `airlock-pack://` (tetap **Opsi A: Native Shell View**, lihat `BP-27`).
- Tidak mengimplementasikan `ImageAir` pada fase ini.

---

## 2. Kontrak `AirPack v2` (Simetri Native vs. Plugin Pack)

### 2.1 Struktur Descriptor Terpadu (`src-tauri/src/plugins.rs` atau modul baru `src-tauri/src/packs.rs`)
Core Registry mendaftarkan baik First-Party Native Pack (`code`) maupun Installed Plugin Pack (`notebook`, dan nanti `image`) melalui satu struktur publik `AirPackDescriptor`:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AirPackRuntimeKind {
    FirstPartyNative, // e.g. CodeAir (built-in Rust engine, zero IPC hop)
    PluginProcess,    // e.g. NotebookAir (uv/python/node downstream MCP)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AirPackUiKind {
    NativeShellView,  // Rendered directly inside main AirLock DOM (Opsi A)
    SandboxedMicroUi, // Rendered inside airlock-pack:// iframe (pack-host.ts)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AirPackDescriptor {
    pub pack_id: String,               // "code", "notebook", (future: "image")
    pub display_name: String,          // "CodeAir", "NotebookAir"
    pub version: String,
    pub runtime_kind: AirPackRuntimeKind,
    pub ui_kind: AirPackUiKind,
    pub nav_group: String,             // "apps"
    pub enabled: bool,
    pub plugin_id: Option<String>,     // None for FirstPartyNative
    pub webmcp_query: String,          // "?profile=compact&mode=task&pack=code"
    pub capabilities: Vec<String>,     // ["git", "lsp", "surgical_edit", "jobs", "handoff"]
    pub accepts_handoff_types: Vec<String>, // ["artifact_file", "summary_note", "spec_markdown", "benchmark_data"]
}
```

### 2.2 Resolusi `PackPolicy` (`src-tauri/src/plugins.rs` L663–760)
- `PackPolicyKind::Code` tetap dipertahankan sebagai fast-path compile-time, namun metadata display, capabilities, dan endpoint-nya diambil dari `AirPackDescriptor` milik `CodeAir`.
- `list_airpacks` (Tauri command baru) mengembalikan urutan deterministik:
  1. First-Party Native Packs (`CodeAir`)
  2. Enabled Installed Domain Packs (`NotebookAir`, diurutkan alfabetis)
- `ImageAir` tidak di-hardcode sebagai pack aktif di backend; slot "Coming Soon" hanya opsional di UI Registry/Catalog sampai manifest `airlock-image` tersedia.

---

## 3. Unified Workspace Registry (`1 Workspace = 1 Primary Pack`)

### 3.1 Mengakhiri Dual-Storage Workspace
Saat ini ada dua sumber kebenaran:
1. Workspace kode di konfigurasi utama (`config.rs` + `commands/workspace.rs`)
2. Workspace domain pack di `pack_workspaces.json` (`StoredPackWorkspacesFile` di `plugins.rs` L3520)

Kita menyatukan keduanya di level domain model Core:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedWorkspaceRecord {
    pub id: String,
    pub alias: String,                  // e.g. "@tauri-mcp-hub", "@penelitian"
    pub display_name: String,
    pub root_path: String,              // Canonical normalized path
    pub pack_id: String,                // STRICT: "code" | "notebook" | ... (1 primary pack)
    pub guardrail_mode: Option<String>, // None = inherit Core Guardrail Seal
    pub is_default_for_pack: bool,
    pub enabled: bool,
    pub created_at: String,
}
```

### 3.2 Invarian Keamanan & Isolasi Path
1. **Strict Primary Pack Binding:** Saat mendaftarkan folder baru (`register_pack_workspace(pack_id, path, alias)`):
   - Lakukan kanonisasi path (`dunce::canonicalize` / Windows normalized lowercase comparison).
   - Tolak jika path yang sama persis sudah terdaftar di `pack_id` lain dengan pesan eksplisit: *"Folder ini sudah terdaftar untuk pack `<existing_pack>`. AirLock menerapkan 1 Workspace = 1 Primary Pack; gunakan Cross-Pack Handoff untuk bertukar artefak."*
   - Deteksi overlap parent/child path antar-pack dan tampilkan peringatan keras (atau blokir jika mode strict aktif) agar tidak terjadi kebocoran akses folder lintas pack.
2. **Scoped Lookup di MCP Server (`src-tauri/src/mcp_server/rpc.rs`):**
   - Request dengan `?pack=code` hanya melihat & menyelesaikan `@alias` yang memiliki `pack_id == "code"`.
   - Request dengan `?pack=notebook` hanya melihat & menyelesaikan `@alias` yang memiliki `pack_id == "notebook"`.
   - `list_workspaces` MCP tool secara otomatis memfilter output sesuai `PackPolicy::pack_id()` dari sesi aktif.

### 3.3 Strategi Migrasi Backward-Compatible (Zero Data Loss)
- Pada startup pertama versi baru (`v0.11.0`):
  1. Semua workspace eksisting dari `config.json` (kode) otomatis dimigrasikan dengan `pack_id = "code"`.
  2. Semua entri dari `pack_workspaces.json` (`StoredPackWorkspacesFile`) otomatis dimigrasikan dengan `pack_id = entry.pack_id` (mis. `"notebook"`).
  3. Jika ditemukan folder yang sebelumnya kebetulan terdaftar di keduanya (mis. `@penelitian`), migrasi memberi prioritas ke `pack_workspaces.json` (`notebook`) dan mencatat notice non-destruktif di log startup agar user tahu tanpa kehilangan file apa pun.
  4. Simpan salinan backup `.bak` sebelum menimpa format konfigurasi baru.

---

## 4. Guardrail Seal & Unified Audit Tagging (`Single Source of Truth`)

### 4.1 Perluasan `AuditEntry` (`src-tauri/src/state.rs` L243–272)
Tambahkan field opsional dengan `#[serde(default)]` agar log audit lama tetap bisa dibaca tanpa error:

```rust
#[serde(default)]
pub pack_id: Option<String>, // "code" | "notebook" | "handoff" | "core"
```

- Setiap mutasi dari tool `CodeAir` (`multi_surgical_edit`, `write_file_jailed`, `file_ops`, `git_ops`, `run_command`) mengisi `pack_id = Some("code".into())`.
- Setiap mutasi dari `invoke_pack_tool` (`NotebookAir`) mengisi `pack_id = Some(pack_id.clone())`.
- Setiap transfer lintas pack (`BP-26`) mengisi `pack_id = Some("handoff".into())`.
- Perubahan kebijakan Core (`guardrail_seal`, `tunnel`, `plugin_install`) mengisi `pack_id = Some("core".into())`.

### 4.2 Tauri Commands Baru & Refactor (`src-tauri/src/commands/`)
- Tambah modul `src-tauri/src/commands/packs.rs` (atau perluas `commands/plugins.rs` & `commands/workspace.rs`):
  - `list_airpacks() -> Vec<AirPackDescriptor>`
  - `list_workspaces_by_pack(pack_id: String) -> Vec<UnifiedWorkspaceRecord>`
  - `register_pack_workspace(pack_id, path, alias, guardrail_mode) -> UnifiedWorkspaceRecord`
  - `set_default_pack_workspace(pack_id, workspace_id)`
  - `remove_pack_workspace(pack_id, workspace_id)`
- Pertahankan wrapper lama (`list_pack_workspaces`, `get_dashboard_state`) selama 1 siklus minor sebagai adapter ke Unified Registry agar `NotebookAir` Micro-UI tetap berjalan mulus tanpa breaking change.

---

## 5. Rencana Implementasi Bertahap & Verification Gate

| Tahap | Cakupan | Target File | Kriteria Lulus |
| :--- | :--- | :--- | :--- |
| **Phase 25.1** | Definisikan `AirPackDescriptor` & `list_airpacks` | `src-tauri/src/packs.rs`, `src-tauri/src/main.rs` | `cargo test` unit test descriptor `code` + `notebook` lulus |
| **Phase 25.2** | Unified Workspace Registry + migrasi otomatis + validasi 1-folder-1-pack | `src-tauri/src/config.rs`, `src-tauri/src/plugins.rs`, `src-tauri/src/commands/workspace.rs` | Unit test konflik path lintas pack & migrasi `.bak` lulus |
| **Phase 25.3** | Scoping `list_workspaces` di `mcp_server/rpc.rs` + `pack_id` di `AuditEntry` | `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/src/state.rs` | Tes isolasi `?pack=code` vs `?pack=notebook` lulus 100% |
| **Phase 25.4** | Sync `DashboardSnapshot` di `src/types.ts` | `src/types.ts`, `src-tauri/src/commands/workspace.rs` | `npm run typecheck` + `npm test` + `cargo test` hijau |
