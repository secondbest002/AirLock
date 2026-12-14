# Blueprint 30b — ImageAir 5-Tab Precision Studio UI, Host Integration & Rollout Plan

**Status:** Approved for Implementation (Visual Mockups Signed Off)
**Parent Spec:** [`30-imageair-asset-prompt-studio-blueprint.md`](./30-imageair-asset-prompt-studio-blueprint.md)
**Target Repo:** `D:\tauri-mcp-hub` (`@tauri-mcp-hub`)

---

## 1. Visual Design System & Host Uniformity

UI ImageAir berjalan sebagai sandboxed micro-UI (`plugins/airlock-image/ui/`) di dalam `PackHost` AirLock (`src/views/pack-host.ts`), mewarisi penuh token tema **Precision Studio v4** (`src/tokens.css`):

- **Monochrome White-Accent Strict Rule:** Canvas `#0B0C0D`, Surface `#151618`, Elevated `#1C1D20`, Hairline Border `#222326` / `#2A2C30`, Primary Text `#ECEEF0`, Secondary `#989CA3`, Accent `#F4F4F5` (on-accent `#0B0B0D`). Tidak ada aksen warna dekoratif; warna hijau `#34D399` hanya untuk status operasional minimal (`Online`, `Auto`).
- **Tipografi & Framework:** Vanilla TypeScript/JavaScript + CSS (tanpa React/Vue/Tailwind), font `Inter` untuk UI dan `JetBrains Mono` untuk metadata teknis, dimensi, path, dan blok prompt. Dilarang memakai `innerHTML` untuk string dinamis (wajib DOM API + CSP ketat).
- **Unified Pack Header (Dikontrol oleh AirLock Host):**
  - Sidebar grup **`Apps`**: `CodeAir` → `NotebookAir` → **`ImageAir`** (ikon `image` bawaan `createPackIcon("image")` di `pack-host.ts`).
  - Header Baris 1: Kotak ikon `image` + judul **`ImageAir`** + subtitle `"Visual asset library, prompt studio, and multi-generator workflows."` di kiri; tombol **`🔗` (Copy `?pack=image` WebMCP URL)**, **`↻` (Reload)**, dan tombol primer putih **`Handoff ↗`** di kanan.
  - Header Baris 2 (Sub-Tab Bar di dalam micro-UI): 5 tab horizontal dengan garis bawah putih (`#F4F4F5`) di kiri + klaster inline **`[Studio Library ▾]`**, **`[+ Folder]`**, dan **Status Pill kontekstual** di kanan.

---

## 2. Spesifikasi 5 Tab ImageAir UI

### Tab 1 — `Library` *(Default)*
- **Status Pill Kanan:** `Watcher: Active · N New` (klik untuk toggle pause/resume watcher).
- **Top Strip (`Auto-Ingest Inbox`):** Menampilkan item baru hasil tangkapan `Downloads` / Clipboard dengan thumbnail kecil, badge sumber (`Nano Banana 3 · 2K · C2PA` / `GPT Image 2.6 · PNG`), serta tombol **`Bind to Prompt`** dan **`Accept`**.
- **Split Workspace:**
  - **Kiri (Asset Gallery Grid 3×N):** Kartu aset dengan preview bersih (checkerboard halus hanya untuk transparent PNG/TGA), judul, dan pill monokrom (`v3`, `PNG`/`SVG`/`TGA`, `C2PA`). Mendukung pencarian FTS5, filter format/generator, dan tombol *Find Duplicates*.
  - **Kanan (Asset Inspector & Iteration History):** Preview mini + tabel metadata (`Dimensions`, `Format`, `Provenance`, `Generated`), diikuti linimasa vertikal **Iteration History** (`v3 Current → v2 → v1 → Original`) dan tombol **`Compare`** (buka modal *side-by-side* / slider) + **`Rollback`**.

### Tab 2 — `Prompt & Bible`
- **Status Pill Kanan:** `Watcher: Active`
- **Kolom Kiri (`Character & Style Bible`):**
  - Kartu **Canon Anchor** (badge `Locked Anchor`, potret utama yang tidak di-*reroll*, dropdown ganti/buat Bible).
  - Baris **Reference Angles** (4–6 slot thumbnail: `Front`, `45°`, `Profile`, `Lighting`, dst.) dengan badge `4/6 Optimal Refs` (muncul peringatan lembut jika >6).
  - Kotak **Locked Semantic Tokens** berformat monospace (`Face`, `Hair`, `Lighting`, `Exclusions`) dengan tombol edit inline & auto-inject ke prompt.
