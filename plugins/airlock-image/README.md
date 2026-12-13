# ImageAir (`plugins/airlock-image`)

General-purpose local visual asset manager, Character/Style Bible, and multi-generator Prompt Studio AirPack (`pack=image`) for AirLock.

## Features
- **Zero-API Hybrid Loop (CPU-Only):** Python 3.12 + `uv` with Pillow, watchdog, ImageHash, and SQLite FTS5.
- **Image Hygiene & Provenance:** Magic-byte validation, decompression-bomb protection (`MAX_IMAGE_PIXELS = 80_000_000`), C2PA/generator detection, and EXIF/GPS stripping on export.
- **Immutable Versioning:** Content-addressed SHA-256 blob storage, non-destructive rollback, and reversible trash.
- **7 Unified MCP Tools:** `image_library`, `image_bible`, `image_prompt`, `image_ingest`, `image_contact_sheet`, `image_process`, `image_versions`.
