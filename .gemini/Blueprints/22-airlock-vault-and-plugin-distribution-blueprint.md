# Blueprint 22 — Airlock Vault & Decoupled Plugin/Skill Distribution Ecosystem

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v1.0.0` (`src-tauri/src/plugins/{mod,manifest,install,doctor,runtime,pack_ui}.rs`, `src-tauri/src/commands/plugins.rs`, `src-tauri/src/config.rs`, `src-tauri/src/skills.rs`, `src/views/plugins.ts`, `src/views/plugin-security.ts`)
- **Distribution Model:** Public GitHub — Decoupled Registry Vault (`airlock-vault`) + Multi-Repo Heavy Plugins (`airlock-notebook`, `airlock-image`) + Curated Upstream References
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `migration`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Architecture (Ready for Phased Implementation)

---

## 1. Executive Summary & Long-Term Design Goals

Currently, heavy domain packs (`plugins/airlock-notebook`, `plugins/airlock-image`) and utility plugins (`agent-reach`, `scrapling`, `greenci`, `codebase-memory`) live directly inside the `tauri-mcp-hub` core repository. While convenient during early prototyping, bundling plugins into the host repository creates release coupling, slows CI/Windows builds, and prevents users from installing only what they need and receiving independent plugin/skill updates.

Blueprint 22 establishes a production-grade, long-term **Vault & Plugin Distribution Ecosystem** with zero custom backend servers (100% static GitHub + Git + HTTPS) and zero new heavy Rust crate dependencies (reusing `reqwest 0.12`, `sha2`, `serde_json`, and `tokio` already in `Cargo.toml`):

1. **Three-Layer Separation of Concerns:**
   - **Source of Truth (Git Repos):** Dedicated public repositories for heavy plugins (`airlock-notebook`, `airlock-image`) and upstream third-party plugins, plus a lightweight `airlock-vault` repo hosting pruned skills grouped as *skill-only plugins*.
   - **Discovery & Compatibility Registry (`airlock-vault/registry.json`):** A versioned, CI-validated JSON catalog pinned to immutable Git tags and 40-char commit SHAs, fetched via HTTPS with `ETag`/`If-None-Match` caching.
   - **Transactional Local Lifecycle Engine (`src-tauri/src/plugins/`):** Host-compatibility gating, `subdir`-aware updates, Windows-safe process draining, atomic directory swap with automatic rollback, and strict isolation of code vs. multi-GB caches vs. workspace user data.

### Explicit Non-Goals
- **No Mutable `main`-Branch Auto-Pull:** Production Vault entries never track floating branches; every release is pinned to an immutable `git_tag` + `commit_sha`.
- **No Silent Auto-Execution of Untrusted Code:** Executable MCP servers and Pack UIs default to *Notify + Diff Preview + Security Scan* before applying updates.
- **No Separate Skill Package Manager:** Pruned skills reuse the existing plugin engine as *skill-only packs* (`plugin.json` + `skills/`, no `mcp.json`), leveraging existing `selected_skills`, `plugin_scanner`, and toggle/uninstall flows.

---

## 2. Repository Topology & Ownership Model

| Repository (Public GitHub) | Role | Contents | Release Cadence |
| :--- | :--- | :--- | :--- |
| **`tauri-mcp-hub`** *(Core Host)* | Desktop/Headless Airlock binary, MCP Aggregator, Pack UI Host, Vault Engine | Rust backend, Vite/TS UI, `default_vault_url`, mock pack CI fixture | Host SemVer (`v1.x.y`), bumps `PACK_API_VERSION` only on breaking Pack UI/bridge changes |
| **`airlock-vault`** *(Registry + Skill Packs)* | Public catalog index + lightweight pruned skill packs | `registry.json` (v1), `packs/skills-*/`, `.github/workflows/validate-registry.yml` | Updated via automated PRs on plugin tag push or direct skill-pack PRs |
| **`airlock-notebook`** *(First-Party Pack)* | Academic corpus, grounded retrieval, claim ledger | `plugin.json`, `mcp.json`, Python `uv` server, Pack UI, `pytest` suite, release workflow | Independent SemVer tags (`v0.2.0`, `v0.3.0`, ...) |
| **`airlock-image`** *(First-Party Pack)* | Visual asset library, prompt studio, contact sheets | `plugin.json`, `mcp.json`, Python `uv` server, Pack UI, `pytest` suite, release workflow | Independent SemVer tags (`v0.1.0`, `v0.2.0`, ...) |
| **Upstream / Wrapper Repos** (`agent-reach`, `scrapling`, `greenci`, `codebase-memory`) | Utility MCP plugins & companion skills | Referenced in `registry.json` with `maintainer_tier: "curated-upstream"` and explicit `LICENSE` attribution | Tracked via pinned upstream/wrapper tags |

### Multi-Vault Extensibility
`AppConfig` stores `vault_sources: Vec<VaultSourceConfig>` rather than a single hardcoded URL. Airlock ships with `airlock-official` pre-configured, while allowing users to add extra public (or future private) vaults without schema refactoring.

---

## 3. Contracts & Data Schemas

### 3.1 `registry.json` Schema (v1)
Hosted at `https://raw.githubusercontent.com/<owner>/airlock-vault/main/registry.json` (fetched with `ETag` / `If-None-Match`):

