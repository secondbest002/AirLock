"""Unit tests for `enrichment.zotero` (3-source ingestion + 4-stage matching waterfall)."""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

import pytest

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from enrichment.zotero import (
    BibEntry,
    ensure_bibliography_schema,
    fetch_zotero_local_api,
    link_documents_to_bibliography,
    parse_bibtex_file,
    parse_zotero_csv,
    read_zotero_sqlite_shadow_copy,
    upsert_bibliography_entries,
)


def test_fetch_zotero_local_api_paginates_and_links_attachments() -> None:
    calls: list[tuple[str, dict[str, str]]] = []

    def fake_transport(url: str, headers: dict[str, str]):
        calls.append((url, headers))
        if "start=0" in url:
            return (
                [
                    {
                        "key": "ABCD1234",
                        "citation": "(Santoso, 2023)",
                        "bib": "Santoso, B. (2023). Kualitas Layanan Digital. Jurnal Ekonomi, 12(1), 1-15.",
                        "data": {
                            "key": "ABCD1234",
                            "itemType": "journalArticle",
                            "title": "Kualitas Layanan Digital",
                            "creators": [{"firstName": "Budi", "lastName": "Santoso"}],
                            "date": "2023-05-01",
                            "DOI": "10.1234/je.2023.001",
                            "publicationTitle": "Jurnal Ekonomi",
                            "volume": "12",
                            "issue": "1",
                            "pages": "1-15",
                            "extra": "Citation Key: santoso2023kualitas",
                        },
                    },
                    {
                        "key": "ATT00001",
                        "data": {
                            "key": "ATT00001",
                            "itemType": "attachment",
                            "parentItem": "ABCD1234",
                            "path": r"D:\Refs\santoso2023kualitas.pdf",
                        },
                    },
                ],
                {"total-results": "2"},
            )
        return ([], {"total-results": "2"})

    entries = fetch_zotero_local_api(
        base_url="http://127.0.0.1:23119/api",
        limit=100,
        transport=fake_transport,
    )
    assert len(calls) == 1
    assert calls[0][1]["Zotero-API-Version"] == "3"
    assert "include=data%2Cbib%2Ccitation" in calls[0][0]
    assert "style=apa" in calls[0][0]

    assert len(entries) == 1
    e = entries[0]
    assert e.zotero_key == "ABCD1234"
    assert e.citekey == "santoso2023kualitas"
    assert e.year == 2023
    assert e.doi == "10.1234/je.2023.001"
    assert e.apa_citation == "(Santoso, 2023)"
    assert e.attachment_paths == [r"D:\Refs\santoso2023kualitas.pdf"]


