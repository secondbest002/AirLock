# Airlock (`tauri-mcp-hub`) — v0.15.5

Token-efficient desktop MCP server, remote tunnel bridge, downstream MCP aggregator, and domain pack studio built with **Tauri v2**, **Axum**, and **Vanilla TypeScript** featuring the **Precision Studio** interface (`MCP Bridge`, `Hub & Tools`, `Live Monitor`, `Diff & Audit`, `Task Automations`, plus **CodeAir** and Sandboxed Pack Micro-UI Host).

> **Persistence Compatibility & True Portable Mode:** By default, Airlock stores configuration, Windows DPAPI encrypted secrets (`secrets.dpapi`), OAuth tokens, SQLite memory/verification ledgers (`memory.db`), and SHA-256 rollback snapshots under `~/.smart-tauri-hub/`. For **True Portable Mode**, place a `portable.flag` file (or an `airlock-data/` directory) next to `tauri-mcp-hub.exe`, launch with `--portable`, or set `AIRLOCK_DATA_DIR` — all app state and the WebView2 user data folder (`airlock-data/webview2`) remain self-contained inside that folder (DPAPI encryption stays bound to the current Windows user/machine).

## Core Architecture

- **MCP Bridge & Remote Tunnel**
  - Streamable HTTP JSON-RPC 2.0 server (`POST/GET/DELETE /mcp` and `/mcp/:token`) + `GET /health`.
  - OAuth 2.1 Dynamic Client Registration + PKCE with interactive approval (**Deny**, **Approve Once**, **Approve & Trust**) and per-client **Scope Policies** (`force_read_only`, allowed workspaces, tool allowlist/denylist).
  - Remote HTTPS exposure via **Cloudflare Quick Tunnel**, **Cloudflare Named Tunnel** (`TUNNEL_TOKEN`), or **Tailscale Funnel** with redacted live logs and idle auto-kill watcher.
  - **Local Stdio Bridge** (`tauri-mcp-hub.exe --stdio`): proxies stdin/stdout JSON-RPC to the running desktop Hub HTTP server, or falls back to embedded mode when the GUI is closed.
  - **Headless Server Binary** (`airlock-headless`): `--port`, `--token`, `--guardrail`, and repeatable `--workspace @alias=PATH` for Linux/headless hosts.
  - **MCP Aggregator (Multiplexer)**: connects to downstream HTTP or Stdio MCP servers under `namespace__tool` with unified guardrails, downstream `elicitation/create` UI forms, Token Guard compression, and audit logging.
  - **MCP 2026 Support**: Resources (`workspace://overview`, `workspace://git/diff`, `workspace://audit/recent`, `workspace://jobs/active`, `workspace://file/{rel_path}`), Prompts, `tasks/get|result|list|cancel`, `server/discover`, `_meta.cacheControl`, and `Mcp-Method` / `Mcp-Name` headers.

- **Built-in Smart Tools, AST/LSP & Tier 3 Features**
  - **Compact Profile + Progressive Skills**: `list_workspaces`, `discover_tools`, `batch_inspect`, `multi_surgical_edit`, `write_file_jailed`, `file_ops`, `run_command`, `git_ops`, `lsp_query`, `session_checkpoint`, plus `list_skills`, `load_skill`, and `read_skill_resource`.
  - **Semantic & Language Intelligence**: Tree-sitter AST mapping (`code_outline`, `read_symbol`) and on-demand LRU-capped Language Server bridge (`lsp_diagnostics`, `lsp_definition`, `lsp_references`, `lsp_hover`, `lsp_query`).
  - **Optional Tier 3 Feature Gate (`--features tier3-all`)**: unlocks `code_exec` (Rhai sandbox), `dap_debug` (headless DAP), and `pty_session` (interactive PTY).

- **Agent Plugins 1.0.0, Security Gate & Domain AirPacks**
  - **Plugin Installer & Security Scanner**: 2-step inspection runs static security scanning (`plugin_scanner`), selectively toggles bundled skills/MCP servers, requires explicit confirmation/override on Warn/Critical findings, and stores `${SECRET:...}` values in DPAPI Vault.
  - **Plugin Doctor & Update Preview**: checks file manifest hash drift, PATH binaries, missing secrets, name collisions, and Git upstream updates.
  - **Isolated Python Runtimes (`uv`) & Pack Micro-UIs**: provisions per-plugin environments with selectable extras, disk usage telemetry, Cross-Pack Handoffs (`core_handoff_propose` / `core_handoff_list`), and `airlock-pack://` sandboxed iframes.
  - **Bundled Plugins (`plugins/`)**: `airlock-notebook` (**NotebookAir**), `airlock-image` (**ImageAir**), `agent-reach`, `codebase-memory`, `greenci`, and `scrapling`.
  - **Skills Catalog & Staged Drafts**: discovers workspace, plugin, global, and external `SKILL.md` packs with optional SHA-256 workspace trust verification and review workflow for auto-synthesized `skill_drafts`.

- **Task Automations (`agy -p`)**
  - Cron, minute-interval, incoming webhook, and manual rules supporting 0-token shell/MCP actions or Antigravity CLI escalation (`preflight_then_agent` / `agent_agy`), plus built-in Antigravity CLI status probing and `--stdio` registration.

## Guardrail Modes & Persistent Rollback

- **Read-Only**: Blocks all mutative tools and shell execution across MCP callers and downstream tools.
- **Safe Edit**: Requires interactive confirmation (**Deny**, **Approve Once**, **Approve for Session**) for mutating/shell operations and honors Command Execution Policy (`guarded`, `allowlist`, `hitl`).
- **Autonomous**: Auto-executes inside jailed workspaces while enforcing Sensitive File Guard, Command Guard, and SHA-256 `.airlock/hooks.json` trust checks.
- **SHA-256 Disk Snapshots & Restore Points**: Snapshots persist under `snapshots/` with conflict detection and 1-click file/turn-group revert.

## Prerequisites, Build & CI (Windows GNU Toolchain)

1. Install **Node.js (22+)**, **Rust** (`stable-x86_64-pc-windows-gnu`), and **LLVM-MinGW** (e.g., `MartinStorsjo.LLVM-MinGW.MSVCRT`).
2. Copy `src-tauri\.cargo\config.toml.example` to `src-tauri\.cargo\config.toml` if custom linker paths are needed.
3. Development & Release:
   ```powershell
   .\run-dev.ps1
   .\build-release.ps1
   .\build-release.ps1 -Portable
   .\build-release.ps1 -Bundle
   ```
4. Verification & Tests (mirrors `.github/workflows/ci.yml`):
   ```powershell
   npm run typecheck
   npm test
   npm run build
   cargo check --manifest-path src-tauri/Cargo.toml --all-targets
   cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast
   cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast,tier3-all -- code_mode dap_bridge pty_session test_discover_tools
   cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
   ```

## Local `--stdio` MCP Client Configuration

```json
{
  "mcpServers": {
    "airlock": {
      "command": "D:\\tauri-mcp-hub\\src-tauri\\target\\release\\tauri-mcp-hub.exe",
      "args": ["--stdio"]
    }
  }
}
```
