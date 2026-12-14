# Blueprint 30 — ImageAir: General-Purpose Visual Asset & Multi-Generator Prompt Studio (`pack=image`)

**Status:** Approved for Implementation (Design + 5-Tab Visual Mockups Signed Off)
**Target Repo:** `D:\tauri-mcp-hub` (`@tauri-mcp-hub`)
**Target Version:** `v0.15.0` (AirLock Plugin Pack `plugins/airlock-image/`)
**Companion Document:** [`30b-imageair-ui-studio-and-rollout-plan.md`](./30b-imageair-ui-studio-and-rollout-plan.md) (5-Tab Micro-UI Spec, Host Wiring & Phased Rollout Plan)

---

## 1. Visi & Prinsip Arsitektur

**ImageAir** adalah AirPack resmi ketiga di ekosistem AirLock (sejajar dengan `CodeAir` dan `NotebookAir`) yang berfungsi sebagai **General-Purpose Local Visual Asset Manager, Character/Style Bible, dan Multi-Generator Prompt Studio**.

### Prinsip Inti (Non-Negotiable Invariants)
1. **Zero-API Hybrid Loop (CPU-Only / Celeron N4000 Friendly):**
   - Generasi & editing berat tetap dijalankan oleh user di web UI generator (**Google Gemini Web — Nano Banana 3** dan **OpenAI ChatGPT — GPT Image 2.6**), tanpa PyTorch, CUDA, atau API key berbayar.
   - Seluruh backend lokal berjalan di **Python 3.12 + `uv`** berbasis **Pillow**, **watchdog**, **ImageHash**, dan **SQLite FTS5** (zero heavy ML runtime).
2. **General-Purpose First, Modding Preset Optional:**
   - Core ImageAir melayani kebutuhan umum: potret/karakter orang, cutout produk, ikon/SVG, ilustrasi, konsep visual, maupun aset UI.
   - Kebutuhan spesifik game modding (**Xash3D FWGS HD Materials**: TGA 24/32-bit, `materials/models/<model>/`, kompresi `.pk3`, dan pembacaan nama tekstur internal `.mdl`) ditempatkan sebagai **Export Preset opsional + Skill opsional** (`xash3d-hd-materials`), bukan mengunci arsitektur inti. BMP 8-bit legacy tidak wajib di MVP.
3. **Strict 1:1 Pack Isolation + Cross-Pack Handoff:**
   - ImageAir memiliki folder library terisolasi sendiri (dikelola lewat AirLock Pack Workspace state), tidak mencampuri workspace CodeAir/NotebookAir.
   - Pengiriman aset final ke `@cs16` (CodeAir) atau `@NAir` (NotebookAir) menggunakan protokol **Cross-Pack Handoff** (`core_handoff_propose`, BP-26).
4. **SOTA Akhir 2026 (Nano Banana 3 & GPT Image 2.6 Calibrated):**
   - Mendukung mekanisme **Visual Markup Overlay** (lingkaran, panah, callout di atas salinan gambar) dan **Role-Tagged Contact Sheet** (`[1: SUBJECT]`, `[2: OUTFIT]`, `[3: LIGHTING]`, `[4: BACKGROUND]`).
   - Mendukung **Character & Style Bible** (*Canon Anchor* + *4–6 Optimal Multi-Angle Refs* + *Locked Semantic Tokens*) untuk konsistensi wajah/karakter.
   - Mendukung **Layered Cutouts, SVG, dan C2PA Provenance inspection**.
5. **Security & Token-Budget Hygiene:**
   - Validasi *magic bytes* + format allowlist sebelum `Image.open()`, batas `Image.MAX_IMAGE_PIXELS` anti *decompression bomb*, sanitasi metadata EXIF/XMP/PNG text chunks, dan opsi *strip* EXIF/GPS saat ekspor.
   - Respons MCP menggunakan *compact DTO* + `resource_link` dan **thumbnail adaptif** ($\le 512\text{px}$ JPEG/WebP) agar tidak menabrak batas payload MCP (~80 KB).

---

## 2. Struktur Direktori Plugin (`plugins/airlock-image/`)

Mengikuti pola `plugins/airlock-notebook/`:

