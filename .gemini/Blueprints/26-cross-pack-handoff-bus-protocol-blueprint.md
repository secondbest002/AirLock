# Blueprint 26 — Cross-Pack Handoff Bus Protocol (Core-Mediated Domain Transfer)

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.10.0` (depends on `BP-25` Unified Workspace Registry & `AuditEntry.pack_id`)
- **Series Position:** Wave 7 (`BP-26`, protokol penghubung antara `BP-25` Backend dan `BP-27` Modal UI)
- **Prinsip Keamanan Inti:** *Zero Direct Cross-Folder Access* — pack sumber tidak pernah membaca atau menulis langsung ke filesystem pack tujuan. Semua pertukaran artefak mengalir sebagai **salinan snapshot read-only berizin** melalui **AirLock Core Handoff Bus**.
- **Status:** Draft Architecture (Ready for Phased Implementation)

---

## 1. Mengapa Cross-Pack Handoff Bus Diperlukan?

Dengan aturan keras **`1 Workspace = 1 Primary Pack`** (`BP-25`), repo kode (`@tauri-mcp-hub` di `CodeAir`) dan korpus riset (`@penelitian` di `NotebookAir`) terisolasi penuh. Namun alur kerja nyata tetap membutuhkan jembatan terukur:
- **CodeAir → NotebookAir:** Mengirim hasil benchmark JSON/CSV, ringkasan arsitektur sistem, atau log evaluasi performa untuk dikutip dalam tabel/naskah akademik.
- **NotebookAir → CodeAir:** Mengirim spesifikasi algoritma terstruktur (`spec_markdown`), matriks literatur, atau catatan referensi metodologi untuk diimplementasikan menjadi modul kode.

Tanpa protokol formal, user terpaksa copy-paste manual antar folder tanpa jejak audit. Dengan **Core Handoff Bus**, transfer menjadi satu klik, terverifikasi Guardrail, tercatat di **Diff & Audit**, dan dapat dibatalkan (*revert*).

---

## 2. Model Data & Siklus Hidup (`src-tauri/src/handoff_bus.rs`)

> Catatan penamaan: Modul baru dinamai `src-tauri/src/handoff_bus.rs` agar tidak bentrok dengan `src-tauri/src/handoff.rs` yang sudah ada (menangani `.airlock/HANDOFF.md` untuk session checkpoint intra-workspace).

### 2.1 Struct `HandoffEnvelope`
```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffPayloadType {
    ArtifactFile,   // Salinan file tunggal read-only (mis. .json, .csv, .md, .png)
    SummaryNote,    // Ringkasan teks terstruktur (Markdown)
    BenchmarkData,  // Data metrik/eksperimen terstruktur (JSON/CSV)
    SpecMarkdown,   // Spesifikasi teknis/algoritma untuk implementasi
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    PendingApproval, // Diajukan oleh agent/MCP, menunggu persetujuan user di modal
    Delivered,       // Disetujui & salinan snapshot berhasil ditulis ke staging tujuan
    Rejected,        // Ditolak user
    Reverted,        // Dibatalkan dari Diff & Audit (file staging dihapus)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffEnvelope {
    pub id: String,                      // "hof_<8-hex>"
    pub created_at: String,              // RFC3339
    pub delivered_at: Option<String>,
    pub source_pack_id: String,          // e.g. "code"
    pub source_workspace_id: String,
    pub source_workspace_alias: String,  // e.g. "@tauri-mcp-hub"
    pub target_pack_id: String,          // e.g. "notebook"
    pub target_workspace_id: String,
    pub target_workspace_alias: String,  // e.g. "@penelitian"
    pub payload_type: HandoffPayloadType,
    pub title: String,                   // Nama file atau judul ringkas
    pub intent_note: String,             // Maks 200 char (sesuai counter modal UI)
    pub source_rel_path: Option<String>, // Relative path di workspace sumber (opsional)
    pub staged_rel_path: Option<String>, // ".airlock/handoffs/<id>/<filename>" di tujuan
    pub sha256: String,                  // Hash integritas payload
    pub size_bytes: u64,
    pub initiated_by: String,            // "user_ui" | "mcp_agent"
    pub status: HandoffStatus,
    pub audit_entry_id: Option<String>,
}
```

### 2.2 Siklus Hidup & Guardrail Enforcement
1. **Initiated via UI (`user_ui`):** User membuka modal **Cross-Pack Handoff** dari `CodeAir` atau `NotebookAir`, memilih target & payload, lalu klik `Approve & Send Handoff` → langsung berstatus `Delivered` (karena klik tombol adalah persetujuan eksplisit HITL).
2. **Initiated via MCP Agent (`mcp_agent`):** Agent di `?pack=code` memanggil tool `core_handoff_propose(...)`:
   - **Selalu membutuhkan persetujuan user (HITL)** melalui `approval_channel.rs` / pop-up modal Cross-Pack Handoff, bahkan jika Guardrail sedang `autonomous` (karena melintasi batas isolasi pack!).
   - Jika Guardrail `read_only`, `core_handoff_propose` langsung ditolak dengan error kebijakan.

---

## 3. Keamanan, Sanitasi & Staging Storage

1. **Path Jail Double-Check:**
   - Core memvalidasi `source_rel_path` berada strictly di dalam `source_workspace.root_path` (tolak `..`, symlink escape, dan file yang cocok dengan `default_sensitive_patterns()` seperti `.env`, `*.pem`, `*.key`, `secrets.json`).
2. **Size & Type Guard:**
   - Batas ukuran default per handoff: **5 MB** (dapat dikonfigurasi di Core, cukup untuk JSON/CSV/Markdown/PDF ringkas/gambar chart tanpa membebani disk).
   - Untuk file teks (`.md`, `.json`, `.csv`, `.txt`), jalankan `security::sanitize_invisible_unicode` sebelum menulis ke tujuan untuk mencegah serangan *prompt injection* tersembunyi lintas pack.
3. **Immutable Staging Folder di Workspace Tujuan:**
   - Core menulis payload ke:
     `<target_workspace_root>/.airlock/handoffs/<handoff_id>/`
     berisi:
     - `payload.<ext>` (atau nama file asli yang sudah disanitasi)
     - `manifest.json` (berisi `HandoffEnvelope` lengkap sebagai bukti *provenance*)
   - Pack tujuan **hanya membaca dari folder staging ini**; pack tujuan tidak pernah menerima path absolut folder sumber.
4. **Atomic Audit & 1-Click Revert:**
   - Setiap handoff yang `Delivered` otomatis menulis `AuditEntry` di `src-tauri/src/state.rs` dengan:
     - `pack_id: Some("handoff".into())`
     - `tool_name: "cross_pack_handoff"`
     - `summary: format!("{} ({}) → {} ({}): {}", source_pack, source_alias, target_pack, target_alias, intent_note)`
     - `can_revert: true`
   - Klik **Revert** di tab **Diff & Audit** akan menghapus `<target_workspace_root>/.airlock/handoffs/<handoff_id>/`, mengubah status envelope menjadi `Reverted`, dan menandai `AuditEntry.reverted = true`.

---

## 4. Antarmuka Tauri IPC & WebMCP Tools

### 4.1 Tauri Commands (`src-tauri/src/commands/handoff.rs` → daftarkan di `src-tauri/src/main.rs`)
- `list_handoff_targets(source_pack_id: String) -> Vec<HandoffTargetGroup>` (daftar pack lain + workspace-nya yang aktif untuk dropdown modal)
- `preview_handoff_payload(source_workspace_id, payload_type, source_rel_path, inline_content) -> HandoffPreview` (mengembalikan nama file, ukuran byte, potongan preview 4 baris, dan status lulus cek sensitif)
- `execute_cross_pack_handoff(request: CreateHandoffRequest) -> HandoffEnvelope` (dipanggil saat user klik `Approve & Send Handoff`)
- `list_cross_pack_handoffs(pack_id: Option<String>, limit: Option<usize>) -> Vec<HandoffEnvelope>`
- `revert_cross_pack_handoff(handoff_id: String) -> HandoffEnvelope`

### 4.2 WebMCP Built-in Tools (`src-tauri/src/mcp_server/rpc.rs`)
Didaftarkan pada `builtin_allowlist` untuk semua pack (`code`, `notebook`, dan future packs):
- `core_handoff_propose(target_pack, target_workspace, payload_type, title, intent_note, source_rel_path?, content?)` → membuat proposal `PendingApproval` dan memicu notifikasi approval di desktop UI.
- `core_handoff_list(direction?: "incoming" | "outgoing", limit?: number)` → memungkinkan agent di pack tujuan (mis. `NotebookAir`) melihat daftar artefak masuk di `.airlock/handoffs/` beserta path relatif staging-nya.

---

## 5. Verification Gate & Test Matrix

1. **Security Tests (`cargo test handoff_bus`):**
   - Menolak `source_rel_path` dengan `../` atau symlink keluar workspace.
   - Menolak file sensitif (`.env`, `id_rsa`, `secrets.json`).
   - Menolak transfer dengan `source_pack_id == target_pack_id` (intra-pack bukan cross-pack handoff).
   - Menolak transfer saat Guardrail `read_only`.
   - Memastikan karakter Unicode tak terlihat (U+E0000–U+E007F) dibersihkan pada payload teks.
2. **Lifecycle & Revert Tests:**
   - `execute_cross_pack_handoff` membuat `payload` + `manifest.json` di `.airlock/handoffs/<id>/` dan menambah `AuditEntry` dengan `pack_id = "handoff"`.
   - `revert_cross_pack_handoff` menghapus direktori staging dan menandai `status = Reverted`.
3. **E2E MCP Isolation Test:**
   - Agent `?pack=notebook` memanggil `core_handoff_list(direction="incoming")` dan berhasil membaca salinan benchmark tanpa pernah mendapatkan akses ke `D:\tauri-mcp-hub`.
