#!/usr/bin/env python3
"""Thin zero-dependency stdio MCP server wrapping the local Agent Reach CLI.

Focused on 5 read-only channels: youtube, web, reddit, bilibili, github.
Speaks newline-delimited JSON-RPC 2.0 compatible with Airlock McpHubManager.
"""

from __future__ import annotations

from collections import OrderedDict
import copy
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any
from urllib.parse import urlparse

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

BLOCKED_ACTION_FLAGS = frozenset(
    {
        "-o",
        "--output",
        "--output-dir",
        "--out",
        "--exec",
        "--exec-cmd",
        "--cookies",
        "--cookies-from-browser",
        "--config",
        "--config-location",
        "--proxy",
        "--plugin-dirs",
        "--cache-dir",
        "--home",
        "--paths",
        "--batch-file",
        "--load-info-json",
        "--print-to-file",
        "--write-info-json",
        "--write-subs",
        "--write-auto-subs",
        "--write-thumbnail",
        "--download",
    }
)

# Strict allowlist of safe read-only flags keyed by (channel, action).
# Actions not listed accept positional arguments only.
ALLOWED_ACTION_FLAGS: dict[tuple[str, str], frozenset[str]] = {
    ("youtube", "search"): frozenset({"--limit", "-n", "--json"}),
    ("youtube", "info"): frozenset({"--json"}),
    ("youtube", "subtitles"): frozenset({"--lang", "--langs", "--json"}),
    ("web", "read"): frozenset({"--json", "--format"}),
    ("web", "search"): frozenset({"--limit", "-n", "--json"}),
    ("reddit", "search"): frozenset({"--limit", "-n", "--sort", "--time", "--json"}),
    ("reddit", "post"): frozenset({"--limit", "-n", "--json"}),
    ("reddit", "subreddit"): frozenset({"--limit", "-n", "--sort", "--time", "--json"}),
    ("reddit", "comments"): frozenset({"--limit", "-n", "--sort", "--json"}),
    ("bilibili", "search"): frozenset({"--limit", "-n", "--page", "--json"}),
    ("bilibili", "trending"): frozenset({"--limit", "-n", "--json"}),
    ("bilibili", "info"): frozenset({"--json"}),
    ("github", "search"): frozenset({"--limit", "-n", "--sort", "--order", "--json"}),
    ("github", "repo"): frozenset({"--json"}),
    ("github", "issue"): frozenset({"--state", "--limit", "-n", "--json"}),
    ("github", "issues"): frozenset({"--state", "--limit", "-n", "--json"}),
    ("github", "pr"): frozenset({"--state", "--limit", "-n", "--json"}),
    ("github", "prs"): frozenset({"--state", "--limit", "-n", "--json"}),
    ("github", "readme"): frozenset({"--json"}),
}


def validate_action_args(
    channel: str, action: str, extra_raw: Any
) -> tuple[list[str] | None, str | None]:
    """Validate reach_action extra args against a strict per-channel/action flag allowlist."""
    if not isinstance(extra_raw, list):
        return None, "'args' must be a list of strings."
    allowed_flags = ALLOWED_ACTION_FLAGS.get((channel, action), frozenset())
    extra: list[str] = []
    for item in extra_raw:
        token = str(item)
        stripped = token.strip()
        if not stripped:
            continue
        if "\x00" in token:
            return None, "Invalid argument: null byte is not allowed."
        if stripped.startswith("-") and stripped != "-":
            flag_name = stripped.split("=", 1)[0].lower()
            if flag_name in BLOCKED_ACTION_FLAGS or (
                len(flag_name) > 2 and flag_name.startswith("-o")
            ):
                return (
                    None,
                    f"Flag '{flag_name}' is blocked because this plugin is strictly read-only.",
                )
            if flag_name not in allowed_flags:
                return (
                    None,
                    f"Flag '{flag_name}' is not allowed for {channel} {action}.",
                )
        extra.append(token)
    return extra, None

DEFAULT_MAX_CHARS = 12000
MIN_MAX_CHARS = 500
MAX_MAX_CHARS = 50000
DEFAULT_TIMEOUT_SECS = 90

