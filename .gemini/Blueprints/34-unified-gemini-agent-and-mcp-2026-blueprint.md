# Blueprint 34 — Unified Gemini Agent Session & MCP `2026-07-28` Hybrid Core

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Audit Baseline Date:** 2026-12-19 (Verified Live Read-Only Audit + Gemini Dec 2026 & MCP `2026-07-28` Spec Review)
- **Series Position:** Post-Stabilization Long-Term Architecture Blueprint following BP-33 (`33-airlock-codeair-hardening-and-optimization-blueprint.md`)
- **Selected Strategy:** **Option A — Dual-Protocol Hybrid Core** (Stateless MCP `2026-07-28` + Backward-Compatible `2025-11-25` + Client-Profiled OAuth Persistent Linking)
- **Governing Skills:** `airlock-task-workflow`, `safe-refactor`, `migration`, `tdd-red-green`, `verify-and-stop`
- **Status:** Implemented (Phases 1–3 merged to `main`; Phase 4 PR pending CI)

## 1. Executive Summary & Architectural Driver

In December 2026, Google rolled out the continuous **Gemini agent** tab (`gemini.google.com`, mobile, macOS, Windows), unifying ad-hoc Chat and autonomous background Tasks inside a single ongoing thread (up to **15 concurrent tasks**, forced `Gemini 4 Hydrogen`, global `Always allow` scope spanning Agent + standalone Task threads, Gems fully replaced by `SKILL.md` Skills, and unattended proactive checks restricted to non-MCP read-only actions). Simultaneously, the **MCP `2026-07-28`** specification retired `initialize`/`Mcp-Session-Id` handshakes and SSE `Last-Event-ID` resumability in favor of stateless request-level metadata, `server/discover`, `Mcp-Method`/`Mcp-Name` routing headers, cacheable `tools/list` (`ttlMs`/`cacheScope`), `subscriptions/listen`, and durable `io.modelcontextprotocol/tasks` (`tasks/get`, `tasks/update`, `tasks/cancel`).

### Why Option A (Not Quick Wins or Thin-Skill Gateway)
- **Rejects session-global mode patching:** Tuning `webmcp_harness.rs` byte/call thresholds cannot resolve a single thread that interleaves quick Q&A with 15 parallel mutating tasks.
- **Rejects full breaking cutover:** Removing `2025-11-25` paths immediately breaks older local MCP clients without reducing surface risk.
- **Rejects moving orchestration into Gemini Skills:** Gemini Skills enforce a 100 MB cap, disallow external network calls in scripts, exclude `.ts`/`.tsx`/`.sql`/`.cs`/`.rb`/`.swift`, and provide no transactional rollback or local filesystem locking.

### Execution Guardrails (`GEMINI.md`)
- **BP-33 Dependency:** Complete BP-33 P0 security fixes and mega-file stabilization before executing breaking refactors from this blueprint.
- **Heavy Rust/Tauri Builds:** Offload `cargo test`, `cargo clippy`, and release builds to GitHub Actions CI (`gh run watch`).
- **Contract Gate:** Any change touching `src-tauri/src/mcp_hub.rs`, `src-tauri/src/plugins/**`, `src/dev/**`, or `src-tauri/tauri.conf.json` MUST pass `npm run pack:e2e`.
- **UI Gate:** Any frontend/dashboard change MUST pass `npm test` and `npm run ui:audit`.

## 2. Verified Live Audit Matrix (`@tauri-mcp-hub`)

