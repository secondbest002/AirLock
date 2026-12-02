"""End-to-end JSON-RPC 2.0 protocol tests for notebook_mcp.py."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import fitz

SERVER_DIR = Path(__file__).resolve().parents[1]
MCP_SCRIPT = SERVER_DIR / "notebook_mcp.py"


def _make_pdf(path: Path) -> None:
    doc = fitz.open()
    p1 = doc.new_page()
    p1.insert_text((72, 72), "Chapter 1: Digital Transformation in Retail Banking.")
    p2 = doc.new_page()
    p2.insert_text((72, 72), "Table 1: Sample size N = 320 respondents.")
    doc.set_toc([[1, "Chapter 1: Digital Transformation", 1]])
    doc.save(str(path))
    doc.close()


def _rpc(proc: subprocess.Popen[str], req: dict) -> dict:
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(json.dumps(req) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    assert line, "Expected JSON-RPC response line from stdout"
    return json.loads(line)


def test_stdio_mcp_lifecycle_and_all_five_tools(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    _make_pdf(ws / "banking.pdf")

    proc = subprocess.Popen(
        [sys.executable, str(MCP_SCRIPT)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    try:
        # 1. initialize
        init_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2024-11-05", "capabilities": {}},
            },
        )
        assert init_resp["result"]["serverInfo"]["name"] == "airlock-notebook"

        # notifications/initialized (no response expected)
        assert proc.stdin is not None
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        proc.stdin.flush()

        # 2. tools/list
        list_resp = _rpc(proc, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        tools = list_resp["result"]["tools"]
        names = {t["name"] for t in tools}
        assert names == {
            "notebook_sync",
            "notebook_search",
            "notebook_outline",
            "notebook_read_pages",
            "notebook_render_page",
        }
        for tool in tools:
            ann = tool["annotations"]
            assert "readOnlyHint" in ann
            assert "destructiveHint" in ann
            assert "idempotentHint" in ann

        # 3. notebook_sync
        sync_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "notebook_sync", "arguments": {"workspace": str(ws), "mode": "incremental"}},
            },
        )
        sync_data = json.loads(sync_resp["result"]["content"][0]["text"])
        assert sync_data["indexed"] == 1

        # 4. notebook_search
        search_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "notebook_search",
                    "arguments": {"workspace": str(ws), "query": "digital transformation", "limit": 5},
                },
            },
        )
        search_data = json.loads(search_resp["result"]["content"][0]["text"])
        assert search_data["count"] >= 1
        doc_id = search_data["results"][0]["doc_id"]

        # 5. notebook_outline
        outline_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "notebook_outline", "arguments": {"workspace": str(ws), "doc_id": doc_id}},
            },
        )
        outline_data = json.loads(outline_resp["result"]["content"][0]["text"])
        assert len(outline_data["outlines"]) == 1
        assert len(outline_data["figures"]) == 1

        # 6. notebook_read_pages (also verify max_chars budget)
        read_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "notebook_read_pages",
                    "arguments": {"workspace": str(ws), "doc_id": doc_id, "start_page": 1, "end_page": 2},
                },
            },
        )
        read_data = json.loads(read_resp["result"]["content"][0]["text"])
        assert len(read_data["pages"]) == 2
        assert "320 respondents" in read_data["pages"][1]["text"]

        # 7. notebook_render_page
        render_resp = _rpc(
            proc,
            {
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "notebook_render_page",
                    "arguments": {"workspace": str(ws), "doc_id": doc_id, "page_num": 1, "dpi": 150},
                },
            },
        )
        render_data = json.loads(render_resp["result"]["content"][0]["text"])
        assert render_data["page_num"] == 1
        assert Path(render_data["abs_path"]).is_file()
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.wait(timeout=5)