```json
{
  "schema_version": 1,
  "vault_id": "airlock-official",
  "display_name": "Airlock Official Vault",
  "updated_at": "2026-12-17T00:00:00Z",
  "entries": [
    {
      "id": "airlock-image",
      "kind": "pack",
      "maintainer_tier": "first-party",
      "name": "ImageAir",
      "description": "Visual asset library, prompt studio, and multi-generator workflows.",
      "license": "MIT",
      "tags": ["image", "assets", "prompt", "mcp"],
      "source": {
        "type": "git",
        "repo_url": "https://github.com/<owner>/airlock-image.git",
        "subdir": null,
        "git_tag": "v0.1.0",
        "commit_sha": "0123456789abcdef0123456789abcdef01234567",
        "archive_url": null,
        "archive_sha256": null
      },
      "compatibility": {
        "min_airlock_version": "1.0.0",
        "pack_api_version": 1
      },
      "update_policy_default": "notify",
      "est_disk_mb": 45
    },
    {
      "id": "skills-core-engineering",
      "kind": "skill-pack",
      "maintainer_tier": "first-party",
      "name": "Core Engineering Skills",
      "description": "Curated pruned skills for TDD, surgical patching, safe refactoring, and verification.",
      "license": "MIT",
      "tags": ["skills", "engineering", "tdd"],
      "source": {
        "type": "git",
        "repo_url": "https://github.com/<owner>/airlock-vault.git",
        "subdir": "packs/skills-core-engineering",
        "git_tag": "skills-core-v1.0.0",
        "commit_sha": "fedcba9876543210fedcba9876543210fedcba98"
      },
      "compatibility": {
        "min_airlock_version": "1.0.0",
        "pack_api_version": null
      },
      "update_policy_default": "auto",
      "est_disk_mb": 1
    }
  ]
}
```

> **Future-Proofing (`archive_url` + `archive_sha256`):** Optional fields reserved in v1 so public GitHub Release tarballs can be supported in v1.1 for users on machines without `git` installed.

### 3.2 Host-Plugin Compatibility Contract (`src-tauri/src/plugins/manifest.rs`)
Add backward-compatible compatibility metadata to `PluginManifest`:

```rust
pub const CURRENT_PACK_API_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginCompatibility {
    #[serde(default)]
    pub min_airlock_version: Option<String>, // SemVer string, e.g. "1.0.0"
    #[serde(default)]
    pub pack_api_version: Option<u32>,       // Must be <= CURRENT_PACK_API_VERSION
}
```

- **Gate Rule:** Before installing or applying any update, Airlock compares `env!("CARGO_PKG_VERSION")` against `min_airlock_version` and `CURRENT_PACK_API_VERSION` against `pack_api_version`. Incompatible entries remain visible in the Vault UI with a clear `"Requires Airlock >= X.Y.Z"` badge and disabled install/update action.

### 3.3 `InstalledPluginRecord` & `AppConfig` Extensions
All new fields use `#[serde(default)]` to preserve 100% backward compatibility with existing `config.json` files:

```rust
// Added to InstalledPluginRecord in src-tauri/src/plugins/manifest.rs:
#[serde(default)]
pub source_subdir: Option<String>,       // Fixes subdir loss during update
#[serde(default)]
pub vault_id: Option<String>,            // e.g. "airlock-official"
#[serde(default)]
pub vault_entry_id: Option<String>,      // Canonical ID in registry.json
#[serde(default)]
pub pinned_tag: Option<String>,          // e.g. "v0.2.0"
#[serde(default)]
pub update_policy: String,               // "manual" | "notify" | "auto"
#[serde(default)]
pub dev_override_path: Option<String>,   // Local folder override for active development
```

