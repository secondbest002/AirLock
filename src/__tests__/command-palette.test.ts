import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DashboardSnapshot, PluginSummary } from "../types";

const invokeMock = vi.fn();
const writeTextMock = vi.fn().mockResolvedValue(undefined);
const openCrossPackHandoffModalMock = vi.fn().mockResolvedValue(undefined);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: (...args: unknown[]) => writeTextMock(...args),
}));

vi.mock("../views/handoff-modal", () => ({
  openCrossPackHandoffModal: (...args: unknown[]) => openCrossPackHandoffModalMock(...args),
}));

import { getPerfTier, setPerfTier } from "../effects";
import {
  closeCommandPalette,
  initCommandPalette,
  openCommandPalette,
  registerCommandPaletteActions,
  resetCommandPaletteForTests,
} from "../views/command-palette";
import {
  initPackHost,
  renderPackHostView,
  resetPackHostForTests,
} from "../views/pack-host";

function makeUiPlugin(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    id: "plg_notebook_1",
    name: "airlock-notebook",
    version: "0.2.0",
    description: "Academic research notebook pack",
    source: "local:plugins/airlock-notebook",
    install_dir: "D:/data/plugins/plg_notebook_1",
    enabled: true,
    trusted: true,
    manifest_sha256: "abc123",
    mcp_servers_count: 1,
    skills_count: 7,
    required_secrets: [],
    configured_secrets: [],
    missing_secrets: [],
    installed_at: "2026-12-15T00:00:00Z",
    has_ui: true,
    ui_title: "NotebookAir",
    ui_icon: "book",
    ui_entry: "index.html",
    pack_id: "notebook",
    pack_display_name: "NotebookAir",
    ...overrides,
  };
}

function makeSnapshot(plugins: PluginSummary[]): DashboardSnapshot {
  return {
    server_running: true,
    server_port: 9494,
    auth_token: "test-token",
    tunnel_running: false,
    tunnel_url: null,
    tunnel_provider: "cloudflare",
    workspace_root: "D:/work/demo",
    workspaces: [],
    pinned_workspaces: [],
    guardrail_mode: "autonomous",
    plugins,
    perf_tier: "standard",
  } as unknown as DashboardSnapshot;
}

function setupPackHostDom(): void {
  document.body.innerHTML = `
    <div id="toast-region"></div>
    <div id="toast-stack"></div>
    <nav class="rail-nav">
      <div id="rail-indicator" class="rail-indicator"></div>
      <button id="tab-btn-bridge" class="rail-btn active" data-tab="bridge" aria-selected="true"></button>
      <button id="tab-btn-hub" class="rail-btn" data-tab="hub" aria-selected="false"></button>
    </nav>
    <div id="rail-apps-section" class="rail-apps" hidden>
      <span id="rail-apps-count" class="rail-pill">0</span>
      <div id="rail-apps-list" class="rail-apps-list" role="tablist"></div>
    </div>
    <section id="panel-bridge" class="view-panel active">
      <h1 id="heading-bridge" tabindex="-1">MCP Bridge</h1>
    </section>
    <section id="panel-pack-host" class="view-panel pack-host-panel">
      <h1 id="heading-pack-host" tabindex="-1">Pack App</h1>
      <span id="pack-host-badge"></span>
      <p id="pack-host-subtitle"></p>
      <div id="pack-host-stage">
        <div id="pack-host-empty">Empty</div>
      </div>
    </section>
  `;
}

