# Blueprint 32 — SOTA AirPacks & Low-End Hardware Architecture (Celeron N4000 Profile)

**Status:** Drafted (Ready for Wave P0 Execution)  
**Target Workspace:** `@tauri-mcp-hub` (AirLock)  
**Target Baseline Hardware:** Intel Celeron N4000 (2C/2T, 1.1–2.6 GHz, 4–8 GB RAM, Intel UHD Graphics 600, Windows 10/11 + WebView2)  
**Date:** 2026-12-15  
**Scope:** End-to-end SOTA capability & resource-efficiency upgrades across Core Hub/CodeAir, Plugin Runtime, Utility AirPacks (`agent-reach`, `scrapling`, `greenci`, `codebase-memory`), Domain AirPacks (`NotebookAir`, `ImageAir`), and Desktop UI/Pack Host.

---

## 1. Executive Summary & Architectural Goals

AirLock already has a strong foundation: lazy downstream MCP activation with disk schema caching (`mcp_hub.rs`), strict Pack UI CSP (`plugins/pack_ui.rs`), 30-second housekeeping (`main.rs`), token-optimized `batch_inspect`, SQLite WAL + FTS5 memory/notebook stores, and isolated `uv` runtimes.

However, running **all AirPacks connected simultaneously** on a **2-core / 4–8 GB RAM Celeron N4000** exposes five structural risks:
1. **Unbounded Concurrent Child Processes & Memory Spikes**: Multiple heavy downstream MCPs (`scrapling` Chromium, `codebase-memory` multi-worker indexer, `greenci` Cargo/WSL2, `rust-analyzer` + `tsserver` LSPs) can overlap in RAM, triggering Windows pagefile thrashing or OOM.
2. **Tokio 2-Thread Starvation**: Synchronous `MemoryStore::open_default()` DDL churn on async workers and synchronous `taskkill.exe` inside `Drop` stall the 2-thread runtime.
3. **Full-Resolution Pixel & Model Loading**: `ImageAir` decodes full-res RGBA buffers in `contact_sheet.py` (~112 MB/tile) and ships base64 thumbnails to the gallery UI; `NotebookAir` defaults to `google/embeddinggemma-300m` (768-dim) and top-level heavy imports.
4. **Main-Thread Paint Animations & Monolithic Snapshots**: `box-shadow` and `background-position` keyframes force CPU rasterization on Intel UHD 600; 335-line `AppState::snapshot()` + full HTML string re-renders spike CPU on every update.
5. **Unwired SOTA Primitives**: `probe_search` + `SessionBlockCache` already exist in `src-tauri/src/probe_search.rs` but are not wired into `batch_inspect`; `ast_rewrite.rs` parses Tree-sitter before checking literal anchors.

### Hard Performance Budgets (Celeron N4000 Target)
| Metric | Current Worst-Case | Post-Wave P0 Target |
| :--- | :--- | :--- |
| Idle AirLock + all AirPacks connected | 150–450 MB (if eager) | **< 120 MB** (0 idle downstream spawns) |
| Peak concurrent heavy AirPacks | Unbounded (1.2–3.5 GB) | **Capped to 1 resident heavy pack** (LRU eviction) |
| ImageAir contact sheet (12× 16MP tiles) | ~112 MB/tile peak, multi-second | **< 4 MB/tile peak** (WebP 256px pyramid + `draft()`) |
| Idle Shell UI CPU (WebView2 + UHD 600) | 5–12% (paint-bound keyframes) | **< 1%** (compositor-only / Eco Mode) |
| SQLite `memory.db` open/DDL churn | 20+ opens/turn on async threads | **1 singleton `Arc<MemoryStore>`**, 4 MB cache cap |

---

## 2. Subsystem Technical Specifications

### 2.1 Core Hub & CodeAir (`src-tauri/src/`)

