# Blueprint 19 — Plugin & Skill Security Scanner + Manifest-Driven Manager

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.4.0` (`src-tauri/src/plugins.rs`, `src-tauri/src/skills.rs`, `src-tauri/src/commands/plugins.rs`)
- **Series Scope (3-Blueprint Wave 3):**
  - **BP-18 (Drafted):** Verification Ledger & Evidence Gate + Local Procedural Memory / Continuous Learning
  - **BP-19 (This File):** Plugin & Skill Security Scanner (*AgentShield* patterns) + Manifest-Driven Skill/Plugin Manager
  - **BP-20 (Planned):** Lazy Downstream Plugin Packs (`Scrapling` + `greenci`)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Architecture (Ready for Implementation — enriched with `kingfisher-scanner` SIMD redaction + TOFU MCP Tool-Schema Pinning)

## 1. Executive Summary & Live Seam Analysis

AirLock already has a strong foundation in `src-tauri/src/plugins.rs` and `src-tauri/src/skills.rs`:
- Staging & preview pipeline (`PluginStagingEntry`, `PluginInstallPreview`, `STAGING_TTL_SECS`, `MAX_PLUGIN_COPY_FILES`, `MAX_PLUGIN_COPY_BYTES`).
- Manifest hashing (`compute_plugin_manifest_hash`), Git URL validation (`validate_git_url`), and `${SECRET:...}` placeholder extraction (`extract_secret_placeholders`).
- Skill hardening: path traversal guards (`read_skill_resource_file`), invisible Unicode tag stripping (`parse_skill_markdown`), and workspace skill trust revocation on change.

What is still missing to make AirLock's plugin/skill ecosystem **SOTA-grade without bloat** are two complementary layers:
1. **Static Security Scanner (`src-tauri/src/plugin_scanner.rs`)** *(inspired by ECC's `AgentShield`)*: Audits staged plugins, installed skills, `mcp.json` commands, and bundled scripts for prompt-injection payloads, covert exfiltration, dangerous shell flags, and unpinned supply-chain commands **before** installation and on demand.
2. **Manifest-Driven Lifecycle Manager (`plugins.rs` + `commands/plugins.rs`)** *(inspired by ECC's selective install & state-tracked doctor/repair)*: Upgrades `InstalledPluginRecord` with per-file SHA-256 ownership tracking, selective component picking (pick only the skills/MCPs you want from a repo), safe updates with re-scan, and `doctor` / `repair` diagnostics.

### Explicit Non-Goals (Lean Guardrails)
- **No LLM-based scanning required for install gate.** Scanning is 100% deterministic Rust (regex + AST/JSON inspection, `< 50 ms` per plugin, offline-safe, zero token cost).
- **No external marketplace daemon or telemetry.** All state lives inside AirLock's portable data directory (`~/.smart-tauri-hub/` or `airlock-data/`).
- **No silent auto-updates.** Updates require explicit user trigger + preview diff + security scan pass.

## 2. Pillar C — Plugin & Skill Security Scanner (`src-tauri/src/plugin_scanner.rs`)

### 2.1 Scan Targets & Integration Points
The scanner runs automatically at three seams:
1. **Pre-Install Staging Gate:** Called inside plugin preview generation (`PluginInstallPreview` gets a new `security_scan: SecurityScanReport` field) so the user sees exact findings *before* confirming install.
2. **Post-Update / Drift Check:** Re-run whenever a plugin is updated or when `plugin_doctor` detects a file hash mismatch.
3. **Global/Workspace Skill Audit:** Callable from `Hub & Tools` UI ("Scan All Skills & Plugins") to audit manually dropped skills.

### 2.2 Deterministic Rule Categories

| Category | Rule IDs | Concrete Patterns Detected | Default Severity |
| :--- | :--- | :--- | :---: |
| **Prompt Injection & Override** | `PI-001..005` | Hidden HTML/Markdown comments containing directives (`<!-- ignore previous... -->`), guardrail bypass instructions (`disable guardrail`, `bypass approval`, `override system`), covert tool-call smuggling, zero-width/invisible Unicode smuggling | **High / Critical** |
| **Secret & Credential Exfiltration** | `EX-001..004` | References to `secrets.dpapi`, `.env`, `~/.ssh`, `%APPDATA%`, browser cookies/keychains, or outbound HTTP (`curl`, `Invoke-WebRequest`, `fetch`) paired with env/secret interpolation | **Critical** |
| **Dangerous Execution (`mcp.json` & Scripts)** | `SH-001..005` | `curl \| sh`, `irm \| iex`, `powershell -EncodedCommand`, `cmd /c` chaining (`&&`, `\|`), base64-decoded eval (`eval(atob(...))`, `exec(base64...)`) | **Critical** |
| **Supply-Chain & Unpinned Runners** | `SC-001..003` | Unpinned `npx -y <pkg>@latest` or `uvx <pkg>` without version pin, `http://` (non-TLS) remote MCP endpoints, writable binary paths outside `${PLUGIN_DIR}` | **Medium / High** |
| **Privilege & Scope Mismatch** | `PR-001..002` | Skill declaring `allowed_tools` with destructive/shell tools while describing itself as read-only; undeclared `${SECRET:...}` keys | **Medium** |
| **Hardcoded Secrets (SIMD)** | `KF-001..503` | Embedded offline **`mongodb/kingfisher` (`kingfisher-scanner` + `kingfisher-rules`, `validation` feature disabled)** scanning skills, scripts, and Axum tool responses/logs for 503 credential patterns with microsecond automatic redaction | **High / Critical** |
| **MCP Rug-Pull / Schema Drift** | `RG-001` | **TOFU Tool-Schema Pinning** *(adapted from `microsoft/agent-governance-toolkit` `MCP-SECURITY-GATEWAY-1.0`)*: SHA-256 hash of every downstream MCP tool's `name + description + inputSchema` recorded at approval; silent runtime mutation blocks tool execution until user re-approves | **Critical** |

