import { setToast } from "./dom";

export type ColorSchemePreference = "system" | "dark" | "light";
export type UiDensity = "default" | "compact";
export type UiMode = "gemini" | "full";
export type PerfTier = "eco" | "standard";

export interface ResolvedAppearancePayload {
  preference: ColorSchemePreference;
  colorScheme: "dark" | "light";
  density: UiDensity;
  perfTier?: PerfTier;
  cssVars: Record<string, string>;
}

const PACK_SYNC_CSS_VARS: readonly string[] = [
  "--bg-canvas",
  "--bg-rail",
  "--bg-surface",
  "--bg-elevated",
  "--bg-elevated-hover",
  "--bg-code",
  "--bg-glass",
  "--bg-glass-elevated",
  "--surface-bento",
  "--border-subtle",
  "--border-soft",
  "--border-default",
  "--border-strong",
  "--text-primary",
  "--text-secondary",
  "--text-muted",
  "--accent",
  "--accent-hover",
  "--accent-fg",
  "--accent-2",
  "--on-accent",
  "--accent-tint",
  "--accent-border",
  "--status-ok",
  "--status-ok-bg",
  "--status-ok-border",
  "--status-warn",
  "--status-warn-bg",
  "--status-warn-border",
  "--status-info",
  "--status-info-bg",
  "--status-info-border",
  "--status-danger",
  "--status-danger-bg",
  "--status-danger-border",
  "--font-display",
  "--font-ui",
  "--font-mono",
  "--space-1",
  "--space-2",
  "--space-3",
  "--space-4",
  "--space-5",
  "--space-6",
  "--space-7",
  "--space-8",
  "--radius-sm",
  "--radius-md",
  "--radius-lg",
  "--radius-xl",
  "--radius-pill",
  "--focus-ring",
];

export const COLOR_SCHEME_ORDER: readonly ColorSchemePreference[] = [
  "system",
  "dark",
  "light",
];

export const COLOR_SCHEME_META: Record<
  ColorSchemePreference,
  { label: string; desc: string }
> = {
  system: { label: "System", desc: "Follow OS preference" },
  dark: { label: "Dark", desc: "Neutral graphite surface" },
  light: { label: "Light", desc: "Paper slate surface" },
};

export const DENSITY_ORDER: readonly UiDensity[] = ["default", "compact"];

export const DENSITY_META: Record<UiDensity, { label: string }> = {
  default: { label: "Default" },
  compact: { label: "Compact" },
};

export const UI_MODE_ORDER: readonly UiMode[] = ["gemini", "full"];

export const UI_MODE_META: Record<UiMode, { label: string; desc: string }> = {
  gemini: { label: "Focus", desc: "Core essentials only (Bridge, Hub, Audit & Apps)" },
  full: { label: "Full", desc: "All views including Monitor, Automations & OAuth" },
};

const COLOR_SCHEME_STORAGE_KEY = "airlock_color_scheme";
const DENSITY_STORAGE_KEY = "airlock_density";
const UI_MODE_STORAGE_KEY = "airlock_ui_mode";

let currentColorScheme: ColorSchemePreference = "system";
let currentDensity: UiDensity = "default";
let currentUiMode: UiMode = "gemini";
let perfTierOverride: PerfTier | null = null;
let currentPerfTier: PerfTier = detectPerfTier();
let listenersMounted = false;
const appearanceListeners = new Set<(payload: ResolvedAppearancePayload) => void>();
const uiModeListeners = new Set<(mode: UiMode) => void>();

export function detectPerfTier(): PerfTier {
  if (typeof navigator !== "undefined") {
    const cores = navigator.hardwareConcurrency;
    if (typeof cores === "number" && cores > 0 && cores <= 2) {
      return "eco";
    }
    const devMem = (navigator as Navigator & { deviceMemory?: number }).deviceMemory;
    if (typeof devMem === "number" && devMem > 0 && devMem <= 8) {
      return "eco";
    }
  }
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  ) {
    return "eco";
  }
  return "standard";
}

export function getPerfTier(): PerfTier {
  return currentPerfTier;
}

export function setPerfTier(tier?: PerfTier | null): PerfTier {
  perfTierOverride = tier === "eco" || tier === "standard" ? tier : null;
  const next: PerfTier = perfTierOverride ?? detectPerfTier();
  const changed = currentPerfTier !== next;
  currentPerfTier = next;
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.dataset.perfTier = currentPerfTier;
  }
  if (changed) {
    notifyAppearanceListeners();
  }
  return currentPerfTier;
}