#### A. Shared Singleton `MemoryStore` + Non-Blocking DB Access (`P0`)
- **Files**: `src-tauri/src/memory_store.rs`, `src-tauri/src/state.rs`, `src-tauri/src/tools/mod.rs`, `src-tauri/src/tools/fs_tools.rs`, `src-tauri/src/jobs.rs`, `src-tauri/src/checkpoints.rs`, `src-tauri/src/mcp_resources.rs`.
- **Design**:
  - Store `pub memory_store: Arc<MemoryStore>` (or `OnceLock<Arc<MemoryStore>>` fallback for CLI/tests) on `AppState`, initialized once at boot so `SCHEMA_SQL` runs once per process.
  - Add low-RAM SQLite PRAGMAs on open: `PRAGMA cache_size = -4000;` (4 MB cap), `PRAGMA mmap_size = 0;` (no virtual memory mapping bloat on 4 GB Windows), `PRAGMA temp_store = FILE;`.
  - Wrap call sites inside async tool handlers (`tools/mod.rs:1491,1565,1606`) in `tokio::task::spawn_blocking` so SQLite never stalls the 2-thread Tokio runtime.

#### B. Hardware-Aware Adaptive Profile & Process Containment (`P0`)
- **Files**: `src-tauri/src/system_profile.rs` (new), `src-tauri/src/os_sandbox.rs`, `src-tauri/src/process_util.rs`, `src-tauri/src/lsp_bridge.rs`, `src-tauri/src/mcp_hub.rs`, `src-tauri/src/tools/shell.rs`, `src-tauri/src/jobs.rs`, `src-tauri/src/config.rs`.
- **Design**:
  - Create `SystemProfile::detect()` reading `std::thread::available_parallelism()` and Windows `GlobalMemoryStatusEx` (fallback: conservative defaults on non-Windows).
  - Define `PerfTier::{Eco, Standard}`: auto-select `Eco` when `logical_cpus <= 2 || total_ram_mb <= 8192` (overridable via `config.rs`).
  - **Windows Job Object Containment**: Attach `os_sandbox::attach_child_containment` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `BELOW_NORMAL_PRIORITY_CLASS` in `Eco` + adaptive memory cap `min(2048, total_ram_mb * 30 / 100)`) to:
    - `StdioMcpProcess::spawn` (`mcp_hub.rs`)
    - `LspClient` (`lsp_bridge.rs`)
    - `tools/shell.rs` child commands (plus 4 MB in-memory stdout/stderr cap spilling excess directly to `.airlock/cache/cmd_<sha12>.log`).
    - `jobs.rs` (replace hardcoded `Some(2048)` at `L527,990` with `profile.max_job_memory_mb()`).
  - **Eliminate Sync `taskkill.exe` in `Drop`**: Keep the `WinJobGuard` handle inside `LspClient` and `StdioMcpProcess`. Closing/terminating the Job Object handle kills the entire process tree atomically without spawning `taskkill.exe` on a Tokio worker thread.
  - **Low-Resource LSP Tuning (`lsp_bridge.rs`)**:
    - In `Eco` tier: cap `MAX_ACTIVE_LSP_SERVERS = 1` and idle reap to `120s`.
    - Pass low-resource `initializationOptions` in `LspManager::get_or_spawn`:
      - `rust-analyzer`: `{ "numThreads": 1, "cachePriming": { "enable": false }, "cargo": { "buildScripts": { "enable": false } } }`
      - `typescript-language-server`: `{ "maxTsServerMemory": 512 }`
  - **Lazy-by-Default Downstream MCPs (`config.rs`, `mcp_hub.rs`)**:
    - Change `DownstreamMcpConfig` defaults: `lazy = true`, `idle_timeout_secs = 180` (for stdio servers).
    - Add **Global Heavy-Server LRU Cap** in `McpHubManager`: in `Eco` tier, allow at most **1** resident `Heavy`/`Browser` downstream process simultaneously; before spawning a new heavy server, recycle the least-recently-used idle heavy server immediately while preserving its cached `tools/list`.

