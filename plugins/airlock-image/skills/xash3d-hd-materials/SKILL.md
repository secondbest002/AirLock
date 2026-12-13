---
name: xash3d-hd-materials
description: Optional game-modding skill for @cs16 / Xash3D FWGS HD material replacement. Use ONLY when preparing external HD TGA textures, inspecting GoldSrc .mdl internal texture names, or packaging .pk3 archives. Do NOT use for general portrait/UI/design workflows.
license: MIT
metadata:
  plugin: airlock-image
  category: game-modding-optional
  target_workspace: cs16
  version: 0.1.0
---

# Xash3D FWGS HD Materials & `.pk3` Packaging (Optional)

Use this optional playbook when exporting ImageAir assets for **Counter-Strike 1.6 / Xash3D FWGS** HD external material overrides.

## 1. Inspect Target `.mdl` First
- Call `image_process(op="inspect_mdl", mdl_path=".../models/v_ak47.mdl")` to read internal `mstudiotexture_t` texture names, dimensions, and `masked_alpha` flags (read-only).
- External HD texture filenames MUST match the internal texture stem inside the `.mdl` (e.g., `ak47_receiver.bmp` → `ak47_receiver.tga`).

## 2. Export & Package `.pk3`
- Run `image_process(op="export_preset", preset="xash3d-hd-tga", asset_ids=[...], mdl_path=".../v_ak47.mdl")`:
  - **24-bit RLE TGA** for solid RGB textures (no wasted alpha channel).
  - **32-bit RLE TGA** ONLY when alpha/transparency is required.
  - Placed automatically under `materials/models/<model_stem>/<tex_stem>.tga` and zipped into `<model_stem>_hd.pk3`.
- Hand off the verified `.pk3` or `materials/` bundle to `@cs16` (`CodeAir`) via `image_versions(op="prepare_handoff")` + `core_handoff_propose`.

## 3. Verification & Gotchas
- **Enable external materials in Xash3D FWGS:** Ensure `host_allow_materials 2` is active in console/config; otherwise Xash3D ignores `materials/models/` overrides.
- **No BMP 8-bit required:** Xash3D FWGS natively loads external 24/32-bit TGA overrides without legacy 256-color palette quantization.
- **Exact path casing & stem:** Mismatched folder name (`materials/models/<model_stem>/`) or texture stem causes silent fallback to low-res embedded `.mdl` textures.