CACHE_TTL_SECS = 300
CACHE_MAX_ENTRIES = 32

_CACHE_LOCK = threading.Lock()
_RESPONSE_CACHE: OrderedDict[tuple[str, str], tuple[float, dict[str, Any]]] = OrderedDict()

_SEMAPHORE_LOCK = threading.Lock()
_CHANNEL_SEMAPHORES: dict[tuple[str, int], threading.Semaphore] = {}

_WIN_CREATE_NO_WINDOW = 0x08000000
_WIN_CREATE_NEW_PROCESS_GROUP = 0x00000200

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


def clear_response_cache() -> None:
    """Clear the in-memory LRU+TTL response cache."""
    with _CACHE_LOCK:
        _RESPONSE_CACHE.clear()


def _normalize_cache_key(tool_name: str, normalized_args: dict[str, Any]) -> tuple[str, str]:
    encoded = json.dumps(normalized_args, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return (tool_name, encoded)


def _cache_get(key: tuple[str, str]) -> dict[str, Any] | None:
    now = time.monotonic()
    with _CACHE_LOCK:
        entry = _RESPONSE_CACHE.get(key)
        if entry is None:
            return None
        expires_at, payload = entry
        if now >= expires_at:
            _RESPONSE_CACHE.pop(key, None)
            return None
        _RESPONSE_CACHE.move_to_end(key)
        return copy.deepcopy(payload)


def _cache_set(key: tuple[str, str], payload: dict[str, Any]) -> None:
    if payload.get("isError"):
        return
    expires_at = time.monotonic() + CACHE_TTL_SECS
    with _CACHE_LOCK:
        _RESPONSE_CACHE[key] = (expires_at, copy.deepcopy(payload))
        _RESPONSE_CACHE.move_to_end(key)
        while len(_RESPONSE_CACHE) > CACHE_MAX_ENTRIES:
            _RESPONSE_CACHE.popitem(last=False)


def _concurrency_limit() -> int:
    tier = os.environ.get("AIRLOCK_PERF_TIER", "").strip().lower()
    return 1 if tier == "eco" else 2


def _get_channel_semaphore(channel: str) -> threading.Semaphore:
    limit = _concurrency_limit()
    key = (channel, limit)
    with _SEMAPHORE_LOCK:
        sem = _CHANNEL_SEMAPHORES.get(key)
        if sem is None:
            sem = threading.Semaphore(limit)
            _CHANNEL_SEMAPHORES[key] = sem
        return sem


def _infer_channel_from_url(url: str) -> str:
    host = (urlparse(url).hostname or "").lower()
    if "youtube.com" in host or host == "youtu.be":
        return "youtube"
    if "github.com" in host:
        return "github"
    if "reddit.com" in host or host == "redd.it":
        return "reddit"
    if "bilibili.com" in host or host == "b23.tv":
        return "bilibili"
    return "web"


def _terminate_process_tree(proc: subprocess.Popen[str]) -> None:
    """Terminate a timed-out subprocess and its entire process tree."""
    if os.name == "nt":
        create_no_window = getattr(subprocess, "CREATE_NO_WINDOW", _WIN_CREATE_NO_WINDOW)
        try:
            subprocess.run(
                ["taskkill", "/F", "/T", "/PID", str(proc.pid)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=5,
                creationflags=create_no_window,
            )
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
    else:
        try:
            proc.kill()
        except Exception:
            pass
    try:
        proc.communicate(timeout=5)
    except Exception:
        pass


def run_cli(
    cli_args: list[str],
    timeout_secs: int = DEFAULT_TIMEOUT_SECS,
    max_chars: int = DEFAULT_MAX_CHARS,
    channel: str | None = None,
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

    sem_channel = channel
    if not sem_channel:
        first_arg = cli_args[0].strip().lower() if cli_args else ""
        sem_channel = first_arg if first_arg in ALLOWED_CHANNELS else "default"

    cmd = [bin_path, *cli_args]
    popen_kwargs: dict[str, Any] = {
        "stdout": subprocess.PIPE,
        "stderr": subprocess.PIPE,
        "text": True,
        "encoding": "utf-8",
        "errors": "replace",
        "env": build_clean_env(),
    }
    if os.name == "nt":
        popen_kwargs["creationflags"] = (
            getattr(subprocess, "CREATE_NO_WINDOW", _WIN_CREATE_NO_WINDOW)
            | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", _WIN_CREATE_NEW_PROCESS_GROUP)
        )

    with _get_channel_semaphore(sem_channel):
        try:
            proc = subprocess.Popen(cmd, **popen_kwargs)
        except OSError as exc:
            return {
                "ok": False,
                "error": {
                    "code": "EXEC_ERROR",
                    "message": f"Failed to execute agent-reach: {exc}",
                },
            }

        try:
            raw_stdout, raw_stderr = proc.communicate(timeout=timeout_secs)
        except subprocess.TimeoutExpired:
            _terminate_process_tree(proc)
            return {
                "ok": False,
                "error": {
                    "code": "TIMEOUT",
                    "message": f"agent-reach timed out after {timeout_secs}s.",
                },
            }
        except OSError as exc:
            _terminate_process_tree(proc)
            return {
                "ok": False,
                "error": {
                    "code": "EXEC_ERROR",
                    "message": f"Failed to execute agent-reach: {exc}",
                },
            }

    stdout = (raw_stdout or "").strip()
    stderr = (raw_stderr or "").strip()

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
        bypass_cache = bool(args.get("bypass_cache", False))
        cache_key = _normalize_cache_key("reach_read", {"url": url, "max_chars": max_chars})
        if not bypass_cache:
            cached = _cache_get(cache_key)
            if cached is not None:
                return cached
        channel = _infer_channel_from_url(url)
        res = run_cli(["read", url], max_chars=max_chars, channel=channel)
        formatted = _format_cli_result(res)
        if not formatted.get("isError", False):
            _cache_set(cache_key, formatted)
        return formatted

    if name == "reach_search":
        channel, err = validate_channel(args.get("channel"))
        if err:
            return _mcp_text_result(err, is_error=True)
        query = str(args.get("query") or "").strip()
        if not query:
            return _mcp_text_result("Missing required 'query' string.", is_error=True)
        cli_args = [channel, "search", query]
        limit = args.get("limit")
        limit_int: int | None = None
        if limit is not None:
            try:
                limit_int = max(1, min(30, int(limit)))
                cli_args.extend(["--limit", str(limit_int)])
            except (TypeError, ValueError):
                return _mcp_text_result("'limit' must be an integer between 1 and 30.", is_error=True)
        bypass_cache = bool(args.get("bypass_cache", False))
        cache_key = _normalize_cache_key(
            "reach_search",
            {"channel": channel, "query": query, "limit": limit_int, "max_chars": max_chars},
        )
        if not bypass_cache:
            cached = _cache_get(cache_key)
            if cached is not None:
                return cached
        res = run_cli(cli_args, max_chars=max_chars, channel=channel)
        formatted = _format_cli_result(res)
        if not formatted.get("isError", False):
            _cache_set(cache_key, formatted)
        return formatted

    if name == "reach_action":
        channel, err = validate_channel(args.get("channel"))
        if err:
            return _mcp_text_result(err, is_error=True)
        action = str(args.get("action") or "").strip().lower()
        if not action or action.startswith("-") or any(c.isspace() for c in action):
            return _mcp_text_result("Invalid 'action': must be a single non-empty token.", is_error=True)
        if action in BLOCKED_ACTIONS:
            return _mcp_text_result(
                f"Action '{action}' is blocked because this plugin is strictly read-only. "
                "Run setup/login/configure commands directly in your local terminal.",
                is_error=True,
            )
        extra, arg_err = validate_action_args(channel, action, args.get("args", []))
        if arg_err or extra is None:
            return _mcp_text_result(arg_err or "Invalid 'args'.", is_error=True)
        res = run_cli([channel, action, *extra], max_chars=max_chars, channel=channel)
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
                "bypass_cache": {
                    "type": "boolean",
                    "description": "Skip the in-memory response cache and fetch fresh content.",
                    "default": False,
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
                "bypass_cache": {
                    "type": "boolean",
                    "description": "Skip the in-memory response cache and fetch fresh results.",
                    "default": False,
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