#### C. Wire `probe_search` + `SessionBlockCache` & AST Anchor Pre-Filter (`P0`/`P1`)
- **Files**: `src-tauri/src/probe_search.rs`, `src-tauri/src/tools/fs_tools.rs`, `src-tauri/src/webmcp_harness.rs`, `src-tauri/src/ast_rewrite.rs`, `src-tauri/src/semantic.rs`, `src-tauri/src/repo_map.rs`.
- **Design**:
  - **[P0]** Refactor `probe_search::CandidateDoc` to drop `content: String` during the repo walk (store only path, doc length, term frequencies, matched line numbers) and re-read only the top-`K` winning files for AST block snapping.
  - **[P0]** Wire `probe_search` into `batch_inspect` (`searches`) with a bounded `SessionBlockCache` (LRU 256 entries) inside `SessionHarnessState` (`webmcp_harness.rs`), invalidated automatically on `multi_surgical_edit` / `write_file_jailed`.
  - **[P1]** In `ast_rewrite.rs:328` (`find_matches_in_source`), extract the longest non-empty literal anchor from `pattern.parts` and return early if `!source.contains(anchor)` before invoking `SourceAstContext::build`. Reuse `thread_local!` `tree_sitter::Parser` instances in `ast_rewrite.rs` and `semantic.rs`.
  - **[P1]** In `repo_map.rs`, add an `(mtime_ns, len, symbols)` cache invalidated by `resource_watcher.rs`, plus PageRank-style reference frequency + `git status`/`git log` recency boost.

---

### 2.2 Utility AirPacks (`plugins/scrapling`, `plugins/codebase-memory`, `plugins/greenci`, `plugins/agent-reach`)

| AirPack | Target Files | Wave | Concrete Technical Changes |
| :--- | :--- | :--- | :--- |
| **`scrapling`** | `plugins/scrapling/mcp.json`, `plugins/scrapling/skills/scrapling/SKILL.md` | **P0** | Lower `idle_timeout_secs: 300 -> 90`; set `SCRAPLING_STATE_DIR: "${PLUGIN_DIR}/.state"`; remove `browser_fetch` from `eager_tools` (keep `["make_request", "browser_fetch_once"]`); document & enforce `make_request`-first + `disable_resources: true` + optional `SCRAPLING_EXECUTABLE_PATH` (system Edge/Chrome). |
| **`codebase-memory`** | `plugins/codebase-memory/mcp.json`, `plugins/codebase-memory/skills/codebase-memory/SKILL.md` | **P0** | Add `"env": { "CBM_WORKERS": "1", "MIMALLOC_PAGE_RECLAIM_ON_FREE": "1" }` and lower `idle_timeout_secs: 180` to prevent Windows multi-worker commit spikes (keeps settled RSS ~17 MB). Document `auto_index_limit` and `.codebase-memory/graph.db.zst`. |
| **`greenci`** | `plugins/greenci/mcp.json`, `plugins/greenci/skills/greenci/SKILL.md` | **P0** | Add `"env": { "CARGO_BUILD_JOBS": "1", "RAYON_NUM_THREADS": "1", "NODE_OPTIONS": "--max-old-space-size=1024", "UV_CONCURRENT_DOWNLOADS": "2" }`; default `SKILL.md` workflow to single-job runs with `wait_seconds: 15` polling and native Windows `host: true` option for `frontend` on `<6 GB` RAM hosts. |
| **`agent-reach`** | `plugins/agent-reach/server/agent_reach_mcp.py` | **P1** | Add `CREATE_NO_WINDOW` (`0x08000000`) + process-tree termination on `TimeoutExpired` in `run_cli()`; add 5-min LRU+TTL response cache (max 32 entries); add per-channel concurrency `Semaphore`; add direct `urllib`/Jina fast-path for simple static `web` reads to avoid double-Python spawn. |
| **Plugin Runtime & Doctor** | `src-tauri/src/plugins/manifest.rs`, `src-tauri/src/plugins/doctor.rs` | **P1** | Add optional `resource_class: "light" \| "heavy" \| "browser"` and `low_ram_idle_timeout_secs` to `PluginMcpServerDef`. In `run_plugin_doctor`, audit `%USERPROFILE%\.wslconfig` for `greenci`, check `codebase-memory-mcp >= 0.9.0`, and detect local Edge/Chrome path for `scrapling`. |

---

### 2.3 Domain AirPack: NotebookAir (`plugins/airlock-notebook/`)

- **[P0] Lazy Heavy Imports & Low-RAM Semantic Guard (`server/indexer.py`, `server/notebook_mcp.py`, `server/enrichment/semantic.py`)**:
  - Defer `fitz` (PyMuPDF), `docx`, `rapidocr_onnxruntime`, `fastembed`, and `sqlite_vec` imports to first-use functions so `notebook_mcp.py` boots in <150 ms with ~25 MB RSS.
  - Respect `AIRLOCK_PERF_TIER=eco` (injected by `mcp_hub.rs`): disable local 300M-parameter embedding auto-load (`google/embeddinggemma-300m`) on `<8 GB` RAM hosts, defaulting cleanly to **FTS5 BM25 + IMRaD section weighting + query expansion** (while still permitting API-based embedders if explicitly configured).
