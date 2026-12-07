export const UI_STORAGE_KEYS = {
  theme: "airlock_surface_theme",
  accent: "airlock_accent_theme",
  fxFlags: "airlock_fx_flags",
  studioTuning: "airlock_studio_tuning",
  railCollapsed: "airlock_rail_collapsed",
  colorScheme: "airlock_color_scheme",
  density: "airlock_density",
} as const;

export type UiStorageKey = (typeof UI_STORAGE_KEYS)[keyof typeof UI_STORAGE_KEYS];

export function readStorage(key: UiStorageKey): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function writeStorage(key: UiStorageKey, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // ignore storage quota or privacy errors
  }
}

export interface UiPreferencesBundle {
  v: 1;
  prefs: Partial<Record<UiStorageKey, string>>;
}

export function exportUiPreferencesJson(): string {
  const prefs: Partial<Record<UiStorageKey, string>> = {};
  for (const key of Object.values(UI_STORAGE_KEYS)) {
    const val = readStorage(key);
    if (val !== null) {
      prefs[key] = val;
    }
  }
  const bundle: UiPreferencesBundle = { v: 1, prefs };
  return JSON.stringify(bundle, null, 2);
}

export function importUiPreferencesJson(raw: string): number {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("Invalid UI preferences JSON.");
  }
  if (
    !parsed ||
    typeof parsed !== "object" ||
    (parsed as { v?: unknown }).v !== 1 ||
    typeof (parsed as { prefs?: unknown }).prefs !== "object" ||
    !(parsed as { prefs?: unknown }).prefs
  ) {
    throw new Error("Unsupported UI preferences bundle format.");
  }
  const allowed = new Set<string>(Object.values(UI_STORAGE_KEYS));
  const prefs = (parsed as { prefs: Record<string, unknown> }).prefs;
  let applied = 0;
  for (const [k, v] of Object.entries(prefs)) {
    if (allowed.has(k) && typeof v === "string") {
      writeStorage(k as UiStorageKey, v);
      applied++;
    }
  }
  return applied;
}