export function resolveSystemColorScheme(): "dark" | "light" {
  if (typeof window.matchMedia !== "function") return "dark";
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function collectAppearancePayload(): ResolvedAppearancePayload {
  const colorScheme =
    currentColorScheme === "system" ? resolveSystemColorScheme() : currentColorScheme;
  const cssVars: Record<string, string> = {};
  if (typeof getComputedStyle === "function" && document.documentElement) {
    const computed = getComputedStyle(document.documentElement);
    for (const token of PACK_SYNC_CSS_VARS) {
      const val = computed.getPropertyValue(token).trim();
      if (val) {
        cssVars[token] = val;
      }
    }
  }
  return {
    preference: currentColorScheme,
    colorScheme,
    density: currentDensity,
    perfTier: currentPerfTier,
    cssVars,
  };
}

export function onAppearanceChange(
  listener: (payload: ResolvedAppearancePayload) => void
): () => void {
  appearanceListeners.add(listener);
  return () => {
    appearanceListeners.delete(listener);
  };
}

function notifyAppearanceListeners(): void {
  if (appearanceListeners.size === 0) return;
  const payload = collectAppearancePayload();
  for (const listener of appearanceListeners) {
    listener(payload);
  }
}

function getOrCreateColorSchemeMeta(): HTMLMetaElement | null {
  if (!document.head) return null;
  let meta = document.head.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "color-scheme";
    document.head.appendChild(meta);
  }
  return meta;
}

function cleanLegacyThemeAttributes(): void {
  const root = document.documentElement;
  root.removeAttribute("data-theme");
  root.removeAttribute("data-accent");
  root.removeAttribute("data-fx-intensity");
  root.removeAttribute("data-radius");
  if (document.body) {
    for (const cls of Array.from(document.body.classList)) {
      if (cls.startsWith("fx-")) {
        document.body.classList.remove(cls);
      }
    }
  }
}

export function onUiModeChange(listener: (mode: UiMode) => void): () => void {
  uiModeListeners.add(listener);
  return () => {
    uiModeListeners.delete(listener);
  };
}

function notifyUiModeListeners(): void {
  for (const listener of uiModeListeners) {
    listener(currentUiMode);
  }
}

function applyAppearanceToDocument(): void {
  const root = document.documentElement;
  root.dataset.colorScheme = currentColorScheme;
  root.dataset.density = currentDensity;
  root.dataset.uiMode = currentUiMode;
  root.dataset.perfTier = currentPerfTier;

  const meta = getOrCreateColorSchemeMeta();
  if (meta) {
    meta.setAttribute(
      "content",
      currentColorScheme === "system" ? "light dark" : currentColorScheme
    );
  }

  cleanLegacyThemeAttributes();
  notifyAppearanceListeners();
}

export function getColorScheme(): ColorSchemePreference {
  return currentColorScheme;
}

export function getUiDensity(): UiDensity {
  return currentDensity;
}

export function getUiMode(): UiMode {
  return currentUiMode;
}

export function isFullMode(): boolean {
  return currentUiMode === "full";
}

export function saveUiMode(mode: UiMode, announce = true): void {
  const next: UiMode = mode === "full" ? "full" : "gemini";
  const changed = currentUiMode !== next;
  currentUiMode = next;
  try {
    if (currentUiMode === "gemini") {
      localStorage.removeItem(UI_MODE_STORAGE_KEY);
    } else {
      localStorage.setItem(UI_MODE_STORAGE_KEY, currentUiMode);
    }
  } catch {
    // ignore storage errors
  }
  applyAppearanceToDocument();
  syncAppearanceUI();
  if (changed) {
    notifyUiModeListeners();
  }
  if (announce) {
    setToast(`UI Mode: ${UI_MODE_META[currentUiMode].label}`);
  }
}

export function toggleUiMode(announce = true): UiMode {
  const next: UiMode = currentUiMode === "full" ? "gemini" : "full";
  saveUiMode(next, announce);
  return next;
}

export function saveColorScheme(scheme: ColorSchemePreference, announce = true): void {
  currentColorScheme = COLOR_SCHEME_ORDER.includes(scheme) ? scheme : "system";
  try {
    if (currentColorScheme === "system") {
      localStorage.removeItem(COLOR_SCHEME_STORAGE_KEY);
    } else {
      localStorage.setItem(COLOR_SCHEME_STORAGE_KEY, currentColorScheme);
    }
  } catch {
    // ignore storage errors
  }
  applyAppearanceToDocument();
  syncAppearanceUI();
  if (announce) {
    const label = COLOR_SCHEME_META[currentColorScheme].label;
    setToast(`Theme: ${label}`);
  }
}

export function saveUiDensity(density: UiDensity, announce = true): void {
  currentDensity = density === "compact" ? "compact" : "default";
  try {
    if (currentDensity === "default") {
      localStorage.removeItem(DENSITY_STORAGE_KEY);
    } else {
      localStorage.setItem(DENSITY_STORAGE_KEY, currentDensity);
    }
  } catch {
    // ignore storage errors
  }
  applyAppearanceToDocument();
  syncAppearanceUI();
  if (announce) {
    setToast(`Density: ${DENSITY_META[currentDensity].label}`);
  }
}

