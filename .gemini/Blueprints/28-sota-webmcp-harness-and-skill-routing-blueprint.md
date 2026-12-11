# Blueprint 28 — SOTA WebMCP Harness v2 & Deterministic Skill/Plugin Routing

> **Status:** Ready for Implementation  
> **Target Repo:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
> **Scope:** AirLock Core (`src-tauri/src/mcp_server/`, `src-tauri/src/webmcp_harness.rs`, `src-tauri/src/tools/`, `src-tauri/src/plugins.rs`, `src-tauri/src/mcp_hub.rs`) + Global/Pack Skill Governance (`GEMINI.md`, `plugins/*/skills/*/SKILL.md`)  
> **Goal:** Eliminate silent instruction truncation, stateless harness resets, catalog overflow, and eager downstream tool bloat so that external & local models reliably engage AirLock's harness and the right skills across **CodeAir** (`pack=code`) and **NotebookAir** (`pack=notebook`).

---

## 1. Verified Root-Cause Audit (Baseline Evidence)

Every item below was verified directly against `src-tauri/src/*` and observed live in a Gemini WebMCP session:

1. **Silent Truncation of `initialize.instructions` (`src-tauri/src/mcp_server/rpc.rs:188–304`)**
   - `build_mcp_initialize_instructions()` places `SKILLS & RULES` at line 5/6 (bottom) and clips at `1197` chars, while WebMCP clients (e.g., Gemini Web) clip even earlier (~1,000 chars).
   - **Observed failure:** The model never receives the instruction to call `list_skills` / `load_skill`.
2. **Stateless / Rotating `mcp-session-id` Resets Harness (`src-tauri/src/webmcp_harness.rs:336–354`, `src-tauri/src/mcp_server/http.rs:378–385`)**
   - `WebMcpHarnessManager` keys state strictly on `mcp-session-id`. When a WebMCP client omits or rotates `mcp-session-id` across calls, every `batch_inspect` creates a fresh `SessionHarnessState`.
   - **Observed failure:** `=== WORKSPACE RULES ===` (~1,200 chars) + `[HARNESS_HINT: Active checkpoint ...]` re-injects on **every** `batch_inspect` (eating `WebMCP Output Guard` budget and clipping actual file slices), while `consecutive_read_count`, `consecutive_error_count`, `file_edit_counts`, `unverified_edits`, and `calls_since_checkpoint` silently reset to `0`.
3. **Passive Nudges Without Deterministic Gates (`src-tauri/src/webmcp_harness.rs:587–632`)**
   - Harness controls only emit `[HARNESS_HINT:]` / `[HARNESS_GATE:]` text *after* a tool finishes; `strict_evidence_gate` on `session_checkpoint` defaults to `false`.
4. **Pack-Blind Harness & Catalog Overflow (`src-tauri/src/tools/mod.rs:824`, `src-tauri/src/tools/fs_tools.rs:2550–2603`, `src-tauri/src/plugins.rs:768–793`)**
   - `after_tool_call_with_mode()` does not receive `tool_pack`, so it cannot emit pack- or file-aware `[SKILL_HINT: ...]` nudges.
   - `PackPolicy::allows_skill()` already blocks `SkillScope::Global` on `PackPolicyKind::Domain` (`pack=notebook`), which is good—but on `PackPolicyKind::Code` (`pack=code`) it allows all 30+ global skills indiscriminately (47 active skills total), causing `list_skills()` (default `compact=false`) to overflow and lose **6.7 KB** of skills to the WebMCP Output Guard.
5. **Eager Downstream Tool Bloat (`src-tauri/src/mcp_server/rpc.rs:56–130`, `src-tauri/src/mcp_hub.rs`)**
   - Even though `discover_tools` exists, downstream plugins like `scrapling` still inject **17 tool schemas** directly into `tools/list` on every turn (>35 total active tools in CodeAir).

---

## 2. Target Architecture (5-Phase Execution Plan)

### Phase 1 — Hard-Capped `initialize.instructions` & Priority Reordering (P0)

**Target files:** `src-tauri/src/mcp_server/rpc.rs`, `src-tauri/src/mcp_server/tests.rs`

