"""Unit tests for immutable content-addressed versioning, rollback, reversible trash, handoff, and DB bible schema."""

from __future__ import annotations

import json
from pathlib import Path

from PIL import Image

from db import ImageAirDB, new_id, utc_now
from library import ImageLibrary
from versions import VersionStore


def _solid_png(path: Path, color: tuple[int, int, int], size: tuple[int, int] = (128, 128)) -> Path:
    Image.new("RGB", size, color).save(path, format="PNG")
    return path


def test_immutable_versions_and_non_destructive_rollback(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    versions = VersionStore(db)
    lib = ImageLibrary(db, versions)

    orig_path = _solid_png(tmp_path / "character.png", (20, 40, 80), (128, 128))
    asset = lib.index_file(orig_path, title="Character Base", tags=["character"])
    aid = asset["asset_id"]

    v0_list = versions.list_versions(aid)
    assert len(v0_list) == 1
    assert v0_list[0]["version_num"] == 0
    assert v0_list[0]["label"] == "Original"
    v0_id = v0_list[0]["version_id"]
    v0_sha = v0_list[0]["sha256"]

    # Commit v1 and v2 from external staging files
    staging = tmp_path / "_staging"
    staging.mkdir()
    v1_src = _solid_png(staging / "v1.png", (200, 60, 60), (256, 256))
    v2_src = _solid_png(staging / "v2.png", (60, 200, 90), (512, 512))

    v1 = versions.commit_version(
        aid,
        v1_src,
        note="Warmer key light",
        prompt_snapshot="Edit: add warm studio rim light",
        generator_tag="nano-banana-3",
    )
    assert v1["version_num"] == 1
    assert v1["label"] == "v1"

    v2 = versions.commit_version(
        aid,
        v2_src,
        note="Green jacket color swap",
        prompt_snapshot="Change jacket to emerald green; preserve face",
        generator_tag="gpt-image-2.6",
    )
    assert v2["version_num"] == 2

    # Rollback to Original (v0) without deleting v1 or v2
    rb = versions.rollback(aid, v0_id)
    assert rb["current_version_id"] == v0_id
    assert rb["total_versions_preserved"] == 3

    all_vers = versions.list_versions(aid)
    assert [v["version_num"] for v in all_vers] == [0, 1, 2]
    assert all_vers[0]["is_current"] is True
    assert all_vers[2]["is_current"] is False

    # Working file on disk matches Original dimensions (128x128) and immutable blob intact
    with Image.open(tmp_path / "character.png") as working_img:
        assert working_img.size == (128, 128)
    assert (tmp_path / all_vers[0]["blob_path"]).is_file()
    assert all_vers[0]["sha256"] == v0_sha


def test_reversible_trash_and_restore(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    versions = VersionStore(db)
    lib = ImageLibrary(db, versions)

    img = _solid_png(tmp_path / "prop.png", (100, 100, 100))
    asset = lib.index_file(img, title="Prop Box")
    aid = asset["asset_id"]

    tr = versions.trash_asset(aid)
    assert tr["reversible"] is True
    assert not (tmp_path / "prop.png").exists()
    assert (tmp_path / tr["trash_path"]).is_file()
    assert lib.list_assets() == []
    assert len(lib.list_assets(include_trashed=True)) == 1

    rs = versions.restore_asset(aid)
    assert rs["restored"] is True
    assert (tmp_path / "prop.png").is_file()
    assert len(lib.list_assets()) == 1


def test_prepare_handoff_bundle(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    versions = VersionStore(db)
    lib = ImageLibrary(db, versions)

    a1 = lib.index_file(_solid_png(tmp_path / "weapon_diffuse.png", (180, 180, 180)), title="Weapon Diffuse")
    bundle = versions.prepare_handoff([a1["asset_id"]], target_pack="code")

    assert bundle["count"] == 1
    manifest_path = Path(bundle["manifest_path"])
    assert manifest_path.is_file()
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    assert manifest["source_pack"] == "image"
    assert manifest["target_pack"] == "code"
    assert manifest["items"][0]["asset_id"] == a1["asset_id"]
    assert (Path(bundle["bundle_dir"]) / "weapon_diffuse.png").is_file()


def test_db_bibles_prompts_and_ingest_tables_ready(tmp_path: Path) -> None:
    db = ImageAirDB(tmp_path)
    bid = new_id("bib")
    pid = new_id("prm")
    iid = new_id("ing")
    now = utc_now()

    with db.connect() as conn:
        conn.execute(
            """
            INSERT INTO bibles (id, name, kind, canon_asset_id, ref_asset_ids_json, locked_tokens_json, updated_at)
            VALUES (?, ?, ?, NULL, ?, ?, ?)
            """,
            (bid, "Aria Main", "character", json.dumps([]), json.dumps({"face": "oval, warm brown eyes"}), now),
        )
        conn.execute(
            """
            INSERT INTO prompts (id, target_generator, job_mode, bible_id, blocks_json, compiled_text, is_active, auto_bind_next, created_at)
            VALUES (?, ?, ?, ?, ?, ?, 1, 1, ?)
            """,
            (pid, "nano-banana-3", "create", bid, json.dumps({"purpose": "portrait"}), "Create portrait...", now),
        )
        conn.execute(
            """
            INSERT INTO ingest_inbox (id, source, staging_path, sha256, phash, detected_generator, c2pa_summary, width, height, status, bound_prompt_id, created_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (iid, "downloads", "staging/img.png", "abc123", "ff00", "nano-banana-3", "", 1024, 1024, "pending", pid, now),
        )

        b_row = conn.execute("SELECT * FROM bibles WHERE id = ?", (bid,)).fetchone()
        p_row = conn.execute("SELECT * FROM prompts WHERE id = ?", (pid,)).fetchone()
        i_row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (iid,)).fetchone()

    assert b_row["name"] == "Aria Main"
    assert json.loads(b_row["locked_tokens_json"])["face"] == "oval, warm brown eyes"
    assert p_row["is_active"] == 1
    assert i_row["bound_prompt_id"] == pid
