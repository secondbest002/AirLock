# Blueprint 27 — AirLock Core/Apps UI Architecture, CodeAir Native Studio & Cross-Pack Handoff Modal

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.10.0` (Precision Studio v4 tokens di `src/tokens.css`, CSS di `src/styles/01-base-shell.css`, `02-surfaces-controls.css`, `05-overlays-modals.css`)
- **Series Position:** Wave 7 (`BP-27`, lapisan frontend untuk `BP-25` & `BP-26`)
- **Keputusan Visual Terkunci:**
  - **Opsi A: Native Shell View** untuk `CodeAir` (merender langsung di DOM utama AirLock dengan 0ms Tauri IPC, berbagi modal & diff viewer native).
  - **Strict Precision Studio v4 (`Quiet Chrome, Sharp Signal`):** Permukaan achromatic netral, nol tombol ungu/border warna-warni/pill pelangi, kompatibel 100% dengan seluruh surface theme (`[data-theme]`) dan accent (`[data-accent]`) global AirLock.
- **Status:** Draft Architecture (Ready for Phased Implementation)

---

## 1. Aturan Disiplin Visual (Zero Color Clash Contract)

Setiap komponen baru di `CodeAir` dan `Cross-Pack Handoff Modal` **wajib** memakai token dari `src/tokens.css` tanpa hardcode hex warna dekoratif:

| Elemen | Token Wajib (`src/tokens.css`) | Aturan Larangan |
| :--- | :--- | :--- |
| Canvas & Left Rail | `--bg-canvas`, `--bg-rail` | Dilarang warna solid di luar token |
| Card & Modal Surface | `--bg-surface`, `--border-soft` (1px) | Dilarang border berwarna (hijau/biru/ungu) pada kartu normal |
| Recessed Input / Code Box | `--bg-code`, `--border-subtle` | — |
| Metadata Pills (`pack=code`, `code`, `notebook`, `main`, `active`) | `--bg-elevated`, `--border-default`, `--text-secondary` | **Dilarang** pill warna-warni pelangi untuk metadata statis |
| Sub-Tab Bar | `.subtab-bar` + `.subtab-btn[aria-selected="true"]` (`--bg-elevated`, `--border-default`) | **Dilarang** underline warna (hijau/biru) |
| Primary CTA (`Handoff ↗`, `Approve & Send Handoff`) | `.btn-primary` (`--accent`, `--on-accent`) | **Dilarang** tombol ungu/biru custom |
| Secondary CTA (`Copy ?pack=code`, `Cancel`, `Revert`, `+ Add Workspace`) | `.btn-secondary` (`--bg-elevated`, `--border-default`) | — |
| Sharp Signal (Status Nyata) | Maksimal **1–2 titik mikro (`6px`)** menggunakan `--status-ok` / `--status-warn` / `--status-danger` (mis. `Bridge Online`, `Guardrail Auto`, `Read-only snapshot`) | Tidak boleh mendominasi layar |

---

## 2. Pemisahan Navigasi: CORE vs. APPS (`index.html` & `src/styles/01-base-shell.css`)

### 2.1 Top Command Bar (`40px` Frameless Windows Chrome)
- Kiri: Rail toggle button, lockup logo `AirLock`, dan **Active Context Capsule** yang beradaptasi terhadap App aktif:
  - Saat di `CodeAir`: menampilkan workspace kode aktif (mis. `@tauri-mcp-hub`).
  - Saat di `NotebookAir`: menampilkan workspace riset aktif (mis. `@penelitian`).
  - Saat di tab `CORE`: menampilkan ringkasan status host tanpa membebani topbar dengan switcher repo kode.
- Kanan: Kontrol jendela Windows native (`minimize`, `maximize`, `close`) + tombol Theme/Effects popover yang sudah ada.

### 2.2 Sidebar Rail (`220px`)
Memisahkan zona secara tegas dengan header bagian monokrom (`font-size: 10px; letter-spacing: 0.08em; color: var(--text-muted)`):
1. **CORE:**
   - `MCP Bridge` (murni transport, tunnel, OAuth, dan daftar endpoint pack — **daftar workspace kode dipindah keluar ke CodeAir**)
   - `Hub & Packs` (katalog AirPacks & plugin security scanner + tombol `Open App`)
   - `Live Monitor`
   - `Diff & Audit` (badge jumlah entri netral, mendukung filter chip `All | core | code | notebook | handoff`)
   - `Automations`
2. **APPS:**
   - `CodeAir` (First-Party Native, pill monokrom `code`, `data-tab="codeair"`)
   - `NotebookAir` (Sandboxed Micro-UI via `pack-host.ts`, pill monokrom `notebook`, dirender dinamis dari `list_airpacks`)
   - *(Opsional/Catalog)* `ImageAir` dalam kondisi dimmed `Soon` hanya jika toggle preview/roadmap aktif, atau ditunda penuh sampai implementasi wave berikutnya.
3. **Rail Footer (Core Guardrail Seal):**
   - Segmented track `Read | Safe | Auto` dengan 1 titik status mikro di opsi aktif.
   - Kartu status `Bridge Online :4110` dengan 1 titik status mikro.

---

## 3. Desain & Struktur Panel `CodeAir` (`src/views/codeair.ts`)

Merender langsung di `#panel-codeair` dalam DOM utama (Opsi A — Native Shell View) menggunakan safe DOM APIs (`document.createElement` / `textContent`, **zero `innerHTML`**).