```text
plugins/airlock-image/
├── plugin.json                  # AirLock Pack manifest (pack.id="image", ui_icon="image", uv runtime)
├── mcp.json                     # Stdio MCP launcher (uv run --project . python server/image_mcp.py)
├── pyproject.toml               # Python 3.12+ deps: mcp, pillow, watchdog, imagehash, numpy
├── README.md
├── server/
│   ├── __init__.py
│   ├── image_mcp.py             # FastMCP / stdio server exposing 7 unified tools + MCP resources
│   ├── db.py                    # SQLite + FTS5 schema (assets, versions, bibles, prompts, ingest_queue)
│   ├── hygiene.py               # Magic-byte validator, MAX_IMAGE_PIXELS guard, EXIF/C2PA reader & stripper
│   ├── library.py               # Asset indexing, pHash/dHash dedup, adaptive thumbnail cache
│   ├── ingest.py                # Auto-Ingest Watcher (watchdog Downloads + Win32 Clipboard sequence monitor)
│   ├── bible.py                 # Character & Style Bible CRUD (Canon Anchor, 4-6 refs, locked tokens)
│   ├── prompt_studio.py         # Active Prompt Queue + Nano Banana 3 / GPT Image 2.6 formatter + auto-bind
│   ├── contact_sheet.py         # Role-Tagged Grid Builder (2x2, 3x2, 3x3) + Visual Markup Overlay renderer
│   ├── processor.py             # Batch resize (aspect-lock), format convert, alpha cleanup, Export Presets (.pk3/TGA)
│   ├── mdl_inspect.py           # Pure-Python struct reader for GoldSrc/Xash3D .mdl internal texture names (read-only)
│   ├── versions.py              # Immutable content-addressed versioning (original -> v1 -> v2), compare, rollback, trash
│   └── tests/
│       ├── test_hygiene_and_db.py
│       ├── test_contact_sheet_and_markup.py
│       ├── test_processor_and_presets.py
│       └── test_versions_and_bible.py
├── skills/                      # 4 Bundled SOTA Agent Skills (Progressive Disclosure)
│   ├── prompt-craft-multigen/
│   │   ├── SKILL.md             # <500 lines, Gotchas inline, triggers for references/
│   │   └── references/
│   │       ├── nano-banana-3.md # 6-block brief, Job-first, HEX/font, layers/cutout, 8K upscale
│   │       └── gpt-image-2-6.md # Labeled sections, Change+Preserve pairs, role assignment, portraits
│   ├── character-style-consistency/
│   │   ├── SKILL.md             # Semantic Locking, Canon Anchor, 4-6 refs sweet spot, anti-drift
│   │   └── references/
│   │       └── multi-angle-sheet.md
│   ├── visual-curation-contact-sheet/
│   │   └── SKILL.md             # Role-tagged grid [1..9], Visual Markup workflow, side-by-side audit
│   └── xash3d-hd-materials/
│       └── SKILL.md             # Optional: TGA 24/32-bit, materials/models/<mdl>/, .pk3 ZIP, host_allow_materials 2
└── ui/                          # 5-Tab AirLock Precision Studio Micro-UI (Vanilla JS + CSS)
    ├── index.html
    ├── styles.css
    └── app.js
```

### Kontrak `plugin.json`
```json
{
  "name": "airlock-image",
  "version": "0.1.0",
  "description": "Visual asset library, prompt studio, and multi-generator workflows.",
  "author": "Airlock",
  "tags": ["image", "assets", "prompt", "nano-banana", "gpt-image", "contact-sheet", "mcp"],
  "pack": {
    "id": "image",
    "display_name": "ImageAir",
    "builtin_allowlist": [
      "list_workspaces",
      "list_skills",
      "load_skill",
      "read_skill_resource",
      "session_checkpoint",
      "memory_ops"
    ]
  },
  "runtime": {
    "kind": "uv",
    "project_dir": ".",
    "python": "3.12",
    "cache_env_vars": [],
    "extras": []
  },
  "ui": {
    "entry": "ui/index.html",
    "title": "ImageAir",
    "icon": "image",
    "nav_group": "apps"
  }
}
```

---

## 3. Skema Database Lokal (`imageair.sqlite` di Folder Library)

Setiap folder library ImageAir menyimpan direktori metadata `.imageair/` berisi `imageair.sqlite`, `.imageair/blobs/` (*content-addressed immutable blobs* berdasarkan SHA-256), `.imageair/thumbs/` (cache thumbnail $\le 512\text{px}$), dan `.imageair/trash/` (*reversible trash*).

