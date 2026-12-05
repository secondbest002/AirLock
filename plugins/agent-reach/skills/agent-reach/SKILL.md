---
name: agent-reach
description: Read-only web & platform research across YouTube, Web, Reddit, Bilibili, and GitHub via the Airlock Agent Reach MCP plugin. Use when reading URLs, searching videos/subtitles, inspecting GitHub repos/issues/PRs, browsing Reddit threads/comments, or querying Bilibili.
---

# Agent Reach — Airlock Plugin Skill (YouTube, Web, Reddit, Bilibili, GitHub)

Strictly **read-only** research workflow powered by the `agent_reach` downstream MCP server (wrapping the local `agent-reach` CLI v1.6+).

## Supported Channels (Focused 5-Channel Scope)

| Channel | Tier | Common Actions | Auth / Key |
| :--- | :--- | :--- | :--- |
| `youtube` | Default | `search`, `info`, `subtitles`, `transcribe` | None (optional `GROQ_API_KEY` for audio transcription) |
| `web` | Default | `search`, `read` | None (Jina Reader / Exa fallback) |
| `github` | Default | `search`, `repo`, `issue`, `pr` | None |
| `bilibili` | Default | `search`, `info`, `trending`, `subtitles` | None (QR login only for subtitles) |
| `reddit` | Optional | `search`, `post`, `subreddit` | Login via `agent-reach add reddit` + `agent-reach login reddit` (v1.6.1 falls back to public web on transient tool failure) |

## Tool Routing (Prefer MCP Tools First)

Always call the mounted `agent_reach__*` MCP tools rather than running raw shell commands:

1. **`reach_read(url, max_chars?)`**: Read any URL (auto-routes YouTube, GitHub, Reddit, Bilibili, or general Web pages).
2. **`reach_search(channel, query, limit?, max_chars?)`**: Search inside `youtube`, `web`, `reddit`, `bilibili`, or `github`.
3. **`reach_action(channel, action, args?, max_chars?)`**: Run specific read-only subcommands (e.g. `channel="youtube", action="subtitles", args=["<url>"]` or `channel="github", action="issue", args=["owner/repo", "123"]`).
4. **`reach_doctor()`**: Verify local `agent-reach` CLI installation and channel readiness.

## Error Handling & Setup Guidance

- **`NEED_SETUP`**: Inform the user to install Agent Reach from the official GitHub release via `uv` (never `pip install agent-reach`, which is an unofficial PyPI package):
  ```bash
  uv tool install https://github.com/Panniantong/Agent-Reach/releases/latest/download/agent-reach.zip
  agent-reach setup
  ```
- **`NEED_LOGIN`** (e.g. Reddit full access or Bilibili subtitles): Ask the user to run the interactive login command locally in their terminal:
  ```bash
  agent-reach add reddit
  agent-reach login reddit
  ```
- **`RATE_LIMITED` / `PLATFORM_BLOCKED` / `TIMEOUT`**: Do not hammer the platform in tight loops. Wait briefly, narrow the query, or report the upstream limit clearly.
- **Cloudflare Turnstile / Empty JS SPA Escalation**: When `reach_read` hits `PLATFORM_BLOCKED`, a Cloudflare Turnstile challenge, or an empty JS-rendered SPA shell, escalate to the opt-in `scrapling` plugin (`scrapling__*` MCP tools) if enabled.

## Hard Safety & Concurrency Rules

- **Strictly read-only**: Never post, comment, vote, like, follow, or send messages.
- **No credential handling**: Never ask for passwords, cookies, or log in on the user's behalf.
- **No background auto-installs**: Never install or upgrade `agent-reach` automatically during a normal research query.
- **Browser concurrency**: Keep browser-backed requests (such as Reddit login mode) to at most 2 concurrent calls per platform and >=10s between repeated searches.