def test_read_zotero_sqlite_shadow_copy(tmp_path: Path) -> None:
    data_dir = tmp_path / "zotero_data"
    snap_dir = tmp_path / "snapshot"
    data_dir.mkdir()
    src_db = data_dir / "zotero.sqlite"

    conn = sqlite3.connect(str(src_db))
    conn.executescript(
        """
        PRAGMA journal_mode=WAL;
        CREATE TABLE itemTypes (itemTypeID INTEGER PRIMARY KEY, typeName TEXT);
        CREATE TABLE items (itemID INTEGER PRIMARY KEY, itemTypeID INTEGER, key TEXT);
        CREATE TABLE deletedItems (itemID INTEGER PRIMARY KEY);
        CREATE TABLE fields (fieldID INTEGER PRIMARY KEY, fieldName TEXT);
        CREATE TABLE itemDataValues (valueID INTEGER PRIMARY KEY, value TEXT);
        CREATE TABLE itemData (itemID INTEGER, fieldID INTEGER, valueID INTEGER);
        CREATE TABLE creators (creatorID INTEGER PRIMARY KEY, firstName TEXT, lastName TEXT);
        CREATE TABLE itemCreators (itemID INTEGER, creatorID INTEGER, orderIndex INTEGER);
        CREATE TABLE itemAttachments (itemID INTEGER PRIMARY KEY, parentItemID INTEGER, path TEXT);

        INSERT INTO itemTypes VALUES (1, 'journalArticle'), (2, 'attachment');
        INSERT INTO items VALUES (10, 1, 'ZKEY0010'), (11, 2, 'ATTK0011');
        INSERT INTO fields VALUES (1, 'title'), (2, 'date'), (3, 'DOI'), (4, 'publicationTitle');
        INSERT INTO itemDataValues VALUES
            (1, 'Analisis Sentimen Kebijakan Publik'),
            (2, '2024-02-10'),
            (3, '10.5555/jp.2024.42'),
            (4, 'Jurnal Administrasi Publik');
        INSERT INTO itemData VALUES (10, 1, 1), (10, 2, 2), (10, 3, 3), (10, 4, 4);
        INSERT INTO creators VALUES (1, 'Rina', 'Wijaya');
        INSERT INTO itemCreators VALUES (10, 1, 0);
        INSERT INTO itemAttachments VALUES (11, 10, 'storage:wijaya2024.pdf');
        """
    )
    conn.commit()
    conn.close()

    entries = read_zotero_sqlite_shadow_copy(data_dir, snap_dir)
    assert (snap_dir / "zotero.sqlite").is_file()
    assert len(entries) == 1
    e = entries[0]
    assert e.zotero_key == "ZKEY0010"
    assert e.title == "Analisis Sentimen Kebijakan Publik"
    assert e.authors == ["Wijaya, Rina"]
    assert e.year == 2024
    assert e.doi == "10.5555/jp.2024.42"
    assert len(e.attachment_paths) == 1
    assert e.attachment_paths[0].endswith(str(Path("storage") / "ATTK0011" / "wijaya2024.pdf"))


def test_parse_zotero_csv_and_bibtex_fallback(tmp_path: Path) -> None:
    csv_file = tmp_path / "export.csv"
    csv_file.write_text(
        "\ufeffKey,Item Type,Publication Year,Author,Title,Publication Title,DOI,File Attachments,Extra\n"
        'K001,journalArticle,2022,"Pratama, Andi; Lestari, Dewi","Efektivitas Pembelajaran Hibrida","Jurnal Pendidikan",10.1000/jp.2022.9,"D:\\PDF\\pratama2022.pdf","Citation Key: pratama2022hibrida"\n',
        encoding="utf-8",
    )
    csv_entries = parse_zotero_csv(csv_file)
    assert len(csv_entries) == 1
    assert csv_entries[0].zotero_key == "K001"
    assert csv_entries[0].citekey == "pratama2022hibrida"
    assert csv_entries[0].authors == ["Pratama, Andi", "Lestari, Dewi"]
    assert csv_entries[0].doi == "10.1000/jp.2022.9"

    bib_file = tmp_path / "refs.bib"
    bib_file.write_text(
        """
@article{nugroho2021audit,
  author = {Nugroho, Hendra and Sari, Maya},
  title = {{Audit Sistem Informasi} Berbasis {COBIT 2019}},
  journal = {Jurnal Sistem Informasi},
  year = {2021},
  volume = {17},
  number = {2},
  pages = {45--60},
  doi = {https://doi.org/10.9999/jsi.2021.172},
  file = {Full Text:D\\:/Refs/nugroho2021audit.pdf:application/pdf}
}
        """.strip(),
        encoding="utf-8",
    )
    bib_entries = parse_bibtex_file(bib_file, force_fallback=True)
    assert len(bib_entries) == 1
    b = bib_entries[0]
    assert b.citekey == "nugroho2021audit"
    assert b.title == "Audit Sistem Informasi Berbasis COBIT 2019"
    assert b.authors == ["Nugroho, Hendra", "Sari, Maya"]
    assert b.year == 2021
    assert b.doi == "10.9999/jsi.2021.172"
    assert b.attachment_paths == ["D:/Refs/nugroho2021audit.pdf"]