### 2.3 Data Structures & Policy Gate

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScanSeverity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityFinding {
    pub rule_id: String,        // e.g. "SH-001"
    pub severity: ScanSeverity,
    pub rel_path: String,
    pub line: Option<usize>,
    pub summary: String,
    pub snippet: String,        // redacted/truncated <= 120 chars
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityScanReport {
    pub target_id: String,
    pub scanned_files: usize,
    pub max_severity: ScanSeverity,
    pub findings: Vec<SecurityFinding>,
    pub content_hash: String,   // SHA-256 of scanned tree
    pub scanned_at: String,
}
```

- **Install Policy Gate:**
  - `Clean / Low`: Green badge — normal 1-click install.
  - `Medium / High`: Amber badge — lists findings in `PluginInstallPreview`, requires explicit checkbox confirmation.
  - `Critical`: Red badge — **blocked by default**; install only allowed if user toggles explicit *"Override Critical Risk (I audited this source)"* (recorded in audit log).

## 3. Pillar D — Manifest-Driven Skill & Plugin Manager

### 3.1 Extended State Schema (`InstalledPluginRecord` in `src-tauri/src/plugins.rs`)

Extend the existing `InstalledPluginRecord` (backward-compatible via `#[serde(default)]`) so every installed plugin is fully state-tracked:

```rust
pub struct InstalledPluginRecord {
    // ... existing fields (id, name, version, enabled, installed_dir, mcp_namespaces, ...) ...
    #[serde(default)]
    pub source_kind: String,                    // "git" | "local_dir" | "builtin_pack"
    #[serde(default)]
    pub source_ref: Option<String>,             // pinned git commit SHA or tag
    #[serde(default)]
    pub selected_skills: Vec<String>,           // empty = all; non-empty = selective subset
    #[serde(default)]
    pub selected_mcp_servers: Vec<String>,      // empty = all; non-empty = selective subset
    #[serde(default)]
    pub owned_files: BTreeMap<String, String>,  // rel_path -> SHA-256 at install time
    #[serde(default)]
    pub last_scan_severity: Option<ScanSeverity>,
    #[serde(default)]
    pub last_scan_hash: Option<String>,
    #[serde(default)]
    pub tool_schema_hashes: BTreeMap<String, String>, // namespaced_tool -> SHA-256(desc + inputSchema) for TOFU rug-pull guard
}
```

### 3.2 Four Core Lifecycle Operations

1. **Selective Install (`preview_plugin_install` -> `confirm_plugin_install`):**
   - `PluginInstallPreview` already returns discovered skills (`scan_plugin_skills_preview`) and MCP servers (`PluginMcpPreviewItem`).
   - Add selectable checkboxes in the install modal so users installing a large community repo can pick **only 2–3 skills or 1 MCP server** instead of importing everything.
   - `confirm_plugin_install` records `selected_skills`, `selected_mcp_servers`, and computes `owned_files` SHA-256 map for every copied file.
2. **Doctor (`plugin_doctor`):**
   - Checks every installed plugin & global skill for:
     - **File Drift / Tampering:** compares current disk SHA-256 against `owned_files` (flags `modified`, `missing`, or `untracked_extra`).
     - **Runtime Prerequisites:** verifies each `mcp.json` command binary exists on `PATH` (e.g., `python`, `node`, `cargo`, `greenci`) without executing untrusted args.
     - **Secret Completeness:** verifies every `${SECRET:KEY}` placeholder has a non-empty entry in `secrets.dpapi`.
     - **Name Collisions:** detects duplicate skill names or MCP namespace clashes across scopes.
     - **Security Re-Scan:** runs `plugin_scanner` if `content_hash != last_scan_hash`.
3. **Safe Update (`plugin_update`):**
   - For `git`-sourced plugins: fetches into a fresh staging dir, computes file diff + new `SecurityScanReport`, shows preview to user, and only swaps atomically after confirmation (preserving a rollback snapshot of the previous version).
4. **Owned-File Uninstall & Repair (`plugin_uninstall`, `plugin_repair`):**
   - `uninstall` removes **only** paths recorded in `owned_files` (plus empty plugin directory) and cleans up its MCP namespaces from config—never touching user files outside the manifest.
   - `repair` re-syncs missing/corrupted owned files from cached/pinned source or cleans orphaned config references.

## 4. UI & Tauri Command Surface

- **New/Extended Tauri Commands (`src-tauri/src/commands/plugins.rs`):**
  - `scan_plugin_or_skills(target_id: Option<String>) -> Vec<SecurityScanReport>`
  - `run_plugin_doctor(plugin_id: Option<String>) -> PluginDoctorReport`
  - `update_plugin_preview(plugin_id: String) -> PluginUpdatePreview`
  - `confirm_plugin_install(..., selected_skills: Option<Vec<String>>, selected_mcp_servers: Option<Vec<String>>, allow_critical_override: bool)`
- **Obsidian Studio (`Hub & Tools` View):**
  - Compact security badge (`Clean` / `Warn` / `Critical`) next to each installed plugin and in the Install Preview modal.
  - **Doctor** button in `Hub & Tools` header showing a tight checklist (binaries, secrets, hash integrity, security scan) with 1-click **Repair / Update**.

## 5. Phased Implementation Plan (Preview)

1. **Phase 1 — Static Security Scanner Core:** `plugin_scanner.rs` with compiled rule table, unit tests covering prompt injection, shell smuggling, secret exfiltration, and unpinned `npx`/`uvx` runners.
2. **Phase 2 — Staging Gate & Extended Manifest State:** Wire `SecurityScanReport` into `PluginInstallPreview`, extend `InstalledPluginRecord` with `owned_files` + selective component filters (backward-compatible migration).
3. **Phase 3 — Doctor, Safe Update & Owned-File Uninstall:** Implement `plugin_doctor`, `plugin_update` preview/apply, and manifest-scoped uninstall/repair.
4. **Phase 4 — UI Polish (`Hub & Tools`):** Selective checkboxes in install modal, security badges, and Doctor diagnostic drawer.

## 6. Locked Architecture Decisions

1. **Unpinned `npx -y` / `uvx` Policy:** Flagged as **High warning** (requires explicit checkbox confirmation in `PluginInstallPreview`); `Critical` findings remain blocked by default unless explicitly overridden and logged.
2. **Selective Skill Filtering Mechanism:** Copy all plugin files to the managed plugin directory and automatically add unselected skills to `disabled_skills` (enables 1-click re-enable in `Hub & Tools` without re-downloading).
3. **Startup Integrity Check:** Run a fast SHA-256 hash-only check against `owned_files` on AirLock startup; trigger full `plugin_scanner` re-scan only when a hash drift is detected or when `plugin_doctor` is invoked manually.
4. **Offline Secret Redaction (`kingfisher-scanner`):** Compile **without** the online `validation` feature (100% offline, zero outbound network calls) and reuse the same scanner inside Axum MCP tool-response middleware to redact accidental secret leaks before returning output to LLMs or writing BP-18 `trace_spans`.
5. **TOFU Tool-Schema Pinning:** On first `tools/list` from a downstream MCP server, record per-tool SHA-256 hashes in `tool_schema_hashes`. If a downstream server mutates a tool's description or schema later without a plugin update, block that tool call with `[RUG_PULL_DETECTED]` until the user reviews the diff and re-trusts it.