| # | Severity | Area & Exact File Location | Verified Current State | Impact Under Unified Gemini Agent + MCP `2026-07-28` |
| :--- | :--- | :--- | :--- | :--- |
| A1 | **High** | `src-tauri/src/oauth.rs` (L790–815) | `grant_type == "refresh_token"` calls `oauth_refresh_tokens.remove(&rt_hash)` and **rotates every refresh token**, revoking **all** tokens for `client_id` on reuse (`take_rotated_refresh_client`). | Directly violates Google Connected Apps' *Persistent Linking* mandate (*do not rotate refresh tokens*), causing forced re-links and dropped parallel tasks. |
| A2 | **High** | `src-tauri/src/mcp_tasks.rs` (L53–90) | `McpTaskManager` stores `HashMap<String, McpTaskEntry>` **in memory only**; `McpTaskInfo` serializes `ttl` and `pollInterval`. | AirLock restart drops all in-flight tasks, violating `io.modelcontextprotocol/tasks` durable-persistence rule before returning `CreateTaskResult`. |
| A3 | **High** | `src-tauri/src/webmcp_harness.rs` (L11–28, L107–118) | Stateful **per-`mcp-session-id`** harness (`MAX_HARNESS_SESSIONS = 16`, TTL `3600s`) with global `WebMcpExecutionMode` (`EFFICIENCY=10/35KB`, `CONTEXT_ROT=12/45KB`, `TASK=30/120KB`, `HARDCORE=45/180KB`). | Single continuous Gemini Agent session interleaves chat + up to 15 concurrent tasks; global thresholds misclassify light Q&A vs long tasks and collide on loop counters. |
| A4 | **High** | `src-tauri/src/mcp_server/rpc.rs` (L1100–1140) | Implements legacy `tasks/get`, `tasks/result`, `tasks/list`, `tasks/cancel`. **Missing `tasks/update`**. | `tasks/list` is removed in `2026-07-28` (cross-caller ID leakage risk); missing `tasks/update` prevents MRTR `input_required` replies over Tasks. |
| A5 | **Medium** | `src-tauri/src/mcp_server/http.rs` (L300–332) | GET SSE endpoint requires `Mcp-Session-Id` (returns HTTP `405` without it). `Last-Event-ID` is absent (good). | Legacy GET SSE model is replaced by `POST` `subscriptions/listen` multiplexed streams in `2026-07-28`. |
| A6 | **Medium** | `src-tauri/src/mcp_server/rpc.rs` (L655–700) | `server/discover` already returns `protocolVersions: ["2026-07-28", ...]`, `ttlMs: 60000`, `cacheScope: "private"` (good!). `tools/list` (L695) needs audit/enforcement for `ttlMs`, `cacheScope`, and deterministic sort order. | Non-deterministic `tools/list` or missing cache hints degrade LLM prompt-cache hit rates across long continuous sessions and reconnects. |
| A7 | **Medium** | `src-tauri/src/oauth.rs` (L128–148) | Already exposes `registration_endpoint` (DCR), PKCE `S256`, `authorization_response_iss_parameter_supported: true` (RFC 9207) (good!). | Must preserve DCR while ensuring well-known discovery never returns `404`/`500` on first probed URL (Gemini aborts discovery on first response). |
| A8 | **Medium** | `src-tauri/src/tools/schemas.rs` (L44–389) | Built-in tools already populate all 4 `ToolAnnotations` fields (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) (good!). | Downstream/plugin tools in `mcp_hub.rs` must enforce **defaults-to-dangerous** plus schema description hash pinning (anti-rug-pull `MCP03`). |
| A9 | **High** | Workspace Mutation Concurrency (`worktree.rs` / `git_ops`) | Concurrent mutating tasks can target the same checkout without automatic per-`task_id` `git worktree` lease and `PORT`/DB isolation. | Parallel Agent tasks corrupt `.git/index`, read half-written files, and leave unpruned worktrees that consume gigabytes of disk. |
| A10 | **Medium** | Built-in Skills (`airlock-task-workflow`, `airlock-blueprint-workflow`) | Two separate built-in playbooks reflect legacy Chat vs Task UI toggles. | Inside a unified Agent session without a mode toggle, the model faces conflicting turn-pacing instructions. |

## 3. Target Architecture & Phased Implementation Plan