def test_four_stage_matching_waterfall(tmp_path: Path) -> None:
    conn = sqlite3.connect(str(tmp_path / "notebook.db"))
    try:
        conn.executescript(
            """
            CREATE TABLE documents (
                id INTEGER PRIMARY KEY,
                file_path TEXT NOT NULL,
                title TEXT
            );
            CREATE TABLE pages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id INTEGER NOT NULL,
                page_num INTEGER NOT NULL,
                text TEXT NOT NULL
            );
            """
        )
        ensure_bibliography_schema(conn)

        bibs = [
            BibEntry(
                title="Exact Path Study",
                authors=["Alpha, A."],
                year=2023,
                zotero_key="BIB1",
                attachment_paths=[r"D:\Library\exact_match.pdf"],
                source_kind="zotero_csv",
            ),
            BibEntry(
                title="DOI Discovery Paper",
                authors=["Beta, B."],
                year=2022,
                zotero_key="BIB2",
                doi="10.7777/test.2022.02",
                source_kind="zotero_csv",
            ),
            BibEntry(
                title="Filename Citekey Study",
                authors=["Gamma, G."],
                year=2021,
                citekey="gamma2021filename",
                zotero_key="BIB3",
                source_kind="bibtex",
            ),
            BibEntry(
                title="Pengaruh Transformasi Digital Terhadap Kinerja UMKM Makassar",
                authors=["Rahmawati, Siti"],
                year=2024,
                zotero_key="BIB4",
                source_kind="zotero_csv",
            ),
        ]
        upsert_bibliography_entries(conn, bibs)

        # Doc 1 -> Stage 1 exact attachment path (1.0)
        conn.execute(
            "INSERT INTO documents VALUES (1, ?, ?)",
            (r"D:/Library/exact_match.pdf", "Exact Path Study"),
        )
        # Doc 2 -> Stage 2 DOI in page 1 (0.99)
        conn.execute(
            "INSERT INTO documents VALUES (2, ?, ?)",
            (r"D:\Downloads\unnamed_scan_002.pdf", "unnamed_scan_002"),
        )
        conn.execute(
            "INSERT INTO pages (doc_id, page_num, text) VALUES (2, 1, ?)",
            ("Journal of Testing, Vol 4. DOI: https://doi.org/10.7777/test.2022.02.",),
        )
        # Doc 3 -> Stage 3 normalized filename matching citekey (0.90)
        conn.execute(
            "INSERT INTO documents VALUES (3, ?, ?)",
            (r"D:\OtherFolder\Gamma2021Filename.pdf", "Gamma2021Filename"),
        )
        # Doc 4 -> Stage 4 fuzzy title + author/year (0.75-0.89)
        conn.execute(
            "INSERT INTO documents VALUES (4, ?, ?)",
            (
                r"D:\OtherFolder\jurnal_umkm_draft.pdf",
                "Pengaruh Transformasi Digital Terhadap Kinerja UMKM Makassar",
            ),
        )
        conn.execute(
            "INSERT INTO pages (doc_id, page_num, text) VALUES (4, 1, ?)",
            ("Oleh Siti Rahmawati (2024). Pengaruh Transformasi Digital Terhadap Kinerja UMKM Makassar.",),
        )
        conn.commit()

        links = link_documents_to_bibliography(conn)
        by_doc = {lnk["doc_id"]: lnk for lnk in links}

        assert by_doc[1]["match_stage"] == "exact_attachment_path"
        assert by_doc[1]["confidence"] == 1.0

        assert by_doc[2]["match_stage"] == "doi_first_2_pages"
        assert by_doc[2]["confidence"] == 0.99

        assert by_doc[3]["match_stage"] == "normalized_filename"
        assert by_doc[3]["confidence"] == 0.90

        assert by_doc[4]["match_stage"] == "fuzzy_title_author_year"
        assert 0.75 <= by_doc[4]["confidence"] <= 0.89

        # Verify persisted rows
        count = conn.execute("SELECT COUNT(*) FROM document_bibliography_links").fetchone()[0]
        assert count == 4
    finally:
        conn.close()
