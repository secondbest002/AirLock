# Blueprint 24 — WebMCP Domain Packs, Isolated Runtime Lifecycle & NotebookAir (Academic SOTA Pilot)

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.6.1` (post BP-23 `McpToolSurface`, `plugins/airlock-notebook/` baseline)
- **Series Position:** Wave 6 (Builds on BP-04 Plugins/Skills, BP-19 Plugin Security Scanner, BP-23 `McpToolSurface`)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `migration`, `tdd-red-green`, `verify-and-stop`
- **Status:** Draft Architecture (Ready for Phased Implementation in Antigravity)

---

## 1. Executive Summary, Vision & Explicit Non-Goals

AirLock evolves from a single-purpose coding MCP bridge into a **Thin-Core + Modular Domain Packs** AI workbench (`AirLock Code`, `NotebookAir`, and future packs such as `ImageAir`). Each pack deepens tools, skills, and dashboard UX for a specific domain while remaining **AI-first** (optimized for Gemini WebMCP Task Mode and Local Agent) and **zero-bloat** (installable/purgeable on demand).

This blueprint defines three orthogonal platform pillars plus **NotebookAir** (tailored for academic research and S1 thesis / *skripsi* workflows) as the reference pilot:

1. **Pillar 1 — WebMCP Domain Packs (`?pack=<id>`):** Orthogonal domain scoping alongside `profile`, `mode`, and `surface` so a connector URL like `?profile=compact&mode=task&pack=notebook` exposes only domain-relevant built-ins, pack MCP tools, pack skills, and domain-tailored `initialize` instructions.
2. **Pillar 2 — Isolated Runtime, Modular Extras & True Purge:** Moves plugin `.venv` and ML model caches out of `install_dir` into jailed `<data_dir>/plugin-runtimes/<id>/` and `<data_dir>/plugin-caches/<id>/` directories, enabling 3-state lifecycle (**Active** / **Paused** / **Purged**) and selective `uv` optional extras with accurate disk reporting.
3. **Pillar 3 — Sandboxed Micro-UI Host (`airlock-pack://`):** Hosts per-pack interactive dashboards inside `<iframe sandbox="allow-scripts">` via a custom Tauri URI scheme and a namespace-pinned `postMessage` bridge (`invoke_pack_tool`) with automatic `src/tokens.css` theme sync.
4. **Reference Pilot — NotebookAir Academic SOTA:** Upgrades `plugins/airlock-notebook/` into a Core Lite (`<150 MB`, zero PyTorch) + purgeable Heavy Extra (`docling`, `bge-m3`, `bge-reranker-v2-m3`) academic engine with **8 compound MCP tools**, **7 `SKILL.md` playbooks**, provenance-first SQLite citation grounding, and a dedicated dashboard UI.

### Explicit Non-Goals (Lean Guardrails)
- **No separate desktop binaries** per pack (`NotebookAir.exe`, `ImageAir.exe`); all packs run inside the single thin Tauri/Rust AirLock core.
- **No PyTorch bundled in Core Lite (`<150 MB`)** and no implicit network downloads during MCP stdio cold starts.
- **No `window.__TAURI__` exposure** or arbitrary built-in tool invocation from pack iframes; UI-to-backend calls are strictly namespace-pinned to the owning plugin's MCP tools.
- **No breaking changes to existing WebMCP URLs or `~/.smart-tauri-hub/` configs:** omitting `?pack=` defaults to `None` (full backward compatibility), and all new `serde` config fields use `#[serde(default)]`.

---

## 2. Pillar 1 — WebMCP Domain Pack Filtering (`?pack=<id>`)

Mirrors Blueprint 23's `McpToolSurface` pipeline so `pack` filtering is enforced from a **single `PackPolicy` resolver** across all 5 discovery and execution surfaces.

### 2.1 Exact Backend Seams