### 3.1 Header & Floating Sub-Tab Bar
- **Header Row:**
  - Kiri: Judul `CodeAir` + neutral pill `pack=code`, dan baris subtitle monospaced menampilkan path root workspace aktif (`D:\tauri-mcp-hub`).
  - Kanan: `.btn-secondary` `Copy ?pack=code` dan `.btn-primary` `Handoff ↗` (membuka `<dialog>` Cross-Pack Handoff dengan `source_pack_id = "code"`).
- **Floating Segmented Sub-Tab Bar (`.subtab-bar`):**
  - `Overview` (default)
  - `Workspaces` (manajemen penuh Code Workspaces: tambah, ubah guardrail per-workspace, set default, hapus — memindahkan beban UI lama dari `MCP Bridge`)
  - `LSP & AST` (status server bahasa warm/cold, diagnostics count, symbol index)
  - `Jobs` (daftar command jobs aktif/selesai + live log viewer)
  - `Checkpoints` (status `.airlock/HANDOFF.md` & riwayat checkpoint workspace kode)

### 3.2 Grid Konten `Overview`
1. **Top KPI Row (3 kartu `.card` flat 1px border):**
   - **Git & Branch:** branch aktif, jumlah file termodifikasi/staged, pill monokrom branch.
   - **LSP & AST Engine:** bahasa/server aktif (mis. `rust-analyzer + tsserver`), status `Warm`/`Idle`, jumlah simbol terindeks.
   - **Session Checkpoint:** `.airlock/HANDOFF.md`, status `Synced`/`Stale`, ukuran & waktu auto-save terakhir.
2. **Bottom 2-Column Split Grid:**
   - **Kiri — `Code Workspaces`:** Daftar workspace khusus `pack_id == "code"` (`@tauri-mcp-hub`, `@cs16`, `@powershell`), menampilkan alias, path terpotong rapi (`text-overflow: ellipsis`), pill monokrom role/guardrail, dan tombol `.btn-secondary` `+ Add Workspace`.
   - **Kanan — `Live Jobs & Recent Edits`:** Daftar monospaced aksi terakhir khusus `CodeAir` (`multi_surgical_edit`, `cargo test`, `git diff`) dengan status teks netral dan tombol `.btn-secondary.btn-xs` `Revert` yang langsung memanggil mekanisme rollback Core.

---

## 4. Desain & Struktur Modal Cross-Pack Handoff (`src/views/handoff-modal.ts`)

Menggunakan elemen HTML native `<dialog id="cross-pack-handoff-dialog" class="modal-dialog">` (mengikuti pola top-layer modal di `src/styles/05-overlays-modals.css`).