### Tabel Inti
1. **`assets`**: `id`, `title`, `rel_path`, `current_version_id`, `format` (`PNG|WEBP|JPG|TGA|SVG`), `width`, `height`, `aspect_ratio`, `has_alpha`, `c2pa_status` (`verified|present|none`), `generator_tag` (`nano-banana-3|gpt-image-2.6|manual`), `phash`, `tags_json`, `bible_id`, `trashed_at`, `created_at`, `updated_at`.
2. **`assets_fts`** (`FTS5`): Indeks teks penuh atas `title`, `tags_json`, `prompt_text`, dan `notes` untuk pencarian instan.
3. **`versions`** *(Immutable)*: `id`, `asset_id`, `version_num` (`0=Original, 1=v1, ...`), `sha256`, `blob_path`, `width`, `height`, `format`, `generator_tag`, `prompt_id`, `prompt_snapshot`, `pinned_refs_json`, `note`, `created_at`.
4. **`bibles`**: `id`, `name`, `kind` (`character|style|product`), `canon_asset_id`, `ref_asset_ids_json` (maks rekomendasi 4–6), `locked_tokens_json` (`face`, `hair`, `lighting`, `style`, `exclusions`), `updated_at`.
5. **`prompts`**: `id`, `target_generator` (`nano-banana-3|gpt-image-2.6`), `job_mode` (`create|edit|cutout|upscale`), `bible_id`, `contact_sheet_id`, `blocks_json` (`purpose`, `subject_action`, `change_preserve`, `constraints`), `compiled_text`, `is_active`, `auto_bind_next`, `created_at`.
6. **`ingest_inbox`**: `id`, `source` (`downloads|clipboard`), `staging_path`, `sha256`, `phash`, `detected_generator`, `c2pa_summary`, `width`, `height`, `status` (`pending|bound|accepted|dismissed`), `bound_prompt_id`, `created_at`.

---

## 4. Spesifikasi 7 Tool MCP Terpadu (`?pack=image`)

Seluruh tool mengembalikan *compact JSON DTO* dengan *explicit handles* (`asset_id`, `version_id`, `bible_id`, `prompt_id`) sesuai spesifikasi MCP `2026-07-28`.

| # | Tool Name | Mode | Operasi (`op`) & Tanggung Jawab |
| :---: | :--- | :---: | :--- |
| 1 | **`image_library`** | `Compact`, `RO` | `list`, `search` (FTS5 + filter format/generator/tag), `inspect` (dimensi, rasio, alpha, C2PA, atau nama tekstur internal `.mdl`), `dedup` (klasterisasi `ImageHash` Hamming distance), `preview` (kembalikan thumbnail $\le 512\text{px}$ hemat token). |
| 2 | **`image_bible`** | `Compact` | `list`, `get`, `upsert`, `set_canon`, `set_refs` (validasi sweet-spot 4–6 gambar & peringatan jika >6), `set_tokens` (kunci token `face/hair/lighting/exclusions`). |
| 3 | **`image_prompt`** | `Compact` | `craft` (kompilasi brief untuk `nano-banana-3` atau `gpt-image-2.6` dengan injeksi otomatis token Bible + peran Contact Sheet), `set_active`, `get_active`, `list_history`, `copy_ready` (kembalikan string bersih siap tempel + instruksi unggah referensi). |
| 4 | **`image_ingest`** | `Compact` | `status`, `start_watcher` (`Downloads` via `watchdog` + Win32 Clipboard sequence polling ringan), `stop_watcher`, `inbox_list`, `accept` (masuk library + validasi hygiene), `bind_to_prompt` (tautkan otomatis ke Active Prompt sebagai versi baru aset target), `dismiss`. |
| 5 | **`image_contact_sheet`** | `Compact` | `create_grid` (`2x2`, `3x2`, `3x3` dengan badge sudut `[1: SUBJECT]`, `[2: OUTFIT]`, dll.), `create_turnaround` (3-angle sheet Front/45°/90°), `add_markup` (gambar lingkaran putus-putus, panah, kotak, dan callout label non-destruktif pada salinan untuk Nano Banana 3 & GPT Image 2.6), `compare_side_by_side`. |
| 6 | **`image_process`** | `Compact` | `run` (batch *resize* kunci rasio aspek, crop, convert `PNG`/`WEBP`/`JPG`/`TGA` 24 & 32-bit, *strip* EXIF/GPS, alpha threshold cleanup), `list_presets`, `export_preset` (`web-social-clean`, `transparent-cutout`, `print-archive`, serta opsional `xash3d-hd-tga` yang menyusun `materials/models/<model>/` dan arsip `.pk3`). |
| 7 | **`image_versions`** | `Compact` | `list`, `get`, `commit` (simpan versi baru *immutable* dengan hash & catatan prompt), `rollback` (pindahkan pointer `current_version_id` tanpa menimpa histori), `trash` / `restore` (*reversible trash*), `prepare_handoff` (kemas bundel terverifikasi siap dikirim via `core_handoff_propose`). |

