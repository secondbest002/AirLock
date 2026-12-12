"""Thesis/manuscript BAB I-V authoring, cross-chapter consistency checks, and Pandoc/fallback compile."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Any

from db import connect_db, get_db_path
from workspace_resolver import resolve_jailed_path

ACRONYM_RE = re.compile(r"\b([A-Z]{2,}(?:-[A-Z0-9]+)?)\b")
KNOWN_SAFE_ACRONYMS = frozenset(
    {
        "BAB",
        "AI",
        "API",
        "APA",
        "BMI",
        "BPS",
        "DOI",
        "DOCX",
        "PDF",
        "MD",
        "SQL",
        "UI",
        "UX",
        "ID",
        "EN",
        "RQ",
        "S1",
        "S2",
        "S3",
        "II",
        "III",
        "IV",
        "VI",
        "SEM",
        "PLS",
    }
)
CAPTION_LINE_RE = re.compile(
    r"^(?:Table|Tabel|Figure|Gambar)\s+(\d+(?:\.\d+)*)\b",
    re.IGNORECASE | re.MULTILINE,
)
TEXT_REF_RE = re.compile(
    r"\b(?:Table|Tabel|Figure|Gambar)\s+(\d+(?:\.\d+)*)\b",
    re.IGNORECASE,
)
CITEKEY_RE = re.compile(r"@([A-Za-z0-9_:-]+)")


def _resolve_manuscript_dir(workspace_root: Path, manuscript_dir: str = "drafts") -> Path:
    root = Path(workspace_root).resolve()
    rel = (manuscript_dir or "drafts").strip()
    return resolve_jailed_path(root, rel)


def _list_draft_files(mdir: Path) -> list[Path]:
    if not mdir.is_dir():
        return []
    base = mdir.resolve()
    files: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(base, followlinks=False):
        dirnames[:] = sorted(
            d
            for d in dirnames
            if not d.startswith(".") and d not in ("node_modules", "__pycache__", "venv")
        )
        for fname in sorted(filenames):
            if fname.startswith(".") or fname.startswith("~$"):
                continue
            p = Path(dirpath) / fname
            if p.suffix.lower() not in (".md", ".txt"):
                continue
            try:
                resolved = p.resolve()
                if not resolved.is_relative_to(base):
                    continue
            except OSError:
                continue
            files.append(resolved)
    files.sort(key=lambda p: p.relative_to(base).as_posix().lower())
    return files


def read_manuscript(
    workspace_root: Path,
    *,
    file_path: str | None = None,
    manuscript_dir: str = "drafts",
) -> dict[str, Any]:
    root = Path(workspace_root).resolve()
    if file_path and file_path.strip():
        target = resolve_jailed_path(root, file_path.strip())
        if not target.is_file():
            raise FileNotFoundError(f"Manuscript file not found: {target}")
        text = target.read_text(encoding="utf-8", errors="replace")
        headings = re.findall(r"^(#{1,6}\s+.+)$", text, re.MULTILINE)
        citekeys = sorted(set(CITEKEY_RE.findall(text)))
        return {
            "action": "read",
            "file_path": target.relative_to(root).as_posix(),
            "word_count": len(text.split()),
            "headings": headings,
            "citekeys": citekeys,
            "content": text,
        }

    mdir = _resolve_manuscript_dir(root, manuscript_dir)
    files = _list_draft_files(mdir)
    items = []
    for f in files:
        txt = f.read_text(encoding="utf-8", errors="replace")
        items.append(
            {
                "file_path": f.relative_to(root).as_posix(),
                "word_count": len(txt.split()),
                "citekey_count": len(set(CITEKEY_RE.findall(txt))),
            }
        )
    return {
        "action": "read",
        "manuscript_dir": mdir.relative_to(root).as_posix() if mdir.exists() else manuscript_dir,
        "count": len(items),
        "files": items,
    }


def write_manuscript_section(
    workspace_root: Path,
    *,
    file_path: str,
    content: str,
    section_heading: str | None = None,
) -> dict[str, Any]:
    """Write or replace a Markdown section inside a jailed draft path."""
    root = Path(workspace_root).resolve()
    clean_path = (file_path or "").strip()
    if not clean_path:
        raise ValueError("file_path is required for action='write_section'")

    target = resolve_jailed_path(root, clean_path)
    target.parent.mkdir(parents=True, exist_ok=True)
    new_body = (content or "").strip()
    heading = (section_heading or "").strip()

    if not heading or not target.is_file():
        if heading and not new_body.startswith("#"):
            text_to_write = f"## {heading}\n\n{new_body}\n"
        else:
            text_to_write = new_body + "\n"
        if target.is_file() and heading:
            existing = target.read_text(encoding="utf-8", errors="replace")
            updated = _replace_markdown_section(existing, heading, new_body)
            target.write_text(updated, encoding="utf-8")
        else:
            target.write_text(text_to_write, encoding="utf-8")
    else:
        existing = target.read_text(encoding="utf-8", errors="replace")
        updated = _replace_markdown_section(existing, heading, new_body)
        target.write_text(updated, encoding="utf-8")

    final_txt = target.read_text(encoding="utf-8", errors="replace")
    return {
        "action": "write_section",
        "status": "written",
        "file_path": target.relative_to(root).as_posix(),
        "word_count": len(final_txt.split()),
        "citekeys": sorted(set(CITEKEY_RE.findall(final_txt))),
    }


def _replace_markdown_section(existing: str, heading: str, new_body: str) -> str:
    clean_target = heading.lstrip("#").strip().lower()
    lines = existing.splitlines()
    start_idx: int | None = None
    start_level = 2
    end_idx = len(lines)

    for idx, raw in enumerate(lines):
        m = re.match(r"^(#{1,6})\s+(.+?)\s*$", raw)
        if not m:
            continue
        lvl = len(m.group(1))
        title = m.group(2).strip().lower()
        if start_idx is None:
            if title == clean_target:
                start_idx = idx
                start_level = lvl
        elif lvl <= start_level:
            end_idx = idx
            break

    block_lines = [new_body] if new_body.startswith("#") else [f"{'#' * start_level} {heading.lstrip('#').strip()}", "", new_body]
    if start_idx is None:
        base = existing.rstrip()
        sep = "\n\n" if base else ""
        return base + sep + "\n".join(block_lines) + "\n"

    rebuilt = lines[:start_idx] + block_lines + lines[end_idx:]
    return "\n".join(rebuilt).rstrip() + "\n"


def check_manuscript_consistency(
    workspace_root: Path,
    *,
    manuscript_dir: str = "drafts",
) -> dict[str, Any]:
    """Audit cross-chapter acronyms, table/figure refs, RQ <-> Conclusion, and citekey coverage."""
    root = Path(workspace_root).resolve()
    mdir = _resolve_manuscript_dir(root, manuscript_dir)
    files = _list_draft_files(mdir)
    if not files:
        return {
            "action": "check_consistency",
            "status": "no_drafts",
            "issues": [],
            "files_checked": 0,
        }

    chapters: list[tuple[str, str]] = []
    combined_parts: list[str] = []
    for f in files:
        txt = f.read_text(encoding="utf-8", errors="replace")
        chapters.append((f.relative_to(root).as_posix(), txt))
        combined_parts.append(txt)
    full_text = "\n\n".join(combined_parts)

    issues: list[dict[str, str]] = []

    # 1. Defined vs undefined acronyms (defined via `Full Term (ACRONYM)`)
    defined_acronyms = set(re.findall(r"\(([A-Z]{2,}(?:-[A-Z0-9]+)?)\)", full_text))
    seen_acronyms = set(ACRONYM_RE.findall(full_text))
    undefined = sorted(seen_acronyms - defined_acronyms - KNOWN_SAFE_ACRONYMS)
    for acr in undefined[:20]:
        issues.append(
            {
                "category": "acronym",
                "severity": "minor",
                "message": f"Akronim '{acr}' muncul tanpa definisi awal '(Kepanjangan ({acr}))'.",
            }
        )

    # 2. Table / Figure caption vs in-text reference parity
    declared_labels = {
        f"{m.group(0).split()[0].lower()}_{m.group(1)}"
        for m in CAPTION_LINE_RE.finditer(full_text)
    }
    referenced_labels = {
        f"{m.group(0).split()[0].lower()}_{m.group(1)}"
        for m in TEXT_REF_RE.finditer(full_text)
    }
    for ref in sorted(referenced_labels - declared_labels):
        issues.append(
            {
                "category": "table_figure_ref",
                "severity": "major",
                "message": f"Rujukan '{ref.replace('_', ' ')}' disebut dalam teks tetapi caption-nya tidak ditemukan.",
            }
        )

    # 3. BAB I Research Question vs BAB V Conclusion presence
    has_bab1_rq = False
    has_bab5_conclusion = False
    for name, txt in chapters:
        low_name = name.lower()
        low_txt = txt.lower()
        if "bab1" in low_name or "bab_1" in low_name or "pendahuluan" in low_txt or "rumusan masalah" in low_txt:
            if "?" in txt or "rumusan masalah" in low_txt or "research question" in low_txt:
                has_bab1_rq = True
        if "bab5" in low_name or "bab_5" in low_name or "kesimpulan" in low_txt or "conclusion" in low_txt:
            if len(txt.split()) >= 10:
                has_bab5_conclusion = True

    if has_bab1_rq and not has_bab5_conclusion:
        issues.append(
            {
                "category": "rq_conclusion",
                "severity": "major",
                "message": "Rumusan Masalah di BAB I terdeteksi, tetapi BAB V Kesimpulan belum ditemukan atau masih kosong.",
            }
        )

    # 4. Citekey coverage against SQLite bibliography + documents
    used_citekeys = sorted(set(CITEKEY_RE.findall(full_text)))
    missing_citekeys: list[str] = []
    if used_citekeys:
        conn = connect_db(get_db_path(root))
        try:
            has_bib = (
                conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='bibliography'").fetchone()
                is not None
            )
            known: set[str] = {
                str(r[0]).lower()
                for r in conn.execute("SELECT citekey FROM documents WHERE citekey != ''").fetchall()
            }
            if has_bib:
                known |= {
                    str(r[0]).lower()
                    for r in conn.execute("SELECT citekey FROM bibliography WHERE citekey IS NOT NULL AND citekey != ''").fetchall()
                }
            missing_citekeys = [ck for ck in used_citekeys if ck.lower() not in known]
        finally:
            conn.close()

    for ck in missing_citekeys:
        issues.append(
            {
                "category": "citekey_missing",
                "severity": "critical",
                "message": f"Sitasi [@{ck}] belum terdaftar di bibliography atau dokumen terindeks.",
            }
        )

    return {
        "action": "check_consistency",
        "status": "consistent" if not issues else "issues_found",
        "files_checked": len(chapters),
        "undefined_acronyms": undefined,
        "missing_citekeys": missing_citekeys,
        "issues": issues,
    }


def _export_latex(combined_md: str, output_file: Path, bib_file: Path | None) -> None:
    lines = [
        r"\documentclass[12pt,a4paper]{article}",
        r"\usepackage[utf8]{inputenc}",
        r"\usepackage{hyperref}",
        r"\begin{document}",
    ]
    for raw in combined_md.splitlines():
        s = raw.strip()
        if s.startswith("# "):
            lines.append(f"\\section{{{s[2:].strip()}}}")
        elif s.startswith("## "):
            lines.append(f"\\subsection{{{s[3:].strip()}}}")
        elif s.startswith("### "):
            lines.append(f"\\subsubsection{{{s[4:].strip()}}}")
        else:
            lines.append(raw)
    if bib_file is not None and bib_file.is_file():
        lines.append(f"\\bibliography{{{bib_file.stem}}}")
    lines.append(r"\end{document}")
    output_file.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _export_docx_fallback(combined_md: str, output_file: Path) -> None:
    import docx

    d = docx.Document()
    for raw in combined_md.splitlines():
        s = raw.strip()
        if not s:
            continue
        if s.startswith("# "):
            d.add_heading(s[2:].strip(), level=1)
        elif s.startswith("## "):
            d.add_heading(s[3:].strip(), level=2)
        elif s.startswith("### "):
            d.add_heading(s[4:].strip(), level=3)
        else:
            d.add_paragraph(s)
    d.save(str(output_file))


def compile_manuscript(
    workspace_root: Path,
    *,
    manuscript_dir: str = "drafts",
    output_format: str = "docx",
    output_path: str | None = None,
    csl_style: str = "apa_id",
    bib_path: str | None = None,
) -> dict[str, Any]:
    """Compile BAB I-V drafts with Pandoc `--citeproc` when installed, or python-docx/LaTeX fallback."""
    root = Path(workspace_root).resolve()
    fmt = (output_format or "docx").strip().lower().lstrip(".")
    if fmt not in ("docx", "tex", "pdf"):
        raise ValueError(f"Unsupported compile output_format: {output_format}")

    mdir = _resolve_manuscript_dir(root, manuscript_dir)
    files = _list_draft_files(mdir)
    if not files:
        raise FileNotFoundError(f"No Markdown/TXT draft files found in {mdir}")

    out_rel = output_path.strip() if (output_path and output_path.strip()) else f"exports/manuscript.{fmt}"
    out_file = resolve_jailed_path(root, out_rel)
    out_file.parent.mkdir(parents=True, exist_ok=True)

    bib_file: Path | None = None
    if bib_path and bib_path.strip():
        cand = resolve_jailed_path(root, bib_path.strip())
        if cand.is_file():
            bib_file = cand
    elif (root / ".airlock" / "references.bib").is_file():
        bib_file = root / ".airlock" / "references.bib"

    pandoc_bin = shutil.which("pandoc")
    if pandoc_bin:
        cmd = [pandoc_bin, *(str(f) for f in files), "-o", str(out_file)]
        if bib_file is not None:
            cmd.extend(["--citeproc", "--bibliography", str(bib_file)])
        proc = subprocess.run(cmd, cwd=str(root), capture_output=True, text=True, timeout=60)
        if proc.returncode == 0 and out_file.is_file():
            return {
                "action": "compile",
                "status": "compiled",
                "engine": "pandoc",
                "csl_style": csl_style,
                "output_path": out_file.relative_to(root).as_posix(),
                "source_files": [f.relative_to(root).as_posix() for f in files],
            }

    combined = "\n\n".join(f.read_text(encoding="utf-8", errors="replace") for f in files)
    if fmt == "docx":
        _export_docx_fallback(combined, out_file)
        return {
            "action": "compile",
            "status": "compiled",
            "engine": "python-docx-fallback",
            "csl_style": csl_style,
            "output_path": out_file.relative_to(root).as_posix(),
            "source_files": [f.relative_to(root).as_posix() for f in files],
        }
    if fmt == "tex":
        _export_latex(combined, out_file, bib_file)
        return {
            "action": "compile",
            "status": "compiled",
            "engine": "latex-fallback",
            "csl_style": csl_style,
            "output_path": out_file.relative_to(root).as_posix(),
            "source_files": [f.relative_to(root).as_posix() for f in files],
        }

    return {
        "action": "compile",
        "status": "missing_pandoc",
        "engine": "none",
        "message": "Pandoc/LaTeX is not installed on PATH for PDF compilation; export as 'docx' or 'tex' instead.",
    }
