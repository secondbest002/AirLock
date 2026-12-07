import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DashboardSnapshot, PluginSummary } from "../types";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

import {
  estimateSelectedExtrasMb,
  formatBytesCompact,
  formatRuntimeStatusBadge,
  renderPluginsView,
} from "../views/plugins";

function setupPluginsDom(): void {
  document.body.innerHTML = `
    <div id="toast-region"></div>
    <div id="toast-stack"></div>
    <span id="hub-plugins-count">0</span>
    <span id="hub-skills-count">0</span>
    <table>
      <tbody id="plugins-body"></tbody>
    </table>
    <table>
      <tbody id="skills-body"></tbody>
    </table>
  `;
}

function makePluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    id: "plg_notebook_1",
    name: "airlock-notebook",
    version: "0.2.0",
    description: "NotebookAir engine",
    source: "local:plugins/airlock-notebook",
    install_dir: "D:/data/plugins/plg_notebook_1",
    enabled: true,
    trusted: true,
    manifest_sha256: "deadbeef",
    mcp_servers_count: 1,
    skills_count: 3,
    required_secrets: [],
    missing_secrets: [],
    configured_secrets: [],
    installed_at: "2026-12-07 23:40:00",
    pack_id: "notebook",
    pack_display_name: "NotebookAir",
    runtime_kind: "uv",
    runtime_status: "ready",
    runtime_extras: [
      { id: "heavy-layout", label: "Deep PDF Layout (Docling)", est_mb: 1800 },
      { id: "zotero", label: "Zotero & BibTeX Sync", est_mb: 15 },
    ],
    enabled_extras: ["zotero"],
    runtime_bytes: 120 * 1024 * 1024,
    cache_bytes: 32 * 1024 * 1024,
    total_disk_bytes: 152 * 1024 * 1024,
    has_ui: true,
    ui_title: "NotebookAir",
    ui_icon: "book-open",
    ...overrides,
  };
}

function makeSnapshot(plugins: PluginSummary[]): DashboardSnapshot {
  return {
    plugins,
    skills: [],
    external_skill_dirs: [],
    require_workspace_skill_trust: false,
  } as unknown as DashboardSnapshot;
}

describe("Blueprint 24 Phase 2 — Isolated Runtime, Extras & True Purge UI", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    setupPluginsDom();
  });

  it("formats compact byte totals, estimates extras MB, and maps runtime badges", () => {
    expect(formatBytesCompact(0)).toBe("0 B");
    expect(formatBytesCompact(512)).toBe("512 B");
    expect(formatBytesCompact(1536)).toBe("1.5 KB");
    expect(formatBytesCompact(152 * 1024 * 1024)).toBe("152.0 MB");
    expect(formatBytesCompact(2 * 1024 * 1024 * 1024)).toBe("2.00 GB");

    const extras = makePluginSummary().runtime_extras ?? [];
    expect(estimateSelectedExtrasMb(extras, ["heavy-layout", "zotero"])).toBe(1815);
    expect(estimateSelectedExtrasMb(extras, [])).toBe(0);

    expect(formatRuntimeStatusBadge("ready")).toEqual({
      label: "Runtime Ready",
      cls: "badge badge-ok",
    });
    expect(formatRuntimeStatusBadge("syncing")).toEqual({
      label: "Syncing...",
      cls: "badge badge-info",
    });
    expect(formatRuntimeStatusBadge("error")).toEqual({
      label: "Runtime Error",
      cls: "badge badge-danger",
    });
    expect(formatRuntimeStatusBadge("not_provisioned")).toEqual({
      label: "Not Provisioned",
      cls: "badge badge-muted",
    });
  });

  it("renders runtime status, disk usage badge, Extras, Purge Runtime, Open App safely without XSS", () => {
    invokeMock.mockResolvedValue({
      runtime_bytes: 120 * 1024 * 1024,
      cache_bytes: 32 * 1024 * 1024,
      total_bytes: 152 * 1024 * 1024,
    });

    const xss = '<img src=x onerror=alert(1)><script>alert(1)</script>';
    const plg = makePluginSummary({
      name: xss,
      description: xss,
    });
    const onSnapshot = vi.fn();

    renderPluginsView(makeSnapshot([plg]), onSnapshot);

    const tbody = document.getElementById("plugins-body")!;
    expect(tbody.querySelector("script")).toBeNull();
    expect(tbody.querySelector("img")).toBeNull();
    expect(tbody.textContent).toContain("Runtime Ready");
    expect(tbody.textContent).toContain("152.0 MB");

    const buttons = Array.from(tbody.querySelectorAll("button")).map((b) =>
      b.textContent?.trim()
    );
    expect(buttons).toContain("Extras");
    expect(buttons).toContain("Purge Runtime");
    expect(buttons).toContain("Open App");
    expect(buttons).toContain("Uninstall");
  });

  it("arms and executes purge_plugin_runtime on second click", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_plugin_disk_usage") {
        return { runtime_bytes: 1024, cache_bytes: 2048, total_bytes: 3072 };
      }
      if (cmd === "purge_plugin_runtime") {
        return makeSnapshot([
          makePluginSummary({
            runtime_status: "not_provisioned",
            enabled_extras: [],
            runtime_bytes: 0,
            cache_bytes: 0,
            total_disk_bytes: 0,
          }),
        ]);
      }
      return {};
    });

    const onSnapshot = vi.fn();
    renderPluginsView(
      makeSnapshot([makePluginSummary({ id: "plg_notebook_purge" })]),
      onSnapshot
    );

    const purgeBtn = Array.from(document.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Purge Runtime"
    )!;
    expect(purgeBtn).toBeDefined();

    purgeBtn.click();
    expect(purgeBtn.textContent).toBe("Confirm Purge?");
    expect(invokeMock).not.toHaveBeenCalledWith("purge_plugin_runtime", expect.anything());

    purgeBtn.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(invokeMock).toHaveBeenCalledWith("purge_plugin_runtime", {
      pluginId: "plg_notebook_purge",
      includeCaches: true,
    });
    expect(onSnapshot).toHaveBeenCalledTimes(1);
  });
});
