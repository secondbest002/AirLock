# Blueprint 29: CodeAir SOTA Tooling — 3-Tier Technical Architecture

- **Status**: Draft (Ready for Review)
- **Target Pack**: `CodeAir` (`pack=code`, `?profile=compact&mode=task&pack=code`)
- **Target Version**: `v0.14.0` – `v0.16.0`
- **Hardware & Protocol Constraints**:
  - Compact WebMCP tool budget MUST remain `<= 11` top-level tools (new specialist tools are exposed on-demand via `discover_tools`).
  - Low-end Windows PC friendly (zero Docker requirement, bounded RAM/CPU via `MAX_ACTIVE_LSP_SERVERS = 2` and Windows Job Objects, zero background telemetry).
  - Pure Rust / Tauri native where possible (no mandatory Node/Python runtime for Tier 1–2 core capabilities).

---

## 0. Baseline Codebase Audit (Existing Assets Ready to Wire)

Before adding new dependencies, this blueprint leverages four existing modules in `src-tauri/src/` that are already built or partially wired:

| Module | Current State in `@tauri-mcp-hub` | Gap Addressed by This Blueprint |
| :--- | :--- | :--- |
| `src-tauri/src/ast_rewrite.rs` | 900+ lines implementing `structural_search` & `structural_rewrite` (`$METAVAR`, `$$$`, `tree-sitter` `SourceAstContext` comment/string exclusion), **0 callers** across codebase. | Wire into `batch_inspect` & `multi_surgical_edit` (Tier 1.2). |
| `src-tauri/src/lsp_bridge.rs` | Warm `LspManager` + `LspClient` supporting read-only `diagnostics`, `definition`, `references`, `hover`, `impact`, `workspace_symbol`. | Extend with `rename`, `code_action`, `implementation`, `call_hierarchy`, `simulate_edit` (Tier 1.1). |
| `src-tauri/src/mcp_tasks.rs` | 694 lines implementing `McpTaskManager` & `McpTaskStatus`. | Pair with MCP `2026-07-28` `outputSchema` / `structuredContent` & durable task handles (Tier 1.3). |
| `src-tauri/src/os_sandbox.rs` | 449 lines (`SandboxPolicy`, `MANDATORY_ESCAPE_TARGETS`, egress validation); currently only called by `phantom_proxy.rs`. | Enforce Windows Job Objects + restricted child env on `run_command` + Shadow-Git checkpoints (Tier 2.1). |

---

## Tier 1: Zero-Bloat Core Intelligence (Extend Existing Compact Tools)

**Goal**: Upgrade CodeAir's existing compact tools (`lsp_query`, `batch_inspect`, `multi_surgical_edit`, and MCP RPC envelope) without increasing the compact tool count.

### 1.1 LSP Write, Graph & Speculative Simulation (`src-tauri/src/lsp_bridge.rs` + `src-tauri/src/tools/lsp_tools.rs`)

Extend `lsp_query` enum `op` from 6 read-only ops to 11 ops:
- Existing: `diagnostics | definition | references | hover | impact | workspace_symbol`
- New:
  1. `implementation`: Sends `textDocument/implementation` to resolve trait/interface implementors (impossible via regex/grep).
  2. `call_hierarchy`: Chains `textDocument/prepareCallHierarchy` -> `callHierarchy/incomingCalls` & `callHierarchy/outgoingCalls` (configurable `direction: "incoming" | "outgoing" | "both"`, `max_depth: 1..=2`, capped at `max_results`).
  3. `rename`: Sends `textDocument/prepareRename` -> `textDocument/rename` with `new_name` and `dry_run: bool` (default `true`).
     - When `dry_run = true`: returns compact unified diff preview + file/edit counts.
     - When `dry_run = false`: converts LSP `WorkspaceEdit` (`changes` and `documentChanges`) into AirLock's transactional edit pipeline, saving a shared group `SnapshotStore` rollback point before applying and enforcing workspace path jail + `MANDATORY_ESCAPE_TARGETS`.
  4. `code_action`: Sends `textDocument/codeAction` for a line/range with optional `kind` filter (`quickfix`, `source.organizeImports`, `refactor.extract`). Supports `dry_run: bool` (default `true`) and `apply_index: Option<usize>` to apply a selected fix transactionally.
  5. `simulate_edit` (**Zero-Disk What-If Type Checking**):
     - Input: `path`, `edits` (same search/hashline edit blocks as `multi_surgical_edit`).
     - Execution inside `LspClient` (serialized per-document via `open_docs` lock):
       1. Snapshot current baseline diagnostics for `uri` and original disk content.
       2. Apply edits strictly in-memory (`String` buffer — **zero disk writes**).
       3. Bump document version and send `textDocument/didChange` with full simulated text.
       4. Wait up to `1500ms` (or until `publishDiagnostics` arrives / idle quiet window `250ms`).
       5. Compute **diagnostic diff**: `introduced_errors`, `resolved_errors`, `remaining_errors`.
       6. Immediately restore original disk content via `textDocument/didChange` (version + 1) so the warm LSP state stays 100% clean.