1. Enforce a strict **`MAX_INIT_INSTRUCTIONS_CHARS: usize = 820`** budget across both `Code` and `Domain` packs so neither AirLock's clipper nor WebMCP hosts (~1,000 char ceiling) can ever truncate core directives.
2. Reorder compact/domain protocol lines so **Skills & Pack Routing** appear in **lines 1–2** (never at the bottom):
   - **CodeAir (`pack=code`)**:
     1. `SKILLS FIRST`: Call `list_skills(compact=true)` -> `load_skill` before UI/architecture/debug/CI tasks.
     2. `INSPECT & EDIT`: Batch reads via `batch_inspect`; atomic edits via `multi_surgical_edit(post_check_lsp=true, verify_command=...)`.
     3. `JOBS & HANDOFF`: `run_command` (auto-promotes 18s; never `sleep`); persist milestones via `session_checkpoint(op='save')`.
     4. Active execution mode tag (`task` / `accuracy` / `hardcore` / `efficiency`) in ≤140 chars.
   - **NotebookAir (`pack=notebook`)**:
     1. `SKILLS & GROUNDING`: Call `list_skills(compact=true)` -> `load_skill` (follow domain `SKILL.md` playbooks & cite provenance).
     2. `DOMAIN TOOLS`: Use active `notebook` MCP tools + `list_workspaces`; persist state via `session_checkpoint` & `memory_ops`.
3. Add a deterministic unit test `test_initialize_instructions_never_exceed_820_chars_and_preserve_skills_directive()` covering all `McpToolProfile`, `WebMcpExecutionMode`, and `code`/`notebook` pack combinations.

---

### Phase 2 — Persistent Sliding-Window Harness State for Stateless WebMCP (P0)

**Target files:** `src-tauri/src/webmcp_harness.rs`, `src-tauri/src/mcp_server/http.rs`, `src-tauri/src/tools/mod.rs`

1. **Deterministic Fallback Session Key**
   - Add `resolve_effective_harness_key(session_id: Option<&str>, principal_id: Option<&str>, source: &str, tool_pack: Option<&str>, ws_key: &str) -> String`:
     - If `session_id` is present **and** matches an existing non-expired entry in `HarnessStore`, use it.
     - Otherwise (stateless HTTP / rotated `mcp-session-id` on `source == "WebMCP"`), fall back to a sliding-window bucket key:
       `format!("webmcp:{}:{}:{}", principal_id.unwrap_or("anon"), tool_pack.unwrap_or("code"), ws_key)` with a **25-minute idle TTL** (`STATELESS_HARNESS_TTL = Duration::from_secs(25 * 60)`).
   - **Result:** Even when Gemini Web rotates HTTP connections or omits `mcp-session-id`:
     - `=== WORKSPACE RULES ===` and `[HARNESS_HINT: Active checkpoint ...]` are injected **once per 25-minute window** instead of every `batch_inspect`.
     - `consecutive_read_count`, `consecutive_error_count`, `file_edit_counts`, `unverified_edits`, and `calls_since_checkpoint` stay intact across turns.
2. **Thread `tool_pack: Option<&str>` and `principal_id: Option<&str>` into `WebMcpHarnessManager::after_tool_call_with_mode`**
   - Update call site in `src-tauri/src/tools/mod.rs:823–834` to pass `tool_pack` and `source`.
3. **Deduplicated Workspace Rules Injection**
   - Cap injected `=== WORKSPACE RULES ===` banner to **≤600 chars** (deduplicating redundant `GEMINI.md` / `CLAUDE.md` boilerplate) and emit it **only** when `ws_state.instructions_injected == false`.
   - Expose a lightweight `session_checkpoint(op="clear")` hook that resets `instructions_injected = false` and `anchor_emitted = false` for clean session restarts.

---

### Phase 3 — Deterministic Context-Aware Skill Router & Hard Verification Gates (P1)

**Target files:** `src-tauri/src/webmcp_harness.rs`, `src-tauri/src/checkpoints.rs`, `src-tauri/src/tools/fs_tools.rs`