| File | Target Symbols / Lines | Concrete Changes |
| :--- | :--- | :--- |
| `src-tauri/src/config.rs` | `AppConfig` (L279, L351–L355), `DownstreamMcpConfig` (L204, L222) | Add `#[serde(default)] pub webmcp_default_pack: Option<String>` to `AppConfig` and `#[serde(default)] pub pack_id: Option<String>` to `DownstreamMcpConfig` (auto-populated from `InstalledPluginRecord.pack_id` during materialization). |
| `src-tauri/src/mcp_server/auth.rs` | `TokenQuery` (L12–L18), `extract_tool_surface` (L56–L72), `build_safe_resource_query` | Add `pub(crate) pack: Option<String>` to `TokenQuery` and `extract_tool_pack(headers, query, default_pack)` reading `?pack=<id>` or `x-airlock-pack`. Preserve `pack` in RFC 9728 OAuth protected-resource query metadata. |
| `src-tauri/src/mcp_server/mod.rs` | `build_router` CORS `allow_headers` (L108–L120) | Add `HeaderName::from_static("x-airlock-pack")`. |
| `src-tauri/src/mcp_server/http.rs` | `process_mcp_post` (L376–L410), `process_mcp_get` (L144) | Extract `tool_pack`, attach to `RpcRequestContext`, and append `pack: <id>` to Live Monitor `note_parts`. |
| `src-tauri/src/mcp_server/rpc.rs` | `RpcRequestContext<'a>` (L10–L18), `build_effective_tools_list` (L60–L118), `build_mcp_initialize_instructions` (L120–L250), `build_skills_rpc_list` (L252–L276), `tools/call` gate (L704–L742) | 1. Add `pub tool_pack: Option<&'a str>` to `RpcRequestContext`.<br>2. Resolve a unified `PackPolicy`: when `tool_pack == Some("notebook")` (or any declared non-code pack), filter built-ins to the pack's `builtin_allowlist` (default for non-code packs: `list_workspaces`, `list_skills`, `load_skill`, `read_skill_resource`, `delegate_local_agent`, `session_checkpoint`, `memory_ops` — hiding `multi_surgical_edit`, `lsp_query`, `git_ops`, `run_command`), and filter `cfgs` to downstream servers matching `pack_id`.<br>3. Enforce the identical `PackPolicy` inside `tools/call` (L704–L742) and `exec_discover_tools` so excluded coding tools return `-32602` / pack-scope error even if cached by Gemini Web.<br>4. Branch `build_mcp_initialize_instructions` (L120) so non-code packs emit concise domain-appropriate instructions (instead of coding-only `multi_surgical_edit` rules).<br>5. Filter `build_skills_rpc_list` (L252) and `src-tauri/src/tools/fs_tools.rs::exec_list_skills` (L2446) to return pack skills + workspace skills when `tool_pack` is active. |
| `src/presets.ts` | Connector URL builder (L78–L82) | Emit pack-scoped WebMCP URLs (e.g., `${remoteBase}/mcp?profile=compact&mode=task&pack=notebook`) alongside existing Code/Audit/Core presets. |

### 2.2 Pack Resolution Semantics
- `pack=None` or `pack="code"`: preserves existing coding built-ins; `pack="code"` optionally excludes non-code packs (e.g., `notebook`) to keep coding sessions token-lean.
- `pack="<id>"` (e.g., `notebook`): resolves against installed & enabled plugins declaring `manifest.pack.id == "<id>"`. If no enabled plugin matches, return an actionable diagnostic in `initialize` instructions without crashing the session.

---

## 3. Pillar 2 — Isolated Runtime, Modular Extras & True Purge

### 3.1 Extended Manifest & State Schema (`src-tauri/src/plugins.rs`)
Extend `PluginManifest` (L97–L110), `InstalledPluginRecord` (L139–L171), and `PluginSummary` (L174–L193) with `#[serde(default)]` optional blocks:

```json
{
  "name": "airlock-notebook",
  "version": "0.2.0",
  "pack": {
    "id": "notebook",
    "display_name": "NotebookAir",
    "builtin_allowlist": [
      "list_workspaces",
      "list_skills",
      "load_skill",
      "read_skill_resource",
      "delegate_local_agent",
      "session_checkpoint",
      "memory_ops"
    ]
  },
  "runtime": {
    "kind": "uv",
    "project_dir": ".",
    "python": "3.12",
    "cache_env_vars": ["HF_HOME", "FASTEMBED_CACHE_PATH", "DOCLING_SERVE_ARTIFACTS_PATH"],
    "extras": [
      { "id": "heavy-layout", "label": "Deep PDF Layout (Docling)", "est_mb": 1800 },
      { "id": "heavy-semantic", "label": "Multilingual SOTA Retrieval (BGE-M3)", "est_mb": 2200 },
      { "id": "heavy-math", "label": "Inline LaTeX OCR (Marker)", "est_mb": 2800 },
      { "id": "zotero", "label": "Zotero & BibTeX Sync", "est_mb": 15 }
    ]
  },
  "ui": {
    "entry": "ui/index.html",
    "title": "NotebookAir",
    "icon": "book-open",
    "nav_group": "apps"
  }
}
```

### 3.2 Directory Isolation & Windows Safety
To solve the critical gap in `uninstall_plugin` (`plugins.rs` L1366–L1382, which only deletes `owned_files` and leaves `.venv`/caches orphaned):
- **Runtime dir:** `<data_dir>/plugin-runtimes/<plugin_id>/.venv` injected via `UV_PROJECT_ENVIRONMENT`.
- **Model/artifact cache dir:** `<data_dir>/plugin-caches/<plugin_id>/` injected into every declared `cache_env_vars` (`HF_HOME`, `FASTEMBED_CACHE_PATH`, `DOCLING_SERVE_ARTIFACTS_PATH`) plus `HF_HUB_DISABLE_SYMLINKS_WARNING=1` on Windows.
- **Deterministic MCP Spawn (`materialize_plugin_mcp_configs`, L503):** Run `uv run --no-sync --project "${PLUGIN_DIR}" python ...` so stdio startup never triggers blocking network downloads.
- **Explicit Async Sync (`sync_plugin_runtime`):** Runs `uv sync --project <dir> --python 3.12 [--extra <id>...]` as a background job (with Windows `CREATE_NO_WINDOW` `0x08000000` and `kill_pid_tree` on cancel/timeout), streaming progress to UI.
- **3-State Lifecycle & True Purge:**
  1. **Active:** MCP server available (`lazy: true`), skills & UI tab visible.
  2. **Paused (`toggle_plugin(enabled=false)`, L1218):** Stops MCP server (`mcp_hub.remove_server`), hides skills/UI tab, keeps `.venv` & caches for 1-second resume.
  3. **Purge Runtime (`purge_plugin_runtime`):** Stops MCP server if running, deletes `<data_dir>/plugin-runtimes/<plugin_id>/` and `<data_dir>/plugin-caches/<plugin_id>/` (optionally keeping user workspace indexes), and resets `runtime_status = "not_provisioned"`. `uninstall_plugin` accepts `purge_runtime: Option<bool>` (default `true`).

### 3.3 New Tauri Commands & Plugins UI
- Register in `src-tauri/src/commands/plugins.rs` and `src-tauri/src/main.rs` (L292–L307):
  - `sync_plugin_runtime(plugin_id, extras: Vec<String>)`
  - `get_plugin_disk_usage(plugin_id)` → `{ runtime_bytes, cache_bytes, total_bytes }`
  - `purge_plugin_runtime(plugin_id, include_caches: bool)`
  - Extend `uninstall_plugin(plugin_id, purge_runtime: Option<bool>)`
- Update `src/views/plugins.ts` (`renderPluginsTable`, L269–L410) using safe DOM APIs (zero `innerHTML`): add disk-usage badge, **Extras** modal (checkboxes with size estimates + apply/sync), **Purge Runtime** button, and **Open App** button.

---

