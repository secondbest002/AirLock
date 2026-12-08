# Blueprint 20 — Lazy Downstream Plugin Packs (`Scrapling` & `greenci`)

- **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)
- **Live Codebase Baseline:** `v0.4.0` (following `plugins/agent-reach/` & `plugins/airlock-notebook/` packaging standard)
- **Series Scope (3-Blueprint Wave 3):**
  - **BP-18 (Drafted):** Verification Ledger & Evidence Gate + Local Procedural Memory / Continuous Learning
  - **BP-19 (Drafted):** Plugin & Skill Security Scanner (*AgentShield* patterns) + Manifest-Driven Skill/Plugin Manager
  - **BP-20 (This File):** Lazy Downstream Plugin Packs (`Scrapling` + `greenci`)
- **Governing Skills:** `airlock-blueprint-workflow`, `lean-build`, `mcp-builder`, `tdd-red-green`, `verify-and-stop`
- **Status:** Locked Architecture (Ready for Implementation — includes optional `codebase-memory-mcp` pack)

## 1. Executive Summary & Lean Integration Strategy

Instead of baking Python scraping frameworks or CI runners into AirLock's Rust/Tauri core binary, both [D4Vinci/Scrapling](https://github.com/D4Vinci/Scrapling) and [EL4CTEO/greenci](https://github.com/EL4CTEO/greenci) ship as **self-contained, lazy-loaded AirLock plugin packs** under `plugins/`—following the exact pattern proven by `plugins/agent-reach/`:
- `plugin.json` (metadata, version, tags, license attribution)
- `mcp.json` (`transport: "stdio"`, `lazy: true`, `idle_timeout_secs: 300`, `${PLUGIN_DIR}` & `${SECRET:...}` interpolation)
- `skills/<name>/SKILL.md` (strict routing rules, `NEED_SETUP` onboarding, safety/concurrency guardrails)

Both packs are designed from day one to score **`Clean`** in BP-19's `plugin_scanner` (pinned binaries, no unpinned `npx -y @latest`, no secret exfiltration) and integrate cleanly with BP-18's Verification Ledger (`greenci` pass/fail JSON feeds directly into verified evidence).

### Explicit Non-Goals (Lean Guardrails)
- **No bundling Chromium/Playwright or Python virtualenvs inside the AirLock installer.** Users install `scrapling` / `greenci` locally on demand; `plugin_doctor` (BP-19) verifies binary readiness.
- **No replacing `plugins/agent-reach`.** `agent-reach` remains the fast default for YouTube/GitHub/Reddit/Bilibili/general web; `scrapling` is the specialized escalation tier for JS-heavy, Cloudflare-protected, or structured-extraction web pages.
- **No automatic `git push` hook mutation.** `greenci hook install` is strictly opt-in by the user.

## 2. Plugin Pack 1 — `plugins/scrapling/` (Stealth Web Fetch & RAG Markdown)

### 2.1 Directory Layout
```text
plugins/scrapling/
├── LICENSE                  # BSD-3-Clause attribution (D4Vinci/Scrapling)
├── plugin.json              # AirLock plugin manifest
├── mcp.json                 # Lazy stdio MCP server config
└── skills/
    └── scrapling/
        └── SKILL.md         # Escalation routing from agent-reach + anti-injection rules
```

### 2.2 MCP Server Integration (`plugins/scrapling/mcp.json`)
Scrapling ships an official built-in MCP server (`scrapling mcp`) with stealth Chromium/Cloudflare Turnstile handling, ad-blocking, prompt-injection sanitization, and `page.markdown()` extraction.

```json
{
  "mcpServers": {
    "scrapling": {
      "transport": "stdio",
      "command": "scrapling",
      "args": ["mcp"],
      "lazy": true,
      "idle_timeout_secs": 300,
      "env": {
        "PYTHONUNBUFFERED": "1",
        "PYTHONIOENCODING": "utf-8",
        "HTTPS_PROXY": "${SECRET:HTTPS_PROXY}"
      }
    }
  }
}
```

### 2.3 Escalation Routing with `plugins/agent-reach`
In `plugins/scrapling/skills/scrapling/SKILL.md`:
1. **Default tier (`agent-reach`):** Use `agent_reach__reach_read` first for static pages, GitHub, YouTube, Reddit, and Bilibili (faster, zero browser spin-up).
2. **Escalation tier (`scrapling`):** Switch to `scrapling__*` when:
   - `agent-reach` returns `PLATFORM_BLOCKED`, Cloudflare Turnstile/Interstitial challenge, or empty SPA shell (JS-rendered content).
   - User needs CSS/XPath structured extraction, background XHR/API response capture, or clean RAG-ready Markdown from complex pages.
