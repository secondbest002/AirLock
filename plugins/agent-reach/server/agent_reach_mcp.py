#!/usr/bin/env python3
"""Thin zero-dependency stdio MCP server wrapping the local Agent Reach CLI.

Focused on 5 read-only channels: youtube, web, reddit, bilibili, github.
Speaks newline-delimited JSON-RPC 2.0 compatible with Airlock McpHubManager.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

SERVER_NAME = "airlock-agent-reach"
SERVER_VERSION = "0.1.0"
PROTOCOL_VERSION = "2024-11-05"

ALLOWED_CHANNELS = ("youtube", "web", "reddit", "bilibili", "github")
BLOCKED_ACTIONS = frozenset(
    {
        "setup",
        "add",
        "remove",
        "login",
        "logout",
        "configure",
        "update",
        "uninstall",
        "skill",
        "post",
        "comment",
        "reply",
        "like",
        "upvote",
        "downvote",
        "dm",
        "message",
        "delete",
    }
)

DEFAULT_MAX_CHARS = 12000
MIN_MAX_CHARS = 500
MAX_MAX_CHARS = 50000
DEFAULT_TIMEOUT_SECS = 90

INSTALL_GUIDE = (
    "Agent Reach CLI is not installed on this machine. Install it from the official "
    "GitHub release using uv (do NOT use 'pip install agent-reach'):\n"
    "  uv tool install https://github.com/Panniantong/Agent-Reach/releases/latest/download/agent-reach.zip\n"
    "  agent-reach setup\n"
    "For full Reddit access with login:\n"
    "  agent-reach add reddit\n"
    "  agent-reach login reddit"
)


def find_agent_reach_bin() -> str | None:
    """Locate the agent-reach executable on PATH or standard uv tool bin paths."""
    found = shutil.which("agent-reach")
    if found:
        return found
    home = Path.home()
    candidates = [
        home / ".local" / "bin" / "agent-reach.exe",
        home / ".local" / "bin" / "agent-reach",
        home / ".agent-reach" / "bin" / "agent-reach.exe",
        home / ".agent-reach" / "bin" / "agent-reach",
    ]
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    return None


def build_clean_env(base_env: dict[str, str] | None = None) -> dict[str, str]:
    """Sanitize optional secret env vars so empty placeholders never break requests/proxy."""
    env = dict(os.environ if base_env is None else base_env)
    for key in ("GROQ_API_KEY", "HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"):
        if key in env and not env[key].strip():
            env.pop(key, None)
    env.setdefault("PYTHONIOENCODING", "utf-8")
    return env


def clamp_max_chars(value: Any) -> int:
    try:
        n = int(value)
    except (TypeError, ValueError):
        return DEFAULT_MAX_CHARS
    return max(MIN_MAX_CHARS, min(MAX_MAX_CHARS, n))


def truncate_text(text: str, max_chars: int) -> tuple[str, bool]:
    if len(text) <= max_chars:
        return text, False
    omitted = len(text) - max_chars
    return f"{text[:max_chars]}\n\n... [truncated {omitted} chars; increase max_chars if needed]", True


def run_cli(
    cli_args: list[str],
    timeout_secs: int = DEFAULT_TIMEOUT_SECS,
    max_chars: int = DEFAULT_MAX_CHARS,
) -> dict[str, Any]:
    """Invoke agent-reach CLI and return a normalized dict payload."""
    bin_path = find_agent_reach_bin()
    if not bin_path:
        return {
            "ok": False,
            "error": {
                "code": "NEED_SETUP",
                "message": INSTALL_GUIDE,
            },
        }

    cmd = [bin_path, *cli_args]
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_secs,
            env=build_clean_env(),
        )
    except subprocess.TimeoutExpired:
        return {
            "ok": False,
            "error": {
                "code": "TIMEOUT",
                "message": f"agent-reach timed out after {timeout_secs}s.",
            },
        }
    except OSError as exc:
        return {
            "ok": False,
            "error": {
                "code": "EXEC_ERROR",
                "message": f"Failed to execute agent-reach: {exc}",
            },
        }

    stdout = (proc.stdout or "").strip()
    stderr = (proc.stderr or "").strip()

    # Try parsing native Agent Reach JSON envelope first
    if stdout:
        try:
            parsed = json.loads(stdout)
            serialized = json.dumps(parsed, ensure_ascii=False, indent=2)
            trimmed, was_truncated = truncate_text(serialized, max_chars)
            return {
                "ok": proc.returncode == 0 and parsed.get("ok", True) is not False,
                "exit_code": proc.returncode,
                "truncated": was_truncated,
                "text": trimmed,
            }
        except json.JSONDecodeError:
            pass

    combined = stdout if stdout else stderr
    if not combined:
        combined = f"agent-reach exited with code {proc.returncode} and empty output."
    trimmed, was_truncated = truncate_text(combined, max_chars)
    return {
        "ok": proc.returncode == 0,
        "exit_code": proc.returncode,
        "truncated": was_truncated,
        "text": trimmed,
    }


def validate_channel(raw: Any) -> tuple[str | None, str | None]:
    channel = str(raw or "").strip().lower()
    if channel not in ALLOWED_CHANNELS:
        return None, (
            f"Unsupported channel '{channel}'. Allowed channels: {', '.join(ALLOWED_CHANNELS)}."
        )
    return channel, None


def handle_tool_call(name: str, arguments: dict[str, Any]) -> dict[str, Any]:
    """Execute one MCP tool call and return an MCP CallToolResult dict."""
    args = arguments if isinstance(arguments, dict) else {}
    max_chars = clamp_max_chars(args.get("max_chars", DEFAULT_MAX_CHARS))

    if name == "reach_doctor":
        bin_path = find_agent_reach_bin()
        if not bin_path:
            payload = {
                "ok": False,
                "installed": False,
                "allowed_channels": list(ALLOWED_CHANNELS),
                "error": {"code": "NEED_SETUP", "message": INSTALL_GUIDE},
            }
            return _mcp_text_result(json.dumps(payload, ensure_ascii=False, indent=2), is_error=True)

        doctor_res = run_cli(["doctor"], timeout_secs=45, max_chars=max_chars)
        channels_res = run_cli(["channels"], timeout_secs=30, max_chars=max_chars)
        summary = {
            "ok": doctor_res.get("ok", False),
            "installed": True,
            "binary": bin_path,
            "allowed_channels": list(ALLOWED_CHANNELS),
            "doctor": doctor_res.get("text", ""),
            "channels": channels_res.get("text", ""),
        }
        return _mcp_text_result(
            json.dumps(summary, ensure_ascii=False, indent=2),
            is_error=not doctor_res.get("ok", False),
        )

    if name == "reach_read":
        url = str(args.get("url") or "").strip()
        if not url or not (url.startswith("http://") or url.startswith("https://")):
            return _mcp_text_result(
                "Invalid 'url': must start with http:// or https://.",
                is_error=True,
            )
        res = run_cli(["read", url], max_chars=max_chars)
        return _format_cli_result(res)

    if name == "reach_search":
        channel, err = validate_channel(args.get("channel"))
        if err:
            return _mcp_text_result(err, is_error=True)
        query = str(args.get("query") or "").strip()
        if not query:
            return _mcp_text_result("Missing required 'query' string.", is_error=True)
        cli_args = [channel, "search", query]
        limit = args.get("limit")
        if limit is not None:
            try:
                limit_int = max(1, min(30, int(limit)))
                cli_args.extend(["--limit", str(limit_int)])
            except (TypeError, ValueError):
                return _mcp_text_result("'limit' must be an integer between 1 and 30.", is_error=True)
        res = run_cli(cli_args, max_chars=max_chars)
        return _format_cli_result(res)

    if name == "reach_action":
        channel, err = validate_channel(args.get("channel"))
        if err:
            return _mcp_text_result(err, is_error=True)
        action = str(args.get("action") or "").strip().lower()
        if not action or any(c.isspace() for c in action):
            return _mcp_text_result("Invalid 'action': must be a single non-empty token.", is_error=True)
        if action in BLOCKED_ACTIONS:
            return _mcp_text_result(
                f"Action '{action}' is blocked because this plugin is strictly read-only. "
                "Run setup/login/configure commands directly in your local terminal.",
                is_error=True,
            )
        extra_raw = args.get("args", [])
        if not isinstance(extra_raw, list):
            return _mcp_text_result("'args' must be a list of strings.", is_error=True)
        extra = [str(item) for item in extra_raw if str(item).strip()]
        res = run_cli([channel, action, *extra], max_chars=max_chars)
        return _format_cli_result(res)

    return _mcp_text_result(f"Unknown tool: {name}", is_error=True)


def _mcp_text_result(text: str, is_error: bool = False) -> dict[str, Any]:
    return {
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    }


def _format_cli_result(res: dict[str, Any]) -> dict[str, Any]:
    if "text" in res:
        return _mcp_text_result(res["text"], is_error=not res.get("ok", False))
    return _mcp_text_result(
        json.dumps(res, ensure_ascii=False, indent=2),
        is_error=not res.get("ok", False),
    )


TOOL_DEFINITIONS: list[dict[str, Any]] = [
    {
        "name": "reach_read",
        "description": (
            "Read a URL via Agent Reach (auto-routes YouTube, GitHub, Reddit, Bilibili, "
            "or general Web pages) and return normalized JSON/text."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "Full http(s) URL to read.",
                },
                "max_chars": {
                    "type": "integer",
                    "description": "Maximum output characters (500-50000, default 12000).",
                    "default": DEFAULT_MAX_CHARS,
                },
            },
            "required": ["url"],
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": True,
        },
    },
    {
        "name": "reach_search",
        "description": (
            "Search content on one of the 5 supported read-only channels: "
            "youtube, web, reddit, bilibili, or github."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "channel": {
                    "type": "string",
                    "enum": list(ALLOWED_CHANNELS),
                    "description": "Target platform channel.",
                },
                "query": {
                    "type": "string",
                    "description": "Search query text.",
                },
                "limit": {
                    "type": "integer",
                    "description": "Optional result count limit (1-30).",
                },
                "max_chars": {
                    "type": "integer",
                    "description": "Maximum output characters (500-50000, default 12000).",
                    "default": DEFAULT_MAX_CHARS,
                },
            },
            "required": ["channel", "query"],
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": True,
        },
    },
    {
        "name": "reach_action",
        "description": (
            "Run a specific read-only Agent Reach channel action (e.g. youtube subtitles, "
            "github issue/pr, reddit post/subreddit, bilibili trending/info) across "
            "youtube, web, reddit, bilibili, or github."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "channel": {
                    "type": "string",
                    "enum": list(ALLOWED_CHANNELS),
                    "description": "Target platform channel.",
                },
                "action": {
                    "type": "string",
                    "description": "Read-only subcommand (e.g. info, subtitles, trending, repo, issue, pr, post, subreddit).",
                },
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Positional arguments or flags for the channel action.",
                    "default": [],
                },
                "max_chars": {
                    "type": "integer",
                    "description": "Maximum output characters (500-50000, default 12000).",
                    "default": DEFAULT_MAX_CHARS,
                },
            },
            "required": ["channel", "action"],
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": True,
        },
    },
    {
        "name": "reach_doctor",
        "description": (
            "Check local Agent Reach CLI installation, active channels, and login readiness "
            "for youtube, web, reddit, bilibili, and github."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "max_chars": {
                    "type": "integer",
                    "description": "Maximum output characters (500-50000, default 12000).",
                    "default": DEFAULT_MAX_CHARS,
                }
            },
        },
        "annotations": {
            "readOnlyHint": True,
            "destructiveHint": False,
            "idempotentHint": True,
            "openWorldHint": False,
        },
    },
]


def handle_rpc_message(msg: dict[str, Any]) -> dict[str, Any] | None:
    """Process a single JSON-RPC 2.0 request and return a response dict (or None for notifications)."""
    method = msg.get("method")
    msg_id = msg.get("id")
    params = msg.get("params") or {}

    # Notifications have no id and expect no response
    if msg_id is None:
        return None

    if method == "initialize":
        client_version = params.get("protocolVersion") if isinstance(params, dict) else None
        return {
            "jsonrpc": "2.0",
            "id": msg_id,
            "result": {
                "protocolVersion": client_version or PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            },
        }

    if method == "ping":
        return {"jsonrpc": "2.0", "id": msg_id, "result": {}}

    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": msg_id, "result": {"tools": TOOL_DEFINITIONS}}

    if method == "tools/call":
        tool_name = params.get("name") if isinstance(params, dict) else None
        tool_args = params.get("arguments") if isinstance(params, dict) else {}
        if not tool_name:
            return {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32602, "message": "Missing tool name in tools/call."},
            }
        result = handle_tool_call(str(tool_name), tool_args if isinstance(tool_args, dict) else {})
        return {"jsonrpc": "2.0", "id": msg_id, "result": result}

    return {
        "jsonrpc": "2.0",
        "id": msg_id,
        "error": {"code": -32601, "message": f"Method not found: {method}"},
    }


def main() -> int:
    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError as exc:
            err = {
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": f"Parse error: {exc}"},
            }
            sys.stdout.write(json.dumps(err, ensure_ascii=False) + "\n")
            sys.stdout.flush()
            continue

        if not isinstance(msg, dict):
            continue
        response = handle_rpc_message(msg)
        if response is not None:
            sys.stdout.write(json.dumps(response, ensure_ascii=False) + "\n")
            sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
