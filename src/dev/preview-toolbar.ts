import { activateSubTab, getActiveTab, switchTab } from "../dom";
import {
  getColorScheme,
  getUiDensity,
  getUiMode,
  isFullMode,
  saveColorScheme,
  saveUiDensity,
  saveUiMode,
  type ColorSchemePreference,
  type UiDensity,
  type UiMode,
} from "../effects";
import type { DashboardSnapshot } from "../types";
import type { PreviewPreset } from "./preview-fixtures";
import {
  getPreviewDiagnostics,
  getPreviewPreset,
  setPreviewPreset,
  type PreviewDiagnostics,
} from "./tauri-shim";

export interface AirlockPreviewController {
  navigate: (tab: string, subtab?: string) => void;
  setPreset: (preset: PreviewPreset) => void;
  setTheme: (scheme: ColorSchemePreference) => void;
  setMode: (mode: UiMode) => void;
  setDensity: (density: UiDensity) => void;
  getDiagnostics: () => PreviewDiagnostics & {
    activeTab: string;
    uiMode: UiMode;
    colorScheme: ColorSchemePreference;
    density: UiDensity;
  };
}

declare global {
  interface Window {
    __AIRLOCK_PREVIEW__?: AirlockPreviewController;
  }
}

function isPreset(val: string | null): val is PreviewPreset {
  return val === "populated" || val === "empty" || val === "alert";
}

function navigateTo(tab: string, subtab?: string): void {
  const needsFull =
    tab === "monitor" ||
    tab === "automations" ||
    subtab === "bridge:oauth" ||
    subtab === "hub:builtin";
  if (needsFull && !isFullMode()) {
    saveUiMode("full", false);
  }

  switchTab(tab);

  if (subtab) {
    const colonIdx = subtab.indexOf(":");
    if (colonIdx > 0) {
      const group = subtab.slice(0, colonIdx);
      const key = subtab.slice(colonIdx + 1);
      if (group === "codeair") {
        const codeBtn = document.querySelector<HTMLButtonElement>(
          `#codeair-subtabs [data-codeair-subtab="${key}"]`
        );
        if (codeBtn) {
          codeBtn.click();
        } else {
          window.dispatchEvent(new CustomEvent("airlock:codeair-subtab", { detail: { subtab: key } }));
        }
      } else {
        const subBtn = document.querySelector<HTMLButtonElement>(
          `[data-subtab-group="${group}"][data-subtab-key="${key}"]`
        );
        if (subBtn) {
          subBtn.click();
        } else {
          activateSubTab(group, key);
        }
      }
    }
  }
}

