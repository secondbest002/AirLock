"""Manifest, MCP schema, SKILL.md, and UI token consistency tests for bundled packs."""

from __future__ import annotations

import json
import re
import unittest
from pathlib import Path

PLUGINS_DIR = Path(__file__).resolve().parent
DECLARATIVE_SLUGS = ("agent-reach", "codebase-memory", "greenci", "scrapling")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?$")
SECRET_PLACEHOLDER_RE = re.compile(r"\$\{SECRET:([A-Za-z0-9_.-]+)\}")
DANGEROUS_PATTERNS = (
    re.compile(r"\bcurl\b[^\n]*\|\s*(?:sh|bash)\b", re.IGNORECASE),
    re.compile(r"\b(?:irm|invoke-restmethod)\b[^\n]*\|\s*(?:iex|invoke-expression)\b", re.IGNORECASE),
    re.compile(r"(?:sk-[A-Za-z0-9]{20,}|ghp_[A-Za-z0-9]{20,}|AIza[0-9A-Za-z\-_]{20,})"),
)
SYNCED_CSS_TOKENS = (
    "--bg-app",
    "--bg-surface",
    "--bg-elevated",
    "--text-primary",
    "--border-subtle",
    "--ok",
    "--warn",
    "--danger",
)


def parse_frontmatter(raw_md: str) -> tuple[dict[str, str], str]:
    normalized = raw_md.replace("\r\n", "\n")
    lines = normalized.split("\n")
    if not lines or lines[0].strip() != "---":
        raise AssertionError("SKILL.md must start with YAML frontmatter '---'")
    end_idx = None
    for idx in range(1, len(lines)):
        if lines[idx].strip() == "---":
            end_idx = idx
            break
    if end_idx is None:
        raise AssertionError("SKILL.md YAML frontmatter missing closing '---'")
    meta: dict[str, str] = {}
    for line in lines[1:end_idx]:
        if ":" in line:
            k, v = line.split(":", 1)
            meta[k.strip()] = v.strip().strip("'\"")
    body = "\n".join(lines[end_idx + 1 :]).strip()
    return meta, body


def extract_css_vars_block(css_text: str, selector_prefix: str) -> dict[str, str]:
    pattern = re.compile(
        re.escape(selector_prefix) + r"\s*\{([\s\S]*?)\}",
        re.MULTILINE,
    )
    match = pattern.search(css_text)
    if not match:
        raise AssertionError(f"Missing CSS block for '{selector_prefix}'")
    tokens: dict[str, str] = {}
    for line in match.group(1).splitlines():
        m = re.match(r"^\s*(--[a-zA-Z0-9_-]+)\s*:\s*([^;]+);", line)
        if m:
            tokens[m.group(1)] = m.group(2).strip().lower()
    return tokens


