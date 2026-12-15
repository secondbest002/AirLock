import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DashboardSnapshot, PluginSummary } from "../types";

const invokeMock = vi.fn();
const writeTextMock = vi.fn().mockResolvedValue(undefined);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: (...args: unknown[]) => writeTextMock(...args),
}));

import { getActiveTab, switchTab } from "../dom";
import { saveColorScheme, saveUiDensity } from "../effects";
import {
  buildPackUiUrl,
  buildPackWebMcpUrl,
  initPackHost,
  renderPackHostView,
  resetPackHostForTests,
} from "../views/pack-host";

function setupPackHostDom(): void {
  document.head.innerHTML = `<meta name="color-scheme" content="light dark" />`;
  document.documentElement.removeAttribute("data-color-scheme");
  document.documentElement.removeAttribute("data-density");
  document.documentElement.style.setProperty("--bg-canvas", "#111214");
  document.documentElement.style.setProperty("--text-primary", "#F1F3F6");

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
    <section id="panel-hub" class="view-panel">
      <h1 id="heading-hub" tabindex="-1">Hub</h1>
      <button data-subtab-group="hub" data-subtab-key="plugins" aria-selected="false"></button>
      <div data-subpanel-group="hub" data-subpanel-key="plugins" hidden></div>
    </section>
    <section id="panel-pack-host" class="view-panel pack-host-panel">
      <h1 id="heading-pack-host" tabindex="-1">Pack App</h1>
      <span id="pack-host-badge" class="badge badge-muted">Sandboxed</span>
      <p id="pack-host-subtitle"></p>
      <button id="btn-pack-copy-webmcp" type="button" hidden>Copy WebMCP URL</button>
      <button id="btn-pack-reload" type="button">Reload</button>
      <button id="btn-pack-settings" type="button">Plugin Settings</button>
      <div id="pack-host-stage">
        <div id="pack-host-empty">Empty</div>
      </div>
    </section>
  `;
}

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
    missing_secrets: [],
    configured_secrets: [],
    installed_at: "2026-12-07 23:45:00",
    pack_id: "notebook",
    pack_display_name: "NotebookAir",
    has_ui: true,
    ui_title: "NotebookAir",
    ui_icon: "book-open",
    ui_entry: "ui/index.html",
    ui_nav_group: "apps",
    ...overrides,
  };
}

function makeSnapshot(plugins: PluginSummary[]): DashboardSnapshot {
  return {
    server_port: 9494,
    tunnel_url: "https://airlock.tailnet.ts.net",
    workspaces: [
      {
        id: "ws_1",
        alias: "skripsi",
        path: "D:/thesis",
        enabled: true,
        is_default: true,
        guardrail_override: null,
        effective_guardrail: "safe_edit",
        allow_sensitive_override: null,
        pinned: false,
        exists: true,
      },
    ],
    downstream_mcps: [
      {
        id: "plg_notebook_1::notebook",
        name: "airlock-notebook (notebook)",
        namespace: "notebook",
        transport: "stdio",
        url: "",
        has_bearer_token: false,
        command: "uv",
        args: [],
        enabled: true,
        status: "lazy",
        tools_count: 8,
        last_error: null,
        plugin_id: "plg_notebook_1",
      },
    ],
    plugins,
  } as unknown as DashboardSnapshot;
}

describe("Blueprint 24 Phase 3 — Sandboxed Micro-UI Host", () => {
  let latestSnap: DashboardSnapshot | null = null;

  beforeEach(() => {
    invokeMock.mockReset();
    writeTextMock.mockReset();
    localStorage.clear();
    setupPackHostDom();
    latestSnap = makeSnapshot([makeUiPlugin()]);
    initPackHost(() => latestSnap);
  });

  afterEach(() => {
    resetPackHostForTests();
  });

  it("builds platform-appropriate airlock-pack URLs and WebMCP pack URLs", () => {
    const plg = makeUiPlugin();
    expect(
      buildPackUiUrl(plg, { protocol: "http:", hostname: "tauri.localhost" }, "Mozilla/5.0")
    ).toBe("http://airlock-pack.localhost/plg_notebook_1/index.html");
    expect(
      buildPackUiUrl(plg, { protocol: "https:", hostname: "tauri.localhost" }, "Mozilla/5.0")
    ).toBe("https://airlock-pack.localhost/plg_notebook_1/index.html");
    expect(
      buildPackUiUrl(plg, { protocol: "tauri:", hostname: "localhost" }, "Macintosh")
    ).toBe("airlock-pack://localhost/plg_notebook_1/index.html");

    expect(buildPackWebMcpUrl(latestSnap, "notebook")).toBe(
      "https://airlock.tailnet.ts.net/pack/notebook/mcp"
    );
  });

  it("updates sidebar Apps dynamically and unmounts + returns to bridge tab on disable/uninstall", () => {
    // 0 UI plugins -> Apps hidden
    latestSnap = makeSnapshot([]);
    renderPackHostView(latestSnap);
    const section = document.getElementById("rail-apps-section")!;
    expect(section.hidden).toBe(true);

    // Enable UI plugin -> Apps shown
    latestSnap = makeSnapshot([makeUiPlugin()]);
    renderPackHostView(latestSnap);
    expect(section.hidden).toBe(false);
    expect(document.getElementById("rail-apps-count")?.textContent).toBe("1");

    const appBtn = document.querySelector<HTMLButtonElement>(
      '#rail-apps-list .rail-btn[data-tab="pack:plg_notebook_1"]'
    );
    expect(appBtn).not.toBeNull();
    appBtn!.click();

    expect(getActiveTab()).toBe("pack:plg_notebook_1");
    expect(document.getElementById("panel-pack-host")?.classList.contains("active")).toBe(true);
    const iframe = document.querySelector<HTMLIFrameElement>("#pack-host-stage iframe.pack-host-frame");
    expect(iframe).not.toBeNull();
    expect(iframe!.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe!.getAttribute("sandbox")).not.toContain("allow-same-origin");
    expect(iframe!.getAttribute("referrerpolicy")).toBe("no-referrer");

    // Disable active plugin -> iframe unmounts, Apps hides, tab reverts to bridge
    latestSnap = makeSnapshot([makeUiPlugin({ enabled: false })]);
    renderPackHostView(latestSnap);
    expect(section.hidden).toBe(true);
    expect(document.querySelector("#pack-host-stage iframe")).toBeNull();
    expect(getActiveTab()).toBe("bridge");
  });

  it("enforces postMessage nonce & source validation and pins pluginId on invoke_pack_tool", async () => {
    invokeMock.mockResolvedValue({
      text: '{"ok":true}',
      is_error: false,
      content: [{ type: "text", text: '{"ok":true}' }],
    });

    renderPackHostView(latestSnap!);
    switchTab("pack:plg_notebook_1");

    const iframe = document.querySelector<HTMLIFrameElement>("#pack-host-stage iframe")!;
    const postSpy = vi.fn();
    const fakeIframeWindow = { postMessage: postSpy } as unknown as Window;
    Object.defineProperty(iframe, "contentWindow", {
      value: fakeIframeWindow,
      configurable: true,
    });

    iframe.dispatchEvent(new Event("load"));
    expect(postSpy).toHaveBeenCalled();

    const initCall = postSpy.mock.calls.find(([msg]) => msg?.type === "airlock:init");
    expect(initCall).toBeDefined();
    const activeNonce = initCall![0].nonce as string;
    expect(activeNonce.length).toBeGreaterThanOrEqual(16);
    expect(initCall![0].meta.packId).toBe("notebook");

    // Clear initial pack workspace fetch call so we can assert invoke_pack_tool guards cleanly
    invokeMock.mockClear();

    // 1. Reject message with wrong nonce
    window.dispatchEvent(
      new MessageEvent("message", {
        source: fakeIframeWindow,
        origin: "null",
        data: {
          type: "airlock:invoke_pack_tool",
          nonce: "wrong-nonce",
          requestId: "req-bad-nonce",
          toolName: "notebook__notebook_search",
          args: { q: "rag" },
        },
      })
    );
    expect(invokeMock).not.toHaveBeenCalled();

    // 2. Reject message from wrong source window even with valid nonce
    window.dispatchEvent(
      new MessageEvent("message", {
        source: window,
        origin: "null",
        data: {
          type: "airlock:invoke_pack_tool",
          nonce: activeNonce,
          requestId: "req-bad-src",
          toolName: "notebook__notebook_search",
          args: { q: "rag" },
        },
      })
    );
    expect(invokeMock).not.toHaveBeenCalled();

    // 3. Valid source + nonce pins pluginId to activePluginId even if payload spoofs pluginId
    window.dispatchEvent(
      new MessageEvent("message", {
        source: fakeIframeWindow,
        origin: "null",
        data: {
          type: "airlock:invoke_pack_tool",
          nonce: activeNonce,
          requestId: "req-ok",
          pluginId: "other_plugin_spoofed",
          toolName: "notebook__notebook_search",
          args: { query: "literature matrix" },
          workspace: "skripsi",
        },
      })
    );

    await new Promise((resolve) => setTimeout(resolve, 10));

    expect(invokeMock).toHaveBeenCalledWith("invoke_pack_tool", {
      pluginId: "plg_notebook_1",
      toolName: "notebook__notebook_search",
      args: { query: "literature matrix" },
      workspace: "skripsi",
    });
    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "airlock:response",
        nonce: activeNonce,
        requestId: "req-ok",
        ok: true,
      }),
      "*"
    );
  });

  it("propagates theme and density updates live and intercepts airlock:open-pack-app", () => {
    renderPackHostView(latestSnap!);

    const openEvt = new CustomEvent("airlock:open-pack-app", {
      detail: { pluginId: "plg_notebook_1", packId: "notebook", title: "NotebookAir" },
      cancelable: true,
    });
    const unhandled = window.dispatchEvent(openEvt);
    expect(unhandled).toBe(false);
    expect(openEvt.defaultPrevented).toBe(true);
    expect(getActiveTab()).toBe("pack:plg_notebook_1");

    const iframe = document.querySelector<HTMLIFrameElement>("#pack-host-stage iframe")!;
    const postSpy = vi.fn();
    Object.defineProperty(iframe, "contentWindow", {
      value: { postMessage: postSpy } as unknown as Window,
      configurable: true,
    });

    iframe.dispatchEvent(new Event("load"));
    const initCall = postSpy.mock.calls.find(([msg]) => msg?.type === "airlock:init");
    const activeNonce = initCall![0].nonce as string;
    postSpy.mockClear();

    saveColorScheme("light", false);
    saveUiDensity("compact", false);

    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "airlock:theme",
        nonce: activeNonce,
        colorScheme: "light",
        density: "compact",
        cssVars: expect.objectContaining({
          "--bg-canvas": "#111214",
        }),
      }),
      "*"
    );
  });

  it("handles airlock:copy_text with nonce validation and rejects empty text", async () => {
    renderPackHostView(latestSnap!);
    switchTab("pack:plg_notebook_1");

    const iframe = document.querySelector<HTMLIFrameElement>("#pack-host-stage iframe")!;
    const postSpy = vi.fn();
    const fakeIframeWindow = { postMessage: postSpy } as unknown as Window;
    Object.defineProperty(iframe, "contentWindow", {
      value: fakeIframeWindow,
      configurable: true,
    });

    iframe.dispatchEvent(new Event("load"));
    const initCall = postSpy.mock.calls.find(([msg]) => msg?.type === "airlock:init");
    const activeNonce = initCall![0].nonce as string;
    postSpy.mockClear();

    // 1. Invalid nonce ignored
    window.dispatchEvent(
      new MessageEvent("message", {
        source: fakeIframeWindow,
        origin: "null",
        data: {
          type: "airlock:copy_text",
          nonce: "bad-nonce",
          requestId: "req-copy-bad",
          text: "@kaplan2020scaling",
        },
      })
    );
    expect(writeTextMock).not.toHaveBeenCalled();

    // 2. Empty text returns ok: false
    window.dispatchEvent(
      new MessageEvent("message", {
        source: fakeIframeWindow,
        origin: "null",
        data: {
          type: "airlock:copy_text",
          nonce: activeNonce,
          requestId: "req-copy-empty",
          text: "   ",
        },
      })
    );
    expect(writeTextMock).not.toHaveBeenCalled();
    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "airlock:response",
        nonce: activeNonce,
        requestId: "req-copy-empty",
        ok: false,
      }),
      "*"
    );
    postSpy.mockClear();

    // 3. Valid text copies to clipboard and replies ok: true
    window.dispatchEvent(
      new MessageEvent("message", {
        source: fakeIframeWindow,
        origin: "null",
        data: {
          type: "airlock:copy_text",
          nonce: activeNonce,
          requestId: "req-copy-ok",
          text: "@kaplan2020scaling",
          label: "Citekey",
        },
      })
    );

    await vi.waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith("@kaplan2020scaling");
      expect(postSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          type: "airlock:response",
          nonce: activeNonce,
          requestId: "req-copy-ok",
          ok: true,
          result: { copied: true },
        }),
        "*"
      );
    });
  });

  it("hibernates active pack iframe on tab switch (suspend + about:blank + remove) and forwards visibilitychange", () => {
    latestSnap = makeSnapshot([makeUiPlugin()]);
    latestSnap.perf_tier = "eco";
    renderPackHostView(latestSnap);
    switchTab("pack:plg_notebook_1");

    const iframe = document.querySelector<HTMLIFrameElement>("#pack-host-stage iframe")!;
    expect(iframe).not.toBeNull();
    const postSpy = vi.fn();
    Object.defineProperty(iframe, "contentWindow", {
      value: { postMessage: postSpy } as unknown as Window,
      configurable: true,
    });

    iframe.dispatchEvent(new Event("load"));
    const initCall = postSpy.mock.calls.find(([msg]) => msg?.type === "airlock:init");
    const themeCall = postSpy.mock.calls.find(([msg]) => msg?.type === "airlock:theme");
    expect(initCall).toBeDefined();
    expect(themeCall?.[0]?.perfTier).toBe("eco");
    const activeNonce = initCall![0].nonce as string;
    postSpy.mockClear();

    // visibilitychange forwards airlock:visibility to active iframe
    document.dispatchEvent(new Event("visibilitychange"));
    expect(postSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "airlock:visibility",
        nonce: activeNonce,
        hidden: document.hidden,
        visibilityState: document.visibilityState,
      }),
      "*"
    );
    postSpy.mockClear();

    // Switching away from pack tab sends airlock:suspend, clears src to about:blank, and detaches iframe
    switchTab("bridge");
    expect(postSpy).toHaveBeenCalledWith(
      {
        type: "airlock:suspend",
        nonce: activeNonce,
      },
      "*"
    );
    expect(iframe.src).toBe("about:blank");
    expect(document.querySelector("#pack-host-stage iframe")).toBeNull();
  });
});
