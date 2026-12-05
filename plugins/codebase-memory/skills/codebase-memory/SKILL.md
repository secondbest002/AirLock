---
name: codebase-memory
description: Opt-in cross-system codebase knowledge graph via codebase-memory-mcp for multi-hop caller/callee traces, dead-code detection, and cross-system blast-radius queries beyond single-language lsp_bridge.rs.
---

# Codebase Memory (`codebase-memory-mcp`)

Opt-in lazy stdio MCP pack wrapping [DeusData/codebase-memory-mcp](https://github.com/DeusData/codebase-memory-mcp) (pure C, SQLite, vendored tree-sitter). Use it when whole-repo or cross-language graph queries exceed single-language LSP navigation.

## Routing: `lsp_bridge.rs` vs `codebase-memory`

1. **Default tier (AirLock built-in `lsp_query` / `lsp_bridge.rs`):** Use AirLock's native LSP tools first for single-language `definition`, `references`, `hover`, `diagnostics`, and direct 1-hop `impact` checks.
2. **Escalation tier (`codebase_memory__*`):** Switch to this opt-in pack when you need:
   - **Multi-hop caller/callee traces** across deep call chains or repository boundaries.
   - **Dead-code detection** across indexed modules and entry points.
   - **Cross-system blast-radius analysis** spanning polyglot codebases and infrastructure-to-code dependencies (for example, frontend TypeScript invoking Rust/Tauri commands or backend services).

## Local Opt-In Binary & Signing Policy

- **Not bundled in AirLock releases:** AirLock intentionally does **not** bundle unsigned third-party `.exe` binaries inside the release installer.
- **Opt-in local installation (`NEED_SETUP`):** Enable this pack on demand from `Hub & Tools`, then obtain the official release binary (including Windows `amd64`) or build from source at `https://github.com/DeusData/codebase-memory-mcp` and place `codebase-memory-mcp` on your system `PATH`.
- **Lifecycle:** Configured with `lazy: true` and `idle_timeout_secs: 300` so idle memory usage stays at 0 MB when not actively queried. Verify binary readiness with AirLock's `plugin_doctor`.

## Usage Guardrails

- Keep graph queries scoped to the target repository and specific symbols or depth limits so responses stay compact under AirLock's output guard.
- Treat graph results as read-only architectural intelligence; perform all code edits through AirLock's jailed editing tools with normal workspace guardrails.