## 4. Pillar 3 — Sandboxed Micro-UI Host (`airlock-pack://`)

### 4.1 Tauri Custom Protocol & CSP Hardening
- **`src-tauri/tauri.conf.json` (L26):** Extend `app.security.csp` to allow pack iframes on Windows WebView2 and macOS/Linux:
  ```
  frame-src 'self' airlock-pack: http://airlock-pack.localhost https://airlock-pack.localhost;
  ```
- **`src-tauri/src/main.rs` (L48–L59):** Register `.register_uri_scheme_protocol("airlock-pack", ...)`:
  - Resolves `airlock-pack://<plugin_id>/<rel_path>` strictly jailed under `<plugins_dir>/<plugin_id>/<ui_root>/` using canonical path-traversal checks (rejecting `..`, symlinks escaping root, and disabled plugins).
  - Sets explicit `Content-Type` and strict per-response CSP: `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'none';`.

### 4.2 Namespace-Pinned Tool Bridge (`invoke_pack_tool`)
- Add `invoke_pack_tool(plugin_id: String, tool_name: String, args: Value)` in `src-tauri/src/commands/plugins.rs` (registered in `main.rs`).
- **Mandatory Security Invariant:** Verify that `plugin_id` is installed + enabled AND that `tool_name` belongs to an MCP server whose `DownstreamMcpConfig.plugin_id == Some(plugin_id)`. Never permit pack UIs to invoke core built-ins (`run_command`, `write_file_jailed`) or other plugins' tools. Apply existing workspace guardrail / HITL rules.

### 4.3 Frontend Host, Sidebar `Apps` & Theme Sync
- **`index.html` & `src/dom.ts`:** Add dynamic `#rail-apps-section` below `.rail-nav` and a reusable `#panel-pack-host.view-panel` container; integrate `data-tab="pack:<id>"` with `switchTab` (L124–L160) and `syncRailIndicator`.
- **`src/main.ts` (`renderSnapshot` L112, `buildPaletteActions` L214):** Render enabled UI-capable packs in `#rail-apps-section` and Command Palette. Mount `<iframe sandbox="allow-scripts">` (opaque `null` origin—no `allow-same-origin`).
- **Secure `postMessage` Handshake:** Generate a per-mount random `nonce`; validate `event.source === iframe.contentWindow && event.data?.nonce === activeNonce` before dispatching `invoke_pack_tool` or returning `get_pack_meta` (e.g., ready-to-copy WebMCP URL).
- **Live Theme Sync (`src/tokens.css` & `src/effects.ts`):** On iframe `load` and inside `applyAppearanceToDocument` (L66–L80), post `{ type: "airlock:theme", nonce, colorScheme, density, cssVars }` so pack UIs inherit AirLock's exact dark/light palette, fonts, and density automatically.

---

## 5. Reference Pilot — NotebookAir (Academic & S1 *Skripsi* SOTA)

### 5.1 Layered Dependency Tiers (`plugins/airlock-notebook/pyproject.toml`)
- **Core Lite (`<150 MB` venv, Python 3.12, zero PyTorch):**
  - Parsing/OCR: `pymupdf>=2.0` (`pymupdf4llm`), `pdfplumber`, `rapidocr-onnxruntime` (replaces manual Tesseract Windows install), `python-docx`, `Pillow`.
  - Retrieval/Rerank: `sqlite-vec`, `fastembed` (`paraphrase-multilingual-MiniLM-L12-v2` ONNX, EN+ID), `flashrank` (`ms-marco-MultiBERT-L-12` ONNX, ~150 MB).
  - Bibliography: `bibtexparser`.
  - *Licensing Note:* If AirLock is distributed commercially without an Artifex license, omit `pymupdf-layout` (PolyForm Noncommercial) and use `pdfplumber` + heuristic 2-column splitting in Lite.