function injectPreviewHud(controller: AirlockPreviewController): void {
  if (document.getElementById("airlock-preview-hud-btn")) return;

  const style = document.createElement("style");
  style.id = "airlock-preview-hud-style";
  style.textContent = `
    #airlock-preview-hud-btn {
      position: fixed;
      right: 12px;
      bottom: 12px;
      z-index: 9999;
      display: inline-flex;
      align-items: center;
      gap: 6px;
      height: 28px;
      padding: 0 10px;
      border-radius: 999px;
      border: 1px solid rgba(255, 255, 255, 0.18);
      background: rgba(24, 27, 34, 0.92);
      color: #f3f4f6;
      font: 500 11px/1 ui-monospace, SFMono-Regular, Consolas, monospace;
      box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
      cursor: pointer;
    }
    #airlock-preview-hud-btn:hover {
      background: #2964dc;
      border-color: #3b76ee;
      color: #ffffff;
    }
    #airlock-preview-hud {
      position: fixed;
      inset: auto 12px 46px auto;
      margin: 0;
      width: 300px;
      padding: 12px;
      border-radius: 10px;
      border: 1px solid rgba(255, 255, 255, 0.16);
      background: #16181c;
      color: #f3f4f6;
      font: 12px/1.4 system-ui, -apple-system, sans-serif;
      box-shadow: 0 16px 36px rgba(0, 0, 0, 0.5);
    }
    .ap-hud-hdr {
      display: flex;
      align-items: center;
      justify-content: space-between;
      margin-bottom: 10px;
      font-weight: 600;
    }
    .ap-hud-group {
      margin-top: 8px;
    }
    .ap-hud-label {
      display: block;
      margin-bottom: 4px;
      font-size: 10px;
      letter-spacing: 0.06em;
      text-transform: uppercase;
      color: #9ca3af;
    }
    .ap-hud-row {
      display: flex;
      flex-wrap: wrap;
      gap: 4px;
    }
    .ap-hud-chip {
      border: 1px solid rgba(255, 255, 255, 0.14);
      background: #1e2127;
      color: #e5e7eb;
      border-radius: 5px;
      padding: 4px 8px;
      font-size: 11px;
      cursor: pointer;
    }
    .ap-hud-chip[aria-pressed="true"] {
      background: #2964dc;
      border-color: #3b76ee;
      color: #ffffff;
    }
  `;
  document.head.appendChild(style);

  const btn = document.createElement("button");
  btn.id = "airlock-preview-hud-btn";
  btn.type = "button";
  btn.setAttribute("popovertarget", "airlock-preview-hud");
  btn.textContent = "Preview HUD";

  const pop = document.createElement("div");
  pop.id = "airlock-preview-hud";
  pop.setAttribute("popover", "auto");
  pop.setAttribute("aria-label", "Browser preview controls");

  const makeChipRow = (
    label: string,
    items: Array<{ text: string; active?: () => boolean; onClick: () => void }>
  ): HTMLElement => {
    const group = document.createElement("div");
    group.className = "ap-hud-group";
    const lbl = document.createElement("span");
    lbl.className = "ap-hud-label";
    lbl.textContent = label;
    const row = document.createElement("div");
    row.className = "ap-hud-row";
    for (const item of items) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "ap-hud-chip";
      chip.textContent = item.text;
      if (item.active) {
        chip.setAttribute("aria-pressed", item.active() ? "true" : "false");
      }
      chip.addEventListener("click", () => {
        item.onClick();
        syncHudButtons();
      });
      row.appendChild(chip);
    }
    group.append(lbl, row);
    return group;
  };

  const hdr = document.createElement("div");
  hdr.className = "ap-hud-hdr";
  const title = document.createElement("span");
  title.textContent = "Vite Browser Preview";
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "ap-hud-chip";
  closeBtn.setAttribute("popovertarget", "airlock-preview-hud");
  closeBtn.setAttribute("popovertargetaction", "hide");
  closeBtn.textContent = "×";
  hdr.append(title, closeBtn);
  pop.appendChild(hdr);

  const syncHudButtons = (): void => {
    pop.replaceChildren(hdr);
    pop.append(
      makeChipRow("Dataset Preset", [
        {
          text: "Populated",
          active: () => getPreviewPreset() === "populated",
          onClick: () => controller.setPreset("populated"),
        },
        {
          text: "Empty",
          active: () => getPreviewPreset() === "empty",
          onClick: () => controller.setPreset("empty"),
        },
        {
          text: "Alert",
          active: () => getPreviewPreset() === "alert",
          onClick: () => controller.setPreset("alert"),
        },
      ]),
      makeChipRow("Mode & Theme", [
        {
          text: "Focus",
          active: () => getUiMode() === "gemini",
          onClick: () => controller.setMode("gemini"),
        },
        {
          text: "Full",
          active: () => getUiMode() === "full",
          onClick: () => controller.setMode("full"),
        },
        {
          text: "Dark",
          active: () => getColorScheme() === "dark",
          onClick: () => controller.setTheme("dark"),
        },
        {
          text: "Light",
          active: () => getColorScheme() === "light",
          onClick: () => controller.setTheme("light"),
        },
        {
          text: "Compact",
          active: () => getUiDensity() === "compact",
          onClick: () => controller.setDensity(getUiDensity() === "compact" ? "default" : "compact"),
        },
      ]),
      makeChipRow("Jump to View", [
        { text: "Bridge", onClick: () => controller.navigate("bridge", "bridge:connection") },
        { text: "Hub", onClick: () => controller.navigate("hub", "hub:aggregator") },
        { text: "Monitor", onClick: () => controller.navigate("monitor", "monitor:traffic") },
        { text: "Audit", onClick: () => controller.navigate("audit") },
        { text: "Automations", onClick: () => controller.navigate("automations") },
        { text: "CodeAir", onClick: () => controller.navigate("codeair", "codeair:overview") },
        { text: "NotebookAir", onClick: () => controller.navigate("pack:plg_notebook_preview") },
        { text: "ImageAir", onClick: () => controller.navigate("pack:plg_image_preview") },
      ])
    );
  };

  syncHudButtons();
  document.body.append(btn, pop);
}

export async function mountPreviewController(
  renderSnapshot: (snap: DashboardSnapshot) => void
): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  const presetParam = params.get("preset");
  const modeParam = params.get("mode");
  const themeParam = params.get("theme");
  const densityParam = params.get("density");
  const tabParam = params.get("tab");
  const subtabParam = params.get("subtab");

  if (isPreset(presetParam) && presetParam !== getPreviewPreset()) {
    const nextSnap = setPreviewPreset(presetParam);
    renderSnapshot(nextSnap);
  }

  if (modeParam === "gemini" || modeParam === "full") {
    saveUiMode(modeParam, false);
  }
  if (themeParam === "dark" || themeParam === "light") {
    saveColorScheme(themeParam, false);
  }
  if (densityParam === "default" || densityParam === "compact") {
    saveUiDensity(densityParam, false);
  }

  if (tabParam) {
    navigateTo(tabParam, subtabParam ?? undefined);
  } else if (subtabParam) {
    const colonIdx = subtabParam.indexOf(":");
    const inferredTab = colonIdx > 0 ? subtabParam.slice(0, colonIdx) : "bridge";
    navigateTo(inferredTab, subtabParam);
  }

  const controller: AirlockPreviewController = {
    navigate: (tab, subtab) => {
      navigateTo(tab, subtab);
    },
    setPreset: (preset) => {
      const nextSnap = setPreviewPreset(preset);
      renderSnapshot(nextSnap);
    },
    setTheme: (scheme) => {
      saveColorScheme(scheme, false);
    },
    setMode: (mode) => {
      saveUiMode(mode, false);
    },
    setDensity: (density) => {
      saveUiDensity(density, false);
    },
    getDiagnostics: () => ({
      ...getPreviewDiagnostics(),
      activeTab: getActiveTab(),
      uiMode: getUiMode(),
      colorScheme: getColorScheme(),
      density: getUiDensity(),
    }),
  };

  window.__AIRLOCK_PREVIEW__ = controller;

  if (params.get("hud") !== "0") {
    injectPreviewHud(controller);
  }
}
