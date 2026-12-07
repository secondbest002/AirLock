# Blueprint 23 — Hermes-Inspired Auto-Skill Loop, Tool Surface Filtering & Owner/Project Modeling

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.4.0` (`src-tauri/Cargo.toml`)
- **Series Position:** Wave 5 (Builds on BP-18 Verification Ledger & `memory.db`, BP-19 `plugin_scanner` & Skill Manager)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `skill-creator`, `tdd-red-green`, `verify-and-stop`
- **Status:** Draft Architecture (Ready for Review / Implementation)

---

## 1. Executive Summary & Lean Design Goals

AirLock already implements the core runtime primitives that autonomous agents like Hermes rely on: deterministic SHA-256 snapshots, `VerificationLedger`, SQLite FTS5 `memory.db`, `plugin_scanner`, and dual-mode WebMCP (`profile=compact&mode=task`). Rather than embedding an external Python daemon, Blueprint 23 adapts the **three highest-leverage workflow ideas** from Hermes directly onto AirLock's existing Rust/Tauri seams—keeping zero extra runtime dependencies, zero new top-level MCP tools, and strict human-in-the-loop safety:

1. **Pillar 1 — Safe Auto-Skill Loop (`skill_drafts` + Scanner Gate):** Automatically drafts candidate `SKILL.md` playbooks from verified sessions (`VerificationStatus::Pass`) into an isolated staging directory (`<data_dir>/skill-drafts/`), runs `plugin_scanner` + secret redaction, and activates only on explicit user approval.
2. **Pillar 2 — Orthogonal Tool Surface Filtering (`McpToolSurface`):** Adds a lightweight `surface` dimension (`implement` | `audit` | `core`) orthogonal to `profile` (`compact` | `full`) and `mode` (`chat` | `task`), enforced identically across `tools/list`, `server/discover`, and `tools/call` so Gemini Web Task Mode stays fast, focused, and token-lean.
3. **Pillar 3 — Owner & Project Modeling (`tier = 'profile'` in `memory.db`):** Reuses `memories` with bi-temporal versioning to store compact owner/project preferences (`<= 350` chars), injected **one-shot per session/workspace** via `webmcp_harness.rs` and `local_agent/mod.rs` with zero `initialize` bloat.

### Explicit Non-Goals (Lean Guardrails)
- **No Python runtime, external gateway daemon, or messaging-bot host** inside AirLock.
- **No autonomous `SKILL.md` activation or `GEMINI.md` self-modification.** Drafted skills remain isolated in `skill-drafts/` until human approval in Obsidian Studio.
- **No new top-level MCP tools in `tools/list`.** Profile operations extend `memory_ops`; full profile inspection uses MCP Resource `airlock://profile`.
- **No breaking changes to existing Gemini Web URLs.** `?profile=compact&mode=task` defaults to `surface=implement` (backward-compatible).

---

## 2. Pillar 1 — Safe Auto-Skill Loop (`checkpoints.rs`, `commands/memory.rs`, `skills.rs`, `plugin_scanner.rs`)

### 2.1 Isolated Staging Seam (Zero Git Noise, Zero Accidental Discovery)
- Never write unreviewed drafts into `.airlock/skills/` (Tier 1 in `discover_skills_with_options()`, `src-tauri/src/skills.rs:899`), because Tier 1 auto-loads if `require_workspace_skill_trust == false`.
- **Staging Path:** `<data_dir>/skill-drafts/<workspace_id>/<slug>/SKILL.md` (parallel to `global_skills_dir()` in `src-tauri/src/state.rs:925`). Works even on `read_only` workspaces and leaves `git status` clean.
- **Metadata Table (`skill_drafts` in `memory.db`):**
  - Columns: `id TEXT PRIMARY KEY`, `workspace_id TEXT NOT NULL`, `slug TEXT NOT NULL`, `title TEXT NOT NULL`, `source_memory_ids TEXT`, `verification_ids TEXT`, `content_hash TEXT NOT NULL`, `scan_severity TEXT NOT NULL`, `scan_report_json TEXT`, `status TEXT NOT NULL DEFAULT 'draft'` (`draft` | `approved` | `rejected` | `quarantined`), `created_at TEXT NOT NULL`, `updated_at TEXT NOT NULL`.