```rust
// Added to AppConfig in src-tauri/src/config.rs:
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultSourceConfig {
    pub id: String,
    pub display_name: String,
    pub registry_url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub last_etag: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
}
```

---

## 4. Lifecycle Engine Hardening & Blindspot Mitigations

### 4.1 Fix `subdir` & Commit SHA Verification (`doctor.rs` & `install.rs`)
- **Current Gap:** `preview_plugin_update` in `src-tauri/src/plugins/doctor.rs` calls `inspect_plugin_source(state, "git", &validated_url, None)` — dropping any monorepo subdirectory.
- **Fix:**
  1. Persist `source_subdir` during `confirm_install_plugin`.
  2. Pass `plugin.source_subdir.as_deref()` into `inspect_plugin_source` during `preview_plugin_update`.
  3. Support optional `target_ref` (tag/SHA) checkout in `inspect_plugin_source` (`git clone --depth 1 --branch <tag>` or `git fetch --depth 1 origin <sha>`) and verify `git rev-parse HEAD == expected_commit_sha` when installed from a Vault entry.

### 4.2 Transactional Atomic Swap + Windows Process Drain + Rollback
On Windows, overwriting files inside `install_dir` while a plugin's Python MCP server is running triggers `OS Error 32 (Access Denied / Sharing Violation)` and corrupts the installation.

**Mandatory Update Transaction Protocol:**
1. **Stage & Verify:** Clone target tag/SHA into `.staging/<stg_id>`, verify `commit_sha`, check `PluginCompatibility`, run `plugin_scanner` + `compute_owned_file_hashes`.
2. **State Preservation Snapshot:** Capture `selected_skills`, `selected_mcp_servers`, `enabled_extras`, `required_secrets`, `update_policy`, and `dev_override_path` from the active `InstalledPluginRecord`.
3. **Graceful Drain (Windows-Safe):**
   - Disconnect and terminate any active downstream MCP server child processes owned by `plugin.mcp_server_ids` via `mcp_hub` with a short shutdown wait (up to 3s, then kill tree).
   - Notify active Pack UI views (`pack-host.ts`) that the pack is entering `"updating"` state to release static asset handles.
4. **Atomic Directory Swap:**
   - Rename active `install_dir` -> `<install_dir>.rollback_<ts>`.
   - Move staged directory -> `install_dir`.
   - Write `.airlock-meta.json` and update `InstalledPluginRecord` (preserving all user selections/secrets).
5. **Selective Runtime Sync (Preserve Multi-GB Caches):**
   - Compare `pyproject.toml` / `uv.lock` hash between `.rollback_<ts>` and new `install_dir`.
   - Only re-run `sync_plugin_runtime` if dependency manifests changed; **never delete** shared cache directories (`HF_HOME`, `FASTEMBED_CACHE_PATH`, `DOCLING_SERVE_ARTIFACTS_PATH`) or workspace user data (`.notebookair/`, `.imageair/`).
6. **Healthcheck & Automatic Rollback:**
   - Reload manifest, materialize MCP configs, and verify plugin skills/MCP parse cleanly.
   - If step 4, 5, or 6 fails: stop any partial process, delete broken `install_dir`, rename `.rollback_<ts>` back to `install_dir`, restore previous `InstalledPluginRecord`, and surface a structured error.
   - On success: delete `.rollback_<ts>`.

### 4.3 Three-Zone Storage Boundary
To prevent updates or uninstalls from destroying user work or re-downloading gigabytes of ML weights:
- **Zone 1 — Plugin Code (`plugins/<plugin_id>/`):** Immutable per version; safely replaced on update and deleted on uninstall.
- **Zone 2 — Runtime & Model Caches (`plugin_runtimes/<plugin_id>/`):** Persists across updates; only deleted when the user explicitly selects `purge_runtime: true` on uninstall or manual purge.
- **Zone 3 — Workspace User Data (`.notebookair/`, `.imageair/`, SQLite ledgers):** Owned strictly by the user's workspace; **never modified or deleted** by Airlock's plugin updater or uninstaller. Plugins with SQLite databases must create an automatic `.bak` copy before running any forward schema migration.