- **Optional Purgeable Heavy Extras:**
  - `heavy-layout`: `docling` (MIT, `TableFormer` + `HybridChunker` + native `bbox`/`charspan`; `do_formula_enrichment` opt-in per document).
  - `heavy-semantic`: `BAAI/bge-m3` + `BAAI/bge-reranker-v2-m3` (Apache 2.0, EN+ID SOTA).
  - `heavy-math`: optional `marker-pdf` for inline LaTeX OCR.
  - **Windows CPU vs. CUDA:** Define `heavy-cpu` and `heavy-cuda` variants using `[[tool.uv.index]]` + `[tool.uv.sources]` with `marker = "sys_platform == 'win32'"` so Windows users without NVIDIA GPUs stay on clean CPU wheels.

### 5.2 Provenance-First SQLite Schema & Chunking
- Upgrade `plugins/airlock-notebook/server/db.py` with `chunk_provenance`:
  `(chunk_id, doc_id, bibtex_key, section_path, page_no, bbox_json, char_start, char_end, sha256)`.
- Normalize headings into bilingual IMRaD / *skripsi* taxonomy (`Abstrak/Abstract`, `BAB I/Introduction`, `BAB II/Literature Review`, `BAB III/Method`, `BAB IV/Results`, `BAB V/Conclusion`) and isolate `Daftar Pustaka/References` in a dedicated table.
- Prepend deterministic contextual breadcrumbs (`[CiteKey | Section | Page]`) to chunks before FTS5 + vector indexing (zero LLM inference cost).

### 5.3 Compact 8-Tool Compound MCP Surface (WebMCP 12s Soft Ceiling)
Consolidate baseline tools (`notebook_outline`, `notebook_read_pages`, `notebook_render_page` → `notebook_read`) and expand to **8 compound tools** aligned with `io.modelcontextprotocol/tasks` (auto-returning `{ status: "working", job_id, poll_after_s }` whenever work exceeds 12s):

| Tool | Modes / Actions | Purpose |
| :--- | :--- | :--- |
| `notebook_sync` | `local_pdf` \| `zotero` \| `doi` (`ocr_fallback`) | Incremental SHA-256 ingest, layout/provenance indexing, CrossRef/OpenAlex metadata + retraction flags. |
| `notebook_search` | `scope` (`local` \| `scholarly` \| `both`), `preview: true` | Unified hybrid BM25 + vector + rerank search & online OpenAlex/CrossRef/arXiv discovery with count/sample preview. |
| `notebook_read` | `outline` \| `pages` \| `render_page` \| `annotations` | Single read primitive for TOC, page text, bounded-DPI crops (from `bbox_json`), and Zotero highlights. |
| `notebook_bib` | `verify` \| `resolve` \| `upsert` \| `export` | Two-stage deterministic DOI/metadata/retraction cascade (Local `.bib` → CrossRef → OpenAlex) + canonical BBT citekeys. |
| `notebook_matrix` | `propose_schema` \| `extract` \| `query_gaps` | Two-phase screened extraction across 10–50 papers writing page-anchored cells to `matrix.csv`/`.md`; returns compact gap summary. |
| `notebook_ledger` | `record` \| `query` \| `audit_draft` | Maintains `ledger.jsonl` (`claim_id` → `[CiteKey, hal. N]` + verbatim quote); deterministic Levenshtein ($\ge 0.90$) quote & citation coverage gate. |
| `notebook_doc` | `read` \| `write_section` \| `check_consistency` \| `compile` | `BAB I–V` Markdown authoring with `[@citekey]`, cross-chapter consistency checks (acronyms, table/figure refs, RQ↔Conclusion), Pandoc `--citeproc` export (`.docx`/`.tex`/`.pdf`). |
| `notebook_job` | `status` \| `cancel` \| `state` | Background job polling + compact `<300`-token `research_state.json` for instant session recovery. |

