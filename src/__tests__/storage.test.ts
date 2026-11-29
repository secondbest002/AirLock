import { beforeEach, describe, expect, it } from "vitest";
import {
  UI_STORAGE_KEYS,
  exportUiPreferencesJson,
  importUiPreferencesJson,
  readStorage,
  writeStorage,
} from "../storage";

describe("UI storage & portable preference bundle", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("exports and re-imports UI studio preferences cleanly", () => {
    writeStorage(UI_STORAGE_KEYS.theme, "frosted");
    writeStorage(UI_STORAGE_KEYS.accent, "cyan");
    writeStorage(UI_STORAGE_KEYS.railCollapsed, "1");

    const exported = exportUiPreferencesJson();
    localStorage.clear();
    expect(readStorage(UI_STORAGE_KEYS.theme)).toBeNull();

    const count = importUiPreferencesJson(exported);
    expect(count).toBe(3);
    expect(readStorage(UI_STORAGE_KEYS.theme)).toBe("frosted");
    expect(readStorage(UI_STORAGE_KEYS.accent)).toBe("cyan");
    expect(readStorage(UI_STORAGE_KEYS.railCollapsed)).toBe("1");
  });

  it("ignores unknown keys and rejects malformed bundles", () => {
    const raw = JSON.stringify({
      v: 1,
      prefs: {
        airlock_surface_theme: "noir",
        malicious_key: "ignored",
      },
    });
    expect(importUiPreferencesJson(raw)).toBe(1);
    expect(localStorage.getItem("malicious_key")).toBeNull();
    expect(() => importUiPreferencesJson("{not-json")).toThrow();
    expect(() => importUiPreferencesJson(JSON.stringify({ v: 99, prefs: {} }))).toThrow();
  });
});