### 4.1 Anatomi Modal (Top-to-Bottom)
1. **Header:** Ikon transfer monokrom + judul `Cross-Pack Handoff`, subtitle `Controlled cross-domain transfer via AirLock Core Bus`, dan tombol close `×` (`.btn-ghost`).
2. **Route Container (Recessed `--bg-code` / `--bg-rail`, 1px `--border-subtle`):**
   - Tata letak 3 kolom horizontal sejajar (`grid-template-columns: 1fr auto 1fr`):
     - **Kiri (`SOURCE`):** Kartu netral `--bg-elevated` menampilkan label `SOURCE`, nama pack sumber (`CodeAir`), dan alias workspace sumber (`@tauri-mcp-hub`).
     - **Tengah:** Konektor monokrom `── Core Bus → ──`.
     - **Kanan (`TARGET`):** Kartu netral `--bg-elevated` menampilkan label `TARGET`, nama pack tujuan (`NotebookAir`), dan `<select>` dropdown workspace tujuan (`@penelitian`) yang diisi dari `list_handoff_targets`.
3. **Payload Type (`.subtab-bar` penuh lebar):**
   - 4 opsi segmented monokrom: `Artifact File`, `Summary Note`, `Benchmark Data`, `Spec Markdown`.
4. **Preview & Scope (`--bg-code` recessed box):**
   - Jika `Artifact File` / `Benchmark Data`: tombol pemilih file relatif di workspace sumber + nama file + ukuran (`benchmark_lsp_latency.json (1.8 KB)`).
   - Di sudut kanan baris judul preview: 1 pill monokrom dengan 1 titik mikro emerald (`6px`): `Read-only snapshot • No folder access`.
   - Jika `Summary Note` / `Spec Markdown`: textarea monospaced untuk menulis/menempel konten ringkas.
5. **Intent / Handoff Note:**
   - Input teks `.mono-input` (maks 200 karakter + live counter `44 / 200`) yang wajib diisi agar tercatat bermakna di **Diff & Audit**.
6. **Footer (1px `--border-subtle` top divider):**
   - Kiri: ikon perisai halus + teks muted `Logged in Core Diff & Audit`.
   - Kanan: `.btn-secondary` `Cancel` + `.btn-primary` `Approve & Send Handoff`.

### 4.2 Integrasi Pemicu dari `NotebookAir` Micro-UI (`src/views/pack-host.ts`)
- Tambahkan tipe pesan bridge baru `airlock:open-handoff` di `pack-host.ts` (terverifikasi nonce + opaque origin).
- Saat user mengklik tombol `Handoff ↗` di dalam iframe `NotebookAir`, `pack-host.ts` membuka `<dialog>` **Cross-Pack Handoff** native yang sama persis di Core dengan `source_pack_id = "notebook"` — menjamin konsistensi UI dan kontrol persetujuan (HITL) tetap berada di tangan Core, bukan di dalam iframe plugin.

---

## 5. Rencana Implementasi Frontend & Verification Gate

| Tahap | Cakupan | Target File | Kriteria Lulus |
| :--- | :--- | :--- | :--- |
| **Phase 27.1** | Refactor sidebar `CORE` vs `APPS` + routing tab `codeair` | `index.html`, `src/main.ts`, `src/dom.ts`, `src/styles/01-base-shell.css` | Sidebar terpisah bersih; `MCP Bridge` bebas dari daftar repo kode |
| **Phase 27.2** | Implementasi `CodeAir` Native Studio (`Overview`, `Workspaces`, `LSP & AST`, `Jobs`, `Checkpoints`) | `src/views/codeair.ts`, `src/views/bridge.ts`, `src/styles/04-telemetry-views.css` | Zero `innerHTML`; seluruh sub-tab & tombol `Copy ?pack=code` berfungsi |
| **Phase 27.3** | Implementasi `<dialog>` Cross-Pack Handoff + bridge `airlock:open-handoff` | `src/views/handoff-modal.ts`, `src/views/pack-host.ts`, `src/styles/05-overlays-modals.css` | Handoff dua arah (`CodeAir ↔ NotebookAir`) sukses & tampil di `Diff & Audit` |
| **Phase 27.4** | Filter `pack_id` di `Diff & Audit` + Vitest & Theme Audit | `src/views/audit.ts`, `src/__tests__/codeair-view.test.ts`, `src/__tests__/handoff-modal.test.ts` | `npm run typecheck`, `npm test` (Vitest), dan visual check Light/Dark + semua `[data-accent]` lulus tanpa bentrok warna |
