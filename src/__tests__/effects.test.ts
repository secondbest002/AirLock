import { beforeEach, describe, expect, it } from "vitest";
import {
  getColorScheme,
  getUiDensity,
  loadAppearance,
  resetAppearanceToDefaults,
  saveColorScheme,
  saveUiDensity,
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
});