export function resetAppearanceToDefaults(announce = true): void {
  saveColorScheme("system", false);
  saveUiDensity("default", false);
  if (announce) {
    setToast("Appearance reset to defaults.");
  }
}

export function loadAppearance(): {
  colorScheme: ColorSchemePreference;
  density: UiDensity;
  uiMode: UiMode;
} {
  let storedScheme: string | null = null;
  let storedDensity: string | null = null;
  let storedUiMode: string | null = null;
  try {
    storedScheme = localStorage.getItem(COLOR_SCHEME_STORAGE_KEY);
    storedDensity = localStorage.getItem(DENSITY_STORAGE_KEY);
    storedUiMode = localStorage.getItem(UI_MODE_STORAGE_KEY);
  } catch {
    storedScheme = null;
    storedDensity = null;
    storedUiMode = null;
  }

  currentColorScheme =
    storedScheme === "dark" || storedScheme === "light" ? storedScheme : "system";
  currentDensity = storedDensity === "compact" ? "compact" : "default";
  currentUiMode = storedUiMode === "full" ? "full" : "gemini";
  if (perfTierOverride === null) {
    currentPerfTier = detectPerfTier();
  }

  applyAppearanceToDocument();
  return { colorScheme: currentColorScheme, density: currentDensity, uiMode: currentUiMode };
}

export function syncAppearanceUI(): void {
  const osResolved = resolveSystemColorScheme();
  const osLabel = osResolved === "dark" ? "Dark" : "Light";

  const statusLabel = document.getElementById("theme-name-label");
  if (statusLabel) {
    statusLabel.textContent =
      currentColorScheme === "system"
        ? `System · ${osLabel}`
        : COLOR_SCHEME_META[currentColorScheme].label;
  }

  syncUiModeControls();
  const root = document.getElementById("theme-studio-popover");
  if (!root) return;

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-scheme]")) {
    const active = btn.dataset.scheme === currentColorScheme;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-density]")) {
    const active = btn.dataset.density === currentDensity;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  const hint = root.querySelector<HTMLElement>("#appearance-system-hint");
  if (hint) {
    hint.textContent =
      currentColorScheme === "system"
        ? `Following OS (${osLabel})`
        : `Pinned to ${COLOR_SCHEME_META[currentColorScheme].label} Studio`;
  }
}

function buildAppearancePopover(): void {
  const popover = document.getElementById("theme-studio-popover");
  if (!popover || popover.dataset.initialized === "true") return;
  popover.dataset.initialized = "true";
  popover.className = "appearance-popover";
  popover.replaceChildren();

  const header = document.createElement("div");
  header.className = "appearance-header";

  const titleWrap = document.createElement("div");
  const title = document.createElement("strong");
  title.className = "appearance-title";
  title.textContent = "Appearance";
  const sub = document.createElement("span");
  sub.className = "appearance-sub";
  sub.textContent = "Precision Studio";
  titleWrap.append(title, sub);

  const actions = document.createElement("div");
  actions.className = "appearance-actions";

  const resetBtn = document.createElement("button");
  resetBtn.type = "button";
  resetBtn.className = "appearance-reset";
  resetBtn.textContent = "Reset";
  resetBtn.title = "Reset theme and density to defaults";
  resetBtn.addEventListener("click", () => resetAppearanceToDefaults());

  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "icon-btn";
  closeBtn.setAttribute("aria-label", "Close appearance settings");
  closeBtn.setAttribute("popovertarget", "theme-studio-popover");
  closeBtn.setAttribute("popovertargetaction", "hide");
  closeBtn.textContent = "×";

  actions.append(resetBtn, closeBtn);
  header.append(titleWrap, actions);

  // Color Scheme section
  const schemeSection = document.createElement("section");
  schemeSection.className = "appearance-section";

  const schemeLabel = document.createElement("div");
  schemeLabel.className = "appearance-label";
  schemeLabel.textContent = "Theme";

  const schemeTrack = document.createElement("div");
  schemeTrack.className = "appearance-seg-track";
  schemeTrack.setAttribute("role", "group");
  schemeTrack.setAttribute("aria-label", "Color scheme");

  for (const scheme of COLOR_SCHEME_ORDER) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "appearance-seg-btn";
    btn.dataset.scheme = scheme;
    btn.setAttribute("aria-pressed", "false");
    btn.title = COLOR_SCHEME_META[scheme].desc;
    btn.textContent = COLOR_SCHEME_META[scheme].label;
    btn.addEventListener("click", () => saveColorScheme(scheme));
    schemeTrack.appendChild(btn);
  }

  const hint = document.createElement("p");
  hint.id = "appearance-system-hint";
  hint.className = "appearance-hint";

  schemeSection.append(schemeLabel, schemeTrack, hint);

  // Density section
  const densitySection = document.createElement("section");
  densitySection.className = "appearance-section";

  const densityLabel = document.createElement("div");
  densityLabel.className = "appearance-label";
  densityLabel.textContent = "Density";

  const densityTrack = document.createElement("div");
  densityTrack.className = "appearance-seg-track appearance-seg-track-2";
  densityTrack.setAttribute("role", "group");
  densityTrack.setAttribute("aria-label", "UI density");

  for (const density of DENSITY_ORDER) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "appearance-seg-btn";
    btn.dataset.density = density;
    btn.setAttribute("aria-pressed", "false");
    btn.textContent = DENSITY_META[density].label;
    btn.addEventListener("click", () => saveUiDensity(density));
    densityTrack.appendChild(btn);
  }

  densitySection.append(densityLabel, densityTrack);

  // UI Mode section (Focus vs Full)
  const modeSection = document.createElement("section");
  modeSection.className = "appearance-section";

  const modeLabel = document.createElement("div");
  modeLabel.className = "appearance-label";
  modeLabel.textContent = "Interface Mode";

  const modeTrack = document.createElement("div");
  modeTrack.className = "appearance-seg-track appearance-seg-track-2";
  modeTrack.setAttribute("role", "group");
  modeTrack.setAttribute("aria-label", "Interface mode");

  for (const mode of UI_MODE_ORDER) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "appearance-seg-btn";
    btn.dataset.uiModeChoice = mode;
    btn.setAttribute("aria-pressed", String(mode === currentUiMode));
    btn.textContent = UI_MODE_META[mode].label;
    btn.title = UI_MODE_META[mode].desc;
    btn.addEventListener("click", () => saveUiMode(mode));
    modeTrack.appendChild(btn);
  }

  modeSection.append(modeLabel, modeTrack);
  popover.append(header, schemeSection, densitySection, modeSection);
}