### 2.2 Candidate Triggers
1. **Post-Verification Checkpoint (`src-tauri/src/checkpoints.rs:788-865`):**
   - When `exec_session_checkpoint_with_mode` saves `status = "ready_to_verify" | "completed"` and `evidence_summary.failed_checks.is_empty() && evidence_summary.stale_checks.is_empty() && !evidence_summary.passed_checks.is_empty()`, evaluate if `decisions`/`completed` + verified `MemoryRecord` (`provenance = 'verified_run'`, `reuse_count >= 2`) justify drafting a candidate `SKILL.md`.
2. **Post-Reflection (`src-tauri/src/tools/mod.rs:1370-1413`):**
   - `memory_ops(op="reflect")` in `ingest` mode may enqueue a deterministic template draft when a `recipe` reaches promotion threshold, without an extra LLM call.
3. **Handoff Cue (`src-tauri/src/handoff.rs:846`):**
   - Render a single-line cue in `.airlock/HANDOFF.md` when pending `skill_drafts` exist for the workspace.

### 2.3 Security Gate & Unifying `memory_promote_to_skill`
Auditing `src-tauri/src/commands/memory.rs` (`promote_memory_to_skill_in_workspace`, L105–134) reveals four gaps that BP-23 closes by routing **all** skill promotion through one unified pipeline:
1. **Generation-Time Sanitization:** Run `plugin_scanner::redact_secrets()` on all template fields (`trigger_pattern`, `steps`, `outcome`, `lesson`, `covered_paths`); validate slug with `skills::sanitize_skill_name()` and frontmatter with `skills::parse_skill_markdown()`. Drafts never auto-populate destructive `allowed_tools`.
2. **Quarantine & Collision Guard:** Reject promotion if source memory has `trust_level == "quarantined"`. Check `state.refresh_skills()` and block collisions with `BUILTIN_*` skill names or existing Tier 1–3 skills unless user explicitly confirms overwrite.
3. **Deterministic Static Scan (`src-tauri/src/plugin_scanner.rs`):** Run `scan_directory(&draft_id, &draft_dir)` + `evaluate_install_policy()`. `Critical` findings (`PI-*`, `EX-*`, `SH-*`, `PR-*`) quarantine the draft and block activation.
4. **Activation & Trust Pinning (`commands/plugins.rs` / `commands/memory.rs`):** On user approval, re-verify `content_hash`, write atomically to `.airlock/skills/<slug>/SKILL.md` (or `<data_dir>/skills/<slug>/SKILL.md`), pin `skill_sha256_hex` into `cfg.trusted_skill_hashes` via `normalize_skill_trust_key()` when `require_workspace_skill_trust == true`, call `state.refresh_skills().await`, and log an `AuditEntry`.
5. **Scanner Parity:** Extend `plugins::scan_plugin_or_skills()` (`src-tauri/src/plugins.rs:1499`) to also inspect `<data_dir>/skill-drafts/` and workspace `.airlock/skills/`.

---

## 3. Pillar 2 — Orthogonal Tool Surface Filtering (`McpToolSurface`)

### 3.1 Separation of Concerns
Keep existing dimensions intact and introduce `McpToolSurface` in `src-tauri/src/config.rs`:
- `profile` (`compact` | `full`): schema granularity.
- `mode` (`chat` | `task` | `efficiency` | `accuracy` | `hardcore`): workflow instructions, budget, and auto-SSE keepalive.
- **`surface` (`implement` [default] | `audit` | `core`):** which tools are exposed and permitted:
  - `implement` (default): full `profile` surface + enabled downstream `namespace__tool`s (100% backward-compatible).
  - `audit`: read-only built-ins (`list_workspaces`, `discover_tools`, `batch_inspect`, `lsp_query`, read-only `git_ops`, read-only `session_checkpoint`, `list_skills`/`load_skill`/`read_skill_resource`, `delegate_local_agent` in `read_only` mode) + downstream tools where `mcp_hub.is_tool_read_only(...) == true`. Excludes `multi_surgical_edit`, `write_file_jailed`, `file_ops`, `run_command`.
  - `core`: built-ins for `profile` with **zero downstream aggregator tools** (`namespace__tool` hidden), preventing context bloat on Gemini Web when downstream servers aren't needed.