### 4.4 Tiered Update Policy & Lightweight Background Checking
- **Check Mechanism:** On startup (delayed 5s, non-blocking) and via manual "Check Updates" button, fetch each enabled `VaultSourceConfig.registry_url` with `If-None-Match: <last_etag>`. On `304 Not Modified`, zero parsing occurs. Cache parsed catalog in memory + local fallback file (`vault_cache/<vault_id>.json`) for offline browsing.
- **Update Policies:**
  - `auto` *(default ONLY for `first-party` `skill-pack` with zero MCP servers)*: Automatically stages, runs `plugin_scanner` (aborts and downgrades to `notify` if any warning/high-severity finding or unexpected executable appears), and applies atomic swap.
  - `notify` *(default for all `pack` and `mcp-plugin` entries)*: Shows `"Update Available (vX -> vY)"` badge in Vault UI; user clicks **Review & Update** to inspect file diffs, `tool_schema_hashes` changes, and security scan before confirming.
  - `manual` *(forced automatically whenever `dev_override_path` is active)*: Never auto-updates; shows drift indicator only.

### 4.5 Skill Name Collision & Copy Limit Hygiene
- **Skill Collisions:** When installing or updating a skill pack, check `state.skills` for duplicate skill names across active packs. Enforce deterministic precedence (`workspace > global > plugin`) and display a clear warning badge in the UI listing shadowed skills.
- **Copy Limits (`manifest.rs`):** Keep `MAX_PLUGIN_COPY_FILES = 500` and `MAX_PLUGIN_COPY_BYTES = 25 MB` as defaults, but make them explicit constants with clear diagnostics if a Pack UI asset bundle approaches the cap, excluding `.git/`, `tests/`, `.venv/`, and `node_modules/` during staging copy.

---

## 5. Public Repo Privacy, Licensing & CI Automation