- **[P0] Streaming Page-by-Page Indexing & Single-Worker Throttle (`server/indexer.py`, `server/enrichment/ocr.py`)**:
  - Process PDFs one page at a time, releasing page objects immediately and running periodic `gc.collect()` every 25 pages; cap OCR/index concurrency to `1` worker in `Eco` tier.
- **[P1] Virtualized Reader & Disk WebP Page Cache (`ui/app.js`, `server/renderer.py`)**:
  - Encode rendered pages as bounded WebP cached on disk (LRU cap) instead of unbounded PNGs, and mount only visible pages ±1 in `ui/app.js`.

---

### 2.4 Domain AirPack: ImageAir (`plugins/airlock-image/`)

- **[P0] 2-Tier WebP Thumbnail Pyramid + `draft()` / `reduce()` Decode (`server/library.py`, `server/contact_sheet.py`, `server/processor.py`)**:
  - Add a `256px` WebP Q=78 cache tier alongside the existing `512px` tier in `library.py`.
  - Refactor `contact_sheet.py` (`L155-157, 228-230, 276-278, 394-396`) to load from the `256px` cached thumbnail (or `im.draft("RGB", size)` / `im.reduce()` on cache miss) onto an **RGB** canvas (RGBA only if transparency is explicitly required), eliminating the ~112 MB/tile peak.
  - Remove the redundant `img.copy()` in `processor.py:_resize_aspect_lock` (`L86-89`) when `img` is owned locally.
- **[P0] Stop Base64 Gallery IPC + Virtualized Grid with LRU Eviction (`ui/app.js`, `ui/styles.css`)**:
  - Stop requesting `include_base64: true` for gallery tiles (reserve base64 strictly for MCP VLM calls); serve disk thumbnails via local asset URL with `<img loading="lazy" decoding="async">`.
  - Cap `state.thumbs` to a 150-entry LRU cache and virtualize grid rows via `IntersectionObserver`.
- **[P1] Zero-Decode AI Metadata Harvester (`server/ingest.py`, `server/db.py`, `server/prompt_studio.py`)**:
  - Parse ComfyUI (`prompt`/`workflow`), A1111/Forge (`parameters`), NovelAI, and EXIF/XMP chunks from file headers **without calling `img.load()`** (<1 ms/file), indexing structured prompt/model/seed fields into SQLite FTS5 with 1-click import into Prompt Studio.
- **[P1] Dual-Hash MIH Dedup & OKLCH Palette Search (`server/library.py`, `server/ingest.py`, `server/db.py`, `server/bible.py`)**:
  - Index 64-bit `dHash`/`pHash` via 4×16-bit Multi-Index Hashing prefix columns in SQLite (<20 ms dedup at 10k images).
  - Extract 5 dominant colors from `32×32` `Quantize.MEDIANCUT` → OKLCH `(L, C, H)` for mood search and automated `Canon Anchor` palette drift checks.
- **[P2] Non-Destructive Edit Recipes & Header-Only Hygiene (`server/processor.py`, `server/versions.py`, `server/hygiene.py`)**:
  - Store edit chains as JSON recipes materialized lazily on export; add container-level EXIF/chunk stripping fast-path in `hygiene.py`.

---

### 2.5 AirLock Desktop Shell, Pack Host & Adaptive Eco Mode (`src/`, `design-system/`, `src-tauri/src/state.rs`)

- **[P0] Adaptive "Eco / Celeron Mode" End-to-End (`src-tauri/src/system_profile.rs`, `src/effects.ts`, `design-system/airlock/tokens.css`, `src/styles/01-base-shell.css`)**:
  - Expose `perf_tier: "eco" | "standard"` in `DashboardSnapshot` and propagate it into `ResolvedAppearancePayload` (`effects.ts`) so both the main shell and every Pack iframe receive `data-perf-tier="eco"`.
  - In `Eco` mode: disable `backdrop-filter`, collapse multi-layer `box-shadow` tokens to 1px borders, and disable ambient pulse animations.
