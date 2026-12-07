"""Offline mocked tests for NotebookAir Academic SOTA features (Phase 4)."""

from __future__ import annotations

import json
import re
import sys
import threading
import time
import tomllib
import urllib.error
from io import BytesIO
from pathlib import Path
from typing import Any

import fitz

SERVER_DIR = Path(__file__).resolve().parents[1]
PLUGIN_DIR = SERVER_DIR.parent
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from bib import export_bibliography, make_canonical_citekey, upsert_bib_record, verify_bibliography
from db import connect_db, get_db_path, normalize_section_heading, search_fts
from doc import check_manuscript_consistency, compile_manuscript, write_manuscript_section
from indexer import extract_pdf_annotations, sync_workspace
from jobs_store import build_research_state, cancel_job, get_job_status, run_with_ceiling
from ledger import audit_draft, levenshtein_similarity, record_claim
from matrix import extract_literature_matrix, propose_matrix_schema, query_matrix_gaps
from scholarly import search_scholarly


def test_core_lite_manifest_and_uv_lock_exclude_heavy_ml() -> None:
    pyproject = tomllib.loads((PLUGIN_DIR / "pyproject.toml").read_text(encoding="utf-8"))
    project = pyproject["project"]
    assert project["version"] == "0.2.0"
    assert ">=3.11" in project["requires-python"]
    assert "<3.14" in project["requires-python"]

    default_deps = " ".join(project["dependencies"]).lower()
    for banned in ("torch", "docling", "marker-pdf", "pymupdf-layout"):
        assert banned not in default_deps

    optional_deps = project.get("optional-dependencies", {})
    assert {"heavy-layout", "heavy-semantic", "heavy-math", "lite-ocr", "lite-semantic", "zotero"}.issubset(
        set(optional_deps.keys())
    )
    all_optional = " ".join(" ".join(v) for v in optional_deps.values()).lower()
    assert "pymupdf-layout" not in all_optional

    uv_lock = tomllib.loads((PLUGIN_DIR / "uv.lock").read_text(encoding="utf-8"))
    root_pkgs = [pkg for pkg in uv_lock.get("package", []) if pkg["name"].lower() == "airlock-notebook"]
    assert len(root_pkgs) == 1
    root_dep_names = {d["name"].lower() for d in root_pkgs[0].get("dependencies", [])}
    assert {"pymupdf", "pdfplumber", "python-docx", "pillow", "sqlite-vec", "bibtexparser"}.issubset(root_dep_names)
    for banned in ("torch", "docling", "marker-pdf", "pymupdf-layout"):
        assert banned not in root_dep_names