**Failure Modes & Guardrails**:
- If LSP server does not advertise `renameProvider` / `callHierarchyProvider` / `implementationProvider` in `initialize` capabilities, return structured `ERR CAPABILITY_UNSUPPORTED` with an actionable `HINT:` fallback.
- `simulate_edit` must ALWAYS restore original document content in a `Drop`/finally guard even on timeout or cancellation.

### 1.2 Wire Native Structural AST Search & Codemod (`src-tauri/src/ast_rewrite.rs`)

Expose the already-implemented `ast_rewrite::{structural_search, structural_rewrite}` without adding top-level compact tools:
- **`batch_inspect`**: Add optional `ast_searches: Vec<{ pattern, path?, glob?, max_results? }>` (up to 3 concurrent structural queries per turn). Uses `SourceAstContext` (Tree-sitter) to skip comments and string literals automatically.
- **`multi_surgical_edit`**: Add optional `ast_rewrites: Vec<{ pattern, replace, path?, glob?, dry_run? }>` (or `mode: "text" | "ast"`).
  - Pre-flight dry-run validates every matched file against workspace jail & `MANDATORY_ESCAPE_TARGETS`.
  - Records a single shared `SnapshotStore` rollback group before atomic writes.
  - Supports `post_check_lsp: true` and `verify_command` identically to standard edits.
- **Upgrade Path**: Keep existing zero-overhead `CompiledPattern` + `tree-sitter` engine in `ast_rewrite.rs` (zero new crate bloat); add optional `strict_ast_kind` filter (e.g., `call_expression`, `function_item`) leveraging the already-bundled `tree-sitter-{rust,typescript,javascript,python,go}` grammars.

### 1.3 MCP `2026-07-28` Structured Output (`outputSchema` + `structuredContent`)

Update `src-tauri/src/mcp_server/rpc.rs` and `ToolOutput`:
- Extend `ToolOutput` struct with `structured: Option<serde_json::Value>`.
- In `tools/list`, attach concise JSON Schema 2020-12 `outputSchema` to core CodeAir tools (`batch_inspect`, `multi_surgical_edit`, `lsp_query`, `run_command`, `git_ops`, `session_checkpoint`).
- In `tools/call`, emit both human-readable `content: [{ type: "text", text }]` (for backward compatibility with older MCP clients) and `structuredContent: <json>` when present.
- Ensure error responses set `isError: true` with machine-readable `{ code, message, hint, retryable }` inside `structuredContent`.

**Tier 1 Verification Commands**:
- `cargo test --manifest-path src-tauri/Cargo.toml ast_rewrite`
- `cargo test --manifest-path src-tauri/Cargo.toml lsp_bridge`
- `cargo test --manifest-path src-tauri/Cargo.toml mcp_server::tests`

---

## Tier 2: Execution Containment, Shadow-Git Rollback & Structured Test Runner

**Goal**: Close the safety gap in `run_command` and eliminate raw log noise during edit-verify loops.

### 2.1 OS-Level Process Containment (`src-tauri/src/os_sandbox.rs` + `src-tauri/src/jobs.rs`)

Wire `os_sandbox::SandboxPolicy` directly into `run_command` and `jobs::spawn_job`:
- **Windows (Primary Target)**:
  - Attach every spawned child process to a **Windows Job Object** (`CreateJobObjectW` + `SetInformationJobObject` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `JOB_OBJECT_LIMIT_JOB_MEMORY` default 2 GB configurable, and `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` cap). Guarantees zero orphan zombie processes (`cargo`, `node`, `vitest`) when a job times out or is stopped.
  - **Environment Sanitization**: Strip sensitive host secrets (`*_KEY`, `*_TOKEN`, `*_SECRET`, `AWS_*`, `GITHUB_TOKEN`, `OPENAI_*`, `ANTHROPIC_*`) from child env unless explicitly allowlisted in workspace config; always inject `MXC_TELEMETRY_COMPONENT_PATH=""`.
  - **Pre-Execution Escape-Target Guard**: Validate command arguments against `os_sandbox::MANDATORY_ESCAPE_TARGETS` (`.git/hooks/*`, `.mcp.json`, `secrets.dpapi`, PowerShell `$PROFILE`) when `SandboxMode != Off`.
  - **Kernel Mode (`SandboxMode::Kernel`)**: Opt-in restricted token / AppContainer wrapper when host OS supports it, with explicit fallback telemetry in `SandboxPolicy::backend`.
