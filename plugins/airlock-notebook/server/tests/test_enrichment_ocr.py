"""Unit tests for `enrichment.ocr` (page triage, tessdata detection, Tier 1 OCR, checkpoint queue)."""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

import pytest

SERVER_DIR = Path(__file__).resolve().parents[1]
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

from enrichment.ocr import (
    TesseractUnavailableError,
    claim_next_job,
    classify_page_for_ocr,
    complete_job,
    detect_tessdata,
    enqueue_doc,
    ensure_indexing_queue_schema,
    fail_job,
    run_tier1_ocr_page,
    update_checkpoint,
)


def test_classify_page_for_ocr_all_branches() -> None:
    # 1. Clean digital page
    digital_text = "Penelitian ini menganalisis pengaruh kualitas layanan terhadap kepuasan nasabah " * 4
    assert classify_page_for_ocr(digital_text, img_coverage=0.05) == "digital"

    # 2. Short chapter divider with low image coverage -> digital
    assert classify_page_for_ocr("BAB II\nTINJAUAN PUSTAKA", img_coverage=0.0) == "digital"

    # 3. Blank page (no text, minimal image coverage) -> blank_skip
    assert classify_page_for_ocr("   \n\t  ", img_coverage=0.0) == "blank_skip"
    assert classify_page_for_ocr("", img_coverage=0.10) == "blank_skip"

    # 4. Scanned page (no/little text + high image coverage) -> tier1_ocr
    assert classify_page_for_ocr("", img_coverage=0.88) == "tier1_ocr"
    assert classify_page_for_ocr("Halaman 12", img_coverage=0.65) == "tier1_ocr"

    # 5. Garbled ToUnicode CMap font (high unknown/replacement char ratio) -> tier1_ocr
    garbled = ("Abcd" + "\ufffd" * 2) * 30
    assert classify_page_for_ocr(garbled, img_coverage=0.0) == "tier1_ocr"


def test_detect_tessdata_finds_ind_and_eng(tmp_path: Path) -> None:
    tess_dir = tmp_path / "Tesseract-OCR" / "tessdata"
    tess_dir.mkdir(parents=True)
    (tess_dir / "ind.traineddata").write_bytes(b"fake-ind")
    (tess_dir / "eng.traineddata").write_bytes(b"fake-eng")

    res = detect_tessdata(
        languages=("ind", "eng"),
        extra_search_dirs=[tess_dir],
        env={},
    )
    assert res.found is True
    assert res.tessdata_dir == str(tess_dir)
    assert res.available_languages == ("ind", "eng")
    assert res.missing_languages == ()
    assert res.resolved_language_arg == "ind+eng"

    # Partial language availability
    tess_eng_only = tmp_path / "eng_only" / "tessdata"
    tess_eng_only.mkdir(parents=True)
    (tess_eng_only / "eng.traineddata").write_bytes(b"fake-eng")
    res_partial = detect_tessdata(
        languages=("ind", "eng"),
        extra_search_dirs=[tess_eng_only],
        env={},
    )
    assert res_partial.found is True
    assert res_partial.available_languages == ("eng",)
    assert res_partial.missing_languages == ("ind",)
    assert res_partial.resolved_language_arg == "eng"