### 5.4 Seven `SKILL.md` Playbooks (Progressive Disclosure)
- **Upgraded (3):** `research-notebook-qa` (PaperQA2-style RCS Q&A), `pdf-visual-inspector` (via `notebook_read(view="render_page")`), `academic-fact-check` (chains `notebook_bib(verify)` + `notebook_ledger(audit_draft)`).
- **New (4):** `literature-matrix-gap` (Elicit-style 3–5 paper pilot → user approval → async matrix), `claim-evidence-ledger` (ledger-first claim logging with stance tracking), `thesis-chapter-drafter` (outline approval → verified-claims-only drafting → immediate audit), `bibliography-csl-export` (Zotero/BBT sync + APA-ID/IEEE Pandoc compile).

### 5.5 NotebookAir Reference Micro-UI (`plugins/airlock-notebook/ui/`)
Lightweight vanilla HTML/CSS/JS bundle communicating strictly via `postMessage` → `invoke_pack_tool`:
- **Header:** Active workspace selector + **1-Click Copy WebMCP URL** (`?profile=compact&mode=task&pack=notebook`).
- **Corpus Tab:** Indexed PDFs/DOCX, parser tier used (`Lite` vs `Docling`), retraction badges, and manual `Sync` button.
- **Evidence & Matrix Tab:** Live `research_state.json` counters (verified claims %, unverified flags, matrix completion) with 1-click PDF crop preview.

---

## 6. Phased Implementation Plan & Verification Gates

Execute strictly one phase per Antigravity / WebMCP milestone, running verification after each phase:

1. **Phase 1 — WebMCP Pack Filtering (`?pack=<id>`):**
   - `config.rs`, `mcp_server/{auth,mod,http,rpc}.rs`, `tools/fs_tools.rs`, `src/presets.ts`.
   - *Acceptance:* Unit tests prove `?pack=notebook` hides coding tools (`multi_surgical_edit`, `lsp_query`, `git_ops`, `run_command`) in `tools/list`, blocks them in `tools/call`, filters `list_skills`, and preserves 100% backward compatibility when `pack` is omitted.
2. **Phase 2 — Isolated Runtime, Extras & True Purge:**
   - `plugins.rs`, `commands/plugins.rs`, `main.rs`, `src/views/plugins.ts`, `plugins/airlock-notebook/{plugin.json,mcp.json}`.
   - *Acceptance:* `sync_plugin_runtime` installs into `<data_dir>/plugin-runtimes/<id>/.venv`; `get_plugin_disk_usage` reports accurate byte totals; `purge_plugin_runtime` reclaims `.venv` & caches without touching user workspace files; `toggle_plugin(false)` preserves `.venv` for fast resume.
3. **Phase 3 — Sandboxed Micro-UI Host (`airlock-pack://`):**
   - `tauri.conf.json`, `main.rs`, `commands/plugins.rs`, `index.html`, `src/{dom,main,effects}.ts`.
   - *Acceptance:* Custom protocol rejects path traversal (`../`) and disabled plugins; `invoke_pack_tool` rejects cross-plugin or built-in tool calls; theme/density changes propagate live to iframe; sidebar `Apps` group updates dynamically on toggle/uninstall.
4. **Phase 4 — NotebookAir SOTA Upgrade & Reference UI:**
   - `plugins/airlock-notebook/` (`pyproject.toml`, `server/{db,indexer,notebook_mcp}.py`, new `bib`/`matrix`/`ledger`/`doc` modules, 7 `SKILL.md` playbooks, `ui/index.html`).
   - *Acceptance:* Core Lite venv `<150 MB` passes `pytest` without PyTorch; quote-substring gate catches fabricated quotes/DOIs; `notebook_job` returns `<300`-token `research_state.json`; Micro-UI loads inside AirLock dashboard and invokes `notebook_*` tools via bridge.

### Mandatory Verification Commands (Windows GNU Toolchain)
```powershell
cd D:\tauri-mcp-hub\src-tauri
cargo test
cd D:\tauri-mcp-hub
npm run typecheck
npm test
npm run build
uv run --project plugins/airlock-notebook pytest -v plugins/airlock-notebook/server/tests
```