### 5.1 Pre-Publish Sanitization Checklist (Mandatory Before First Public Push)
Before extracting `airlock-notebook`, `airlock-image`, and pruned skills from `scripts/prune-global-skills.ps1` into public repos:
1. **Zero Local Paths:** Grep all files for `D:\`, `C:\Users\`, `/Users/`, and local machine usernames.
2. **Zero Personal/Private Context:** Audit all `SKILL.md`, `references/`, test fixtures, and sample prompts to ensure no personal project names, character assets, client names, or private URLs are included.
3. **Zero Secrets:** Run secret pattern scan (API keys, bearer tokens, `.env` files, webhook URLs).
4. **Clean Git History:** Initialize fresh public repos from sanitized trees (do not push raw internal commit history that may contain private paths or draft assets).
5. **License & Attribution:** Add `LICENSE` (MIT/Apache-2.0) to `airlock-vault`, `airlock-notebook`, and `airlock-image`, and preserve upstream `LICENSE` + attribution for `curated-upstream` entries.

### 5.2 Automated CI in `airlock-vault` & Plugin Repos
- **`airlock-vault/.github/workflows/validate-registry.yml`** (runs on every PR/push):
  1. Validates `registry.json` against `schema/registry.v1.schema.json`.
  2. Verifies every entry's `repo_url` + `git_tag` resolves to the exact declared `commit_sha` (`git ls-remote`).
  3. Verifies no duplicate `entry.id` and no duplicate skill names across `first-party` skill packs.
  4. Runs regex hygiene check blocking local Windows/Unix home paths and secret patterns.
- **Plugin Release Dispatch (`airlock-notebook` / `airlock-image`):** Pushing tag `vX.Y.Z` runs `pytest` + UI check, then triggers `repository_dispatch` on `airlock-vault` to open an automated PR updating `git_tag`, `commit_sha`, and `updated_at` in `registry.json`.

### 5.3 Decoupling Core CI (`tauri-mcp-hub`)
Currently `package.json` (`verify:packs`), `scripts/stage-bundled-plugins.ps1`, and `scripts/ui-audit.mjs` directly reference `plugins/airlock-notebook` and `plugins/airlock-image`.
- **Solution:** Introduce a tiny, self-contained **mock pack fixture** (`tests/fixtures/mock-pack/`) inside `tauri-mcp-hub` to test Pack UI sandboxing, CSP, and MCP tool invocation in `pack:e2e` and `ui:audit`. Move full NotebookAir/ImageAir E2E tests into their respective plugin repositories.

---

## 6. Vault UI Surface (`src/views/plugins.ts`)

Extend the existing Plugins view (no bloated separate top-level nav tab needed) with a clean **Installed | Vault Catalog | Sources** sub-view switch:
- **Vault Catalog:** Filter chips (`All`, `Packs`, `MCP Plugins`, `Skill Packs`, `Updates Available`), maintainer badges (`First-Party` vs `Curated`), compatibility badge, disk estimate, and single-click **Install** (flows through existing security preview modal), **Update**, or **Uninstall (+ Purge Runtime)**.
- **Installed View:** Per-plugin update policy selector (`Auto` / `Notify` / `Manual`), **Dev Override (`local:`)** toggle for active local development without pushing to GitHub, and skill-collision indicator.
- **Sources Drawer:** Manage `vault_sources` URLs, view last sync timestamp / ETag status, and trigger manual refresh.

---

## 7. Phased Implementation Roadmap & Acceptance Criteria

### Phase 1 — Schema, Compatibility & Config Foundation
- **Files:** `src-tauri/src/plugins/manifest.rs`, `src-tauri/src/config.rs`, `src-tauri/src/plugins/tests.rs`
- **Work:** Add `PluginCompatibility`, `CURRENT_PACK_API_VERSION`, `VaultSourceConfig`, new `InstalledPluginRecord` fields (`source_subdir`, `vault_id`, `vault_entry_id`, `pinned_tag`, `update_policy`, `dev_override_path`), and SemVer comparison helper.
- **Acceptance:** Existing `config.json` deserializes with zero breaking changes; compatibility gate unit tests pass for `<`, `=`, `>` versions and `pack_api_version`.

### Phase 2 — Vault Fetcher, Subdir & Pinned-SHA Staging
- **Files:** `src-tauri/src/plugins/vault.rs` *(new)*, `src-tauri/src/plugins/mod.rs`, `src-tauri/src/plugins/install.rs`, `src-tauri/src/plugins/doctor.rs`
- **Work:** Implement ETag-cached `fetch_vault_registry`, offline cache fallback, `subdir` persistence, `git_tag` + `commit_sha` verification in `inspect_plugin_source`, and fix `preview_plugin_update` to honor `source_subdir`.
- **Acceptance:** Unit/integration tests verify `304 Not Modified` handling, SHA mismatch rejection, and subdir plugin update previews.

### Phase 3 — Transactional Atomic Swap, Windows Process Drain & Rollback
- **Files:** `src-tauri/src/plugins/install.rs`, `src-tauri/src/plugins/runtime.rs`, `src-tauri/src/mcp_hub.rs`, `src-tauri/src/commands/plugins.rs`, `src-tauri/src/main.rs`
- **Work:** Implement `apply_plugin_update` with MCP server graceful stop, `.rollback_<ts>` atomic swap, selective `uv` sync (preserving caches), automatic rollback on failure, and tiered background update checker (`auto` for safe `first-party` skill packs, `notify` for executable plugins).
- **Acceptance:** Simulated mid-update failure test proves automatic rollback restores previous files and `InstalledPluginRecord` intact; `selected_skills`, `enabled_extras`, and secrets survive update.

### Phase 4 — Vault Catalog UI & Dev Override Flow
- **Files:** `src/views/plugins.ts`, `src/views/plugin-security.ts`, `src/lib/types.ts`, `src/__tests__/plugins-runtime.test.ts`
- **Work:** Wire Tauri commands (`list_vault_catalog`, `refresh_vaults`, `install_from_vault`, `apply_plugin_update`, `set_plugin_update_policy`, `set_plugin_dev_override`), render Vault Catalog & update badges, and add unit tests.
- **Acceptance:** `npm run typecheck`, `npm test`, and `cargo test` pass cleanly; Catalog works offline via cached registry.

### Phase 5 — Public Repo Bootstrap, Sanitization & Core CI Decoupling
- **Files:** `scripts/stage-bundled-plugins.ps1`, `scripts/ui-audit.mjs`, `scripts/pack-e2e.mjs`, `package.json`, external repos (`airlock-vault`, `airlock-notebook`, `airlock-image`)
- **Work:** Run privacy/secret sanitization audit; bootstrap public `airlock-vault`, `airlock-notebook`, and `airlock-image` repos with CI validators; package pruned skills into `packs/skills-*`; replace hardcoded NotebookAir/ImageAir core CI checks with mock pack fixture.
- **Acceptance:** Fresh install of `airlock-notebook`, `airlock-image`, and pruned skill packs directly from public `airlock-vault` succeeds end-to-end on Windows, and `tauri-mcp-hub` `verify:gate` passes with decoupled plugins.