### Phase 1 — Client-Profiled OAuth & Discovery Hardening (`src-tauri/src/oauth.rs`)
1. **Add `RefreshPolicy` per OAuth client record:**
   - `RotateStrict` (default for non-Gemini clients): preserves existing rotation + reuse revocation.
   - `PersistentNoRotate` (auto-assigned when registered `redirect_uris` match `https://oauth-redirect.googleusercontent.com/r/*`, `/a/*`, `-sandbox`, or `-test`, or opted-in via config): on `grant_type=refresh_token`, return the **same** `refresh_token`, extend `expires_at_epoch` sliding window in backend storage, and skip reuse-revocation cascades.
2. **Well-Known Metadata Guard:**
   - Keep `registration_endpoint` (`/oauth/register`) active for Gemini Connected Apps compatibility while preparing optional CIMD metadata support for `2026-07-28` clients.
   - Add integration tests verifying `/.well-known/oauth-authorization-server` and `/.well-known/oauth-protected-resource` always return `200` on first probe without redirect loops.
3. **Verification Gate:** Unit & HTTP tests for both `RotateStrict` and `PersistentNoRotate`, plus live reconnect check on Gemini Web custom app settings.

### Phase 2 — Durable SQLite Task Store & MCP `2026-07-28` Dual-Core (`src-tauri/src/mcp_tasks.rs`, `src-tauri/src/mcp_server/`)
1. **SQLite Persistence for `McpTaskManager`:**
   - Replace RAM-only `HashMap<String, McpTaskEntry>` with a WAL-mode SQLite table `mcp_tasks`:
     `task_id TEXT PRIMARY KEY` (CSPRNG ≥ 128-bit entropy), `workspace_id TEXT`, `pinned_tool TEXT`, `status TEXT`, `status_message TEXT`, `linked_job_id TEXT`, `result_json TEXT`, `error_code INT`, `error_msg TEXT`, `ttl_ms INT`, `poll_interval_ms INT`, `idempotency_key TEXT UNIQUE`, `created_at TEXT`, `updated_at TEXT`.
   - Enforce write-before-return: persist `working` row to SQLite **before** returning `CreateTaskResult`.
   - On AirLock startup, reconcile non-terminal rows whose `linked_job_id` no longer exists into `failed` with explicit diagnostic message.
2. **Dual-Version Wire Schema & Methods (`rpc.rs`):**
   - Negotiate task field names by request `_meta["io.modelcontextprotocol/protocolVersion"]` (defaulting legacy clients safely):
     - `2026-07-28`: emit `ttlMs` / `pollIntervalMs`, `resultType: "task" | "complete"`, support `tasks/get`, `tasks/update` (for MRTR `input_required` replies), `tasks/cancel`, and reject `tasks/list` when strict `2026-07-28` mode is active.
     - `2025-11-25`: retain `ttl` / `pollInterval`, `tasks/result`, and workspace-scoped `tasks/list` behind legacy flag.
   - Mirror/validate `Mcp-Method` and `Mcp-Name` headers (using `params.taskId` for `tasks/*`) returning `-32020` on mismatch.
   - Add `subscriptions/listen` multiplexed `POST` endpoint (`_meta["io.modelcontextprotocol/subscriptionId"]`) while keeping legacy `Mcp-Session-Id` GET SSE strictly backward-compatible until deprecation completes.
3. **Deterministic Cacheable `tools/list`:**
   - Sort merged tool definitions deterministically by `(namespace, name)`.
   - Include `"ttlMs": 60000` and `"cacheScope": "private"` in `tools/list` response, and invalidate via `toolsListChanged` notification on `subscriptions/listen`.
4. **Verification Gate:** Tests covering AirLock restart recovery, duplicate `idempotency_key` deduplication, `tasks/update` MRTR transition, header mismatch `-32020`, and deterministic `tools/list` byte equality.