### 3.2 Transport, OAuth & CORS Plumbing
- **`src-tauri/src/mcp_server/auth.rs`:** Add `surface: Option<String>` to `TokenQuery` (L12), `extract_tool_surface()` (priority: `?surface=` -> `x-airlock-surface` header -> `cfg.webmcp_tool_surface`), and include `surface` in `build_safe_resource_query()` (L201) so RFC 9728 OAuth metadata preserves it.
- **`src-tauri/src/mcp_server/mod.rs`:** Add `x-airlock-surface` to CORS `allow_headers` (L116).
- **`src-tauri/src/mcp_server/rpc.rs`:** Add `tool_surface: McpToolSurface` to `RpcRequestContext<'a>` (L10).

### 3.3 Single Source of Truth + Dual-Layer Enforcement
1. **Unified `build_effective_tools_list(state, &ctx)` (`rpc.rs`):**
   - Called by **both** `tools/list` (L397) and `server/discover` (L323), closing the existing `ClientScopePolicy` gap where `server/discover` bypassed OAuth policy filtering.
   - Fix `is_mutating_tool_call()` (L19–42) so `namespace__tool` delegates to `mcp_hub.is_tool_read_only(&cfgs, name)` instead of returning `false`.
   - Align `exec_discover_tools()` (`src-tauri/src/tools/mod.rs:1464`) to respect active `tool_surface` and `resolved_downstream_mcps()`.
2. **Runtime Gate in `tools/call` (`rpc.rs:622+`):**
   - Because Gemini Web caches `tools/list` per connector, `tools/call` **must** enforce `ctx.tool_surface` at execution time using `crate::tools::is_tool_read_only(name, &args)` (built-ins) and `mcp_hub.is_tool_read_only(&cfgs, name)` (downstream).
   - Multi-op tools (`git_ops`, `session_checkpoint`, `delegate_local_agent`) remain callable in `audit` surface for read-only ops (`diff`, `log`, `status`, `load`, `mode="read_only"`) and return an actionable `-32602` / guardrail error for mutating ops (`commit`, `worktree_create`, `mode="execute"`).

### 3.4 UI & Preset Surface (`src/`)
- `src/types.ts`, `index.html`, `src/views/bridge.ts`, `src-tauri/src/commands/bridge.rs`: add optional `#webmcp-surface-select` (`implement` | `audit` | `core`) alongside `#webmcp-mode-select` and update `bridge-webmcp-profile-badge` dynamically.
- `src/presets.ts`: keep all 5 existing `gemini-web` URLs untouched and add dedicated `?profile=compact&mode=task&surface=audit` and `?profile=compact&mode=task&surface=core` options.

---

## 4. Pillar 3 — Owner & Project Preference Modeling (`memory_store.rs`, `webmcp_harness.rs`, `local_agent/mod.rs`)

### 4.1 Zero-Migration Storage Seam in `memory.db`
- Reuse the existing `memories` table (`src-tauri/src/memory_store.rs:1297`) with **`tier = 'profile'`**:
  - **Owner Global Profile:** `workspace_id = NULL`, `tier = 'profile'`.
  - **Project Profile:** `workspace_id = <ws_id>`, `tier = 'profile'`.
  - **Deterministic Keys:** `trigger_pattern` holds a canonical key (e.g., `pref:language`, `pref:explanation_style`, `pref:architecture_bias`, `pref:verification_habit`, `pref:commit_style`), and `lesson` holds a concise 1-line value (`<= 80` chars). `upsert_memory()` automatically handles bi-temporal superseding (`valid_until`, `supersedes_id`).
  - **Trust Boundary:** User-authored settings in UI/explicit command use `provenance = 'user_rule'`, `trust_level = 'trusted'` (immune to decay). Agent-inferred habits use `provenance = 'agent_inferred'`, `trust_level = 'candidate'` until the user clicks **Trust**.
