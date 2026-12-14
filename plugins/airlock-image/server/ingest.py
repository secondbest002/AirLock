"""Auto-Ingest Watcher (watchdog Downloads + Win32 Clipboard sequence monitor) and Inbox management."""

from __future__ import annotations

import ctypes
import io
import shutil
import sys
import threading
import time
from pathlib import Path
from typing import Any

from PIL import Image
from watchdog.events import FileSystemEvent, FileSystemEventHandler
from watchdog.observers import Observer

from db import ImageAirDB, new_id, utc_now
from hygiene import EXT_TO_FORMAT, FORMAT_TO_EXT, HygieneError, validate_and_inspect
from library import ImageLibrary, compute_phash
from prompt_studio import PromptStudio
from versions import VersionStore


def _get_win32_clipboard_seq() -> int:
    if sys.platform != "win32":
        return 0
    try:
        return int(ctypes.windll.user32.GetClipboardSequenceNumber())
    except Exception:
        return 0


class _DownloadsHandler(FileSystemEventHandler):
    def __init__(self, manager: IngestManager) -> None:
        self._manager = manager

    def _handle(self, path_str: str) -> None:
        p = Path(path_str)
        if p.suffix.lower() not in EXT_TO_FORMAT:
            return
        # Short debounce so browser downloads finish flushing
        time.sleep(0.35)
        if not p.is_file():
            return
        try:
            self._manager.stage_file(p, source="downloads")
        except Exception:
            pass

    def on_created(self, event: FileSystemEvent) -> None:
        if not event.is_directory:
            self._handle(str(event.src_path))

    def on_moved(self, event: FileSystemEvent) -> None:
        if not event.is_directory:
            self._handle(str(event.dest_path))