1. **Deterministic `[SKILL_HINT: ...]` Engine inside `webmcp_harness.rs`**
   - Track `suggested_skills: HashSet<String>` inside `SessionHarnessState` (so each skill is suggested **at most once** per session window, zero spam).
   - Track `loaded_skills: HashSet<String>` whenever `tool_name == "load_skill"` succeeds (suppresses hints for already-loaded skills).
   - Evaluate lightweight deterministic routing rules on tool arguments/paths (zero LLM calls, <0.2ms):
     - **CodeAir (`pack=code`):**
       - Touched/read `.github/workflows/*.yml` or CI failure output → suggest `greenci` (if enabled).
       - Touched/read `*.css`, `*.tsx`, `*.jsx`, `*.html`, `src/views/*` → suggest `modern-web-guidance` / `ui-styling`.
       - `consecutive_error_count >= 2` or failed test output → suggest `investigate-first`.
       - Editing `>= 3` files without test run → suggest `tdd-red-green` or `verify-and-stop`.
       - Explicit cross-file refactor / architecture search → suggest `codebase-memory` (if enabled).
     - **NotebookAir (`pack=notebook`):**
       - Querying/reading PDFs or chapters → suggest `research-notebook-qa`, `claim-evidence-ledger`.
       - Touching `.bib`, `.csl`, citation tables → suggest `bibliography-csl-export`, `academic-fact-check`.
       - Comparing multiple papers / gap analysis → suggest `literature-matrix-gap`.
   - Emit at most 1 compact line: `[SKILL_HINT: Relevant skill(s) for this context: <a, b>. Call load_skill("<name>") if not yet loaded.]` and protect `[SKILL_HINT:` in `compress_for_webmcp_budget()` control-line preservation (`src-tauri/src/tools/mod.rs:319–323`).
2. **Default-On `strict_evidence_gate` for Accuracy / Hardcore Modes**
   - In `session_checkpoint(op="save", status="ready_to_verify" | "completed")`, automatically enforce `strict_evidence_gate = true` when `execution_mode` is `Accuracy` or `Hardcore` and `unverified_edits > 0` (returning an actionable error instructing the agent to run `verify_command` / `lsp_query(diagnostics)` before marking complete).
3. **Zero-Truncation `list_skills` Default on WebMCP**
   - In `src-tauri/src/tools/fs_tools.rs:exec_list_skills`:
     - Auto-enable `compact = true` on `source == "WebMCP"` whenever `active.len() > 15` and the caller did not explicitly pass `compact: false`.
     - Group output by **Core/Plugin first**, then **Workspace**, then **Global** (suppressing `explicit-only` skills from the default list unless `include_explicit: true` or `query` is passed, while adding a 1-line footer: `(+N explicit-only skills hidden; pass include_explicit=true to view)`).

---

### Phase 4 — Deferred Downstream Tool Loading (`tools_mode: "deferred"`) (P1)

**Target files:** `src-tauri/src/config.rs`, `src-tauri/src/mcp_hub.rs`, `src-tauri/src/mcp_server/rpc.rs`, `plugins/scrapling/plugin.json`

1. **Config Schema Extension (`DownstreamMcpConfig`)**
   - Add optional `#[serde(default)] pub exposure_mode: ToolExposureMode` (`Eager` | `Deferred`, default `Eager` for backward compatibility; `Deferred` recommended for servers with >5 tools).
   - Add `#[serde(default)] pub eager_tools: Vec<String>` so a server in `Deferred` mode can still expose 2–3 high-frequency entry-point tools directly in `tools/list`, while keeping the remaining tools searchable via `discover_tools` and callable via `tools/call` (or a thin `call_discovered_tool` / dynamic allowlist).
2. **Apply to `scrapling` & Heavy Plugins**
   - For `plugins/scrapling`: set default `eager_tools: ["make_request", "browser_fetch_once"]` (2 tools instead of 17 in `tools/list`), cutting ~15 tool schemas from every CodeAir turn while keeping full `browser_open`/`browser_actions`/`browser_screenshot` discoverable via `discover_tools(query="scrapling")`.
3. **Token Tax Telemetry**
   - Log serialized `tools/list` byte size & estimated token count at startup / `tools/list` in debug/audit telemetry so bloat regressions are immediately visible.

---

### Phase 5 — Skill Catalog Pruning, `SKILL.md` Hygiene & Trigger Eval Suite (P2)

**Target files:** Global skills directory (`~/.gemini/skills/` or AirLock skill registry), `plugins/*/skills/*/SKILL.md`, `.gemini/GEMINI.md`, `tests/skill-trigger-eval/`

1. **Curate Global Skills (Target: ≤12 Active Auto-Trigger Skills in CodeAir)**
   - **Consolidate UI/Design cluster (6 → 2):** Keep `modern-web-guidance` + ONE primary UI skill (`ui-styling` or `ui-ux-pro-max`). Mark `design`, `design-system`, `frontend-design`, `banner-design`, `brand`, `slides` as `disable-model-invocation: true` (`explicit-only`) or disable unused duplicates.
   - **Consolidate Style/Review cluster (14 → 2):** Keep `ponytail-review` (or `caveman-review`) as 1 active review skill; mark all persona/compression variants (`caveman*`, `megacave`, `ultracave`, `ponytail-help`, `ponytail-debt`, `ponytail-gain`) as `explicit-only`.
   - **Clean Stale Global Rules (`GEMINI.md` / `CLAUDE.md`):** Remove dead references to uninstalled plugins (`superpowers`, `lean-craft`) and consolidate the 4 overlapping rule blocks into 1 concise global rule file (≤40 lines).
