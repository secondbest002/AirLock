<div align="center">

<img src="src-tauri/icons/icon.png" alt="Airlock Logo" width="96" height="96" />

# Airlock (`tauri-mcp-hub`)

**Local-first, token-efficient desktop MCP server, remote tunnel bridge, downstream MCP aggregator, and domain pack studio.**

Built with **Tauri v2**, **Rust (Axum)**, and **Vanilla TypeScript** featuring the **Precision Studio** interface (`MCP Bridge`, `Hub & Tools`, `Live Monitor`, `Diff & Audit`, `Task Automations`, plus **CodeAir**, **NotebookAir**, and **ImageAir**).

[![Latest Release](https://img.shields.io/github/v/release/secondbest002/AirLock?style=flat-square&logo=github)](https://github.com/secondbest002/AirLock/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/secondbest002/AirLock/total?style=flat-square&logo=github)](https://github.com/secondbest002/AirLock/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/secondbest002/AirLock/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/secondbest002/AirLock/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6?style=flat-square&logo=windows)](https://github.com/secondbest002/AirLock/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-green?style=flat-square)](./LICENSE)

[Download](#-download--quick-start) · [Connect AI Clients](#-connect-your-ai-clients) · [Architecture](#-architecture) · [Security & Guardrails](#-security-guardrails--rollback) · [Build from Source](#-build-from-source)

</div>

## Why Airlock?

Managing MCP servers across multiple AI clients quickly becomes fragile: duplicated JSON files, plaintext API keys, noisy tool schemas burning context tokens, and zero rollback when an agent edits the wrong file. Airlock consolidates everything into one fast, local-first Rust desktop hub.

| Capability | Airlock (`v1.0.0`) | Manual Client JSON | Cloud MCP Gateways |
| :--- | :--- | :--- | :--- |
| **Unified Endpoint & Aggregator** | Single local HTTP/Stdio + HTTPS tunnel multiplexing all downstream MCPs | Separate config per client & server | Requires cloud relay |
| **Security & Approval Gate** | OAuth 2.1 + PKCE, 3 Guardrail modes, Windows DPAPI Vault, interactive approval | None (full local shell/file access) | Depends on vendor |
| **Token Efficiency** | Compact tool profile, progressive `SKILL.md` loading, AST/LSP reads, Token Guard | Full raw tool dumps every turn | Limited |
| **Safe Editing & Rollback** | SHA-256 disk snapshots with 1-click file & turn-group revert | Manual `git checkout` | Not applicable |
| **Deployment & Privacy** | 100% local-first, **NSIS Installer** or **True Portable ZIP**, zero telemetry | Local only | Data leaves machine |

## Download & Quick Start

Download the latest Windows release from [GitHub Releases](https://github.com/secondbest002/AirLock/releases/latest):

| Edition | File | Data Storage Location | Best For |
| :--- | :--- | :--- | :--- |
| **Windows Installer (NSIS)** | `Airlock_*_x64-setup.exe` | `%USERPROFILE%\.smart-tauri-hub\` | Standard desktop installation with Start Menu shortcut |
| **True Portable (ZIP)** | `Airlock-*-windows-x64-portable.zip` | `./airlock-data/` (next to `.exe`, including WebView2 cache) | USB drives, isolated setups, zero registry footprint |

> [!WARNING]
> **Windows SmartScreen Notice:** Prebuilt releases are currently not signed with a paid Authenticode certificate. On first launch, Windows may display *"Windows protected your PC"*. Click **More info → Run anyway** to proceed. All release assets include `SHA256SUMS.txt` for integrity verification.

### 30-Second Setup
1. Launch **Airlock** (it runs in the system tray and binds locally to `http://127.0.0.1:9494` by default).
2. Add one or more project folders as **Workspaces** (`@alias`) and pick a **Guardrail Mode** (`Read-Only`, `Safe Edit`, or `Autonomous`).
3. Click **Copy MCP URL + Token** from the dashboard or system tray, or connect via local `--stdio` below.

## Connect Your AI Clients

Airlock supports both **Streamable HTTP JSON-RPC 2.0** (`http://127.0.0.1:9494/mcp/<token>`, or remote HTTPS via Cloudflare Tunnel / Tailscale Funnel with OAuth 2.1) and a **Local Stdio Bridge** (`tauri-mcp-hub.exe --stdio`) that proxies to the running desktop Hub (or falls back to embedded mode if the GUI is closed).

<details open>
<summary><strong>Claude Desktop</strong> (<code>%APPDATA%\Claude\claude_desktop_config.json</code>)</summary>

```json
{
  "mcpServers": {
    "airlock": {
      "command": "C:\\Users\\<YOUR_USER>\\AppData\\Local\\Airlock\\tauri-mcp-hub.exe",
      "args": ["--stdio"]
    }
  }
}
```

</details>

<details>
<summary><strong>Cursor</strong> (<code>~/.cursor/mcp.json</code> or project <code>.cursor/mcp.json</code>)</summary>

```json
{
  "mcpServers": {
    "airlock": {
      "url": "http://127.0.0.1:9494/mcp/<YOUR_TOKEN>"
    }
  }
}
```

</details>

<details>
<summary><strong>VS Code</strong> (<code>.vscode/mcp.json</code> or User <code>mcp.json</code>)</summary>

```json
{
  "servers": {
    "airlock": {
      "type": "http",
      "url": "http://127.0.0.1:9494/mcp/<YOUR_TOKEN>"
    }
  }
}
```

</details>

<details>
<summary><strong>Windsurf / Gemini CLI</strong> (<code>mcp_config.json</code> / <code>~/.gemini/settings.json</code>)</summary>

```json
{
  "mcpServers": {
    "airlock": {
      "command": "<PATH_TO_AIRLOCK>\\tauri-mcp-hub.exe",
      "args": ["--stdio"]
    }
  }
}
```

</details>

<details>
<summary><strong>Headless Server (Linux / Remote Hosts)</strong></summary>

```bash
airlock-headless \
  --port 9494 \
  --token "<YOUR_TOKEN>" \
  --guardrail safe-edit \
  --workspace @app=/path/to/repo
```

</details>

## Architecture

```mermaid
flowchart LR
    Clients["AI Clients<br/>(Web, Claude, Cursor, VS Code, Gemini)"]
    Transport["Transport Layer<br/>Streamable HTTP / OAuth 2.1<br/>Cloudflare & Tailscale Tunnel<br/>Local --stdio Bridge"]
    Core["Airlock Core (Rust + Axum)<br/>Guardrails · Approval Gate<br/>Token Guard · DPAPI Vault<br/>SHA-256 Snapshots · SQLite Ledger"]
    Tools["Built-in Smart Tools<br/>batch_inspect · multi_surgical_edit<br/>Tree-sitter AST · LSP · Git · Jobs"]
    Agg["MCP Aggregator<br/>Downstream HTTP & Stdio<br/>(namespace__tool)"]
    Packs["Domain AirPacks & Micro-UIs<br/>CodeAir · NotebookAir · ImageAir<br/>agent-reach · greenci · scrapling"]

    Clients <--> Transport
    Transport <--> Core
    Core --> Tools
    Core --> Agg
    Core --> Packs
```

## Core Capabilities

- **MCP Bridge, Aggregator & Remote Tunnel**
  - Streamable HTTP JSON-RPC 2.0 (`POST/GET/DELETE /mcp` and `/mcp/:token`) + `GET /health`.
  - **OAuth 2.1 Dynamic Client Registration + PKCE** with interactive approval (**Deny**, **Approve Once**, **Approve & Trust**) and per-client **Scope Policies** (`force_read_only`, workspace allowlist, tool allowlist/denylist).
  - Remote HTTPS via **Cloudflare Quick Tunnel**, **Cloudflare Named Tunnel** (`TUNNEL_TOKEN`), or **Tailscale Funnel** with redacted live logs and an automatic idle watcher.
  - **MCP Aggregator**: multiplexes downstream HTTP and Stdio MCP servers under `namespace__tool` with unified guardrails, `elicitation/create` UI forms, Token Guard compression, and audit logging.
  - **MCP 2026 Protocol**: Resources (`workspace://overview`, `workspace://git/diff`, `workspace://audit/recent`, `workspace://jobs/active`, `workspace://file/{rel_path}`), Prompts, `tasks/get|result|list|cancel`, `server/discover`, `_meta.cacheControl`, and `Mcp-Method` / `Mcp-Name` headers.

- **Built-in Code Intelligence & Smart Tools**
  - **Compact Profile + Progressive Skills**: `list_workspaces`, `discover_tools`, `batch_inspect`, `multi_surgical_edit`, `write_file_jailed`, `file_ops`, `run_command`, `git_ops`, `lsp_query`, `session_checkpoint`, plus `list_skills`, `load_skill`, and `read_skill_resource`.
  - **Semantic & Language Intelligence**: Tree-sitter AST mapping (`code_outline`, `read_symbol`) and on-demand LRU-capped Language Server bridge (`lsp_diagnostics`, `lsp_definition`, `lsp_references`, `lsp_hover`, `lsp_query`).
  - **Tier 3 Feature Gate (`--features tier3-all`, enabled by default)**: `code_exec` (Rhai sandbox), `dap_debug` (headless DAP), and `pty_session` (interactive PTY).

- **Agent Plugins, Security Scanner & Domain AirPacks**
  - **2-Step Plugin Installer & Static Scanner**: inspects incoming plugins (`plugin_scanner`), selectively toggles bundled skills/MCPs, enforces confirmation on Warn/Critical findings, and stores `${SECRET:...}` values in the DPAPI Vault.
  - **Isolated Python Runtimes (`uv`) & Sandboxed Pack Micro-UIs**: per-plugin virtual environments with disk usage telemetry, Cross-Pack Handoffs, and `airlock-pack://` sandboxed iframes.
  - **Bundled Packs (`plugins/`)**: `airlock-notebook` (**NotebookAir**), `airlock-image` (**ImageAir**), `agent-reach`, `codebase-memory`, `greenci`, and `scrapling`.

- **Task Automations (`agy -p`)**
  - Cron, minute-interval, incoming webhook, and manual rules supporting zero-token shell/MCP actions or Antigravity CLI escalation (`preflight_then_agent` / `agent_agy`).

## Security, Guardrails & Rollback

| Guardrail Mode | Mutative File/Git Tools | Shell Execution | Best Used For |
| :--- | :--- | :--- | :--- |
| **Read-Only** | Blocked | Blocked | Code reviews, audits, untrusted clients |
| **Safe Edit** | Interactive approval (**Deny / Once / Session**) | Honors Command Policy (`guarded`, `allowlist`, `hitl`) | Daily interactive coding |
| **Autonomous** | Auto-executed inside jailed workspaces | Enforces Sensitive File Guard, Command Guard & `.airlock/hooks.json` SHA-256 trust | Trusted agent workflows |

- **Secrets & Storage**: Secrets (`secrets.dpapi`) are encrypted with Windows DPAPI (bound to the current Windows user/machine). SQLite memory/verification ledgers (`memory.db`) and SHA-256 disk snapshots (`snapshots/`) live in `~/.smart-tauri-hub/` by default.
- **True Portable Mode**: Place a `portable.flag` file (or an `airlock-data/` folder) beside `tauri-mcp-hub.exe`, launch with `--portable`, or set `AIRLOCK_DATA_DIR` to keep all state and WebView2 cache self-contained.
- **1-Click Rollback**: Every edit records SHA-256 snapshots and restore points with conflict detection for single-file or multi-file turn-group revert.

## Troubleshooting & FAQ

- **Port `9494` is already in use**: Change the port in **MCP Bridge → Settings** or close any orphaned instance. Airlock uses a single-instance lock so relaunching focuses the active window.
- **Missing WebView2 Runtime on Windows**: The NSIS installer automatically runs Microsoft's WebView2 bootstrapper (`downloadBootstrapper`). If offline, install the [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) manually.
- **Switching from Portable to Installer (or vice versa)**: Copy the contents of `airlock-data/` (excluding `webview2/`) into `%USERPROFILE%\.smart-tauri-hub\` on the same Windows user account so DPAPI secrets remain readable.

## Build from Source

<details>
<summary><strong>Windows GNU Toolchain Prerequisites, Build & Verification Commands</strong></summary>

1. Install **Node.js (22+)**, **Rust** (`stable-x86_64-pc-windows-gnu`), and **LLVM-MinGW** (e.g., `MartinStorsjo.LLVM-MinGW.MSVCRT`).
2. Copy `src-tauri\.cargo\config.toml.example` to `src-tauri\.cargo\config.toml` if custom linker paths are needed.
3. Development & Release scripts:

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

</details>

## Roadmap

- [ ] Enhanced in-app **Auto-Updater** (streaming progress bar, periodic background checks, graceful server shutdown before install, and automatic True Portable ZIP self-swap)
- [ ] Desktop QoL: **Autostart on OS login** (`--minimized`), **Window State Persistence**, **Win32 Job Object** orphan process cleanup, and **Export Sanitized Diagnostics**
- [ ] One-click **AI Client Config Auto-Inject** (Claude Desktop, Cursor, VS Code, Windsurf, Gemini CLI)
- [ ] Cross-platform desktop releases (macOS & Linux AppImage)

## Contributing & License

Issues, bug reports, and pull requests are welcome via [GitHub Issues](https://github.com/secondbest002/AirLock/issues). Run `npm run verify:gate` and `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` before submitting PRs.

Released under the [MIT License](./LICENSE).
