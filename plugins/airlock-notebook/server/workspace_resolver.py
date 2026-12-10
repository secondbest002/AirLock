"""Workspace resolution and strict path jailing for AirLock Notebook."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Iterable


class WorkspaceSecurityError(ValueError):
    """Raised when a path escapes the jailed workspace root or is invalid."""


def _candidate_airlock_configs() -> list[Path]:
    candidates: list[Path] = []
    env_cfg = os.environ.get("AIRLOCK_CONFIG_PATH", "").strip()
    if env_cfg:
        candidates.append(Path(env_cfg))

    data_dir = os.environ.get("AIRLOCK_DATA_DIR", "").strip()
    if data_dir:
        candidates.append(Path(data_dir) / "config.json")

    home = Path.home()
    candidates.append(home / ".smart-tauri-hub" / "config.json")

    appdata = os.environ.get("APPDATA", "").strip()
    local_appdata = os.environ.get("LOCALAPPDATA", "").strip()

    for base in (appdata, local_appdata):
        if base:
            base_path = Path(base)
            candidates.extend(
                [
                    base_path / "com.airlock.app" / "config.json",
                    base_path / "airlock" / "config.json",
                    base_path / "tauri-mcp-hub" / "config.json",
                ]
            )

    candidates.extend(
        [
            home / ".config" / "airlock" / "config.json",
            home / ".airlock" / "config.json",
        ]
    )
    return candidates


def _lookup_alias_in_configs(
    alias: str,
    config_paths: Iterable[Path] | None = None,
) -> Path | None:
    clean_alias = alias.lstrip("@").strip().lower()
    if not clean_alias:
        return None

    paths = list(config_paths) if config_paths is not None else _candidate_airlock_configs()
    for cfg_path in paths:
        if not cfg_path.is_file():
            continue
        try:
            data = json.loads(cfg_path.read_text(encoding="utf-8"))
        except Exception:
            continue

        workspaces = data.get("workspaces") if isinstance(data, dict) else None
        if isinstance(workspaces, list):
            for entry in workspaces:
                if not isinstance(entry, dict):
                    continue
                if entry.get("enabled", True) is False:
                    continue
                entry_alias = str(entry.get("alias") or entry.get("name") or "").lstrip("@").strip().lower()
                if entry_alias == clean_alias and entry.get("path"):
                    return Path(str(entry["path"])).expanduser().resolve()
        elif isinstance(workspaces, dict):
            for key, val in workspaces.items():
                if str(key).lstrip("@").strip().lower() == clean_alias:
                    raw_path = val.get("path") if isinstance(val, dict) else val
                    if raw_path:
                        return Path(str(raw_path)).expanduser().resolve()
    return None


def _lookup_default_workspace_in_configs(
    config_paths: Iterable[Path] | None = None,
) -> Path | None:
    """Resolve AirLock's default enabled workspace (or first enabled workspace) from config.json."""
    paths = list(config_paths) if config_paths is not None else _candidate_airlock_configs()
    for cfg_path in paths:
        if not cfg_path.is_file():
            continue
        try:
            data = json.loads(cfg_path.read_text(encoding="utf-8"))
        except Exception:
            continue
        if not isinstance(data, dict):
            continue

        default_ws_id = str(data.get("default_workspace_id") or "").strip()
        workspaces = data.get("workspaces")
        if isinstance(workspaces, list):
            if default_ws_id:
                for entry in workspaces:
                    if not isinstance(entry, dict) or entry.get("enabled", True) is False:
                        continue
                    if str(entry.get("id") or "").strip() == default_ws_id and entry.get("path"):
                        candidate = Path(str(entry["path"])).expanduser().resolve()
                        if candidate.is_dir():
                            return candidate
            for entry in workspaces:
                if not isinstance(entry, dict) or entry.get("enabled", True) is False:
                    continue
                if entry.get("path"):
                    candidate = Path(str(entry["path"])).expanduser().resolve()
                    if candidate.is_dir():
                        return candidate
        elif isinstance(workspaces, dict):
            for val in workspaces.values():
                if isinstance(val, dict) and val.get("enabled", True) is False:
                    continue
                raw_path = val.get("path") if isinstance(val, dict) else val
                if raw_path:
                    candidate = Path(str(raw_path)).expanduser().resolve()
                    if candidate.is_dir():
                        return candidate
    return None


def _candidate_pack_workspaces_files(
    config_paths: Iterable[Path] | None = None,
) -> list[Path]:
    """Locate pack_workspaces.json sibling(s) alongside AirLock config.json candidates."""
    base_configs = list(config_paths) if config_paths is not None else _candidate_airlock_configs()
    out: list[Path] = []
    seen: set[str] = set()
    for cfg in base_configs:
        candidate = cfg.parent / "pack_workspaces.json"
        key = str(candidate)
        if key not in seen:
            seen.add(key)
            out.append(candidate)
    return out