describe("Unified Cross-Pack Command Palette (P2-C)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    writeTextMock.mockReset();
    openCrossPackHandoffModalMock.mockReset();
    setPerfTier("standard");
    setupPackHostDom();
  });

  afterEach(() => {
    resetCommandPaletteForTests();
    resetPackHostForTests();
    document.body.innerHTML = "";
  });

  it("lazy-mounts the native <dialog> on first Ctrl+K and toggles closed on second Ctrl+K", () => {
    initCommandPalette();
    registerCommandPaletteActions("core", [
      {
        id: "nav-bridge",
        label: "Open View: MCP Bridge",
        group: "Navigation",
        run: vi.fn(),
      },
    ]);

    expect(document.querySelector("dialog.airlock-cmd-palette")).toBeNull();

    const openEvt = new KeyboardEvent("keydown", {
      key: "k",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    document.dispatchEvent(openEvt);

    expect(openEvt.defaultPrevented).toBe(true);
    const dialog = document.querySelector<HTMLDialogElement>("dialog.airlock-cmd-palette");
    expect(dialog).not.toBeNull();
    expect(dialog?.hasAttribute("open") || dialog?.open).toBe(true);

    const closeEvt = new KeyboardEvent("keydown", {
      key: "k",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    document.dispatchEvent(closeEvt);
    expect(dialog?.hasAttribute("open") || dialog?.open).toBe(false);
  });

  it("filters registered actions on input, navigates with arrows, executes on Enter, and closes", () => {
    const runBridge = vi.fn();
    const runEco = vi.fn(() => {
      setPerfTier("eco");
    });

    initCommandPalette();
    registerCommandPaletteActions("core", [
      {
        id: "nav-bridge",
        label: "Open View: MCP Bridge",
        group: "Navigation",
        run: runBridge,
      },
      {
        id: "toggle-perf-tier",
        label: "Switch Performance Tier: Eco Mode",
        hint: "Current: Standard",
        group: "Performance",
        keywords: ["celeron", "low-end"],
        run: runEco,
      },
    ]);

    openCommandPalette();
    const dialog = document.querySelector<HTMLDialogElement>("dialog.airlock-cmd-palette")!;
    const input = dialog.querySelector<HTMLInputElement>(".airlock-cmd-palette-input")!;

    input.value = "eco celeron";
    input.dispatchEvent(new Event("input", { bubbles: true }));

    const items = dialog.querySelectorAll<HTMLButtonElement>(".airlock-cmd-palette-item");
    expect(items.length).toBe(1);
    expect(items[0].dataset.actionId).toBe("toggle-perf-tier");

    const enterEvt = new KeyboardEvent("keydown", {
      key: "Enter",
      bubbles: true,
      cancelable: true,
    });
    dialog.dispatchEvent(enterEvt);

    expect(runEco).toHaveBeenCalledTimes(1);
    expect(runBridge).not.toHaveBeenCalled();
    expect(getPerfTier()).toBe("eco");
    expect(dialog.hasAttribute("open") || dialog.open).toBe(false);
  });

  it("executes cross-pack handoff actions from pack-host WITHOUT mounting any pack iframe", () => {
    const notebookPlugin = makeUiPlugin();
    const snap = makeSnapshot([notebookPlugin]);

    initCommandPalette();
    initPackHost(() => snap);
    renderPackHostView(snap);

    expect(document.querySelectorAll("iframe").length).toBe(0);

    document.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "k",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      })
    );

    const dialog = document.querySelector<HTMLDialogElement>("dialog.airlock-cmd-palette")!;
    const input = dialog.querySelector<HTMLInputElement>(".airlock-cmd-palette-input")!;

    input.value = "handoff notebook";
    input.dispatchEvent(new Event("input", { bubbles: true }));

    const items = dialog.querySelectorAll<HTMLButtonElement>(".airlock-cmd-palette-item");
    expect(items.length).toBe(1);
    expect(items[0].dataset.actionId).toBe("pack-handoff-plg_notebook_1");

    dialog.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        cancelable: true,
      })
    );

    expect(openCrossPackHandoffModalMock).toHaveBeenCalledTimes(1);
    expect(openCrossPackHandoffModalMock).toHaveBeenCalledWith({
      sourcePackId: "notebook",
    });
    expect(document.querySelectorAll("iframe").length).toBe(0);
    expect(dialog.hasAttribute("open") || dialog.open).toBe(false);
  });

  it("closes on Escape without executing any command", () => {
    const runSpy = vi.fn();
    initCommandPalette();
    registerCommandPaletteActions("core", [
      { id: "sample", label: "Sample Action", group: "Navigation", run: runSpy },
    ]);

    openCommandPalette();
    const dialog = document.querySelector<HTMLDialogElement>("dialog.airlock-cmd-palette")!;
    expect(dialog.hasAttribute("open") || dialog.open).toBe(true);

    dialog.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      })
    );

    expect(runSpy).not.toHaveBeenCalled();
    expect(dialog.hasAttribute("open") || dialog.open).toBe(false);
    closeCommandPalette();
  });
});
