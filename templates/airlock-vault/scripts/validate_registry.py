#!/usr/bin/env python3
"""Validate Airlock Vault registry.json structure, uniqueness, and hygiene."""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGISTRY_PATH = ROOT / "registry.json"

REQUIRED_TOP = {"schema_version", "vault_id", "display_name", "updated_at", "entries"}
REQUIRED_ENTRY = {
    "id",
    "kind",
    "display_name",
    "description",
    "maintainer",
    "repo_url",
    "git_tag",
    "commit_sha",
    "update_policy",
    "compatibility",
    "license",
}
VALID_KINDS = {"pack", "mcp-plugin", "skill-pack"}
VALID_MAINTAINERS = {"first-party", "curated-upstream"}
VALID_POLICIES = {"auto", "notify", "manual"}
ID_RE = re.compile(r"^[a-z0-9-]+$")
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
HYGIENE_RE = re.compile(
    r"(?:[A-Za-z]:\\Users\\|/Users/|sk-[A-Za-z0-9]{20,}|ghp_[A-Za-z0-9]{20,}|AIza[0-9A-Za-z\-_]{20,})",
    re.IGNORECASE,
)


def main() -> int:
    if not REGISTRY_PATH.is_file():
        print(f"[FAIL] Missing {REGISTRY_PATH}", file=sys.stderr)
        return 1

    raw = REGISTRY_PATH.read_text(encoding="utf-8")
    hit = HYGIENE_RE.search(raw)
    if hit:
        print(f"[FAIL] Hygiene violation detected in registry.json: {hit.group(0)}", file=sys.stderr)
        return 1

    data = json.loads(raw)
    missing_top = REQUIRED_TOP - set(data.keys())
    if missing_top:
        print(f"[FAIL] Missing top-level keys: {sorted(missing_top)}", file=sys.stderr)
        return 1
    if data["schema_version"] != 1:
        print(f"[FAIL] Unsupported schema_version: {data['schema_version']}", file=sys.stderr)
        return 1

    seen_ids: set[str] = set()
    entries = data["entries"]
    if not isinstance(entries, list) or not entries:
        print("[FAIL] entries must be a non-empty list", file=sys.stderr)
        return 1

    for idx, entry in enumerate(entries):
        missing = REQUIRED_ENTRY - set(entry.keys())
        if missing:
            print(f"[FAIL] Entry #{idx} missing keys: {sorted(missing)}", file=sys.stderr)
            return 1
        eid = entry["id"]
        if not ID_RE.match(eid):
            print(f"[FAIL] Invalid entry id: {eid}", file=sys.stderr)
            return 1
        if eid in seen_ids:
            print(f"[FAIL] Duplicate entry id: {eid}", file=sys.stderr)
            return 1
        seen_ids.add(eid)
        if entry["kind"] not in VALID_KINDS:
            print(f"[FAIL] Invalid kind for {eid}: {entry['kind']}", file=sys.stderr)
            return 1
        if entry["maintainer"] not in VALID_MAINTAINERS:
            print(f"[FAIL] Invalid maintainer for {eid}: {entry['maintainer']}", file=sys.stderr)
            return 1
        if entry["update_policy"] not in VALID_POLICIES:
            print(f"[FAIL] Invalid update_policy for {eid}: {entry['update_policy']}", file=sys.stderr)
            return 1
        if entry["update_policy"] == "auto" and entry["kind"] != "skill-pack":
            print(f"[FAIL] Only skill-pack entries may use update_policy='auto': {eid}", file=sys.stderr)
            return 1
        if not str(entry["repo_url"]).startswith("https://"):
            print(f"[FAIL] repo_url must use https:// for {eid}", file=sys.stderr)
            return 1
        if not SHA_RE.match(str(entry["commit_sha"])):
            print(f"[FAIL] commit_sha must be 40-char lowercase hex for {eid}", file=sys.stderr)
            return 1

    print(f"[PASS] Validated {len(entries)} Airlock Vault registry entries cleanly.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