def test_run_tier1_ocr_page_success_and_missing_graceful(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    class FakeTextPage:
        def __init__(self, content: str) -> None:
            self._content = content

        def extractText(self) -> str:
            return self._content

    class FakePage:
        def __init__(self) -> None:
            self.calls: list[dict] = []

        def get_textpage_ocr(self, *, language: str, dpi: int, full: bool) -> FakeTextPage:
            self.calls.append({"language": language, "dpi": dpi, "full": full})
            return FakeTextPage("Teks hasil OCR halaman 5.")

        def get_text(self, mode: str, *, textpage: FakeTextPage) -> str:
            assert mode == "text"
            return textpage.extractText()

    # Success path with fake tessdata directory
    tess_dir = tmp_path / "tessdata"
    tess_dir.mkdir()
    (tess_dir / "ind.traineddata").write_bytes(b"ind")
    (tess_dir / "eng.traineddata").write_bytes(b"eng")

    page = FakePage()
    ok_res = run_tier1_ocr_page(page, language="ind+eng", dpi=200, full=True, tessdata_dir=tess_dir)
    assert ok_res.ok is True
    assert "Teks hasil OCR" in ok_res.text
    assert ok_res.language == "ind+eng"
    assert page.calls == [{"language": "ind+eng", "dpi": 200, "full": True}]

    # Missing Tesseract path (simulate empty detection)
    monkeypatch.setattr(
        "enrichment.ocr._candidate_tessdata_dirs",
        lambda extra_search_dirs=None, env=None: [tmp_path / "nonexistent_tessdata"],
    )
    miss_res = run_tier1_ocr_page(page, language="ind+eng")
    assert miss_res.ok is False
    assert miss_res.text == ""
    assert miss_res.error is not None and "Tesseract OCR" in miss_res.error

    with pytest.raises(TesseractUnavailableError):
        run_tier1_ocr_page(page, language="ind+eng", raise_on_missing=True)


def test_indexing_queue_lifecycle_and_10_page_checkpoint(tmp_path: Path) -> None:
    conn = sqlite3.connect(str(tmp_path / "queue.db"))
    try:
        ensure_indexing_queue_schema(conn)

        job1 = enqueue_doc(conn, doc_id=101, file_path="doc_a.pdf", total_pages=25, checkpoint_interval=10)
        enqueue_doc(conn, doc_id=102, file_path="doc_b.pdf", total_pages=12, checkpoint_interval=10)
        assert job1["status"] == "pending"
        assert job1["last_checkpoint_page"] == 0

        claimed = claim_next_job(conn)
        assert claimed is not None
        assert claimed["doc_id"] == 101
        assert claimed["status"] == "running"
        assert claimed["attempts"] == 1

        # Pages 1..9 should not flush checkpoint
        for p in range(1, 10):
            assert update_checkpoint(conn, claimed["id"], p) is False

        # Page 10 flushes checkpoint
        assert update_checkpoint(conn, claimed["id"], 10) is True
        cp_val = conn.execute(
            "SELECT last_checkpoint_page FROM indexing_queue WHERE id = ?", (claimed["id"],)
        ).fetchone()[0]
        assert cp_val == 10

        # Simulate transient failure -> retryable keeps checkpoint at 10
        failed = fail_job(conn, claimed["id"], "OCR timeout on page 14", retryable=True)
        assert failed["status"] == "pending"
        assert failed["last_checkpoint_page"] == 10
        assert failed["error_message"] == "OCR timeout on page 14"

        # Re-claim resumes job 101 (lowest id)
        reclaimed = claim_next_job(conn)
        assert reclaimed is not None
        assert reclaimed["doc_id"] == 101
        assert reclaimed["attempts"] == 2
        assert reclaimed["last_checkpoint_page"] == 10

        # Page 20 flushes, page 25 (final total_pages) flushes
        assert update_checkpoint(conn, reclaimed["id"], 20) is True
        assert update_checkpoint(conn, reclaimed["id"], 25) is True

        done = complete_job(conn, reclaimed["id"])
        assert done["status"] == "completed"
        assert done["last_checkpoint_page"] == 25
        assert done["completed_at"] is not None

        # Next claim returns doc 102, mark permanent failure
        job2 = claim_next_job(conn)
        assert job2 is not None and job2["doc_id"] == 102
        perm_fail = fail_job(conn, job2["id"], "Encrypted PDF", retryable=False)
        assert perm_fail["status"] == "failed"

        # Queue is now empty of pending jobs
        assert claim_next_job(conn) is None
    finally:
        conn.close()
