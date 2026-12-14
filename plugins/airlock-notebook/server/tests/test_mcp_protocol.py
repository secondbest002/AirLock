"""End-to-end JSON-RPC 2.0 protocol tests for NotebookAir v0.2.0 (`notebook_mcp.py`)."""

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
    p1.insert_text(
        (72, 72),
        "BAB I Pendahuluan\n"
        "Digital transformation strongly improves operational resilience in retail banking.",
    )
    p1.add_highlight_annot(fitz.Rect(70, 68, 360, 105))
    p2 = doc.new_page()
    p2.insert_text(
        (72, 72),
        "BAB III Metodologi\n"
        "Table 1: Sample size N = 320 respondents analyzed with PLS-SEM.",
    )
    doc.set_toc([[1, "BAB I Pendahuluan", 1], [1, "BAB III Metodologi", 2]])
    doc.save(str(path))
    doc.close()


def _rpc(proc: subprocess.Popen[str], req: dict) -> dict:
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(json.dumps(req) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    assert line, "Expected JSON-RPC response line from stdout"
    return json.loads(line)


def _call_tool(proc: subprocess.Popen[str], req_id: int, name: str, arguments: dict) -> dict:
    resp = _rpc(
        proc,
        {
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        },
    )
    assert resp["result"]["isError"] is False, resp["result"]["content"][0]["text"]
    return json.loads(resp["result"]["content"][0]["text"])


def test_stdio_mcp_lifecycle_and_all_eight_tools(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    _make_pdf(ws / "banking2023.pdf")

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
        assert init_resp["result"]["serverInfo"]["version"] == "0.2.0"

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
            "notebook_read",
            "notebook_bib",
            "notebook_matrix",
            "notebook_ledger",
            "notebook_doc",
            "notebook_job",
        }
        for tool in tools:
            ann = tool["annotations"]
            assert "readOnlyHint" in ann
            assert "destructiveHint" in ann
            assert "idempotentHint" in ann

        # 3. notebook_sync (local_pdf + list_docs)
        sync_data = _call_tool(
            proc,
            3,
            "notebook_sync",
            {"workspace": str(ws), "mode": "local_pdf"},
        )
        assert sync_data["indexed"] == 1

        list_docs_data = _call_tool(
            proc,
            4,
            "notebook_sync",
            {"workspace": str(ws), "mode": "list_docs"},
        )
        assert list_docs_data["count"] == 1
        doc_id = list_docs_data["documents"][0]["id"]
        citekey = list_docs_data["documents"][0]["citekey"]

        # 4. notebook_search (preview + full)
        search_preview = _call_tool(
            proc,
            5,
            "notebook_search",
            {"workspace": str(ws), "query": "digital transformation", "preview": True, "limit": 5},
        )
        assert search_preview["preview"] is True
        assert search_preview["count"] >= 1
        first_hit = search_preview["results"][0]
        chunk_id = first_hit["chunk_id"]
        assert "snippet" in first_hit

        # 5. notebook_read (outline, pages, render_page w/ chunk_id + base64, annotations)
        outline_data = _call_tool(
            proc,
            6,
            "notebook_read",
            {"workspace": str(ws), "doc_id": doc_id, "view": "outline"},
        )
        assert len(outline_data["outlines"]) == 2
        assert len(outline_data["figures"]) == 1

        pages_data = _call_tool(
            proc,
            7,
            "notebook_read",
            {"workspace": str(ws), "doc_id": doc_id, "view": "pages", "start_page": 1, "end_page": 2},
        )
        assert len(pages_data["pages"]) == 2
        assert "320 respondents" in pages_data["pages"][1]["text"]

        render_data = _call_tool(
            proc,
            8,
            "notebook_read",
            {
                "workspace": str(ws),
                "doc_id": doc_id,
                "view": "render_page",
                "chunk_id": chunk_id,
                "dpi": 120,
                "include_base64": True,
            },
        )
        assert Path(render_data["abs_path"]).is_file()
        assert render_data["image_data_url"].startswith("data:image/")

        annots_data = _call_tool(
            proc,
            9,
            "notebook_read",
            {"workspace": str(ws), "doc_id": doc_id, "view": "annotations"},
        )
        assert annots_data["count"] >= 1

        # 6. notebook_bib (upsert + offline verify + export)
        upsert_data = _call_tool(
            proc,
            10,
            "notebook_bib",
            {
                "workspace": str(ws),
                "action": "upsert",
                "entry": {
                    "title": "Digital Banking Resilience",
                    "authors": ["Santoso, Budi"],
                    "year": 2023,
                    "doi": "10.1234/dbr.2023",
                    "citekey": citekey,
                },
            },
        )
        assert upsert_data["status"] == "upserted"

        verify_data = _call_tool(
            proc,
            11,
            "notebook_bib",
            {"workspace": str(ws), "action": "verify", "citekey": citekey, "offline": True},
        )
        assert verify_data["status"] == "LOCAL_ONLY"
        assert verify_data["verified"] is True

        export_data = _call_tool(
            proc,
            12,
            "notebook_bib",
            {"workspace": str(ws), "action": "export", "format": "apa_id"},
        )
        assert export_data["count"] >= 1
        assert "Digital Banking Resilience" in export_data["content"]

        # 7. notebook_matrix (propose_schema -> extract -> query_gaps)
        schema_data = _call_tool(
            proc,
            13,
            "notebook_matrix",
            {"workspace": str(ws), "action": "propose_schema", "research_focus": "Retail banking"},
        )
        assert "research_question" in schema_data["columns"]

        extract_data = _call_tool(
            proc,
            14,
            "notebook_matrix",
            {"workspace": str(ws), "action": "extract"},
        )
        assert extract_data["rows_count"] == 1
        assert (ws / ".airlock" / "matrix.csv").is_file()

        gap_data = _call_tool(
            proc,
            15,
            "notebook_matrix",
            {"workspace": str(ws), "action": "query_gaps"},
        )
        assert gap_data["exists"] is True

        # 8. notebook_ledger (record -> query -> audit_draft)
        rec_data = _call_tool(
            proc,
            16,
            "notebook_ledger",
            {
                "workspace": str(ws),
                "action": "record",
                "statement": "Transformasi digital meningkatkan ketahanan operasional.",
                "citekey": citekey,
                "doc_id": doc_id,
                "page_no": 1,
                "verbatim_quote": "Digital transformation strongly improves operational resilience in retail banking.",
                "stance": "supports",
            },
        )
        assert rec_data["status"] == "verified"
        assert rec_data["similarity"] >= 0.95

        query_ledger_data = _call_tool(
            proc,
            17,
            "notebook_ledger",
            {"workspace": str(ws), "action": "query"},
        )
        assert query_ledger_data["total_claims"] == 1
        assert query_ledger_data["verified_claims"] == 1

        audit_pass = _call_tool(
            proc,
            18,
            "notebook_ledger",
            {
                "workspace": str(ws),
                "action": "audit_draft",
                "draft_text": (
                    f'Temuan awal [@{citekey}] menegaskan: '
                    '"Digital transformation strongly improves operational resilience in retail banking."'
                ),
            },
        )
        assert audit_pass["verdict"] == "PASS"

        # 9. notebook_doc (write_section -> read -> check_consistency -> compile)
        doc_write = _call_tool(
            proc,
            19,
            "notebook_doc",
            {
                "workspace": str(ws),
                "action": "write_section",
                "file_path": "drafts/bab1.md",
                "section_heading": "BAB I Pendahuluan",
                "content": f"Rumusan masalah [@{citekey}]: bagaimana ketahanan operasional meningkat?",
            },
        )
        assert doc_write["status"] == "written"

        doc_read = _call_tool(
            proc,
            20,
            "notebook_doc",
            {"workspace": str(ws), "action": "read"},
        )
        assert doc_read["count"] == 1

        doc_consistency = _call_tool(
            proc,
            21,
            "notebook_doc",
            {"workspace": str(ws), "action": "check_consistency"},
        )
        assert doc_consistency["action"] == "check_consistency"
        assert doc_consistency["status"] == "issues_found"
        assert len(doc_consistency["issues"]) >= 1  # Missing BAB V conclusion

        doc_compile = _call_tool(
            proc,
            22,
            "notebook_doc",
            {"workspace": str(ws), "action": "compile", "output_format": "docx"},
        )
        assert doc_compile["status"] == "compiled"
        assert (ws / doc_compile["output_path"]).is_file()

        # 10. notebook_job (state < 300 tokens)
        job_state = _call_tool(
            proc,
            23,
            "notebook_job",
            {"workspace": str(ws), "action": "state"},
        )
        assert job_state["v"] == "0.2.0"
        assert job_state["docs"] == 1
        assert job_state["verified"] == 1
        assert len(json.dumps(job_state)) < 600
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.wait(timeout=5)


def test_stdio_render_page_base64_not_truncated_and_unicode_safe(tmp_path: Path) -> None:
    import io
    import os
    import random
    from PIL import Image

    ws = tmp_path / "ws_large"
    ws.mkdir()

    # Build a noisy image inside PDF so WebP render_page exceeds DEFAULT_MAX_CHARS (12k) while fitting < 512k
    rng = random.Random(42)
    raw = bytes(rng.randrange(0, 256) for _ in range(180 * 180 * 3))
    img = Image.frombytes("RGB", (180, 180), raw)
    buf = io.BytesIO()
    img.save(buf, format="PNG")

    pdf_path = ws / "dense_unicode_2024.pdf"
    doc = fitz.open()
    p1 = doc.new_page(width=595, height=842)
    p1.insert_text((50, 60), "Digital resilience scales across rural health networks in 2024.")
    p1.insert_image(fitz.Rect(50, 90, 520, 560), stream=buf.getvalue())
    doc.save(str(pdf_path))
    doc.close()

    # Strip PYTHONIOENCODING so Windows child process starts in default locale codec unless reconfigured
    child_env = {k: v for k, v in os.environ.items() if k != "PYTHONIOENCODING"}
    proc = subprocess.Popen(
        [sys.executable, str(MCP_SCRIPT)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env=child_env,
    )
    try:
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
        assert proc.stdin is not None
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        proc.stdin.flush()

        sync_data = _call_tool(proc, 2, "notebook_sync", {"workspace": str(ws), "mode": "local_pdf"})
        assert sync_data["indexed"] == 1
        docs = _call_tool(proc, 3, "notebook_sync", {"workspace": str(ws), "mode": "list_docs"})["documents"]
        doc_id = docs[0]["id"]
        citekey = docs[0]["citekey"]

        unicode_stmt = "Analisis — α = 0.05, threshold ≤ 0.90, range 1–5 “verbatim”."
        rec_data = _call_tool(
            proc,
            4,
            "notebook_ledger",
            {
                "workspace": str(ws),
                "action": "record",
                "statement": unicode_stmt,
                "citekey": citekey,
                "doc_id": doc_id,
                "page_no": 1,
                "verbatim_quote": "Digital resilience scales across rural health networks in 2024.",
                "stance": "supports",
            },
        )
        assert rec_data["status"] == "verified"

        q_data = _call_tool(proc, 5, "notebook_ledger", {"workspace": str(ws), "action": "query"})
        assert q_data["claims"][0]["statement"] == unicode_stmt

        render_data = _call_tool(
            proc,
            6,
            "notebook_read",
            {
                "workspace": str(ws),
                "doc_id": doc_id,
                "view": "render_page",
                "page_num": 1,
                "dpi": 150,
                "include_base64": True,
            },
        )
        assert render_data["image_data_url"].startswith("data:image/")
        assert len(render_data["image_data_url"]) > 12000
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.wait(timeout=5)