def test_provenance_imrad_two_column_reading_order_and_references_isolation(tmp_path: Path) -> None:
    assert normalize_section_heading("BAB II Tinjauan Pustaka") == "bab_2_literature_review"
    assert normalize_section_heading("3. Materials and Methods") == "bab_3_method"
    assert normalize_section_heading("Hasil dan Pembahasan") == "bab_4_results"
    assert normalize_section_heading("Daftar Pustaka") == "references"

    ws = tmp_path / "ws"
    ws.mkdir()
    pdf_path = ws / "two_col_study.pdf"

    doc = fitz.open()
    # Page 1: true two-column layout (x in [45, 230] vs [330, 520] on width=600)
    p1 = doc.new_page(width=600, height=800)
    # Left column blocks (nx1 <= 0.54)
    p1.insert_text(
        (45, 90),
        "LEFT_ALPHA\nPLS-SEM methodology evaluates\n180 respondents carefully.",
        fontsize=10,
    )
    p1.insert_text(
        (45, 210),
        "LEFT_BETA\nReliability alpha exceeds\n0.82 across constructs.",
        fontsize=10,
    )
    # Right column blocks (nx0 >= 0.46)
    p1.insert_text(
        (330, 90),
        "RIGHT_GAMMA\nConstruct validity confirms\nconvergent loading thresholds.",
        fontsize=10,
    )
    p1.insert_text(
        (330, 210),
        "RIGHT_DELTA\nStructural path coefficients\nremain statistically robust.",
        fontsize=10,
    )
    annot = p1.add_highlight_annot(fitz.Rect(42, 78, 240, 130))
    annot.set_info(content="Key sample metric")
    annot.update()

    # Page 2: Daftar Pustaka section isolated to doc_references
    p2 = doc.new_page(width=600, height=800)
    p2.insert_text(
        (45, 80),
        "Daftar Pustaka\n"
        "Santoso, B. (2023). Digital Banking Transformation. doi:10.1234/sota.2023\n"
        "Rahmawati, A. (2022). AI Audit Governance. Journal of FinTech.",
    )
    doc.set_toc([[1, "BAB III Metode Penelitian", 1], [1, "Daftar Pustaka", 2]])
    doc.save(str(pdf_path))
    doc.close()

    res = sync_workspace(ws, mode="local_pdf")
    assert res["indexed"] == 1

    conn = connect_db(get_db_path(ws))
    try:
        prov_rows = conn.execute(
            """
            SELECT c.page_num, c.text, cp.section_path, cp.bbox_json, cp.char_start, cp.char_end
            FROM chunks c
            JOIN chunk_provenance cp ON cp.chunk_id = c.id
            ORDER BY c.page_num ASC, c.chunk_index ASC
            """
        ).fetchall()
        assert len(prov_rows) >= 1
        p1_row = prov_rows[0]
        assert p1_row["section_path"] == "bab_3_method"
        assert "[two_col_study | bab_3_method | hal. 1]" in p1_row["text"]
        assert p1_row["char_end"] > p1_row["char_start"]
        bbox = json.loads(p1_row["bbox_json"])
        assert len(bbox) == 4 and all(0.0 <= float(v) <= 1.0 for v in bbox)

        # Left column must be ordered before right column on page 1
        p1_txt = conn.execute("SELECT text FROM pages WHERE page_num = 1").fetchone()["text"]
        assert p1_txt.index("LEFT_BETA") < p1_txt.index("RIGHT_GAMMA")

        # Section-filtered search works
        hits = search_fts(conn, "respondents", section="bab_3_method")
        assert len(hits) == 1
        assert hits[0]["section_path"] == "bab_3_method"

        # References isolated into doc_references rather than polluting body chunks
        ref_rows = conn.execute("SELECT raw_entry, doi, year FROM doc_references ORDER BY id ASC").fetchall()
        assert len(ref_rows) >= 2
        assert any(r["doi"] == "10.1234/sota.2023" for r in ref_rows)
    finally:
        conn.close()

    annots = extract_pdf_annotations(pdf_path)
    assert len(annots) >= 1
    assert any(a["content"] == "Key sample metric" for a in annots)


