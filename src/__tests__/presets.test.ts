import { describe, expect, it } from "vitest";
import { generateClientPreset, MCP_CLIENT_PRESETS } from "../presets";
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

    const chatgpt = generateClientPreset("chatgpt-dots", snap, true);
    expect(chatgpt.content).toContain("https://airlock.example.ts.net/mcp?profile=compact&mode=task&pack=notebook");
    expect(chatgpt.content).not.toContain("super_secret_token_should_not_leak");
  });
});