2. **Standardize `SKILL.md` Frontmatter Contract**
   - Every active skill must satisfy:
     - `description`: ≤200 chars, explicit **Use when:** symptom triggers + **Do NOT use when:** negative triggers.
     - Body: ≤400 lines (<2,000 tokens); move lookup tables/checklists into `references/`.
   - Add a Rust linter check (or `plugin_scanner.rs` warning) flagging skills that exceed 500 lines or lack negative trigger guidance.
3. **Automated Skill Trigger Eval Suite (`scripts/eval_skill_routing.py` or Rust unit tests)**
   - Create 24 natural-language prompts (12 CodeAir in ID/EN, 12 NotebookAir in ID/EN) **without mentioning any skill name**:
     - e.g., *"CI Windows di GitHub Actions gagal setelah bump dependency"* → expects `greenci`.
     - e.g., *"Cek apakah semua klaim di Bab 2 didukung kutipan PDF di folder referensi"* → expects `claim-evidence-ledger` / `academic-fact-check`.
     - e.g., *"Halaman ini kena Cloudflare Turnstile saat di-fetch"* → expects `scrapling`.
   - Assert **≥90% Recall** on expected skills and **<5% False-Positive** rate across packs.

---

## 3. Risks, Edge Cases & Mitigations

- **Edge Case 1 — Shared Workspace Across Two Concurrent Tabs (Stateless Fallback):**
  - *Risk:* Two separate Gemini Web chats open against `@tauri-mcp-hub` simultaneously could share the same fallback bucket if neither sends `mcp-session-id`.
  - *Mitigation:* Prefer real `mcp-session-id` whenever the client echoes it back; only use the `(principal, pack, ws)` fallback when `mcp-session-id` is absent or unseen-on-non-init, and keep `unverified_edits` scoped per workspace + reset cleanly on any passing verification command.
- **Edge Case 2 — `explicit-only` Skills Hidden from `list_skills()`:**
  - *Risk:* User explicitly asks for `/caveman` or `egm-review` and the model checks `list_skills()`.
  - *Mitigation:* `list_skills(query="caveman")` or `list_skills(include_explicit=true)` always returns matching `explicit-only` skills; `load_skill("caveman")` works directly even when hidden from the default listing.
- **Edge Case 3 — Downstream Tool Compatibility in `Deferred` Mode:**
  - *Risk:* Some MCP clients refuse to invoke a tool not listed in `tools/list`.
  - *Mitigation:* Keep `exposure_mode: Eager` as the global default and provide a `tools_include` / `eager_tools` allowlist per downstream server, plus a thin builtin proxy `call_discovered_tool(tool_name, arguments)` if a client strictly validates against `tools/list`.

---

## 4. Verification Commands (Definition of Done)

Run in `@tauri-mcp-hub` (or via GitHub Actions on `windows-latest` per project build policy):

```powershell
# 1. Rust unit & integration tests (harness, rpc instructions budget, pack skill scoping, deferred tools)
cargo test --manifest-path src-tauri/Cargo.toml webmcp_harness
cargo test --manifest-path src-tauri/Cargo.toml mcp_server
cargo test --manifest-path src-tauri/Cargo.toml plugins::tests

# 2. Frontend typecheck & vitest (if Settings/Plugin UI exposes exposure_mode or skill filters)
npm run typecheck
npm test
```

**Acceptance Criteria:**
- [ ] `build_mcp_initialize_instructions()` output is `<= 820` chars across all profiles/modes/packs and always contains `list_skills` / `load_skill` in lines 1–2.
- [ ] Calling `batch_inspect` 3x consecutively without `mcp-session-id` injects `WORKSPACE RULES` **only once** and increments `calls_since_checkpoint` / read-loop counters accurately.
- [ ] `[SKILL_HINT:` fires once per relevant file/pack context and is suppressed after `load_skill(name)` is called.
- [ ] `list_skills()` on WebMCP never triggers `WebMCP Output Guard` truncation and hides `explicit-only` skills by default.
- [ ] `scrapling` exposes ≤3 eager tools in `tools/list` by default while remaining 100% discoverable via `discover_tools`.
- [ ] All `cargo test`, `npm run typecheck`, and `npm test` suites pass green.