- **Query Isolation:** Add `AND m.tier != 'profile'` to `recall_memories_at()` (`memory_store.rs:562`) and `airlock://memory/relevant` so profile entries never consume the 600-char procedural memory recall budget.
- **Compact Renderer:** Add `MemoryStore::render_compact_profile(&self, workspace_id: &str, max_chars: usize) -> Result<Option<String>, String>` with a hard ceiling of **`350` chars** (~90 tokens), prioritizing `trusted` (`[USER_PROFILE]` / `[PROJECT_PROFILE]`), then `candidate` (`[INFERRED_PREF]`) if space remains.

### 4.2 One-Shot Session Injection (0 Bytes on Subsequent Turns)
1. **Keep MCP `initialize` (`rpc.rs:44`) static and cacheable** (`<= 1,200` chars).
2. **WebMCP Harness (`src-tauri/src/webmcp_harness.rs:26, 360–473`):**
   - Add `profile_injected: bool` to `WorkspaceHarnessState`.
   - On the first successful `batch_inspect` per `(mcp-session-id, workspace)`, inject `=== OWNER & PROJECT PROFILE ===` (`<= 350` chars) alongside `=== WORKSPACE RULES ===`, then mark `profile_injected = true` (0 bytes on all subsequent calls).
3. **Local Agent (`src-tauri/src/local_agent/mod.rs:456–463`):**
   - Append `render_compact_profile(&ws_id, 350)` after `load_combined_rules_snippet(...)` when `auto_inject_project_rules == true`.
4. **On-Demand MCP Surface (Zero New Tools):**
   - Add read-only resource `airlock://profile` in `src-tauri/src/mcp_resources.rs`.
   - Add `profile_get` and `profile_set` sub-operations to `memory_ops` in `src-tauri/src/tools/mod.rs:1177`.
5. **UI (`src/types.ts`, `src/views/memory-ledger.ts`):**
   - Extend `MemoryTier = "recipe" | "playbook" | "profile"` and add a `Profile` filter tab in `#memory-ledger-panel` so the owner can Trust, Edit, Deprecate, or Delete preferences without a new view.

---

## 5. Implementation Phases & Verification Plan

| Phase | Scope | Primary Files | Verification Gate |
| :--- | :--- | :--- | :--- |
| **Phase 1 (Pillar 2)** | `McpToolSurface`, `build_effective_tools_list`, `tools/call` gate, OAuth/CORS, `presets.ts` & Bridge UI | `config.rs`, `auth.rs`, `mod.rs`, `rpc.rs`, `tools/mod.rs`, `src/presets.ts`, `src/views/bridge.ts` | `cargo test` (unit tests for `audit`/`core`/`implement` in `tools/list`, `server/discover`, `tools/call`, `build_safe_resource_query`) + `npm test` |
| **Phase 2 (Pillar 3)** | `tier = 'profile'` isolation, `render_compact_profile`, `webmcp_harness` one-shot inject, `airlock://profile`, `memory_ops` sub-ops, Ledger UI filter | `memory_store.rs`, `webmcp_harness.rs`, `local_agent/mod.rs`, `mcp_resources.rs`, `tools/mod.rs`, `src/views/memory-ledger.ts` | `cargo test` (350-char cap, FTS5 recall isolation, one-shot `profile_injected` state) + `npm test` |
| **Phase 3 (Pillar 1)** | `skill_drafts` staging & DB table, checkpoint/reflect triggers, unified scanner/redaction/trust-pinning promotion pipeline | `memory_store.rs`, `checkpoints.rs`, `commands/memory.rs`, `plugins.rs`, `handoff.rs`, `src/views/memory-ledger.ts` | `cargo test` (secret redaction, `Critical` block, collision guard, `trusted_skill_hashes` pinning, `read_only` workspace staging) |
| **Phase 4 (Integration)** | Full `cargo check`, `cargo test`, `npm run build`, `npm test`, manual WebMCP smoke test with Gemini Web URLs | All touched files | Zero warnings/failures; update `session_checkpoint` |