### Phase 3 — Task-Scoped Harness & Concurrency Isolation (`src-tauri/src/webmcp_harness.rs`, `worktree`)
1. **Replace Session-Global `WebMcpExecutionMode` with `(workspace_id, task_id)` Execution Context:**
   - Refactor `HarnessStore` key from bare `mcp-session-id` to `HarnessScopeKey { workspace_id, scope_id }` where `scope_id` prefers explicit `task_id` (or `_meta` trace/task handle), falling back to ephemeral invocation scope for stateless read-only calls.
   - Promote LRU cap from `16` to configurable `64` active scopes (backing evicted scopes lightly to SQLite if non-terminal), eliminating cross-talk when 15 concurrent Agent tasks share one Gemini thread.
   - Split telemetry & loop guards by intent:
     - *Read-only discovery / lookup*: never increments `unverified_edits` or triggers `edit_loop` breakers.
     - *Mutating execution*: tracked strictly per `(workspace_id, task_id, canonical_file_path)`.
2. **Automatic `git worktree` Lease & Auto-Prune Guard:**
   - Provide an opt-in workspace policy (`concurrency_isolation: "shared" | "worktree_per_task"`) that allocates `.airlock/worktrees/<task_id>` with branch `airlock/task-<short_id>` when >1 mutating task targets the same repo concurrently.
   - Export isolated env overrides (`AIRLOCK_TASK_ID`, optional `PORT` offset) to spawned commands.
   - Run TTL-based cleanup (`git worktree prune` + warn above 10 active worktrees) to prevent disk exhaustion.
3. **Gateway Security & Anti-Rug-Pull Pinning (`src-tauri/src/mcp_hub.rs`):**
   - Treat missing downstream `ToolAnnotations` strictly as `readOnlyHint: false, destructiveHint: true, idempotentHint: false, openWorldHint: true`.
   - Compute and store a SHA-256 hash of downstream tool `(description, inputSchema)` on enable/approval; on schema drift, quarantine the tool and emit an alert rather than silently passing mutated prompts to Gemini.
4. **Verification Gate:** Concurrent task simulation test (two mutating tasks in same repo without `.git/index` lock error), `npm run pack:e2e`, and rug-pull drift detection unit test.

### Phase 4 — Unified Skill Playbook & Documentation Consolidation
1. **Introduce `airlock-unified-workflow`:**
   - Merge core invariants of `airlock-task-workflow` and `airlock-blueprint-workflow` into one adaptive playbook that detects intent (`inspect`, `blueprint`, `implement`, `handoff`) from the request and explicit `session_checkpoint` state rather than relying on Gemini UI Chat/Task toggles.
   - Retain legacy skill names as thin deprecated aliases for 1 release cycle.
2. **Gemini Skills Interop Hygiene:**
   - Document AirLock's boundary clearly: AirLock handles local OS/Git/LSP/CI/multi-workspace state and durable tasks; Gemini Skills are best kept for lightweight, portable instruction prompts (no `.ts`/`.sql` scripts, no external network scripts).
3. **Verification Gate:** Validate skill discovery (`list_skills(compact=true)`), `tools/list` active tool count stays well under 30 upfront tools via progressive disclosure, and save updated `session_checkpoint`.

## 4. Non-Goals & Revisit / Reversal Triggers

- **Non-Goals for BP-34:** Do not implement browser-side WebMCP (`document.modelContext`) right now — WebMCP remains a Draft CG Report with WebKit opposition and targets already-open web pages rather than local headless dev hubs. Do not attempt to bypass Gemini's unattended proactive-check restriction on custom MCP apps.
- **Revisit Trigger 1 — Consumer Gemini Web adds MCP Apps (`SEP-1865`):** Add a sandboxed `ui://` approval-card layer on top of Phase 2 for diff previews and destructive confirmations (no core MCP server rewrite required).
- **Revisit Trigger 2 — Google deprecates DCR in favor of CIMD:** Switch `oauth.rs` `PersistentNoRotate` profile to CIMD discovery without touching `mcp_tasks.rs` or `webmcp_harness.rs`.
- **Revisit Trigger 3 — Google exposes an official consumer Agent API/SDK:** Add a dedicated adapter channel alongside Streamable HTTP rather than coupling core runtime state to browser UI assumptions.