- **Kolom Kanan (`Active Prompt Studio`):**
  - Segmented toggle target generator: **`Nano Banana 3`** | **`GPT Image 2.6`**.
  - Segmented selector mode tugas: **`Create` | `Edit` | `Cutout` | `Upscale`**.
  - Field terstruktur adaptif (`Purpose`, `Subject & Action`, `Change / Preserve`, `Constraints: #HEX, Font`).
  - Tombol primer putih **`Copy Prompt`** (salin teks terkompilasi ke clipboard) + toggle **`Auto-bind next ingest`** agar hasil unduhan berikutnya otomatis terikat ke prompt ini.

### Tab 3 — `Contact Sheet`
- **Status Pill Kanan:** `2×2 Grid · 2048px`
- **Kanvas Tengah (`Role-Tagged Contact Sheet & Visual Markup`):**
  - Grid pratinjau `2×2`, `3×2`, atau `3×3` dengan badge sudut kontras tinggi (`[1: SUBJECT]`, `[2: OUTFIT]`, `[3: LIGHTING]`, `[4: BACKGROUND]`).
  - **Visual Markup Layer** berbasis HTML5 `<canvas>` / SVG overlay non-destruktif: pengguna dapat menggambar **Circle** (garis putus-putus putih), **Arrow**, **Box**, dan **Label Callout** (mis. `A: Change collar to matte wool`) langsung di atas tile referensi.
  - Floating toolbar bawah: `Circle` | `Arrow` | `Box` | `Label` | `Clear Markup`.
- **Panel Kanan (`Sheet Settings`):**
  - Pilih ukuran grid (`2×2 | 3×2 | 3×3`), chip preset peran (`Subject`, `Outfit`, `Lighting`, `Background`, `Composition`, `Palette`, `+ Add Role`), checkbox **`Sync roles to Active Prompt`**, dan tombol primer putih **`Export & Copy Grid`** (simpan PNG grid ke library sekaligus salin ke clipboard siap *paste* ke Gemini Web / ChatGPT).

### Tab 4 — `Process & Export`
- **Status Pill Kanan:** `N Assets Queued`
- **Kolom Kiri (`Export Presets`):**
  - Kartu radio monokrom: **`Web / Social Clean`** (`WebP · Strip EXIF/GPS · sRGB`), **`Transparent Cutout`** (`PNG 32-bit · Alpha Clean`), **`Print / Archive`** (`PNG Lossless · Keep C2PA`).
  - Bagian opsional terpisah **`Optional Game Presets`**: kartu **`Xash3D HD Material`** (`TGA 24/32-bit · materials/models/ · Pack .pk3`, lengkap dengan input opsional file `.mdl` untuk mencocokkan nama tekstur internal).
- **Kolom Kanan (`Transform & Hygiene` + `Batch Queue`):**
  - Kontrol **Resize & Aspect Ratio Lock** (`Lock 1:1 / Original`), dropdown **Format**, dan toggle keamanan/hygiene (**`Strip EXIF & GPS Metadata`**, **`Magic-Byte Validation`**, **`Alpha Threshold Cleanup`**).
  - Daftar **Batch Queue** menampilkan pratinjau `input -> output` + estimasi ukuran, ditutup tombol primer putih **`Run Batch Export`** dan tombol sekunder **`Send via Handoff ↗`**.

### Tab 5 — `Tools 7`
- **Status Pill Kanan:** `MCP: Ready · 7 Tools`
- Mengikuti 100% pola visual tab `Tools 12` milik CodeAir:
  - Kartu utama **`ImageAir Active Tools (7)`** (grid 2 kolom: `image_library`, `image_bible`, `image_prompt`, `image_ingest`, `image_contact_sheet`, `image_process`, `image_versions` dengan badge `Compact` / `RO`).
  - Accordion 1: **`▸ Bundled ImageAir Skills (4)`** (`prompt-craft-multigen`, `character-style-consistency`, `visual-curation-contact-sheet`, `xash3d-hd-materials (optional)`).
  - Accordion 2: **`▸ Inherited Core Platform Tools (9) — shared from AirLock Core`**.

---

## 3. Integrasi AirLock Host (Minimal Surgical Touchpoints)

