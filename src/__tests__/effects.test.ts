import { beforeEach, describe, expect, it } from "vitest";
import {
  QUICK_MIX_PRESETS,
  applyQuickMix,
  getSurfaceTheme,
  getVisualEffects,
  loadThemeAndEffects,
  resetStudioToDefaults,
  saveStudioTuning,
  saveSurfaceTheme,
  toggleVisualEffect,
} from "../effects";

describe("effects & theme studio state", () => {
  beforeEach(() => {
    localStorage.clear();
    document.documentElement.removeAttribute("data-theme");
    document.documentElement.removeAttribute("data-accent");
    document.documentElement.removeAttribute("data-density");
    document.documentElement.removeAttribute("data-fx-intensity");
    document.documentElement.removeAttribute("data-radius");
    document.body.className = "";
    document.body.innerHTML = `<div id="toast-region"></div>`;
  });

  it("saves and persists surface theme to root dataset and localStorage", () => {
    saveSurfaceTheme("cyber", false);
    expect(getSurfaceTheme()).toBe("cyber");
    expect(document.documentElement.dataset.theme).toBe("cyber");
    expect(localStorage.getItem("airlock_surface_theme")).toBe("cyber");
  });

  it("falls back to obsidian for invalid theme values", () => {
    saveSurfaceTheme("unknown-theme" as never, false);
    expect(getSurfaceTheme()).toBe("obsidian");
    expect(document.documentElement.dataset.theme).toBe("obsidian");
  });

  it("applies quick-mix presets and toggles individual visual effects", () => {
    applyQuickMix("scifi", false);
    expect(getSurfaceTheme()).toBe(QUICK_MIX_PRESETS.scifi.theme);
    expect(document.body.classList.contains("fx-beam")).toBe(true);
    expect(document.body.classList.contains("fx-aurora")).toBe(false);

    toggleVisualEffect("aurora", true);
    expect(getVisualEffects().aurora).toBe(true);
    expect(document.body.classList.contains("fx-aurora")).toBe(true);
  });

  it("persists studio tuning and resets cleanly to defaults", () => {
    saveStudioTuning({ density: "compact", intensity: "vivid", radius: "sharp" }, false);
    expect(document.documentElement.dataset.density).toBe("compact");
    expect(document.documentElement.dataset.fxIntensity).toBe("vivid");
    expect(document.documentElement.dataset.radius).toBe("sharp");

    resetStudioToDefaults();
    expect(getSurfaceTheme()).toBe("obsidian");
    expect(document.documentElement.dataset.density).toBe("default");
    expect(document.documentElement.dataset.fxIntensity).toBe("normal");
    expect(document.documentElement.dataset.radius).toBe("bento");

    const loaded = loadThemeAndEffects();
    expect(loaded.theme).toBe("obsidian");
    expect(loaded.effects.sheen).toBe(true);
  });
});
