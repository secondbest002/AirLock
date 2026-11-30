"""Unit tests for the Airlock Agent Reach stdio MCP wrapper."""

from __future__ import annotations

import json
import subprocess
import unittest
from unittest.mock import patch

import agent_reach_mcp as srv


class AgentReachMcpTests(unittest.TestCase):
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
    @patch("agent_reach_mcp.subprocess.run")
    def test_search_and_read_invocation_and_truncation(self, mock_run, _mock_bin) -> None:
        big_text = "x" * 2000
        mock_run.return_value = subprocess.CompletedProcess(
            args=["/fake/agent-reach", "reddit", "search", "tauri"],
            returncode=0,
            stdout=json.dumps({"ok": True, "channel": "reddit", "items": [{"body": big_text}]}),
            stderr="",
        )
        res = srv.handle_tool_call(
            "reach_search",
            {"channel": "reddit", "query": "tauri", "limit": 5, "max_chars": 600},
        )
        self.assertFalse(res["isError"])
        self.assertIn("truncated", res["content"][0]["text"])
        called_cmd = mock_run.call_args.args[0]
        self.assertEqual(
            called_cmd, ["/fake/agent-reach", "reddit", "search", "tauri", "--limit", "5"]
        )


if __name__ == "__main__":
    unittest.main()
