import { beforeEach, describe, expect, it } from "vitest";
import {
  collectAppearancePayload,
  detectPerfTier,
  getColorScheme,
  getPerfTier,
  getUiDensity,
  getUiMode,
  initAppearanceEngine,
  isFullMode,
  loadAppearance,
  onUiModeChange,
  resetAppearanceToDefaults,
  saveColorScheme,
  saveUiDensity,
  saveUiMode,
  setPerfTier,
  toggleUiMode,
  UI_MODE_META,
} from "../effects";

describe("appearance engine (system / dark / light & density)", () => {
  beforeEach(() => {
    localStorage.clear();
    document.head.innerHTML = `<meta name="color-scheme" content="light dark" />`;
    document.documentElement.removeAttribute("data-color-scheme");
    document.documentElement.removeAttribute("data-density");
    document.documentElement.setAttribute("data-theme", "obsidian");
    document.body.className = "fx-sheen fx-aurora";
    document.body.innerHTML = `<div id="toast-region"></div><span id="theme-name-label"></span>`;
  });

  it("defaults to system color-scheme, cleans legacy attrs, and omits stored override", () => {
    const loaded = loadAppearance();
    expect(loaded.colorScheme).toBe("system");
    expect(loaded.density).toBe("default");
    expect(document.documentElement.dataset.colorScheme).toBe("system");
    expect(document.documentElement.hasAttribute("data-theme")).toBe(false);
    expect(document.body.classList.contains("fx-aurora")).toBe(false);
    expect(
      document.head.querySelector('meta[name="color-scheme"]')?.getAttribute("content")
    ).toBe("light dark");
    expect(localStorage.getItem("airlock_color_scheme")).toBeNull();
  });

  it("persists dark and light overrides and clears storage when reverting to system", () => {
    saveColorScheme("dark", false);
    expect(getColorScheme()).toBe("dark");
    expect(localStorage.getItem("airlock_color_scheme")).toBe("dark");
    expect(
      document.head.querySelector('meta[name="color-scheme"]')?.getAttribute("content")
    ).toBe("dark");

    saveColorScheme("light", false);
    expect(getColorScheme()).toBe("light");
    expect(localStorage.getItem("airlock_color_scheme")).toBe("light");
    expect(
      document.head.querySelector('meta[name="color-scheme"]')?.getAttribute("content")
    ).toBe("light");

    saveColorScheme("system", false);
    expect(getColorScheme()).toBe("system");
    expect(localStorage.getItem("airlock_color_scheme")).toBeNull();
    expect(
      document.head.querySelector('meta[name="color-scheme"]')?.getAttribute("content")
    ).toBe("light dark");
  });

  it("falls back safely to system for invalid scheme values", () => {
    saveColorScheme("unknown-theme" as never, false);
    expect(getColorScheme()).toBe("system");
    expect(document.documentElement.dataset.colorScheme).toBe("system");
  });

  it("persists UI density and resets cleanly to defaults", () => {
    saveColorScheme("dark", false);
    saveUiDensity("compact", false);
    expect(getUiDensity()).toBe("compact");
    expect(document.documentElement.dataset.density).toBe("compact");
    expect(localStorage.getItem("airlock_density")).toBe("compact");

    resetAppearanceToDefaults(false);
    expect(getColorScheme()).toBe("system");
    expect(getUiDensity()).toBe("default");
    expect(document.documentElement.dataset.density).toBe("default");
    expect(localStorage.getItem("airlock_color_scheme")).toBeNull();
    expect(localStorage.getItem("airlock_density")).toBeNull();
  });

  it("defaults to Gemini Focus UI mode, toggles Full Mode, and notifies listeners", () => {
    const loaded = loadAppearance();
    expect(loaded.uiMode).toBe("gemini");
    expect(getUiMode()).toBe("gemini");
    expect(isFullMode()).toBe(false);
    expect(document.documentElement.dataset.uiMode).toBe("gemini");
    expect(localStorage.getItem("airlock_ui_mode")).toBeNull();

    const observed: string[] = [];
    const unsubscribe = onUiModeChange((m) => observed.push(m));

    saveUiMode("full", false);
    expect(getUiMode()).toBe("full");
    expect(isFullMode()).toBe(true);
    expect(document.documentElement.dataset.uiMode).toBe("full");
    expect(localStorage.getItem("airlock_ui_mode")).toBe("full");

    const toggled = toggleUiMode(false);
    expect(toggled).toBe("gemini");
    expect(isFullMode()).toBe(false);
    expect(localStorage.getItem("airlock_ui_mode")).toBeNull();
    expect(observed).toEqual(["full", "gemini"]);

    unsubscribe();
  });

  it("uses Focus/Full labels and binds #rail-mode-popover toggle buttons", () => {
    expect(UI_MODE_META.gemini.label).toBe("Focus");
    expect(UI_MODE_META.full.label).toBe("Full");

    document.body.innerHTML = `
      <div id="toast-region"></div>
      <span id="theme-name-label"></span>
      <div id="theme-studio-popover"></div>
      <button id="btn-rail-mode-popover" type="button" aria-expanded="false"></button>
      <div id="rail-mode-popover">
        <button type="button" class="appearance-seg-btn" data-ui-mode-choice="gemini" aria-pressed="true">Focus</button>
        <button type="button" class="appearance-seg-btn" data-ui-mode-choice="full" aria-pressed="false">Full</button>
      </div>
    `;

    initAppearanceEngine();

    const focusBtn = document.querySelector<HTMLButtonElement>(
      '#rail-mode-popover [data-ui-mode-choice="gemini"]'
    )!;
    const fullBtn = document.querySelector<HTMLButtonElement>(
      '#rail-mode-popover [data-ui-mode-choice="full"]'
    )!;

    expect(focusBtn.classList.contains("active")).toBe(true);
    expect(fullBtn.classList.contains("active")).toBe(false);

    fullBtn.click();
    expect(getUiMode()).toBe("full");
    expect(fullBtn.classList.contains("active")).toBe(true);
    expect(fullBtn.getAttribute("aria-pressed")).toBe("true");
    expect(focusBtn.classList.contains("active")).toBe(false);
    expect(focusBtn.getAttribute("aria-pressed")).toBe("false");

    focusBtn.click();
    expect(getUiMode()).toBe("gemini");
    expect(focusBtn.classList.contains("active")).toBe(true);
    expect(fullBtn.classList.contains("active")).toBe(false);
  });

  it("applies perfTier to documentElement and propagates it in collectAppearancePayload()", () => {
    setPerfTier("eco");
    expect(getPerfTier()).toBe("eco");
    expect(document.documentElement.dataset.perfTier).toBe("eco");
    expect(collectAppearancePayload().perfTier).toBe("eco");

    setPerfTier("standard");
    expect(getPerfTier()).toBe("standard");
    expect(document.documentElement.dataset.perfTier).toBe("standard");
    expect(collectAppearancePayload().perfTier).toBe("standard");

    // Reset override back to hardware/motion auto-detection
    setPerfTier(null);
    expect(["eco", "standard"]).toContain(detectPerfTier());
    expect(document.documentElement.dataset.perfTier).toBe(getPerfTier());
  });
});