def test_bib_verification_retraction_flags_and_exports(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()

    # Seed document so retraction update maps back to documents table
    pdf = ws / "paper_retracted.pdf"
    d = fitz.open()
    pg = d.new_page()
    pg.insert_text((72, 72), "Study body text for retraction check.")
    d.save(str(pdf))
    d.close()
    sync_workspace(ws, mode="local_pdf")

    ck = make_canonical_citekey(["Santoso, Budi"], 2023, "Retracted Study on AI")
    assert ck == "santoso2023retracted"

    upsert_bib_record(
        ws,
        {
            "title": "Retracted Study on AI",
            "authors": ["Santoso, Budi"],
            "year": 2023,
            "doi": "10.9999/retract.1",
            "citekey": "paper_retracted",
            "container_title": "Journal of AI Audit",
            "volume": "12",
            "issue": "2",
            "pages": "10-25",
        },
    )

    offline_res = verify_bibliography(ws, citekey="paper_retracted", offline=True)
    assert offline_res["status"] == "LOCAL_ONLY"
    assert offline_res["verified"] is True

    def fake_http(url: str, _headers: dict[str, str], _timeout: float) -> dict[str, Any]:
        if "10.9999%2Fretract.1" in url or "10.9999/retract.1" in url:
            if "crossref.org" in url:
                return {
                    "message": {
                        "DOI": "10.9999/retract.1",
                        "title": ["Retracted Study on AI"],
                        "author": [{"family": "Santoso", "given": "Budi"}],
                        "published-print": {"date-parts": [[2023]]},
                        "update-to": [{"type": "retraction", "DOI": "10.9999/notice.1"}],
                    }
                }
        if "10.5555" in url:
            raise urllib.error.HTTPError(url, 404, "Not Found", hdrs=None, fp=BytesIO(b""))  # type: ignore[arg-type]
        return {}

    retracted_res = verify_bibliography(ws, citekey="paper_retracted", http_get_json=fake_http)
    assert retracted_res["status"] == "RETRACTED"
    assert retracted_res["retracted"] is True

    conn = connect_db(get_db_path(ws))
    try:
        doc_stat = conn.execute(
            "SELECT retraction_status, retraction_note FROM documents WHERE citekey = 'paper_retracted'"
        ).fetchone()
        assert doc_stat["retraction_status"] == "retracted"
        assert "10.9999/notice.1" in doc_stat["retraction_note"]
    finally:
        conn.close()

    fake_doi_res = verify_bibliography(ws, doi="10.5555/does-not-exist", http_get_json=fake_http)
    assert fake_doi_res["status"] == "FABRICATED_OR_INVALID_DOI"

    for fmt in ("bibtex", "apa_id", "ieee", "csl_json"):
        exp = export_bibliography(ws, fmt=fmt, output_path=f"exports/refs.{fmt}")
        assert exp["count"] == 1
        assert (ws / exp["output_path"]).is_file()
        if fmt == "csl_json":
            parsed = json.loads(exp["content"])
            assert parsed[0]["DOI"] == "10.9999/retract.1"


def test_scholarly_search_dedup_and_offline_degradation() -> None:
    def fake_bytes(url: str, _headers: dict[str, str], _timeout: float) -> bytes:
        if "openalex.org" in url:
            return json.dumps(
                {
                    "results": [
                        {
                            "doi": "https://doi.org/10.1000/shared",
                            "display_name": "Shared Transformer Audit Paper",
                            "publication_year": 2024,
                            "cited_by_count": 42,
                            "is_retracted": False,
                            "authorships": [{"author": {"display_name": "Budi Santoso"}}],
                            "abstract_inverted_index": {"Digital": [0], "audit": [1], "improves": [2], "trust": [3]},
                        }
                    ]
                }
            ).encode("utf-8")
        if "crossref.org" in url:
            return json.dumps(
                {
                    "message": {
                        "items": [
                            {
                                "DOI": "10.1000/shared",
                                "title": ["Shared Transformer Audit Paper"],
                                "author": [{"family": "Santoso", "given": "Budi"}],
                                "published-print": {"date-parts": [[2024]]},
                            }
                        ]
                    }
                }
            ).encode("utf-8")
        return (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<feed xmlns="http://www.w3.org/2005/Atom">'
            "<entry><id>https://arxiv.org/abs/2501.00001</id>"
            "<title>Preprint on Indonesian RAG</title>"
            "<summary>Evaluates legal retrieval accuracy.</summary>"
            "<published>2025-01-10T00:00:00Z</published>"
            "<author><name>Ayu Lestari</name></author>"
            "</entry></feed>"
        ).encode("utf-8")

    res = search_scholarly("transformer audit", limit=5, http_get_bytes=fake_bytes)
    assert res["count"] == 2  # OpenAlex + CrossRef shared DOI deduplicated
    assert res["warnings"] == []
    assert res["results"][0]["abstract_snippet"] == "Digital audit improves trust"

    def offline_fail(_url: str, _headers: dict[str, str], _timeout: float) -> bytes:
        raise OSError("Network offline")

    err_res = search_scholarly("transformer audit", http_get_bytes=offline_fail)
    assert err_res["count"] == 0
    assert len(err_res["warnings"]) == 3


def test_matrix_two_phase_and_gap_analysis(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()

    # Complete study PDF
    p_full = ws / "study_full.pdf"
    d1 = fitz.open()
    pg1 = d1.new_page()
    pg1.insert_text(
        (60, 72),
        "BAB III Metodologi\n"
        "Penelitian ini bertujuan menganalisis adopsi AI dengan PLS-SEM pada N = 240 responden.\n"
        "Hasil menunjukkan pengaruh signifikan R2 = 0.71. Limitation: cross-sectional design.",
    )
    d1.save(str(p_full))
    d1.close()

    # Sparse study PDF (triggers GAP cells)
    p_gap = ws / "study_sparse.pdf"
    d2 = fitz.open()
    pg2 = d2.new_page()
    pg2.insert_text((60, 72), "Short conceptual commentary without empirical sample size or method details.")
    d2.save(str(p_gap))
    d2.close()

    sync_workspace(ws, mode="local_pdf")
    schema = propose_matrix_schema(ws, research_focus="AI adoption")
    assert len(schema["pilot_documents"]) == 2

    ext = extract_literature_matrix(ws)
    assert ext["rows_count"] == 2
    assert (ws / ".airlock" / "matrix.csv").is_file()
    assert (ws / ".airlock" / "matrix.md").is_file()

    gaps = query_matrix_gaps(ws)
    assert gaps["exists"] is True
    assert gaps["total_gaps"] >= 2
    assert any(g["citekey"] == "study_sparse" for g in gaps["gap_entries"])


def test_ledger_levenshtein_gate_and_draft_audit(tmp_path: Path) -> None:
    assert levenshtein_similarity("alpha beta gamma", "alpha beta gamma") == 1.0
    assert levenshtein_similarity("alpha beta gamma delta", "completely unrelated phrase") < 0.5

    ws = tmp_path / "ws"
    ws.mkdir()
    pdf = ws / "sumber2024.pdf"
    doc = fitz.open()
    p1 = doc.new_page()
    p1.insert_text(
        (60, 72),
        "Page one discusses governance accountability and audit logs in public hospitals.",
    )
    p2 = doc.new_page()
    p2.insert_text(
        (60, 72),
        "Page two reports that retrieval precision improved by 34 percent after chunk provenance.",
    )
    doc.save(str(pdf))
    doc.close()

    sync_workspace(ws, mode="local_pdf")

    c1 = record_claim(
        ws,
        statement="Audit logs improve accountability.",
        citekey="sumber2024",
        page_no=1,
        verbatim_quote="Page one discusses governance accountability and audit logs in public hospitals.",
    )
    assert c1["status"] == "verified"
    assert c1["similarity"] >= 0.99

    c_wrong_page = record_claim(
        ws,
        statement="Retrieval precision rose.",
        citekey="sumber2024",
        page_no=1,  # actually on page 2
        verbatim_quote="Page two reports that retrieval precision improved by 34 percent after chunk provenance.",
    )
    assert c_wrong_page["status"] == "page_wrong"
    assert c_wrong_page["page_no"] == 2

    c_mismatch = record_claim(
        ws,
        statement="Fabricated assertion.",
        citekey="sumber2024",
        page_no=1,
        verbatim_quote="This quote was invented by an LLM and never appeared in the source PDF.",
    )
    assert c_mismatch["status"] == "quote_mismatch"
    assert c_mismatch["similarity"] < 0.90

    bad_audit = audit_draft(
        ws,
        draft_text='Menurut [@fakekey99], "Totally hallucinated evidence string not in corpus anywhere."',
    )
    assert bad_audit["verdict"] == "FAIL"
    assert bad_audit["citation_coverage_pct"] == 0.0


def test_doc_consistency_gate_and_compile_fallbacks(tmp_path: Path, monkeypatch: Any) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()

    write_manuscript_section(
        ws,
        file_path="drafts/bab1.md",
        section_heading="BAB I Pendahuluan",
        content=(
            "Rumusan masalah [@missing2024]: bagaimana NLP bekerja?\n"
            "Ringkasan metrik terlihat pada Tabel 1.2."
        ),
    )
    rep1 = check_manuscript_consistency(ws)
    cats = {iss["category"] for iss in rep1["issues"]}
    assert {"acronym", "table_figure_ref", "rq_conclusion", "citekey_missing"}.issubset(cats)

    # Fix issues and add BAB V
    write_manuscript_section(
        ws,
        file_path="drafts/bab1.md",
        section_heading="BAB I Pendahuluan",
        content=(
            "# BAB I Pendahuluan\n\n"
            "Natural Language Processing (NLP) dipaparkan pada bab ini.\n"
            "Tabel 1.2: Daftar target evaluasi.\n"
            "Rumusan masalah: apakah akurasi meningkat? Merujuk Tabel 1.2."
        ),
    )
    write_manuscript_section(
        ws,
        file_path="drafts/bab5.md",
        section_heading="BAB V Kesimpulan",
        content=(
            "# BAB V Kesimpulan\n\n"
            "Evaluasi menunjukkan sistem NLP menjawab seluruh pertanyaan penelitian secara konsisten."
        ),
    )
    rep2 = check_manuscript_consistency(ws)
    assert rep2["status"] == "consistent"
    assert rep2["issues"] == []

    # Force fallback engines by hiding pandoc on PATH
    monkeypatch.setattr("doc.shutil.which", lambda _name: None)
    docx_res = compile_manuscript(ws, output_format="docx", output_path="exports/tesis.docx")
    assert docx_res["engine"] == "python-docx-fallback"
    assert (ws / "exports/tesis.docx").is_file()

    tex_res = compile_manuscript(ws, output_format="tex", output_path="exports/tesis.tex")
    assert tex_res["engine"] == "latex-fallback"
    assert (ws / "exports/tesis.tex").is_file()


def test_jobs_ceiling_promotion_cancellation_and_compact_state(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    release_ev = threading.Event()

    def slow_worker(cancel_ev: threading.Event, progress_cb: Any) -> dict[str, Any]:
        progress_cb(0.5, "Working stage")
        release_ev.wait(timeout=3.0)
        return {"cancelled": cancel_ev.is_set(), "done": True}

    promoted = run_with_ceiling(ws, "slow_sync", slow_worker, ceiling_secs=0.02)
    assert promoted["status"] == "working"
    job_id = promoted["job_id"]

    status_mid = get_job_status(ws, job_id)
    assert status_mid["status"] == "working"

    release_ev.set()
    deadline = time.monotonic() + 2.0
    final_status = {}
    while time.monotonic() < deadline:
        final_status = get_job_status(ws, job_id)
        if final_status["status"] == "completed":
            break
        time.sleep(0.05)
    assert final_status["status"] == "completed"

    # Cancellation flow
    stop_ev = threading.Event()

    def cancellable_worker(cancel_ev: threading.Event, _progress_cb: Any) -> dict[str, Any]:
        while not cancel_ev.is_set() and not stop_ev.is_set():
            time.sleep(0.02)
        return {"cancelled": True}

    job2 = run_with_ceiling(ws, "cancel_test", cancellable_worker, ceiling_secs=0.01)
    assert job2["status"] == "working"
    cancel_res = cancel_job(ws, job2["job_id"])
    assert cancel_res["status"] == "cancelled"
    stop_ev.set()

    state = build_research_state(ws)
    assert state["v"] == "0.2.0"
    state_bytes = (ws / ".airlock" / "research_state.json").read_text(encoding="utf-8")
    assert len(state_bytes) < 400


def test_micro_ui_csp_a11y_and_xss_hygiene() -> None:
    ui_dir = PLUGIN_DIR / "ui"
    html = (ui_dir / "index.html").read_text(encoding="utf-8")
    css = (ui_dir / "styles.css").read_text(encoding="utf-8")
    js = (ui_dir / "app.js").read_text(encoding="utf-8")

    # CSP forbids inline scripts and inline event attributes
    assert re.search(r"<script(?![^>]*\bsrc=)", html, re.IGNORECASE) is None
    assert re.search(r"\bon(?:click|load|change|input|submit)\s*=", html, re.IGNORECASE) is None

    # Modern Web Guidance tabs + beforematch markers
    assert 'role="tablist"' in html
    assert 'focusgroup="tablist nomemory"' in html
    assert 'hidden="until-found"' in html
    assert "beforematch" in js

    # Safe DOM & parent-frame postMessage transport only
    for forbidden in ("innerHTML", "outerHTML", "insertAdjacentHTML", "eval(", "fetch(", "XMLHttpRequest"):
        assert forbidden not in js
    assert "event.source !== window.parent" in js
    assert "airlock:ready" in js
    assert "airlock:init" in js
    assert "airlock:theme" in js
    assert "airlock:invoke_pack_tool" in js
    assert "notebook_read" in js
    assert "border-block-end" in css