Agar `ImageAir` terdaftar penuh seperti `NotebookAir`:
1. **`src-tauri/src/packs.rs`**: Daftarkan definisi pack `"image"` (`ImageAir`, `?pack=image`, allowlist core built-in, dan isolasi workspace pack).
2. **`src/views/handoff-modal.ts`**: Tambahkan mapping `if (packId === "image") return "ImageAir";` pada `packLabel()`.
3. **`src/presets.ts`**: Tambahkan preset koneksi WebMCP `image-pack` / `task-image-pack` (`?profile=compact&mode=task&pack=image`) di daftar MCP Bridge presets.
4. **`src/views/pack-host.ts`**: Verifikasi `createPackIcon("image")` (sudah ada!) dan dukung pengiriman `airlock:pack_workspaces` untuk `pack_id === "image"`.

---

## 4. Rencana Implementasi Bertahap (Phases 1–5)

Seluruh build Rust/Tauri tetap didelegasikan ke **GitHub Actions CI** (ramah Celeron N4000); pengujian Python (`pytest`) dan frontend (`npm run typecheck && npm test`) dapat dijalankan cepat secara lokal maupun via `greenci`.

### Phase 1 — Plugin Skeleton, Hygiene, SQLite & Core Library (MVP Foundation)
- Buat struktur `plugins/airlock-image/` (`plugin.json`, `mcp.json`, `pyproject.toml`).
- Implementasikan `server/hygiene.py`, `server/db.py` (SQLite + FTS5), `server/library.py` (`ImageHash` dedup + thumbnail cache), dan `server/versions.py` (*immutable blobs*, rollback, *reversible trash*).
- Unit test: `pytest server/tests/test_hygiene_and_db.py server/tests/test_versions_and_bible.py`.

### Phase 2 — Auto-Ingest Watcher, Character Bible & Prompt Studio
- Implementasikan `server/ingest.py` (`watchdog` Downloads + Win32 Clipboard sequence watcher).
- Implementasikan `server/bible.py` dan `server/prompt_studio.py` (template **Nano Banana 3** & **GPT Image 2.6** + `auto_bind_next`).
- Implementasikan `server/image_mcp.py` untuk mengekspos 7 tool terpadu via stdio MCP.

### Phase 3 — Role-Tagged Contact Sheet, Visual Markup & Batch Processor
- Implementasikan `server/contact_sheet.py` (grid berlabel peran + renderer markup lingkaran/panah/callout + *side-by-side compare*).
- Implementasikan `server/processor.py` (aspect-lock resize, format convert, EXIF strip, export presets, + paket `.pk3` & `server/mdl_inspect.py`).
- Unit test penuh untuk seluruh pipeline gambar dan validasi `.pk3` / `.mdl`.

### Phase 4 — 4 Bundled Agent Skills (`SKILL.md`) & Host Wiring
- Tulis 4 skill terstruktur (`prompt-craft-multigen`, `character-style-consistency`, `visual-curation-contact-sheet`, `xash3d-hd-materials`) + `references/` (masing-masing `SKILL.md` `< 500` baris).
- Lakukan surgical edit di AirLock Host (`packs.rs`, `handoff-modal.ts`, `presets.ts`).
- Verifikasi `npm run typecheck`, `npm test`, dan `cargo test` via GitHub Actions CI.

### Phase 5 — 5-Tab Precision Studio Micro-UI & E2E Smoke Verification
- Bangun `plugins/airlock-image/ui/` (`index.html`, `styles.css`, `app.js`) sesuai 5 mockup final (`Library`, `Prompt & Bible`, `Contact Sheet`, `Process & Export`, `Tools 7`) dengan bridge `postMessage` (`airlock:init`, `airlock:theme`, `airlock:pack_workspaces`).
- Uji E2E: Auto-Ingest dari Downloads/Clipboard → Bind ke Active Prompt → Buat Contact Sheet + Visual Markup → Batch Export → Cross-Pack Handoff ke `@cs16`.
- Bump tag `v0.15.0` dan rilis via GitHub Actions `Release Windows (NSIS + Portable)`.

---

## 5. Verification Gates (Definition of Done)
- [ ] `uv run --project plugins/airlock-image pytest` 100% hijau (hygiene, FTS5, pHash dedup, contact sheet + markup, presets + `.pk3`, immutable versioning).
- [ ] `npm run typecheck && npm test` 100% hijau di root AirLock.
- [ ] GitHub Actions `CI` (`rust` + `frontend`) 100% hijau tanpa warning baru.
- [ ] Uji manual 5 tab UI di AirLock desktop: tema monokrom putih konsisten dengan CodeAir & NotebookAir, zero console error, CSP bersih.