3. **Token & Safety Guardrails:**
   - Prefer Markdown/CSS-scoped extraction over dumping full raw HTML (keeps WebMCP payloads well under AirLock's Token Guard threshold).
   - Strictly **read-only** by default: never submit forms, log in with user passwords, or perform purchases via Scrapling.
   - `NEED_SETUP` message points to pinned official install (`uv tool install "scrapling[ai]"` + `scrapling install`).

## 3. Plugin Pack 2 — `plugins/greenci/` (Local GitHub Actions Verifier)

### 3.1 Directory Layout
```text
plugins/greenci/
├── LICENSE                  # Apache-2.0 attribution (EL4CTEO/greenci)
├── plugin.json              # AirLock plugin manifest
├── mcp.json                 # Lazy stdio MCP server config (`greenci mcp`)
└── skills/
    └── greenci/
        └── SKILL.md         # Local CI verification & step-level rerun workflow
```

### 3.2 Fit with `@tauri-mcp-hub`'s Live CI (`.github/workflows/ci.yml`)
Verified against live `.github/workflows/ci.yml`:
- **`frontend` job (`runs-on: ubuntu-latest`):** runs `npm ci`, `npm run typecheck`, `npm test`, `npm run build`. On Windows, `greenci` executes this via **WSL or Docker** (never faking OS parity).
- **`rust` job (`runs-on: windows-latest`):** runs `cargo check --all-targets`, `cargo test`, `clippy`. On Windows, `greenci` executes this **natively on host**, with incremental target reuse and step-level `greenci rerun` after a fix.

### 3.3 MCP Server Integration (`plugins/greenci/mcp.json`)
`greenci` ships a native Rust stdio MCP server (`greenci mcp`) and structured `--json` failure summaries:

```json
{
  "mcpServers": {
    "greenci": {
      "transport": "stdio",
      "command": "greenci",
      "args": ["mcp"],
      "lazy": true,
      "idle_timeout_secs": 300
    }
  }
}
```

### 3.4 Guardrails & BP-18 Verification Ledger Synergy
- **Guardrail Classification:** Running local CI workflows executes shell commands on the host (`windows-*`) or WSL/Docker (`ubuntu-*`), so `greenci` mutative/run tools MUST remain **non-read-only** (subject to AirLock's workspace guardrail & Safe Edit confirmation).
- **Safe Default Behavior:** `greenci run` with no arguments only executes workflows triggered by pushing the current branch (so `.github/workflows/release-windows.yml` is never accidentally triggered unless explicitly requested).
- **BP-18 Synergy:** Passing `greenci run` jobs can be recorded directly as high-confidence entries in the **Verification Ledger** (`claim: "ci.yml rust job passes locally"`), giving pre-push proof before tagging a release.
- **Known Upstream Limitations (Documented in `SKILL.md`):** `permissions`, `concurrency`, `environments`, and OIDC are ignored locally; `greenci rerun` skips already-passed steps, so final pre-tag verification should finish with a full `greenci run`.

## 4. Plugin Pack 3 (Optional) — `plugins/codebase-memory/` (Cross-System Call Graph)

- **Upstream:** [DeusData/codebase-memory-mcp](https://github.com/DeusData/codebase-memory-mcp) (Pure C + SQLite + vendored tree-sitter, MIT, official Windows `amd64` binary).
- **Role:** Optional lazy stdio plugin (`command: "codebase-memory-mcp"`, `lazy: true`, `idle_timeout_secs: 300`) for multi-hop caller/callee traces, dead-code detection, and cross-system infra-to-code blast-radius queries beyond single-language `lsp_bridge.rs`.
- **Windows Signing Note:** Keep opt-in (user downloads or builds binary locally) and avoid bundling unsigned third-party `.exe` inside AirLock's release installer.

## 5. Compatibility with BP-19 (`plugin_scanner` & `plugin_doctor`)

| Check | `plugins/scrapling` | `plugins/greenci` | `plugins/codebase-memory` |
| :--- | :--- | :--- | :--- |
| **`plugin_scanner` Static Audit** | `Clean` (direct binary `scrapling`) | `Clean` (direct Rust binary `greenci`) | `Clean` (direct C binary `codebase-memory-mcp`) |
| **`plugin_doctor` Binary Check** | Checks `scrapling` on `PATH` | Checks `greenci` on `PATH` (+ Docker/WSL hint) | Checks `codebase-memory-mcp` on `PATH` |
| **Lazy Resource Footprint** | 0 MB idle; 300s auto-shutdown | 0 MB idle; 300s auto-shutdown | 0 MB idle; 300s auto-shutdown |

## 6. Phased Implementation Plan (Preview)

1. **Phase 1 — `plugins/greenci/` Pack:** Author `plugin.json`, `mcp.json`, `LICENSE`, and `skills/greenci/SKILL.md`; verify discovery via `list_skills` and test `greenci doctor` / `greenci run ci.yml -j rust` against `@tauri-mcp-hub`.
2. **Phase 2 — `plugins/scrapling/` Pack:** Author `plugin.json`, `mcp.json`, `LICENSE`, and `skills/scrapling/SKILL.md`; add cross-reference note in `plugins/agent-reach/skills/agent-reach/SKILL.md` for Cloudflare/SPA escalation.
3. **Phase 3 — `plugins/codebase-memory/` Pack & BP-19 Compliance:** Author opt-in `codebase-memory` pack and validate all 3 packs against `plugin_scanner` and `plugin_doctor`.

## 7. Locked Architecture Decisions

1. **Direct Binary Invocation (No Wrapper Bloat):** Invoke `scrapling mcp`, `greenci mcp`, and `codebase-memory-mcp` directly via `mcp.json` (zero wrapper scripts to maintain); AirLock's Token Guard handles output capping and BP-19 `plugin_doctor` handles `PATH` / `NEED_SETUP` diagnostics cleanly.
2. **Opt-In Plugin Templates:** Ship all 3 packs under `plugins/` as opt-in templates enabled on demand from `Hub & Tools`, ensuring users who do not install those external binaries never encounter missing-binary errors.
3. **Manual Pre-Push Hook Policy:** Keep `greenci hook install` strictly manual/opt-in via CLI or explicit user request—AirLock never auto-mutates `.git/hooks`.