def _lookup_pack_workspace(
    *,
    pack_id: str = "notebook",
    alias: str | None = None,
    config_paths: Iterable[Path] | None = None,
) -> Path | None:
    """Resolve an independent pack workspace from pack_workspaces.json (by alias/id or active default)."""
    clean_alias = alias.lstrip("@").strip().lower() if alias else ""
    for pw_path in _candidate_pack_workspaces_files(config_paths=config_paths):
        if not pw_path.is_file():
            continue
        try:
            data = json.loads(pw_path.read_text(encoding="utf-8"))
        except Exception:
            continue
        if not isinstance(data, dict):
            continue
        packs = data.get("packs")
        if not isinstance(packs, dict):
            continue
        pack_state = packs.get(pack_id)
        if not isinstance(pack_state, dict):
            continue
        workspaces = pack_state.get("workspaces")
        if not isinstance(workspaces, list) or not workspaces:
            continue

        if clean_alias:
            for entry in workspaces:
                if not isinstance(entry, dict):
                    continue
                entry_name = str(entry.get("name") or "").strip().lower()
                entry_id = str(entry.get("id") or "").strip().lower()
                if (entry_name == clean_alias or entry_id == clean_alias) and entry.get("path"):
                    candidate = Path(str(entry["path"])).expanduser().resolve()
                    if candidate.is_dir():
                        return candidate
            continue

        active_id = str(pack_state.get("active_id") or "").strip()
        if active_id:
            for entry in workspaces:
                if isinstance(entry, dict) and str(entry.get("id") or "").strip() == active_id and entry.get("path"):
                    candidate = Path(str(entry["path"])).expanduser().resolve()
                    if candidate.is_dir():
                        return candidate
        for entry in workspaces:
            if isinstance(entry, dict) and entry.get("path"):
                candidate = Path(str(entry["path"])).expanduser().resolve()
                if candidate.is_dir():
                    return candidate
    return None


def resolve_workspace_root(
    workspace: str | None = None,
    *,
    config_paths: Iterable[Path] | None = None,
    fallback_root: Path | None = None,
) -> Path:
    """Resolve workspace root: explicit arg (@alias or path) -> AIRLOCK_NOTEBOOK_DEFAULT_ROOT -> fallback -> independent NotebookAir pack workspace -> AirLock default workspace."""
    if workspace and workspace.strip():
        raw = workspace.strip()
        if raw.startswith("@"):
            pack_resolved = _lookup_pack_workspace(
                pack_id="notebook", alias=raw, config_paths=config_paths
            )
            if pack_resolved is not None:
                return pack_resolved
            resolved = _lookup_alias_in_configs(raw, config_paths=config_paths)
            if resolved is None:
                raise WorkspaceSecurityError(f"Unknown AirLock workspace alias: {raw}")
            if not resolved.is_dir():
                raise WorkspaceSecurityError(f"Workspace directory does not exist: {resolved}")
            return resolved
        candidate = Path(raw).expanduser().resolve()
        if not candidate.is_dir():
            raise WorkspaceSecurityError(f"Workspace directory does not exist: {candidate}")
        return candidate

    env_root = os.environ.get("AIRLOCK_NOTEBOOK_DEFAULT_ROOT", "").strip()
    if env_root and not (env_root.startswith("${SECRET:") and env_root.endswith("}")):
        candidate = Path(env_root).expanduser().resolve()
        if candidate.is_dir():
            return candidate

    if fallback_root is not None:
        return Path(fallback_root).expanduser().resolve()

    pack_default = _lookup_pack_workspace(pack_id="notebook", config_paths=config_paths)
    if pack_default is not None:
        return pack_default

    default_ws = _lookup_default_workspace_in_configs(config_paths=config_paths)
    if default_ws is not None:
        return default_ws

    return Path.cwd().resolve()


def resolve_jailed_path(workspace_root: Path, target_path: str | Path) -> Path:
    """Resolve a path strictly inside `workspace_root`, rejecting `..` traversal and external symlinks."""
    root = Path(workspace_root).resolve()
    raw = Path(target_path)

    # Reject explicit '..' traversal segments before resolution.
    if ".." in raw.parts:
        raise WorkspaceSecurityError(f"Path traversal ('..') is not allowed: {target_path}")

    candidate = raw if raw.is_absolute() else (root / raw)

    # Check every existing ancestor/target symlink to ensure none point outside root.
    check_path = candidate
    while True:
        if check_path.is_symlink():
            symlink_target = check_path.resolve()
            if not symlink_target.is_relative_to(root):
                raise WorkspaceSecurityError(
                    f"External symlink escapes workspace root: {target_path} -> {symlink_target}"
                )
        if check_path == root or check_path.parent == check_path:
            break
        check_path = check_path.parent

    resolved = candidate.resolve()
    if not resolved.is_relative_to(root):
        raise WorkspaceSecurityError(f"Path escapes workspace root: {target_path}")

    return resolved


def ensure_airlock_dir(workspace_root: Path) -> Path:
    """Return `<workspace_root>/.airlock`, creating it if needed."""
    airlock_dir = Path(workspace_root).resolve() / ".airlock"
    airlock_dir.mkdir(parents=True, exist_ok=True)
    return airlock_dir