- **[P0] Compositor-Only Micro-Animations (`src/styles/01-base-shell.css:140,972`, `plugins/airlock-notebook/ui/styles.css:1203`)**:
  - Replace `box-shadow` (`live-dot-pulse`, `nb-dot-pulse`) and `background-position` (`stream-sweep`) keyframes with pseudo-element `transform` + `opacity` animations (paused on `document.hidden` and disabled in `Eco` mode).
- **[P0] Pack Host Iframe Hibernation & Visibility Suspension (`src/views/pack-host.ts`)**:
  - When switching away from a Pack tab (or when the desktop window is minimized/hidden in `Eco` mode), send `postMessage({ type: "airlock:suspend" })` so the active pack can persist transient UI state to `sessionStorage`, then explicitly unload `activeIframe.src = "about:blank"` and detach it so WebView2 immediately reclaims its JS heap and decoded bitmaps.
- **[P1] Delta Events, `content-visibility: auto`, & Lazy View Mounting (`src-tauri/src/state.rs`, `src/views/memory-ledger.ts`, `src/views/audit.ts`, `index.html`)**:
  - Split `AppState::emit_dashboard()` into initial hydration + throttled (250–500 ms) delta events (`airlock:audit-delta`, `airlock:traffic-delta`, `airlock:status-delta`).
  - Add `content-visibility: auto; contain-intrinsic-size: auto 72px;` to ledger/audit/plugin rows.
- **[P2] Unified Cross-Pack Command Palette (`Ctrl+K`) (`src/views/pack-host.ts`, `src/views/handoff-modal.ts`, `src/main.ts`)**:
  - Build on existing `CommandPaletteAction` and native `<dialog>` / Popover API so cross-pack actions execute without mounting target pack iframes first.

---

## 3. Phased Execution Plan (Wave P0 — Ready for Implementation)

Wave P0 is decomposed into **4 independent, low-risk, verifiable batches** (executing 1 batch per turn per `airlock-blueprint-workflow` Stage 4):

| Batch | Focus | Target Files | Verification Gate |
| :--- | :--- | :--- | :--- |
| **P0-A** | **AirPack Configs & Low-RAM Safeguards** (Zero-risk quick win) | `plugins/scrapling/mcp.json`, `plugins/scrapling/skills/scrapling/SKILL.md`, `plugins/codebase-memory/mcp.json`, `plugins/greenci/mcp.json`, `plugins/greenci/skills/greenci/SKILL.md` | `npm run pack:e2e` + JSON schema validation |
| **P0-B** | **ImageAir & NotebookAir Low-RAM Engine** | `plugins/airlock-image/server/{library,contact_sheet,processor}.py`, `plugins/airlock-image/ui/app.js`, `plugins/airlock-notebook/server/{indexer,notebook_mcp,enrichment/semantic}.py` | `pytest` in `plugins/airlock-image` & `plugins/airlock-notebook` + `npm run pack:e2e` |
| **P0-C** | **Rust Core Hub: Singleton MemoryStore, SystemProfile, Job Objects, Low-RAM LSP & Heavy-Server LRU** | `src-tauri/src/{system_profile.rs,memory_store.rs,state.rs,config.rs,mcp_hub.rs,lsp_bridge.rs,tools/mod.rs,tools/shell.rs,jobs.rs}` | `cargo check` (light) / GitHub Actions CI (`gh run watch`) for full `cargo test` & `clippy` |
| **P0-D** | **Desktop Shell Eco Mode, Compositor Animations & Pack Iframe Hibernation** | `src/effects.ts`, `src/views/pack-host.ts`, `src/styles/01-base-shell.css`, `design-system/airlock/tokens.css`, `plugins/airlock-notebook/ui/styles.css` | `npm run typecheck`, `npm test`, `npm run ui:audit` (0 console/page/overflow errors) |

> **Hardware Discipline Reminder**: Per `GEMINI.md`, heavy Rust/Tauri builds (`cargo test`, `cargo clippy`, release builds) will be offloaded to GitHub Actions CI (`gh run watch`) rather than compiling heavily on the Celeron N4000, while Python `pytest`, `npm run typecheck`, `npm test`, `npm run pack:e2e`, and `npm run ui:audit` run locally as fast verification gates.