class DeclarativePluginsTests(unittest.TestCase):
    def test_required_files_manifests_mcp_and_skills_valid(self) -> None:
        for slug in DECLARATIVE_SLUGS:
            pdir = PLUGINS_DIR / slug
            plugin_json = pdir / "plugin.json"
            mcp_json = pdir / "mcp.json"
            license_file = pdir / "LICENSE"
            skill_file = pdir / "skills" / slug / "SKILL.md"

            for req in (plugin_json, mcp_json, license_file, skill_file):
                self.assertTrue(req.is_file(), f"Missing required file: {req}")
                self.assertGreater(req.stat().st_size, 0, f"Empty file: {req}")

            manifest = json.loads(plugin_json.read_text(encoding="utf-8"))
            self.assertEqual(manifest.get("name"), slug)
            self.assertRegex(str(manifest.get("version", "")), SEMVER_RE)
            self.assertTrue(str(manifest.get("description", "")).strip())
            tags = manifest.get("tags")
            self.assertIsInstance(tags, list)
            self.assertTrue(len(tags) > 0 and all(isinstance(t, str) and t.strip() for t in tags))

            mcp_raw = mcp_json.read_text(encoding="utf-8")
            mcp_cfg = json.loads(mcp_raw)
            servers = mcp_cfg.get("mcpServers")
            self.assertIsInstance(servers, dict)
            self.assertGreaterEqual(len(servers), 1)
            for srv_key, srv in servers.items():
                self.assertEqual(srv.get("transport"), "stdio", f"{slug}/{srv_key}")
                self.assertTrue(str(srv.get("command", "")).strip(), f"{slug}/{srv_key}")
                args = srv.get("args")
                self.assertIsInstance(args, list)
                self.assertTrue(all(isinstance(a, str) for a in args))
                self.assertIs(srv.get("lazy"), True, f"{slug}/{srv_key} must set lazy: true")
                timeout = srv.get("idle_timeout_secs")
                self.assertTrue(isinstance(timeout, int) and timeout > 0)

            found_secrets = set(SECRET_PLACEHOLDER_RE.findall(mcp_raw))
            declared_secrets = set(manifest.get("required_secrets") or [])
            self.assertEqual(found_secrets, declared_secrets, f"Secret mismatch in {slug}")

            skill_raw = skill_file.read_text(encoding="utf-8")
            fm, body = parse_frontmatter(skill_raw)
            self.assertEqual(fm.get("name"), slug)
            self.assertTrue(fm.get("description", "").strip())
            self.assertTrue(body)
            for pat in DANGEROUS_PATTERNS:
                self.assertIsNone(pat.search(skill_raw), f"Unsafe pattern matched in {skill_file}")

    def test_plugin_specific_contracts(self) -> None:
        cb_mcp = json.loads((PLUGINS_DIR / "codebase-memory" / "mcp.json").read_text(encoding="utf-8"))
        self.assertIn("codebase_memory", cb_mcp["mcpServers"])
        self.assertEqual(cb_mcp["mcpServers"]["codebase_memory"]["command"], "codebase-memory-mcp")

        ci_mcp = json.loads((PLUGINS_DIR / "greenci" / "mcp.json").read_text(encoding="utf-8"))
        self.assertIn("greenci", ci_mcp["mcpServers"])
        self.assertEqual(ci_mcp["mcpServers"]["greenci"]["command"], "greenci")
        self.assertEqual(ci_mcp["mcpServers"]["greenci"]["args"], ["mcp"])

        sc_manifest = json.loads((PLUGINS_DIR / "scrapling" / "plugin.json").read_text(encoding="utf-8"))
        sc_mcp = json.loads((PLUGINS_DIR / "scrapling" / "mcp.json").read_text(encoding="utf-8"))
        self.assertIn("scrapling", sc_mcp["mcpServers"])
        srv = sc_mcp["mcpServers"]["scrapling"]
        self.assertEqual(srv["command"], "scrapling")
        self.assertEqual(srv["args"], ["mcp"])
        self.assertIsInstance(srv.get("eager_tools"), list)
        self.assertGreater(len(srv["eager_tools"]), 0)
        self.assertEqual(srv["env"]["HTTPS_PROXY"], "${SECRET:HTTPS_PROXY}")
        self.assertIn("HTTPS_PROXY", sc_manifest.get("required_secrets", []))

    def test_pack_micro_ui_tokens_are_aligned(self) -> None:
        nb_css = (PLUGINS_DIR / "airlock-notebook" / "ui" / "styles.css").read_text(encoding="utf-8")
        im_css = (PLUGINS_DIR / "airlock-image" / "ui" / "styles.css").read_text(encoding="utf-8")

        for selector in (":root", ':root[data-color-scheme="light"]'):
            nb_tokens = extract_css_vars_block(nb_css, selector)
            im_tokens = extract_css_vars_block(im_css, selector)
            for key in SYNCED_CSS_TOKENS:
                self.assertIn(key, nb_tokens, f"airlock-notebook {selector} missing {key}")
                self.assertIn(key, im_tokens, f"airlock-image {selector} missing {key}")
                self.assertEqual(
                    nb_tokens[key],
                    im_tokens[key],
                    f"Pack UI token mismatch on {selector} {key}",
                )


if __name__ == "__main__":
    unittest.main()