- **Unix/macOS**: `setpgid` process-group kill + `RLIMIT_AS` / `RLIMIT_NPROC` (already has `libc = "0.2"` in `Cargo.toml`).

### 2.2 Shadow-Git Transactional Workspace Checkpoints (`src-tauri/src/snapshots.rs` + `src-tauri/src/worktree.rs`)

Per-file `SnapshotStore` blobs only protect files edited by `surgical_edit`/`multi_surgical_edit`/`file_ops`. They cannot undo files created, deleted, or mutated by `run_command` (e.g., `npm install`, codegen scripts, migrations).
- Introduce **`ShadowGitStore`** stored outside the repo's real `.git` at `<data_dir>/shadow-git/<workspace_id>.git` (using `GIT_DIR=<shadow>` and `GIT_WORK_TREE=<workspace_root>`).
- Exclude heavy build dirs via `<shadow>/info/exclude` (`target/`, `node_modules/`, `.git/`, `dist/`, `*.lock` configurable).
- **Lifecycle**:
  1. Before any mutating `run_command` or `multi_surgical_edit` batch, capture a fast `git write-tree` + `git commit-tree` checkpoint (typically `< 80ms`, zero impact on the user's real Git history or staging area).
  2. Store checkpoint tree SHA in `RestorePoint` alongside existing blob hashes.
  3. Expose `git_ops(op="shadow_diff" | "shadow_rollback", target=<checkpoint_id>)` (and 1-click revert in AirLock Diff & Audit UI) to inspect or revert **all** filesystem side-effects—including shell mutations.

### 2.3 Structured Test Runner & Failure Isolator (`src-tauri/src/command_filters.rs`)

Upgrade `command_filters.rs` with auto-detecting structured test parsers when `run_command` or `multi_surgical_edit(verify_command=...)` executes a known test runner:
- **Supported Runners**:
  - Rust: `cargo test` (parses test result summary, failed test names, `panicked at ... file:line`, assertion `left`/`right` diffs).
  - JS/TS: `vitest` / `jest` (parses `FAIL` suites, test titles, `Expected` vs `Received`, top 3 workspace stack frames).
  - Python: `pytest` (parses `FAILED path::test_name`, short traceback, assertion lines).
  - Go: `go test` (parses `--- FAIL:`, file:line, error lines).
- **Output Contract** (both compact text and `structuredContent`):
  ```json
  {
    "runner": "cargo_test",
    "passed": 142,
    "failed": 2,
    "skipped": 0,
    "duration_ms": 3420,
    "failures": [
      {
        "test": "lsp_bridge::tests::test_simulate_edit_restores_doc",
        "location": "src-tauri/src/lsp_bridge.rs:812",
        "summary": "assertion `left == right` failed: left: 1, right: 0"
      }
    ]
  }
  ```
- **Fail-Open**: If parsing fails or output format is unrecognized, seamlessly fall back to existing Token Guard log compression.

**Tier 2 Verification Commands**:
- `cargo test --manifest-path src-tauri/Cargo.toml os_sandbox`
- `cargo test --manifest-path src-tauri/Cargo.toml command_filters`
- `cargo test --manifest-path src-tauri/Cargo.toml snapshots`

---

## Tier 3: Frontier Capabilities (On-Demand via `discover_tools`)

**Goal**: Add frontier 2026–2027 coding-agent primitives while keeping the default `compact` WebMCP profile strictly `<= 11` tools. All Tier 3 tools are registered as built-in discoverable tools (`discover_tools`) with opt-in Cargo features so binary size and RAM stay lean.

### 3.1 Embedded Programmatic Tool Calling — "Code Mode" (`src-tauri/src/code_mode.rs`)

- **Problem**: Multi-step inspection/filtering workflows (e.g., find 60 matches -> read symbols -> cross-check git blame -> aggregate) flood the LLM context with tens of thousands of intermediate tokens.
- **Design**:
  - New optional Cargo feature `code-mode` using **`rhai`** (pure Rust, ~400 KB binary overhead, zero V8/Node memory tax, built-in `max_operations`, `max_call_levels`, `max_string_size`, and wall-clock timeout).
  - Tool: `code_exec` (discoverable via `discover_tools(query="code mode script")`).
  - Exposes a strictly **read-only by default** host API inside the Rhai sandbox:
    - `search(query, path)` -> array of match maps
    - `ast_search(pattern, path)` -> array of structural match maps
    - `read_slice(path, start, end)` -> string
    - `outline(path)` -> array of symbols
    - `lsp_refs(path, line, col)` -> array of locations
    - `git_blame(path)` -> array of blame records
  - **Hard Limits**: Max 25 internal tool calls per script, max 10s execution timeout, max 8 KB serialized JSON return payload. Zero filesystem/network/process access outside the jailed host bindings.

### 3.2 Headless Debug Adapter Protocol — DAP (`src-tauri/src/dap_bridge.rs`)

- **Problem**: Static analysis (LSP) cannot inspect dynamic runtime state (null pointers, race conditions, wrong state transitions inside failing tests).
- **Design**:
  - New optional Cargo feature `dap-bridge` (or lazy plugin pack `plugins/codeair-dap/`).
  - Tool: `dap_debug` (unified `op`: `launch | attach | set_breakpoints | continue | step_over | step_in | stack_trace | locals | evaluate | stop`).
  - Speaks standard JSON-RPC DAP over stdio (`Content-Length` framing — reuses the exact framing helpers from `lsp_bridge.rs`!).
  - Auto-detects locally installed adapters on PATH: `codelldb` / `lldb-dap` (Rust/C/C++), `debugpy` (Python), `js-debug` (Node/TS), `dlv dap` (Go).
  - **Hard Limits**: Max 1 concurrent debug session (low-end PC friendly), auto-terminate after 5 minutes idle, wrapped in Tier 2 Windows Job Object so debuggee trees always clean up.

### 3.3 Stateful Interactive PTY (`src-tauri/src/pty_session.rs`)

- **Problem**: `run_command` closes stdin and runs statelessly, blocking interactive REPLs (`python`, `node`, `psql`), `ssh`, or dev servers requiring stdin control.
- **Design**:
  - Uses `portable-pty` (ConPTY on Windows 10/11, `openpty` on Unix/macOS).
  - Tool: `pty_session` (unified `op`: `spawn | send | read | wait_for | resize | close`).
  - Supports `wait_for` with regex pattern + timeout (e.g., wait until `Listening on http://localhost:5173` or `>>> `), ring-buffer scrollback capped at 64 KB per session, max 2 concurrent PTY sessions, and automatic cleanup on idle or AirLock shutdown.

---

## Rollout Order & Milestones

| Phase | Scope | Key Files | Risk |
| :--- | :--- | :--- | :--- |
| **Phase 1 (v0.14.0)** | Tier 1.2 (wire existing `ast_rewrite.rs`) + Tier 1.1 (`implementation`, `call_hierarchy`, `rename`, `code_action`, `simulate_edit`) | `lsp_bridge.rs`, `tools/lsp_tools.rs`, `tools/fs_tools.rs`, `ast_rewrite.rs` | Low–Medium (reuses warm `LspManager` & existing `ast_rewrite.rs`) |
| **Phase 2 (v0.14.1)** | Tier 1.3 (`outputSchema` + `structuredContent`) + Tier 2.3 (Structured Test Runner parser) | `mcp_server/rpc.rs`, `command_filters.rs` | Low (additive & fail-open) |
| **Phase 3 (v0.15.0)** | Tier 2.1 (Windows Job Objects + env sanitization in `os_sandbox.rs`) + Tier 2.2 (`ShadowGitStore`) | `os_sandbox.rs`, `jobs.rs`, `snapshots.rs`, `tools/git_tools.rs` | Medium (Win32 FFI testing on CI) |
| **Phase 4 (v0.16.0)** | Tier 3.1 (`code_exec` Rhai sandbox), Tier 3.2 (`dap_debug`), Tier 3.3 (`pty_session`) | `code_mode.rs`, `dap_bridge.rs`, `pty_session.rs` | Medium (isolated behind Cargo features + `discover_tools`) |
