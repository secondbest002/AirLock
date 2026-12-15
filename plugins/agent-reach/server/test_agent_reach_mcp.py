"""Unit tests for the Airlock Agent Reach stdio MCP wrapper."""

from __future__ import annotations

import json
import subprocess
import unittest
from unittest.mock import MagicMock, patch

import agent_reach_mcp as srv


class AgentReachMcpTests(unittest.TestCase):
    def setUp(self) -> None:
        srv.clear_response_cache()

    @staticmethod
    def _make_mock_proc(stdout: str = "", stderr: str = "", returncode: int = 0, pid: int = 12345):
        proc = MagicMock()
        proc.pid = pid
        proc.returncode = returncode
        proc.communicate.return_value = (stdout, stderr)
        return proc

    def test_initialize_and_tools_list(self) -> None:
        init_resp = srv.handle_rpc_message(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2024-11-05"},
            }
        )
        assert init_resp is not None
        self.assertEqual(init_resp["id"], 1)
        self.assertEqual(init_resp["result"]["serverInfo"]["name"], "airlock-agent-reach")

        notif_resp = srv.handle_rpc_message(
            {"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}
        )
        self.assertIsNone(notif_resp)

        list_resp = srv.handle_rpc_message({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        assert list_resp is not None
        names = [t["name"] for t in list_resp["result"]["tools"]]
        self.assertEqual(names, ["reach_read", "reach_search", "reach_action", "reach_doctor"])
        for tool in list_resp["result"]["tools"]:
            self.assertTrue(tool["annotations"]["readOnlyHint"])
            self.assertFalse(tool["annotations"]["destructiveHint"])

    def test_clean_env_strips_empty_secrets(self) -> None:
        env = srv.build_clean_env(
            {
                "GROQ_API_KEY": "   ",
                "HTTPS_PROXY": "",
                "PATH": "/usr/bin",
            }
        )
        self.assertNotIn("GROQ_API_KEY", env)
        self.assertNotIn("HTTPS_PROXY", env)
        self.assertEqual(env["PATH"], "/usr/bin")

    @patch("agent_reach_mcp.find_agent_reach_bin", return_value=None)
    def test_doctor_reports_need_setup_when_missing(self, _mock_bin) -> None:
        res = srv.handle_tool_call("reach_doctor", {})
        self.assertTrue(res["isError"])
        body = json.loads(res["content"][0]["text"])
        self.assertFalse(body["installed"])
        self.assertEqual(body["error"]["code"], "NEED_SETUP")
        self.assertIn("uv tool install", body["error"]["message"])
        self.assertIn("agent-reach login reddit", body["error"]["message"])

    def test_channel_allowlist_and_readonly_action_guard(self) -> None:
        res_bad_channel = srv.handle_tool_call(
            "reach_search", {"channel": "twitter", "query": "ai"}
        )
        self.assertTrue(res_bad_channel["isError"])
        self.assertIn("Unsupported channel", res_bad_channel["content"][0]["text"])

        res_blocked_action = srv.handle_tool_call(
            "reach_action", {"channel": "reddit", "action": "login"}
        )
        self.assertTrue(res_blocked_action["isError"])
        self.assertIn("strictly read-only", res_blocked_action["content"][0]["text"])

        res_bad_url = srv.handle_tool_call("reach_read", {"url": "file:///etc/passwd"})
        self.assertTrue(res_bad_url["isError"])

    @patch("agent_reach_mcp.find_agent_reach_bin", return_value="/fake/agent-reach")
    @patch("agent_reach_mcp.subprocess.Popen")
    def test_search_and_read_invocation_and_truncation(self, mock_popen, _mock_bin) -> None:
        big_text = "x" * 2000
        mock_popen.return_value = self._make_mock_proc(
            stdout=json.dumps({"ok": True, "channel": "reddit", "items": [{"body": big_text}]}),
            stderr="",
            returncode=0,
        )
        res = srv.handle_tool_call(
            "reach_search",
            {"channel": "reddit", "query": "tauri", "limit": 5, "max_chars": 600},
        )
        self.assertFalse(res["isError"])
        self.assertIn("truncated", res["content"][0]["text"])
        called_cmd = mock_popen.call_args.args[0]
        self.assertEqual(
            called_cmd, ["/fake/agent-reach", "reddit", "search", "tauri", "--limit", "5"]
        )

    @patch("agent_reach_mcp.find_agent_reach_bin", return_value="/fake/agent-reach")
    @patch("agent_reach_mcp.subprocess.Popen")
    def test_ttl_cache_hit_miss_bypass_and_lru(self, mock_popen, _mock_bin) -> None:
        mock_popen.return_value = self._make_mock_proc(
            stdout=json.dumps({"ok": True, "title": "Cached Page"}),
            returncode=0,
        )
        now = [1000.0]
        with patch("agent_reach_mcp.time.monotonic", side_effect=lambda: now[0]):
            first = srv.handle_tool_call("reach_read", {"url": "https://example.com/a"})
            second = srv.handle_tool_call("reach_read", {"url": "https://example.com/a"})
            self.assertFalse(first["isError"])
            self.assertEqual(first, second)
            self.assertEqual(mock_popen.call_count, 1)

            # bypass_cache skips cached entry
            third = srv.handle_tool_call(
                "reach_read", {"url": "https://example.com/a", "bypass_cache": True}
            )
            self.assertFalse(third["isError"])
            self.assertEqual(mock_popen.call_count, 2)

            # TTL expiry triggers fresh fetch
            now[0] += srv.CACHE_TTL_SECS + 1.0
            fourth = srv.handle_tool_call("reach_read", {"url": "https://example.com/a"})
            self.assertFalse(fourth["isError"])
            self.assertEqual(mock_popen.call_count, 3)

            # Bounded LRU eviction
            with patch.object(srv, "CACHE_MAX_ENTRIES", 2):
                srv.clear_response_cache()
                srv.handle_tool_call("reach_read", {"url": "https://example.com/1"})
                srv.handle_tool_call("reach_read", {"url": "https://example.com/2"})
                # Touch /1 so /2 becomes least recently used
                srv.handle_tool_call("reach_read", {"url": "https://example.com/1"})
                # Insert /3 -> evicts /2
                srv.handle_tool_call("reach_read", {"url": "https://example.com/3"})
                before_calls = mock_popen.call_count
                srv.handle_tool_call("reach_read", {"url": "https://example.com/1"})
                self.assertEqual(mock_popen.call_count, before_calls)
                srv.handle_tool_call("reach_read", {"url": "https://example.com/2"})
                self.assertEqual(mock_popen.call_count, before_calls + 1)

    @patch("agent_reach_mcp.find_agent_reach_bin", return_value="/fake/agent-reach")
    @patch("agent_reach_mcp.subprocess.Popen")
    def test_error_responses_are_not_cached(self, mock_popen, _mock_bin) -> None:
        mock_popen.side_effect = [
            self._make_mock_proc(stdout="", stderr="temporary failure", returncode=1),
            self._make_mock_proc(stdout=json.dumps({"ok": True, "data": "recovered"}), returncode=0),
        ]
        first = srv.handle_tool_call("reach_read", {"url": "https://example.com/flaky"})
        self.assertTrue(first["isError"])
        second = srv.handle_tool_call("reach_read", {"url": "https://example.com/flaky"})
        self.assertFalse(second["isError"])
        self.assertIn("recovered", second["content"][0]["text"])
        self.assertEqual(mock_popen.call_count, 2)

    @patch("agent_reach_mcp.find_agent_reach_bin", return_value="/fake/agent-reach")
    @patch("agent_reach_mcp.subprocess.run")
    @patch("agent_reach_mcp.subprocess.Popen")
    def test_windows_creationflags_and_timeout_tree_kill(
        self, mock_popen, mock_run, _mock_bin
    ) -> None:
        proc = MagicMock()
        proc.pid = 43210
        proc.returncode = -1
        proc.communicate.side_effect = [
            subprocess.TimeoutExpired(cmd=["/fake/agent-reach", "read", "https://example.com"], timeout=5),
            ("", ""),
        ]
        mock_popen.return_value = proc

        with patch.object(srv.os, "name", "nt"):
            res = srv.run_cli(["read", "https://example.com"], timeout_secs=5)

        self.assertFalse(res["ok"])
        self.assertEqual(res["error"]["code"], "TIMEOUT")
        expected_flags = (
            getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
            | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)
        )
        self.assertEqual(mock_popen.call_args.kwargs.get("creationflags"), expected_flags)
        mock_run.assert_called_once()
        taskkill_cmd = mock_run.call_args.args[0]
        self.assertEqual(taskkill_cmd, ["taskkill", "/F", "/T", "/PID", "43210"])
        self.assertEqual(
            mock_run.call_args.kwargs.get("creationflags"),
            getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000),
        )

    def test_concurrency_limit_eco_vs_default(self) -> None:
        with patch.dict(srv.os.environ, {"AIRLOCK_PERF_TIER": "eco"}, clear=False):
            self.assertEqual(srv._concurrency_limit(), 1)
        with patch.dict(srv.os.environ, {"AIRLOCK_PERF_TIER": "balanced"}, clear=False):
            self.assertEqual(srv._concurrency_limit(), 2)
        with patch.dict(srv.os.environ, {}, clear=False):
            srv.os.environ.pop("AIRLOCK_PERF_TIER", None)
            self.assertEqual(srv._concurrency_limit(), 2)


if __name__ == "__main__":
    unittest.main()