function bindRailModePopover(): void {
  const railPop = document.getElementById("rail-mode-popover");
  if (!railPop || railPop.dataset.bound === "true") return;
  railPop.dataset.bound = "true";

  railPop.querySelectorAll<HTMLButtonElement>("[data-ui-mode-choice]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const mode = btn.dataset.uiModeChoice === "full" ? "full" : "gemini";
      saveUiMode(mode);
    });
  });

  railPop.addEventListener("toggle", (event) => {
    const open = (event as Event & { newState?: string }).newState === "open";
    const trigger = document.getElementById("btn-rail-mode-popover");
    if (trigger) {
      trigger.classList.toggle("is-open", open);
      trigger.setAttribute("aria-expanded", String(open));
    }
  });
}

function syncUiModeControls(): void {
  document.querySelectorAll<HTMLButtonElement>("[data-ui-mode-choice]").forEach((btn) => {
    const active = btn.dataset.uiModeChoice === currentUiMode;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", String(active));
  });
}

function attachAppearanceListeners(): void {
  if (listenersMounted) return;
  listenersMounted = true;

  window.addEventListener("storage", (e: StorageEvent) => {
    if (
      e.key === COLOR_SCHEME_STORAGE_KEY ||
      e.key === DENSITY_STORAGE_KEY ||
      e.key === UI_MODE_STORAGE_KEY
    ) {
      const prevMode = currentUiMode;
      loadAppearance();
      syncAppearanceUI();
      if (prevMode !== currentUiMode) {
        notifyUiModeListeners();
      }
    }
  });

  if (typeof window.matchMedia === "function") {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onSystemChange = (): void => {
      syncAppearanceUI();
      if (currentColorScheme === "system") {
        notifyAppearanceListeners();
      }
    };
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onSystemChange);
    }

    const motionMq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onMotionChange = (): void => {
      if (perfTierOverride === null) {
        const next = detectPerfTier();
        if (next !== currentPerfTier) {
          currentPerfTier = next;
          applyAppearanceToDocument();
        }
      }
    };
    if (typeof motionMq.addEventListener === "function") {
      motionMq.addEventListener("change", onMotionChange);
    }
  }
}

export function initAppearanceEngine(): void {
  loadAppearance();
  buildAppearancePopover();
  bindRailModePopover();
  attachAppearanceListeners();
  syncAppearanceUI();
}

// Compatibility aliases for view modules importing legacy lifecycle names
export const loadThemeAndEffects = loadAppearance;
export const initEffectsEngine = initAppearanceEngine;
export const syncThemeStudioUI = syncAppearanceUI;
