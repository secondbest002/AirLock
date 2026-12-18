import { afterEach, describe, expect, it, vi } from "vitest";
import type { DashboardSnapshot } from "../types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn().mockResolvedValue(undefined),
}));

import {
  activateSubTab,
  closeTopLayer,
  getActiveTab,
  onTabChange,
  switchTab,
} from "../dom";
import { appendTunnelLogIncremental } from "../views/bridge";

function setupTabDom(): void {
  document.body.innerHTML = `
    <div>
      <button class="rail-btn active" data-tab="bridge" aria-selected="true">Bridge</button>
      <button class="rail-btn" data-tab="audit" aria-selected="false">Audit</button>
      <button class="rail-btn" data-tab="pack:notebook" aria-selected="false">Notebook</button>
      <div id="rail-indicator"></div>
    </div>
    <section id="panel-bridge" class="view-panel active">
      <h1 id="heading-bridge" tabindex="-1">Bridge</h1>
    </section>
    <section id="panel-audit" class="view-panel">
      <h1 id="heading-audit" tabindex="-1">Audit</h1>
    </section>
    <section id="panel-pack-host" class="view-panel">
      <h1 id="heading-pack-host" tabindex="-1">Pack</h1>
    </section>
  `;
}

describe("dom helpers", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  it("switchTab updates active panel, aria-selected, and notifies listeners", () => {
    setupTabDom();
    const seen: string[] = [];
    const unsub = onTabChange((tab) => seen.push(tab));

    switchTab("audit");
    expect(getActiveTab()).toBe("audit");
    expect(document.getElementById("panel-audit")?.classList.contains("active")).toBe(true);
    expect(document.getElementById("panel-bridge")?.classList.contains("active")).toBe(false);
    expect(
      document.querySelector('[data-tab="audit"]')?.getAttribute("aria-selected")
    ).toBe("true");
    expect(seen).toEqual(["audit"]);

    // Pack tabs route to #panel-pack-host
    switchTab("pack:notebook");
    expect(getActiveTab()).toBe("pack:notebook");
    expect(document.getElementById("panel-pack-host")?.classList.contains("active")).toBe(true);
    expect(seen).toEqual(["audit", "pack:notebook"]);

    unsub();
    switchTab("bridge");
    expect(seen).toEqual(["audit", "pack:notebook"]);
  });

  it("activateSubTab toggles aria-selected, tabindex, and panel hidden state", () => {
    document.body.innerHTML = `
      <button data-subtab-group="demo" data-subtab-key="a" class="active" aria-selected="true" tabindex="0">A</button>
      <button data-subtab-group="demo" data-subtab-key="b" aria-selected="false" tabindex="-1">B</button>
      <div data-subpanel-group="demo" data-subpanel-key="a">Panel A</div>
      <div data-subpanel-group="demo" data-subpanel-key="b" hidden>Panel B</div>
    `;

    activateSubTab("demo", "b");

    const tabA = document.querySelector<HTMLButtonElement>('[data-subtab-key="a"]')!;
    const tabB = document.querySelector<HTMLButtonElement>('[data-subtab-key="b"]')!;
    const panelA = document.querySelector<HTMLElement>('[data-subpanel-key="a"]')!;
    const panelB = document.querySelector<HTMLElement>('[data-subpanel-key="b"]')!;

    expect(tabA.classList.contains("active")).toBe(false);
    expect(tabA.getAttribute("aria-selected")).toBe("false");
    expect(tabA.getAttribute("tabindex")).toBe("-1");
    expect(tabB.classList.contains("active")).toBe(true);
    expect(tabB.getAttribute("aria-selected")).toBe("true");
    expect(tabB.getAttribute("tabindex")).toBe("0");
    expect(panelA.hidden).toBe(true);
    expect(panelB.hidden).toBe(false);
  });

  it("closeTopLayer is a noop for closed dialogs and closes open dialogs cleanly", async () => {
    const dialog = document.createElement("dialog");
    const closeSpy = vi.fn(() => {
      dialog.removeAttribute("open");
    });
    Object.defineProperty(dialog, "close", { value: closeSpy, configurable: true });
    Object.defineProperty(dialog, "getAnimations", { value: () => [], configurable: true });
    document.body.appendChild(dialog);

    await closeTopLayer(dialog);
    expect(closeSpy).not.toHaveBeenCalled();

    dialog.setAttribute("open", "");
    await closeTopLayer(dialog);
    expect(closeSpy).toHaveBeenCalledTimes(1);
    expect(dialog.hasAttribute("data-closing")).toBe(false);
  });
});

describe("appendTunnelLogIncremental", () => {
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("clears placeholder text, appends lines with newlines, and caps DOM/snapshot at 120 entries", () => {
    document.body.innerHTML = `<pre id="tunnel-logs-pre">No tunnel logs yet.</pre>`;
    const pre = document.getElementById("tunnel-logs-pre")!;
    const snap = { tunnel_logs: [] as string[] } as DashboardSnapshot;

    appendTunnelLogIncremental(snap, "line-0");
    expect(pre.textContent).toBe("line-0");
    expect(snap.tunnel_logs).toEqual(["line-0"]);

    appendTunnelLogIncremental(snap, "line-1");
    expect(pre.textContent).toBe("line-0\nline-1");

    for (let i = 2; i < 125; i++) {
      appendTunnelLogIncremental(snap, `line-${i}`);
    }

    expect(snap.tunnel_logs.length).toBe(120);
    expect(snap.tunnel_logs[0]).toBe("line-5");
    expect(snap.tunnel_logs[119]).toBe("line-124");
    expect(pre.childNodes.length).toBe(120);
    expect(pre.firstChild?.nodeValue).toBe("line-5");
  });
});
