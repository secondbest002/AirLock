import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DashboardSnapshot, PackToolCallResult } from "../types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue(null),
}));

import { createPreviewState } from "../dev/preview-fixtures";
import {
  getPreviewDiagnostics,
  invoke,
  resetPreviewState,
} from "../dev/tauri-shim";
import { buildPackUiUrl, type PackWorkspaceState } from "../views/pack-host";

describe("Browser Preview Mode", () => {
  beforeEach(() => {
    resetPreviewState("populated");
  });

  it("builds preview middleware URLs when previewMode=true without changing Tauri URLs", () => {
    const plugin = { id: "plg_notebook_preview", ui_entry: "ui/index.html" };

    expect(
      buildPackUiUrl(
        plugin,
        { protocol: "http:", hostname: "localhost" },
        "Mozilla/5.0 (Windows NT 10.0)",
        true
      )
    ).toBe("/__airlock-pack/plg_notebook_preview/index.html");

    expect(
      buildPackUiUrl(
        plugin,
        { protocol: "http:", hostname: "tauri.localhost" },
        "Mozilla/5.0 (Windows NT 10.0)",
        false
      )
    ).toBe("http://airlock-pack.localhost/plg_notebook_preview/index.html");
  });

  it("provides populated, empty, and alert presets with pack UIs enabled in populated", () => {
    const populated = createPreviewState("populated");
    const empty = createPreviewState("empty");
    const alert = createPreviewState("alert");

    expect(populated.snapshot.server_running).toBe(true);
    expect(populated.snapshot.plugins.some((p) => p.id === "plg_notebook_preview" && p.enabled && p.has_ui)).toBe(true);
    expect(populated.snapshot.plugins.some((p) => p.id === "plg_image_preview" && p.enabled && p.has_ui)).toBe(true);
    expect(populated.packWorkspaces.notebook?.workspaces.length).toBeGreaterThan(0);
    expect(populated.packWorkspaces.image?.workspaces.length).toBeGreaterThan(0);

    expect(empty.snapshot.server_running).toBe(false);
    expect(empty.snapshot.plugins).toHaveLength(0);

    expect(alert.snapshot.hooks_status?.trusted).toBe(false);
    expect(alert.verificationEntries.some((e) => e.status === "Fail")).toBe(true);
  });

  it("mutates state cleanly across core, ledger, automations, and pack workspace IPC shims", async () => {
    const stopped = await invoke<DashboardSnapshot>("stop_mcp_server");
    expect(stopped.server_running).toBe(false);

    const started = await invoke<DashboardSnapshot>("start_mcp_server");
    expect(started.server_running).toBe(true);

    const guarded = await invoke<DashboardSnapshot>("set_guardrail_mode", { mode: "read_only" });
    expect(guarded.guardrail_mode).toBe("read_only");

    const ledger = await invoke<unknown[]>("verification_ledger_list", { workspaceId: "ws_main_hub" });
    const memories = await invoke<unknown[]>("memory_list", { workspaceId: "ws_main_hub" });
    const autos = await invoke<unknown[]>("list_automations");
    const packWs = await invoke<PackWorkspaceState>("list_pack_workspaces", { packId: "notebook" });

    expect(ledger.length).toBeGreaterThan(0);
    expect(memories.length).toBeGreaterThan(0);
    expect(autos.length).toBeGreaterThan(0);
    expect(packWs.workspaces.length).toBeGreaterThan(0);
  });

  it("serves NotebookAir and ImageAir invoke_pack_tool payloads matching micro-UI contracts", async () => {
    const nbSync = await invoke<PackToolCallResult>("invoke_pack_tool", {
      pluginId: "plg_notebook_preview",
      toolName: "notebook__notebook_sync",
      args: { mode: "list_docs" },
      workspace: "D:\\Research\\skripsi-bab2",
    });
    const nbSyncJson = JSON.parse(nbSync.text) as { documents: unknown[] };
    expect(nbSync.is_error).toBe(false);
    expect(nbSyncJson.documents.length).toBeGreaterThan(0);

    const nbLedger = await invoke<PackToolCallResult>("invoke_pack_tool", {
      pluginId: "plg_notebook_preview",
      toolName: "notebook__notebook_ledger",
      args: { action: "query", limit: 30 },
    });
    const nbLedgerJson = JSON.parse(nbLedger.text) as { claims: unknown[] };
    expect(nbLedgerJson.claims.length).toBeGreaterThan(0);

    const imgLib = await invoke<PackToolCallResult>("invoke_pack_tool", {
      pluginId: "plg_image_preview",
      toolName: "image__image_library",
      args: { op: "list", limit: 60 },
    });
    const imgLibJson = JSON.parse(imgLib.text) as { assets: unknown[] };
    expect(imgLibJson.assets.length).toBeGreaterThan(0);

    const imgIngest = await invoke<PackToolCallResult>("invoke_pack_tool", {
      pluginId: "plg_image_preview",
      toolName: "image__image_ingest",
      args: { op: "status" },
    });
    const imgIngestJson = JSON.parse(imgIngest.text) as { running: boolean };
    expect(imgIngestJson.running).toBe(true);

    const diag = getPreviewDiagnostics();
    expect(diag.packToolCalls).toHaveLength(4);
    expect(diag.packToolCalls.every((c) => c.ok)).toBe(true);
  });
});