class IngestManager:
    """Stages incoming images from Downloads/Clipboard, auto-binds active prompts, and accepts into Library."""

    def __init__(
        self,
        db: ImageAirDB,
        library: ImageLibrary | None = None,
        versions: VersionStore | None = None,
        prompts: PromptStudio | None = None,
    ) -> None:
        self.db = db
        self.versions = versions or VersionStore(db)
        self.library = library or ImageLibrary(db, self.versions)
        self.prompts = prompts or PromptStudio(db)
        self.staging_dir = self.db.meta_dir / "ingest_staging"
        self.staging_dir.mkdir(parents=True, exist_ok=True)

        self._lock = threading.Lock()
        self._observer: Observer | None = None
        self._downloads_dir: Path | None = None
        self._clip_thread: threading.Thread | None = None
        self._clip_stop = threading.Event()
        self._watching_clipboard = False

    def _row_to_dto(self, row: Any) -> dict[str, Any]:
        return {
            "ingest_id": row["id"],
            "source": row["source"],
            "staging_path": row["staging_path"],
            "sha256": row["sha256"],
            "phash": row["phash"],
            "detected_generator": row["detected_generator"],
            "c2pa_summary": row["c2pa_summary"],
            "width": row["width"],
            "height": row["height"],
            "status": row["status"],
            "bound_prompt_id": row["bound_prompt_id"],
            "created_at": row["created_at"],
        }

    def stage_file(self, src_path: Path | str, *, source: str = "downloads") -> dict[str, Any]:
        """Validate with hygiene, stage into `.imageair/ingest_staging/`, and auto-bind if active prompt requests it."""
        if source not in ("downloads", "clipboard"):
            raise ValueError("source must be 'downloads' or 'clipboard'.")

        src = Path(src_path)
        info = validate_and_inspect(src)
        phash = compute_phash(src, info.format)
        self.staging_dir.mkdir(parents=True, exist_ok=True)

        with self.db.connect() as conn:
            dup = conn.execute(
                "SELECT * FROM ingest_inbox WHERE sha256 = ? AND status IN ('pending', 'bound') LIMIT 1",
                (info.sha256,),
            ).fetchone()
            if dup:
                dto = self._row_to_dto(dup)
                dto["deduplicated"] = True
                return dto

            ingest_id = new_id("ing")
            ext = FORMAT_TO_EXT.get(info.format, src.suffix.lower() or ".png")
            staged_abs = self.staging_dir / f"{ingest_id}{ext}"
            shutil.copy2(src, staged_abs)
            rel_staged = staged_abs.relative_to(self.db.library_root).as_posix()

            active = conn.execute(
                "SELECT id, auto_bind_next FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
            ).fetchone()
            bound_prompt_id = active["id"] if (active and active["auto_bind_next"]) else None
            status = "bound" if bound_prompt_id else "pending"
            now = utc_now()

            conn.execute(
                """
                INSERT INTO ingest_inbox (
                    id, source, staging_path, sha256, phash, detected_generator,
                    c2pa_summary, width, height, status, bound_prompt_id, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    ingest_id,
                    source,
                    rel_staged,
                    info.sha256,
                    phash,
                    info.generator_tag,
                    info.c2pa_summary,
                    info.width,
                    info.height,
                    status,
                    bound_prompt_id,
                    now,
                ),
            )
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
        return self._row_to_dto(row)

    def stage_clipboard_image(self, image_bytes: bytes) -> dict[str, Any]:
        """Stage raw PNG/image bytes captured from clipboard into the ingest inbox."""
        self.staging_dir.mkdir(parents=True, exist_ok=True)
        tmp_path = self.staging_dir / f"_clip_{new_id('tmp')}.png"
        try:
            with Image.open(io.BytesIO(image_bytes)) as img:
                img.save(tmp_path, format="PNG")
            return self.stage_file(tmp_path, source="clipboard")
        finally:
            if tmp_path.exists():
                try:
                    tmp_path.unlink()
                except OSError:
                    pass

    def _clipboard_loop(self, poll_secs: float = 1.0) -> None:
        last_seq = _get_win32_clipboard_seq()
        while not self._clip_stop.wait(poll_secs):
            seq = _get_win32_clipboard_seq()
            if seq == 0 or seq == last_seq:
                continue
            last_seq = seq
            try:
                from PIL import ImageGrab

                clip = ImageGrab.grabclipboard()
                if isinstance(clip, Image.Image):
                    buf = io.BytesIO()
                    clip.save(buf, format="PNG")
                    self.stage_clipboard_image(buf.getvalue())
            except Exception:
                continue

    def start_watcher(
        self,
        *,
        downloads_dir: Path | str | None = None,
        watch_downloads: bool = True,
        watch_clipboard: bool = True,
    ) -> dict[str, Any]:
        with self._lock:
            if watch_downloads and self._observer is None:
                target = Path(downloads_dir).resolve() if downloads_dir else (Path.home() / "Downloads")
                if target.is_dir():
                    obs = Observer()
                    obs.schedule(_DownloadsHandler(self), str(target), recursive=False)
                    obs.daemon = True
                    obs.start()
                    self._observer = obs
                    self._downloads_dir = target

            if watch_clipboard and not self._watching_clipboard and sys.platform == "win32":
                self._clip_stop.clear()
                t = threading.Thread(target=self._clipboard_loop, name="imageair-clipboard", daemon=True)
                t.start()
                self._clip_thread = t
                self._watching_clipboard = True

        return self.status()

    def stop_watcher(self) -> dict[str, Any]:
        with self._lock:
            if self._observer is not None:
                self._observer.stop()
                self._observer.join(timeout=2.0)
                self._observer = None
                self._downloads_dir = None
            if self._watching_clipboard:
                self._clip_stop.set()
                if self._clip_thread is not None:
                    self._clip_thread.join(timeout=2.0)
                self._clip_thread = None
                self._watching_clipboard = False
        return self.status()

    def status(self) -> dict[str, Any]:
        with self.db.connect() as conn:
            counts = dict(
                conn.execute(
                    "SELECT status, COUNT(*) FROM ingest_inbox GROUP BY status"
                ).fetchall()
            )
        watching_downloads = self._observer is not None and self._observer.is_alive()
        watching_clipboard = bool(self._watching_clipboard)
        return {
            "running": bool(watching_downloads or watching_clipboard),
            "watching_downloads": watching_downloads,
            "downloads_dir": str(self._downloads_dir) if self._downloads_dir else None,
            "watching_clipboard": watching_clipboard,
            "clipboard_supported": sys.platform == "win32",
            "inbox_counts": {
                "pending": int(counts.get("pending", 0)),
                "bound": int(counts.get("bound", 0)),
                "accepted": int(counts.get("accepted", 0)),
                "dismissed": int(counts.get("dismissed", 0)),
            },
        }

    def inbox_list(self, *, status: str | None = None, limit: int = 30) -> list[dict[str, Any]]:
        with self.db.connect() as conn:
            if status:
                rows = conn.execute(
                    "SELECT * FROM ingest_inbox WHERE status = ? ORDER BY created_at DESC LIMIT ?",
                    (status, limit),
                ).fetchall()
            else:
                rows = conn.execute(
                    "SELECT * FROM ingest_inbox WHERE status IN ('pending', 'bound') ORDER BY created_at DESC LIMIT ?",
                    (limit,),
                ).fetchall()
        return [self._row_to_dto(r) for r in rows]

    def accept(
        self,
        ingest_id: str,
        *,
        title: str | None = None,
        tags: list[str] | None = None,
        bible_id: str | None = None,
        notes: str = "",
    ) -> dict[str, Any]:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            if row["status"] == "dismissed":
                raise ValueError(f"Ingest item {ingest_id} was already dismissed.")
            staged_abs = self.db.library_root / row["staging_path"]
            if not staged_abs.is_file():
                raise FileNotFoundError(f"Staged file missing: {staged_abs}")

        asset = self.library.index_file(
            staged_abs,
            title=title or f"ingest_{ingest_id}",
            tags=tags,
            notes=notes,
            bible_id=bible_id,
            generator_tag=row["detected_generator"],
        )
        with self.db.connect() as conn:
            conn.execute("UPDATE ingest_inbox SET status = 'accepted' WHERE id = ?", (ingest_id,))
        return {"ingest_id": ingest_id, "status": "accepted", "asset": asset}

    def bind_to_prompt(
        self,
        ingest_id: str,
        *,
        target_asset_id: str | None = None,
        prompt_id: str | None = None,
        title: str | None = None,
        note: str = "",
    ) -> dict[str, Any]:
        """Bind a staged ingest item to a prompt and commit as a new version (or new asset)."""
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            staged_abs = self.db.library_root / row["staging_path"]
            if not staged_abs.is_file():
                raise FileNotFoundError(f"Staged file missing: {staged_abs}")

            eff_prompt_id = prompt_id or row["bound_prompt_id"]
            prompt_row = None
            if eff_prompt_id:
                prompt_row = conn.execute("SELECT * FROM prompts WHERE id = ?", (eff_prompt_id,)).fetchone()
            else:
                prompt_row = conn.execute(
                    "SELECT * FROM prompts WHERE is_active = 1 ORDER BY created_at DESC LIMIT 1"
                ).fetchone()
                eff_prompt_id = prompt_row["id"] if prompt_row else None

        prompt_snapshot = prompt_row["compiled_text"] if prompt_row else ""
        gen_tag = (
            prompt_row["target_generator"]
            if (prompt_row and row["detected_generator"] == "manual")
            else row["detected_generator"]
        )

        if target_asset_id:
            version = self.versions.commit_version(
                target_asset_id,
                staged_abs,
                note=note or f"Bound from {row['source']} ingest ({ingest_id})",
                prompt_id=eff_prompt_id,
                prompt_snapshot=prompt_snapshot,
                generator_tag=gen_tag,
            )
            with self.db.connect() as conn:
                conn.execute(
                    "UPDATE ingest_inbox SET status = 'accepted', bound_prompt_id = ? WHERE id = ?",
                    (eff_prompt_id, ingest_id),
                )
            return {
                "ingest_id": ingest_id,
                "status": "accepted",
                "bound_prompt_id": eff_prompt_id,
                "asset_id": target_asset_id,
                "version": version,
            }

        asset = self.library.index_file(
            staged_abs,
            title=title or f"prompt_{eff_prompt_id or ingest_id}",
            notes=note or prompt_snapshot[:200],
            bible_id=prompt_row["bible_id"] if prompt_row else None,
            generator_tag=gen_tag,
        )
        with self.db.connect() as conn:
            conn.execute(
                "UPDATE versions SET prompt_id = ?, prompt_snapshot = ? WHERE id = ?",
                (eff_prompt_id, prompt_snapshot, asset["current_version_id"]),
            )
            conn.execute(
                "UPDATE ingest_inbox SET status = 'accepted', bound_prompt_id = ? WHERE id = ?",
                (eff_prompt_id, ingest_id),
            )
        return {
            "ingest_id": ingest_id,
            "status": "accepted",
            "bound_prompt_id": eff_prompt_id,
            "asset": asset,
        }

    def dismiss(self, ingest_id: str) -> dict[str, Any]:
        with self.db.connect() as conn:
            row = conn.execute("SELECT * FROM ingest_inbox WHERE id = ?", (ingest_id,)).fetchone()
            if not row:
                raise KeyError(f"Ingest item not found: {ingest_id}")
            staged_abs = self.db.library_root / row["staging_path"]
            conn.execute("UPDATE ingest_inbox SET status = 'dismissed' WHERE id = ?", (ingest_id,))
        if staged_abs.is_file():
            try:
                staged_abs.unlink()
            except OSError:
                pass
        return {"ingest_id": ingest_id, "status": "dismissed"}
