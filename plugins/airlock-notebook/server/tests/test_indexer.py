"""Tests for workspace_resolver and incremental 2-phase indexer."""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

import docx
import fitz
import pytest

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from db import connect_db, get_db_path, search_fts
from indexer import discover_files, sync_workspace
from workspace_resolver import WorkspaceSecurityError, resolve_jailed_path, resolve_workspace_root


def _make_sample_pdf(path: Path, text: str, *, with_toc: bool = True) -> None:
    doc = fitz.open()
    page = doc.new_page()
    page.insert_text((72, 72), text)
    if with_toc:
        doc.set_toc([[1, "Introduction", 1]])
    doc.save(str(path))
    doc.close()


def _make_sample_docx(path: Path) -> None:
    d = docx.Document()
    d.add_heading("Bab I Pendahuluan", level=1)
    d.add_paragraph("Penelitian ini membahas kualitas layanan digital di Indonesia.")
    tbl = d.add_table(rows=2, cols=2)
    tbl.cell(0, 0).text = "Variabel"
    tbl.cell(0, 1).text = "Nilai"
    tbl.cell(1, 0).text = "R2"
    tbl.cell(1, 1).text = "0.74"
    d.save(str(path))


def test_path_jailing_rejects_traversal_and_external_symlink(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    outside = tmp_path / "outside.txt"
    outside.write_text("secret", encoding="utf-8")

    with pytest.raises(WorkspaceSecurityError):
        resolve_jailed_path(ws, "../outside.txt")

    with pytest.raises(WorkspaceSecurityError):
        resolve_jailed_path(ws, outside)

    inside = ws / "notes.md"
    inside.write_text("# Hello", encoding="utf-8")
    assert resolve_jailed_path(ws, "notes.md") == inside.resolve()

    link_path = ws / "escape_link.txt"
    try:
        os.symlink(outside, link_path)
    except OSError:
        pytest.skip("Symlink creation requires elevated privileges on this Windows host")
    with pytest.raises(WorkspaceSecurityError):
        resolve_jailed_path(ws, "escape_link.txt")


def test_discover_skips_hidden_lock_and_zero_byte_files(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    (ws / ".airlock").mkdir()
    (ws / ".airlock" / "ignored.md").write_text("hidden", encoding="utf-8")
    (ws / ".git").mkdir()
    (ws / ".git" / "ignored.txt").write_text("git", encoding="utf-8")
    (ws / "~$draft.docx").write_text("lock", encoding="utf-8")
    (ws / "empty.md").write_text("", encoding="utf-8")
    (ws / "large.md").write_text("x" * 200, encoding="utf-8")
    (ws / "small.txt").write_text("hi", encoding="utf-8")

    found = discover_files(ws)
    names = [p.name for p, _ in found]
    assert names == ["small.txt", "large.md"]


def test_incremental_sync_pdf_docx_csv_zotero_and_pruning(tmp_path: Path) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()

    pdf_path = ws / "santoso2023.pdf"
    _make_sample_pdf(
        pdf_path,
        "Figure 1: Conceptual framework of digital banking loyalty.\n"
        "This study evaluates 250 respondents using PLS-SEM with strong reliability.",
    )
    low_pdf = ws / "scan.pdf"
    _make_sample_pdf(low_pdf, "Hi", with_toc=False)

    docx_path = ws / "thesis.docx"
    _make_sample_docx(docx_path)

    zotero_csv = ws / "zotero_export.csv"
    zotero_csv.write_text(
        'Key,Title,Author,Publication Year,DOI,File Attachments\n'
        'ZKEY01,"Digital Banking Loyalty in Indonesia","Budi Santoso",2023,10.1234/db.2023,C:\\Zotero\\storage\\santoso2023.pdf\n',
        encoding="utf-8",
    )

    res1 = sync_workspace(ws, mode="incremental")
    assert res1["status"] == "completed"
    assert res1["indexed"] == 4
    assert res1["zotero_enriched"] == 1

    # Second run with no file changes skips all 4 via Phase 1 (size_bytes, mtime_ns)
    res2 = sync_workspace(ws, mode="incremental")
    assert res2["indexed"] == 0
    assert res2["skipped"] == 4

    conn = connect_db(get_db_path(ws))
    try:
        doc_row = conn.execute(
            "SELECT title, author, year, doi, zotero_item_key FROM documents WHERE filename = 'santoso2023.pdf'"
        ).fetchone()
        assert doc_row["title"] == "Digital Banking Loyalty in Indonesia"
        assert doc_row["author"] == "Budi Santoso"
        assert doc_row["year"] == 2023
        assert doc_row["zotero_item_key"] == "ZKEY01"

        scan_page = conn.execute(
            "SELECT p.low_text FROM pages p JOIN documents d ON d.id = p.doc_id WHERE d.filename = 'scan.pdf'"
        ).fetchone()
        assert scan_page["low_text"] == 1

        fig_row = conn.execute(
            "SELECT kind, label FROM figures f JOIN documents d ON d.id = f.doc_id WHERE d.filename = 'santoso2023.pdf'"
        ).fetchone()
        assert fig_row is not None
        assert fig_row["kind"] == "figure"

        hits = search_fts(conn, "kualitas layanan digital")
        assert any(h["filename"] == "thesis.docx" for h in hits)
    finally:
        conn.close()

    # Delete scan.pdf and verify pruning
    low_pdf.unlink()
    res3 = sync_workspace(ws, mode="incremental")
    assert res3["deleted"] == 1

    # Reindex single file
    res4 = sync_workspace(ws, mode="reindex_file", file_path="thesis.docx")
    assert res4["status"] == "completed"
    assert res4["action"] == "indexed"


def test_resolve_workspace_root_discovers_airlock_data_dir_and_smart_hub(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ws_data = tmp_path / "ws_from_data_dir"
    ws_home = tmp_path / "ws_from_smart_hub"
    ws_data.mkdir()
    ws_home.mkdir()

    data_dir = tmp_path / "custom-data"
    data_dir.mkdir()
    (data_dir / "config.json").write_text(
        json.dumps({"workspaces": [{"alias": "thesis", "path": str(ws_data), "enabled": True}]}),
        encoding="utf-8",
    )

    fake_home = tmp_path / "home"
    smart_dir = fake_home / ".smart-tauri-hub"
    smart_dir.mkdir(parents=True)
    (smart_dir / "config.json").write_text(
        json.dumps({"workspaces": {"notes": {"path": str(ws_home)}}}),
        encoding="utf-8",
    )

    monkeypatch.delenv("AIRLOCK_CONFIG_PATH", raising=False)
    monkeypatch.setenv("AIRLOCK_DATA_DIR", str(data_dir))
    monkeypatch.setattr(Path, "home", staticmethod(lambda: fake_home))

    assert resolve_workspace_root("@thesis") == ws_data.resolve()
    assert resolve_workspace_root("@notes") == ws_home.resolve()


def test_resolve_workspace_root_falls_back_to_default_airlock_workspace(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ws_first = tmp_path / "ws_first"
    ws_default = tmp_path / "ws_default"
    ws_first.mkdir()
    ws_default.mkdir()

    cfg_file = tmp_path / "config.json"
    cfg_file.write_text(
        json.dumps(
            {
                "default_workspace_id": "ws-2",
                "workspaces": [
                    {"id": "ws-1", "alias": "first", "path": str(ws_first), "enabled": True},
                    {"id": "ws-2", "alias": "thesis", "path": str(ws_default), "enabled": True},
                ],
            }
        ),
        encoding="utf-8",
    )

    monkeypatch.delenv("AIRLOCK_NOTEBOOK_DEFAULT_ROOT", raising=False)
    assert resolve_workspace_root(None, config_paths=[cfg_file]) == ws_default.resolve()


def test_discover_and_sync_tracks_nested_subfolders_git_worktrees_and_submodules(tmp_path: Path) -> None:
    ws = tmp_path / "research_repo"
    ws.mkdir()

    # Main repo .git with a linked worktree inside a custom hidden folder
    git_dir = ws / ".git"
    wt_meta = git_dir / "worktrees" / "draft-v2"
    wt_meta.mkdir(parents=True)

    hidden_wt = ws / ".custom-hidden-wt" / "draft-v2"
    hidden_wt.mkdir(parents=True)
    (hidden_wt / ".git").write_text(f"gitdir: {wt_meta.resolve()}\n", encoding="utf-8")
    (wt_meta / "gitdir").write_text(str((hidden_wt / ".git").resolve()) + "\n", encoding="utf-8")
    (hidden_wt / "worktree_note.md").write_text("# Worktree Draft\nEvidence from linked worktree.", encoding="utf-8")

    # Standard .worktrees child tree
    dot_wt = ws / ".worktrees" / "exp1"
    dot_wt.mkdir(parents=True)
    (dot_wt / "exp1_notes.md").write_text("# Experiment 1\nResults in .worktrees.", encoding="utf-8")

    # Nested child git repository & deep subfolder
    nested_repo = ws / "chapters" / "bab2" / "child-repo"
    (nested_repo / ".git").mkdir(parents=True)
    (nested_repo / "deep_paper.md").write_text("# Deep Paper\nNested inside child git repo.", encoding="utf-8")

    # Git submodule declared in .gitmodules
    sub_dir = ws / "refs" / "lit-submodule"
    sub_dir.mkdir(parents=True)
    (ws / ".gitmodules").write_text(
        '[submodule "lit"]\n\tpath = refs/lit-submodule\n\turl = https://example.com/lit.git\n',
        encoding="utf-8",
    )
    (sub_dir / "submodule_doc.txt").write_text("Submodule reference corpus entry.", encoding="utf-8")

    found = discover_files(ws)
    rel_paths = sorted(p.resolve().relative_to(ws.resolve()).as_posix() for p, _ in found)
    assert rel_paths == [
        ".custom-hidden-wt/draft-v2/worktree_note.md",
        ".worktrees/exp1/exp1_notes.md",
        "chapters/bab2/child-repo/deep_paper.md",
        "refs/lit-submodule/submodule_doc.txt",
    ]

    res = sync_workspace(ws, mode="local_pdf")
    assert res["status"] == "completed"
    assert res["discovered"] == 4
    assert res["indexed"] == 4
    assert res["subdirectories"] == 4
    assert res["max_depth"] == 3
