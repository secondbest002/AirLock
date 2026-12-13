import { describe, expect, it } from "vitest";
import {
  PRESET_CATEGORY_LABELS,
  buildAntigravityCliCommand,
  generateClientPreset,
  getVisibleClientPresets,
  MCP_CLIENT_PRESETS,
} from "../presets";
import type { DashboardSnapshot } from "../types";

function makeMockSnap(tunnelUrl: string | null): DashboardSnapshot {
  return {
    server_port: 3737,
    auth_token: "super_secret_token_should_not_leak",
    tunnel_url: tunnelUrl,
  } as unknown as DashboardSnapshot;
}

describe("MCP Client Presets — ChatGPT Web & Dots (Jalur 1)", () => {
  it("registers chatgpt-dots preset in MCP_CLIENT_PRESETS", () => {
    expect(MCP_CLIENT_PRESETS.some((p) => p.id === "chatgpt-dots")).toBe(true);
  });

  it("generates OAuth-only URLs without leaking static bearer token", () => {
    const preset = generateClientPreset(
      "chatgpt-dots",
      makeMockSnap("https://airlock.example.ts.net/"),
      true
    );
    expect(preset.content).toContain("https://airlock.example.ts.net/mcp?profile=compact");
    expect(preset.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=efficiency");
    expect(preset.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=accuracy");
    expect(preset.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=hardcore");
    expect(preset.content).toContain("https://airlock.example.ts.net/mcp?profile=full");
    expect(preset.content).not.toContain("super_secret_token_should_not_leak");
    expect(preset.instructions).toContain("chatgpt.com/plugins");
    expect(preset.instructions).not.toContain("PERINGATAN");
  });

  it("warns when Cloudflare Quick Tunnel is active", () => {
    const preset = generateClientPreset(
      "chatgpt-dots",
      makeMockSnap("https://random-abc.trycloudflare.com"),
      true
    );
    expect(preset.instructions).toContain("PERINGATAN");
    expect(preset.instructions).toContain("Cloudflare Named Tunnel");
  });

  it("guides user to enable tunnel when tunnel_url is missing", () => {
    const preset = generateClientPreset("chatgpt-dots", makeMockSnap(null), false);
    expect(preset.content).toContain("https://<TUNNEL-BELUM-AKTIF>/mcp?profile=compact");
    expect(preset.instructions).toContain("Aktifkan Remote Tunnel permanen");
  });

  it("includes domain pack URLs for gemini-web and notebook pack URL for chatgpt-dots", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");
    const gemini = generateClientPreset("gemini-web", snap, true);
    expect(gemini.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&surface=audit");
    expect(gemini.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&surface=core");
    expect(gemini.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=code");
    expect(gemini.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=notebook");
    expect(gemini.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=image");

    const chatgpt = generateClientPreset("chatgpt-dots", snap, true);
    expect(chatgpt.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=notebook");
    expect(chatgpt.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=image");
    expect(chatgpt.content).not.toContain("super_secret_token_should_not_leak");
  });
});

describe("MCP Client Presets — Structured Picker Items", () => {
  it("gives every preset valid category metadata and non-empty items", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");
    for (const opt of MCP_CLIENT_PRESETS) {
      expect(Object.keys(PRESET_CATEGORY_LABELS)).toContain(opt.category);
      expect(opt.shortLabel.trim().length).toBeGreaterThan(0);
      expect(["multi-url", "json"]).toContain(opt.kind);

      const generated = generateClientPreset(opt.id, snap, true);
      expect(generated.id).toBe(opt.id);
      expect(generated.kind).toBe(opt.kind);
      expect(generated.supportsTunnel).toBe(opt.supportsTunnel);
      expect(generated.setupHint.trim().length).toBeGreaterThan(0);
      expect(generated.items.length).toBeGreaterThan(0);
    }
  });

  it("splits gemini-web into 3 primary and 8 advanced clean single-line copy items with masked secrets", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");
    const gemini = generateClientPreset("gemini-web", snap, true);

    const primary = gemini.items.filter((item) => !item.advanced);
    const advanced = gemini.items.filter((item) => Boolean(item.advanced));

    expect(primary).toHaveLength(3);
    expect(advanced).toHaveLength(8);
    expect(gemini.tunnelMissing).toBe(false);
    expect(gemini.warning).toBeUndefined();

    for (const item of gemini.items) {
      expect(item.copyValue).not.toMatch(/^\s*#/);
      expect(item.copyValue).not.toContain("\n");
    }

    const pathToken = gemini.items.find((i) => i.id === "path-token");
    const bearerHeader = gemini.items.find((i) => i.id === "bearer-header");
    expect(pathToken?.sensitive).toBe(true);
    expect(pathToken?.copyValue).toContain("super_secret_token_should_not_leak");
    expect(pathToken?.displayValue).not.toContain("super_secret_token_should_not_leak");
    expect(pathToken?.displayValue).toContain("leak");

    expect(bearerHeader?.sensitive).toBe(true);
    expect(bearerHeader?.copyValue).toBe("Authorization: Bearer super_secret_token_should_not_leak");
    expect(bearerHeader?.displayValue).not.toContain("super_secret_token_should_not_leak");
    expect(bearerHeader?.displayValue).toContain("leak");

    const missing = generateClientPreset("gemini-web", makeMockSnap(null), false);
    expect(missing.tunnelMissing).toBe(true);
    expect(missing.warning).toContain("Remote Tunnel belum aktif");

    const quick = generateClientPreset(
      "gemini-web",
      makeMockSnap("https://abc.trycloudflare.com"),
      true
    );
    expect(quick.tunnelMissing).toBe(false);
    expect(quick.warning).toContain("Cloudflare Quick Tunnel");
  });

  it("splits chatgpt-dots into 4 primary and 3 advanced items without token leakage", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");
    const chatgpt = generateClientPreset("chatgpt-dots", snap, true);

    const primary = chatgpt.items.filter((item) => !item.advanced);
    const advanced = chatgpt.items.filter((item) => Boolean(item.advanced));

    expect(primary).toHaveLength(4);
    expect(advanced).toHaveLength(3);
    expect(chatgpt.tunnelMissing).toBe(false);
    expect(chatgpt.warning).toBeUndefined();

    for (const item of chatgpt.items) {
      expect(item.copyValue).not.toMatch(/^\s*#/);
      expect(item.copyValue).not.toContain("\n");
      expect(item.copyValue).not.toContain("super_secret_token_should_not_leak");
      if (item.displayValue) {
        expect(item.displayValue).not.toContain("super_secret_token_should_not_leak");
      }
    }

    const quick = generateClientPreset(
      "chatgpt-dots",
      makeMockSnap("https://random.trycloudflare.com"),
      true
    );
    expect(quick.warning).toContain("PERINGATAN");

    const missing = generateClientPreset("chatgpt-dots", makeMockSnap(null), false);
    expect(missing.tunnelMissing).toBe(true);
    expect(missing.warning).toContain("Remote Tunnel belum aktif");
  });

  it("generates parseable JSON items and accurate supportsTunnel flags for IDE/CLI presets", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");

    for (const id of ["cursor", "vscode", "claude-desktop", "antigravity", "windsurf", "gemini-cli"]) {
      const generated = generateClientPreset(id, snap, true);
      expect(generated.kind).toBe("json");
      expect(generated.supportsTunnel).toBe(true);
      expect(generated.items).toHaveLength(1);
      expect(() => JSON.parse(generated.items[0].copyValue)).not.toThrow();
      expect(generated.items[0].copyValue).toContain("https://airlock.example.ts.net/mcp");

      const localOnly = generateClientPreset(id, snap, false);
      expect(localOnly.items[0].copyValue).toContain("http://127.0.0.1:3737/mcp");
    }

    for (const id of ["acp-zed", "stdio-cli"]) {
      const generated = generateClientPreset(id, snap, true);
      expect(generated.kind).toBe("json");
      expect(generated.supportsTunnel).toBe(false);
      expect(generated.items).toHaveLength(1);
      expect(() => JSON.parse(generated.items[0].copyValue)).not.toThrow();
    }
  });

  it("filters presets to Gemini Web and Antigravity (agy) in Gemini Focus mode", () => {
    const focusPresets = getVisibleClientPresets(false);
    expect(focusPresets.map((p) => p.id)).toEqual(["gemini-web", "antigravity"]);

    const fullPresets = getVisibleClientPresets(true);
    expect(fullPresets.length).toBe(MCP_CLIENT_PRESETS.length);
    expect(fullPresets.some((p) => p.id === "gemini-cli")).toBe(true);
    expect(fullPresets.some((p) => p.id === "chatgpt-dots")).toBe(true);
  });

  it("builds a valid agy mcp add command for Antigravity CLI", () => {
    const snap = makeMockSnap("https://airlock.example.ts.net/");
    const localCmd = buildAntigravityCliCommand(snap, false);
    expect(localCmd).toBe(
      'agy mcp add airlock http://127.0.0.1:3737/mcp --header "Authorization: Bearer super_secret_token_should_not_leak"'
    );

    const tunnelCmd = buildAntigravityCliCommand(snap, true);
    expect(tunnelCmd).toBe(
      'agy mcp add airlock https://airlock.example.ts.net/mcp --header "Authorization: Bearer super_secret_token_should_not_leak"'
    );

    const agyPreset = generateClientPreset("antigravity", snap, false);
    expect(agyPreset.filename).toBe("~/.gemini/config/mcp_config.json");
  });
});
