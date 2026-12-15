---
name: greenci
description: Use when running or debugging .github/workflows/ci.yml jobs locally before pushing via greenci MCP. Do NOT use for remote GitHub Actions logs (use gh CLI) or non-CI builds.
---

# greenci — Airlock Local GitHub Actions Verifier

Local CI verification workflow powered by the native Rust `greenci` downstream MCP server (`greenci mcp`, lazy stdio with 300s idle shutdown).

## Mapping to `.github/workflows/ci.yml`

| Job | Runner | Local Execution on Windows | Verified Checks |
| :--- | :--- | :--- | :--- |
| `frontend` | `ubuntu-latest` | **WSL or Docker** (preserves Linux OS parity) | `npm ci`, `npm run typecheck`, `npm test`, `npm run build` |
| `rust` | `windows-latest` | **Native Windows host** (reuses incremental `target/`) | `cargo check --all-targets`, `cargo test` (`semantic-ast`), `cargo clippy` |
| `plugin-agent-reach`, `plugin-airlock-notebook`, `headless-linux` | `ubuntu-latest` | **WSL or Docker** | Python unit tests & Linux `airlock-headless` release build |

## Core Workflow

1. **Check environment readiness (`greenci doctor`)**:
   - Run `greenci doctor` first when starting a session or diagnosing missing runtimes (confirms `greenci` binary, Rust/Node toolchains, and WSL/Docker availability for `ubuntu-latest` jobs).
2. **Run targeted or branch-scoped CI (`greenci run`)**:
   - Running `greenci run` with no arguments executes only workflows triggered by pushing the current branch, so release workflows (such as `.github/workflows/release-windows.yml`) are never triggered accidentally unless explicitly requested.
   - Target a single job during active development:
     ```bash
     greenci run ci.yml -j rust
     greenci run ci.yml -j frontend
     ```
3. **Iterate on failures (`greenci rerun`)**:
   - After fixing a failed step, use `greenci rerun` to resume from the failing step without re-executing earlier passing steps.
   - **Pre-tag release gate**: Because `greenci rerun` skips already-passed steps, always finish with a full `greenci run` before tagging a release.

## BP-18 Verification Ledger Synergy

- After a clean `greenci run` pass (including structured `--json` job summaries when available), record the verified outcome as a high-confidence entry in AirLock's **Verification Ledger** (for example: `claim: "ci.yml rust job passes locally"`).
- Never record a partial `greenci rerun` as full-pipeline release proof; record only the exact job or full workflow that was executed and observed passing.

## Guardrails & Manual Hook Policy

- **Low-End Hardware guardrails**: Target a single `job` (e.g., `job: "rust"` or `job: "frontend"`) instead of full-workflow parallel runs, pass `wait_seconds: 15` and poll `greenci_status`, and prefer `host: true` for `frontend` on `<6 GB` RAM Windows hosts to avoid 2+ GB WSL2 `vmmem` overhead.
- **Non-read-only execution**: Local CI runs execute shell commands on the Windows host (`windows-latest`) or inside WSL/Docker (`ubuntu-latest`). Treat `greenci` execution tools as mutative and subject to AirLock's workspace guardrail and Safe Edit confirmation.
- **Manual pre-push hook policy**: `greenci hook install` is strictly opt-in. Run it **only** when the user explicitly requests installing a local git hook—AirLock never modifies `.git/hooks` automatically.

## Known Upstream Limitations

- GitHub-hosted workflow features **`permissions`**, **`concurrency`**, **`environments`**, and **OIDC** tokens are ignored during local execution.
- `greenci rerun` skips previously passed steps; run a full `greenci run` before cutting a release tag.

## Setup (`NEED_SETUP` / Binary Missing on `PATH`)

If `greenci` is not installed on `PATH`, do not run automated background installers. Instruct the user to install the official binary from `https://github.com/EL4CTEO/greenci`:

```bash
cargo install --locked greenci
greenci doctor
```

Alternatively, download a release archive directly from the official GitHub Releases page at `https://github.com/EL4CTEO/greenci/releases`, add `greenci` to `PATH`, and confirm WSL or Docker is available for `ubuntu-latest` jobs.