---

## 5. Keamanan & Image Hygiene (`server/hygiene.py`)

Mengikuti threat model Pillow 13:
1. **Format Allowlist & Magic-Byte Check:** Cek header biner (PNG/JPEG/WebP/TGA/SVG/MDL) sebelum parsing; tolak ekstensi palsu atau format berisiko (EPS, nested TIFF bomb).
2. **Decompression Bomb Guard:** Set `Image.MAX_IMAGE_PIXELS = 80_000_000` (cukup untuk 8K $7680\times4320$ / $8192\times8192$, aman dari RAM crash di Celeron N4000) dan batas ukuran file per ingest (`<= 100 MB`).
3. **Metadata Sanitization & C2PA Detection:** Baca header C2PA/JUMBF & PNG chunks secara read-only untuk mendeteksi asal `Nano Banana 3` / `GPT Image 2.6`, sanitasi string sebelum masuk SQLite/UI, dan sediakan flag default `strip_metadata=True` (hapus EXIF/GPS/XMP/ICC) pada preset ekspor publik.

---

## 6. Spesifikasi 4 Bundled Agent Skills (`skills/*/SKILL.md`)

Seluruh skill mematuhi standar **Agent Skills 2026 (Progressive Disclosure)**: setiap `SKILL.md` inti `< 500` baris dengan bagian **`Gotchas`** langsung di file utama dan detail referensi di `references/` (maksimal 1 level kedalaman).

1. **`prompt-craft-multigen`** *(Core)*
   - Memandu model menyusun prompt sesuai karakteristik model Desember 2026:
     - **Nano Banana 3:** *Job-first* (`Create` / `Edit` / `Cutout` / `Upscale`), 6 blok brief (*Purpose → Subject & Action → Scene → Camera/Framing → Style/Lighting → Exact Constraints*), teks dalam tanda kutip ganda, kontrol `#HEX` dan nama font, serta mode *layer decomposition* / *visual markup*.
     - **GPT Image 2.6:** Struktur berlabel (*Image Type, Scene, Subject & Visible Details, Exact Text, Exclusions*), aturan emas **pasangan Change + Preserve** pada setiap edit, penyebutan eksplisit *"photorealistic / real photograph"* untuk potret orang, dan *role assignment* referensi bernomor.
2. **`character-style-consistency`** *(Core)*
   - Menegakkan protokol **Semantic Locking** (token wajah/rambut selalu di posisi awal prompt), penggunaan 1 **Canon Anchor** yang tidak di-*reroll*, batas **4–6 gambar referensi**, dan pembuatan *3-angle sheet* sebelum sesi panjang.
3. **`visual-curation-contact-sheet`** *(Core)*
   - Menegakkan workflow hemat token: seleksi duplikat lewat `ImageHash`, rakit **Role-Tagged Contact Sheet** (`[1: SUBJECT]` dst.), tambahkan **Visual Markup** saat perlu edit lokal, dan wajib komparasi *side-by-side* sebelum lanjut iterasi.
4. **`xash3d-hd-materials`** *(Optional — hanya aktif untuk `@cs16`)*
   - Aturan resmi Xash3D FWGS: eksternal HD hanya **TGA** (24-bit untuk solid, 32-bit hanya jika butuh alpha), path `materials/models/<model>/<internal_tex>.tga`, verifikasi nama tekstur internal `.mdl`, kompresi ZIP ke **`.pk3`**, dan debugging `host_allow_materials 2`.
