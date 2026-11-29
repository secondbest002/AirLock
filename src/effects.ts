import {
  ACCENT_LABELS,
  ACCENT_ORDER,
  type AccentTheme,
  setAccentTheme,
  setToast,
} from "./dom";

export type SurfaceTheme = "obsidian" | "frosted" | "cyber" | "liquid" | "noir";

export type VisualEffectKey =
  | "sheen"
  | "spotlight"
  | "aurora"
  | "dots"
  | "beam"
  | "glass"
  | "grain";

export type VisualEffectsState = Record<VisualEffectKey, boolean>;
export type QuickMixPreset = "balanced" | "max" | "scifi" | "glass" | "clean";
export type UiDensity = "compact" | "default" | "comfortable";
export type FxIntensity = "subtle" | "normal" | "vivid";
export type RadiusProfile = "sharp" | "bento" | "soft";

export interface StudioTuningState {
  density: UiDensity;
  intensity: FxIntensity;
  radius: RadiusProfile;
}

const FX_SURFACE_SELECTOR = [
  ".fx-card",
  ".msg-card",
  ".conduit-node",
  ".split-col",
  ".subpanel-section",
  ".hub-aggregator-wrap",
  ".hub-simulator-workbench",
  ".monitor-telemetry-band",
  ".monitor-table-section",
  ".monitor-subpanel",
  ".audit-list-pane",
  ".diff-pane",
].join(", ");

export const SURFACE_THEME_ORDER: readonly SurfaceTheme[] = [
  "obsidian",
  "frosted",
  "cyber",
  "liquid",
  "noir",
];

export const SURFACE_THEME_META: Record<
  SurfaceTheme,
  { label: string; desc: string; swatch: string }
> = {
  obsidian: { label: "Obsidian", desc: "Graphite aerospace solid", swatch: "#1B2132" },
  frosted: { label: "Frosted", desc: "Kaca Mica transparan", swatch: "#294060" },
  cyber: { label: "Cyber", desc: "Konsol telemetri cyan", swatch: "#0B4664" },
  liquid: { label: "Liquid", desc: "Studio gelap + aurora", swatch: "#2F2660" },
  noir: { label: "Noir", desc: "Monokrom kontras tinggi", swatch: "#191920" },
};

export const ACCENT_SWATCH_COLORS: Record<AccentTheme, string> = {
  amber: "#F59E0B",
  mint: "#10B981",
  cyan: "#0EA5E9",
  rose: "#F43F5E",
  blue: "#3B82F6",
  mono: "#E4E4E7",
};

export const VISUAL_EFFECT_META: readonly {
  key: VisualEffectKey;
  label: string;
  desc: string;
}[] = [
  {
    key: "sheen",
    label: "Cursor Hairline Sheen",
    desc: "Kilau tipis 1px pada tepi kartu mengikuti kursor",
  },
  {
    key: "spotlight",
    label: "Surface Spotlight",
    desc: "Sorotan cahaya radial lembut di dalam panel & kartu",
  },
  {
    key: "aurora",
    label: "Aurora Mesh Backdrop",
    desc: "Latar gradien aurora lembut di balik seluruh tab",
  },
  {
    key: "dots",
    label: "Micro-Dot Matrix",
    desc: "Pola titik instrumen 20px di kanvas semua tab",
  },
  {
    key: "beam",
    label: "Composer Energy Beam",
    desc: "Cahaya berputar di tepi composer saat streaming",
  },
  {
    key: "glass",
    label: "Frosted Glass Blur",
    desc: "Efek blur kaca transparan pada panel dan kartu",
  },
  {
    key: "grain",
    label: "Matte Film Grain",
    desc: "Tekstur noise halus 3% untuk permukaan anodized matte",
  },
];

export const QUICK_MIX_PRESETS: Record<
  QuickMixPreset,
  {
    label: string;
    theme: SurfaceTheme;
    accent: AccentTheme;
    effects: readonly VisualEffectKey[];
  }
> = {
  balanced: {
    label: "Balanced",
    theme: "obsidian",
    accent: "amber",
    effects: ["sheen", "beam"],
  },
  max: {
    label: "Full Max",
    theme: "liquid",
    accent: "amber",
    effects: ["sheen", "spotlight", "aurora", "dots", "beam", "glass", "grain"],
  },
  scifi: {
    label: "Sci-Fi",
    theme: "cyber",
    accent: "cyan",
    effects: ["sheen", "spotlight", "dots", "beam"],
  },
  glass: {
    label: "Glass",
    theme: "frosted",
    accent: "mint",
    effects: ["sheen", "spotlight", "aurora", "glass", "grain"],
  },
  clean: {
    label: "Clean",
    theme: "noir",
    accent: "mono",
    effects: ["sheen", "grain"],
  },
};

const THEME_STORAGE_KEY = "airlock_surface_theme";
const FX_STORAGE_KEY = "airlock_fx_flags";
const TUNING_STORAGE_KEY = "airlock_studio_tuning";

const DEFAULT_TUNING: StudioTuningState = {
  density: "default",
  intensity: "normal",
  radius: "bento",
};

function buildEffectsState(enabled: readonly VisualEffectKey[]): VisualEffectsState {
  const set = new Set(enabled);
  return {
    sheen: set.has("sheen"),
    spotlight: set.has("spotlight"),
    aurora: set.has("aurora"),
    dots: set.has("dots"),
    beam: set.has("beam"),
    glass: set.has("glass"),
    grain: set.has("grain"),
  };
}

const DEFAULT_EFFECTS: VisualEffectsState = buildEffectsState(
  QUICK_MIX_PRESETS.balanced.effects
);

let currentTheme: SurfaceTheme = "obsidian";
let currentEffects: VisualEffectsState = { ...DEFAULT_EFFECTS };
let currentTuning: StudioTuningState = { ...DEFAULT_TUNING };
let pointerTrackingMounted = false;
let reducedMotionQuery: MediaQueryList | null = null;

function applyTuningToRoot(): void {
  const root = document.documentElement;
  root.dataset.density = currentTuning.density;
  root.dataset.fxIntensity = currentTuning.intensity;
  root.dataset.radius = currentTuning.radius;
}

export function saveStudioTuning(
  patch: Partial<StudioTuningState>,
  announce = false
): void {
  currentTuning = {
    density: patch.density ?? currentTuning.density,
    intensity: patch.intensity ?? currentTuning.intensity,
    radius: patch.radius ?? currentTuning.radius,
  };
  applyTuningToRoot();
  try {
    localStorage.setItem(TUNING_STORAGE_KEY, JSON.stringify(currentTuning));
  } catch {
    // ignore storage errors
  }
  syncThemeStudioUI();
  if (announce) {
    setToast(
      `Studio Tuning: ${currentTuning.density} · ${currentTuning.intensity} · ${currentTuning.radius}`
    );
  }
}

export function resetStudioToDefaults(): void {
  saveStudioTuning({ ...DEFAULT_TUNING }, false);
  applyQuickMix("balanced", false);
  setToast("Theme & Effects Studio direset ke default.");
}

function isReducedMotion(): boolean {
  if (!reducedMotionQuery && typeof window.matchMedia === "function") {
    reducedMotionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
  }
  return reducedMotionQuery?.matches ?? false;
}

function applyEffectsToBody(): void {
  const body = document.body;
  body.classList.remove("fx-tilt", "fx-seal");
  for (const item of VISUAL_EFFECT_META) {
    body.classList.toggle(`fx-${item.key}`, currentEffects[item.key]);
  }
}

export function getSurfaceTheme(): SurfaceTheme {
  return currentTheme;
}

export function getVisualEffects(): VisualEffectsState {
  return { ...currentEffects };
}

export function saveSurfaceTheme(theme: SurfaceTheme, announce = true): void {
  currentTheme = SURFACE_THEME_ORDER.includes(theme) ? theme : "obsidian";
  document.documentElement.dataset.theme = currentTheme;
  try {
    localStorage.setItem(THEME_STORAGE_KEY, currentTheme);
  } catch {
    // ignore storage errors
  }
  syncThemeStudioUI();
  if (announce) {
    setToast(`Surface Theme: ${SURFACE_THEME_META[currentTheme].label}`);
  }
}

export function saveVisualEffects(next: VisualEffectsState): void {
  currentEffects = { ...next };
  applyEffectsToBody();
  try {
    localStorage.setItem(FX_STORAGE_KEY, JSON.stringify(currentEffects));
  } catch {
    // ignore storage errors
  }
  syncThemeStudioUI();
}

export function toggleVisualEffect(
  key: VisualEffectKey,
  force?: boolean,
  announce = false
): boolean {
  const nextVal = typeof force === "boolean" ? force : !currentEffects[key];
  saveVisualEffects({ ...currentEffects, [key]: nextVal });
  if (announce) {
    const meta = VISUAL_EFFECT_META.find((m) => m.key === key);
    setToast(`${meta?.label ?? key}: ${nextVal ? "ON" : "OFF"}`);
  }
  return nextVal;
}

export function applyQuickMix(preset: QuickMixPreset, announce = true): void {
  const cfg = QUICK_MIX_PRESETS[preset];
  if (!cfg) return;
  saveSurfaceTheme(cfg.theme, false);
  setAccentTheme(cfg.accent, false);
  saveVisualEffects(buildEffectsState(cfg.effects));
  if (announce) {
    setToast(`Quick Mix aktif: ${cfg.label}`);
  }
}

export function loadThemeAndEffects(): {
  theme: SurfaceTheme;
  effects: VisualEffectsState;
} {
  let storedTheme: string | null = null;
  let storedFx: string | null = null;
  let storedTuning: string | null = null;
  try {
    storedTheme = localStorage.getItem(THEME_STORAGE_KEY);
    storedFx = localStorage.getItem(FX_STORAGE_KEY);
    storedTuning = localStorage.getItem(TUNING_STORAGE_KEY);
  } catch {
    storedTheme = null;
    storedFx = null;
    storedTuning = null;
  }

  currentTheme = SURFACE_THEME_ORDER.includes(storedTheme as SurfaceTheme)
    ? (storedTheme as SurfaceTheme)
    : "obsidian";

  if (storedFx) {
    try {
      const parsed = JSON.parse(storedFx) as Partial<VisualEffectsState>;
      const merged: VisualEffectsState = { ...DEFAULT_EFFECTS };
      for (const item of VISUAL_EFFECT_META) {
        if (typeof parsed[item.key] === "boolean") {
          merged[item.key] = parsed[item.key] as boolean;
        }
      }
      currentEffects = merged;
    } catch {
      currentEffects = { ...DEFAULT_EFFECTS };
    }
  } else {
    currentEffects = { ...DEFAULT_EFFECTS };
  }

  if (storedTuning) {
    try {
      const parsed = JSON.parse(storedTuning) as Partial<StudioTuningState>;
      currentTuning = {
        density:
          parsed.density === "compact" || parsed.density === "comfortable"
            ? parsed.density
            : "default",
        intensity:
          parsed.intensity === "subtle" || parsed.intensity === "vivid"
            ? parsed.intensity
            : "normal",
        radius:
          parsed.radius === "sharp" || parsed.radius === "soft"
            ? parsed.radius
            : "bento",
      };
    } catch {
      currentTuning = { ...DEFAULT_TUNING };
    }
  } else {
    currentTuning = { ...DEFAULT_TUNING };
  }

  document.documentElement.dataset.theme = currentTheme;
  applyTuningToRoot();
  applyEffectsToBody();
  return { theme: currentTheme, effects: { ...currentEffects } };
}

function attachPointerAndRippleEngine(): void {
  if (pointerTrackingMounted) return;
  pointerTrackingMounted = true;

  const shell = document.getElementById("app-shell") ?? document.body;
  let rafId: number | null = null;
  let lastX = -999;
  let lastY = -999;
  let lastTarget: EventTarget | null = null;
  let activeCard: HTMLElement | null = null;
  let cachedRect: DOMRect | null = null;
  let lastRelX = -999;
  let lastRelY = -999;

  const clearPointerState = (): void => {
    if (activeCard) {
      activeCard.style.setProperty("--spot-x", "-999px");
      activeCard.style.setProperty("--spot-y", "-999px");
      activeCard = null;
    }
    cachedRect = null;
    lastRelX = -999;
    lastRelY = -999;
  };

  const invalidateRect = (): void => {
    cachedRect = null;
  };

  window.addEventListener("resize", invalidateRect, { passive: true });
  shell.addEventListener("scroll", invalidateRect, { passive: true, capture: true });

  const flushFrame = (): void => {
    rafId = null;
    if (!currentEffects.sheen && !currentEffects.spotlight) {
      clearPointerState();
      return;
    }

    const hoveredCard =
      lastTarget instanceof Element
        ? lastTarget.closest<HTMLElement>(FX_SURFACE_SELECTOR)
        : null;

    if (hoveredCard !== activeCard) {
      if (activeCard) {
        activeCard.style.setProperty("--spot-x", "-999px");
        activeCard.style.setProperty("--spot-y", "-999px");
      }
      activeCard = hoveredCard;
      cachedRect = activeCard ? activeCard.getBoundingClientRect() : null;
      lastRelX = -999;
      lastRelY = -999;
    }

    if (!activeCard) return;
    if (!cachedRect) {
      cachedRect = activeCard.getBoundingClientRect();
    }

    const relX = Math.round(lastX - cachedRect.left);
    const relY = Math.round(lastY - cachedRect.top);
    if (Math.abs(relX - lastRelX) < 2 && Math.abs(relY - lastRelY) < 2) {
      return;
    }
    lastRelX = relX;
    lastRelY = relY;
    activeCard.style.setProperty("--spot-x", `${relX}px`);
    activeCard.style.setProperty("--spot-y", `${relY}px`);
  };

  shell.addEventListener(
    "pointermove",
    (e: PointerEvent) => {
      if (!currentEffects.sheen && !currentEffects.spotlight) {
        return;
      }
      lastX = e.clientX;
      lastY = e.clientY;
      lastTarget = e.target;
      if (rafId === null) {
        rafId = window.requestAnimationFrame(flushFrame);
      }
    },
    { passive: true }
  );

  shell.addEventListener("pointerleave", () => {
    if (rafId !== null) {
      window.cancelAnimationFrame(rafId);
      rafId = null;
    }
    clearPointerState();
  });

  // Tactile click ripple on primary interactive controls (DOM-safe, zero innerHTML)
  document.addEventListener(
    "pointerdown",
    (e: PointerEvent) => {
      if (e.button !== 0 || isReducedMotion()) return;
      const target = e.target instanceof Element ? e.target : null;
      const host = target?.closest<HTMLElement>(".btn-primary, .nav-item, .pill-btn");
      if (!host || host.hasAttribute("disabled")) return;

      host.classList.add("fx-ripple-host");
      const rect = host.getBoundingClientRect();
      const dot = document.createElement("span");
      dot.className = "fx-ripple-dot";
      dot.setAttribute("aria-hidden", "true");
      dot.style.left = `${Math.round(e.clientX - rect.left)}px`;
      dot.style.top = `${Math.round(e.clientY - rect.top)}px`;
      host.appendChild(dot);

      const cleanup = (): void => {
        dot.remove();
      };
      dot.addEventListener("animationend", cleanup, { once: true });
      window.setTimeout(cleanup, 520);
    },
    { passive: true }
  );
}

export function syncThemeStudioUI(): void {
  const root = document.getElementById("theme-studio-popover");
  if (!root) return;

  const activeAccent = (document.documentElement.dataset.accent ?? "amber") as AccentTheme;

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-theme]")) {
    const active = btn.dataset.studioTheme === currentTheme;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-accent]")) {
    const active = btn.dataset.studioAccent === activeAccent;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-fx]")) {
    const key = btn.dataset.studioFx as VisualEffectKey | undefined;
    const active = key ? Boolean(currentEffects[key]) : false;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-checked", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-mix]")) {
    const key = btn.dataset.studioMix as QuickMixPreset | undefined;
    const cfg = key ? QUICK_MIX_PRESETS[key] : undefined;
    const active = Boolean(
      cfg &&
        cfg.theme === currentTheme &&
        cfg.accent === activeAccent &&
        VISUAL_EFFECT_META.every((m) => currentEffects[m.key] === cfg.effects.includes(m.key))
    );
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-density]")) {
    const active = btn.dataset.studioDensity === currentTuning.density;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-intensity]")) {
    const active = btn.dataset.studioIntensity === currentTuning.intensity;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  for (const btn of root.querySelectorAll<HTMLButtonElement>("[data-studio-radius]")) {
    const active = btn.dataset.studioRadius === currentTuning.radius;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }

  const themeBadge = document.getElementById("theme-name-label");
  if (themeBadge) {
    themeBadge.textContent = SURFACE_THEME_META[currentTheme].label;
  }
}

function buildThemeStudioPopover(): void {
  const popover = document.getElementById("theme-studio-popover");
  if (!popover || popover.dataset.initialized === "true") return;
  popover.dataset.initialized = "true";
  popover.replaceChildren();

  const header = document.createElement("div");
  header.className = "theme-studio-header";

  const titleWrap = document.createElement("div");
  const title = document.createElement("strong");
  title.textContent = "Theme & Effects Studio";
  const sub = document.createElement("span");
  sub.className = "theme-studio-sub";
  sub.textContent = "5 Tema · 6 Aksen · 7 Efek · Studio Tuning";
  titleWrap.append(title, sub);

  const headerActions = document.createElement("div");
  headerActions.className = "theme-studio-header-actions";

  const resetBtn = document.createElement("button");
  resetBtn.type = "button";
  resetBtn.className = "theme-studio-reset";
  resetBtn.textContent = "Reset";
  resetBtn.title = "Kembalikan tema, efek, dan tuning ke pengaturan default";
  resetBtn.addEventListener("click", () => resetStudioToDefaults());

  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "btn-icon theme-studio-close";
  closeBtn.setAttribute("aria-label", "Tutup Theme Studio");
  closeBtn.setAttribute("popovertarget", "theme-studio-popover");
  closeBtn.setAttribute("popovertargetaction", "hide");
  closeBtn.textContent = "×";

  headerActions.append(resetBtn, closeBtn);
  header.append(titleWrap, headerActions);

  // Quick Mix Section
  const mixSection = document.createElement("section");
  mixSection.className = "theme-studio-section";
  const mixLabel = document.createElement("div");
  mixLabel.className = "theme-studio-label";
  mixLabel.textContent = "Quick Mix";
  const mixRow = document.createElement("div");
  mixRow.className = "theme-studio-mix-row";

  (Object.keys(QUICK_MIX_PRESETS) as QuickMixPreset[]).forEach((presetKey) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "theme-studio-chip";
    btn.dataset.studioMix = presetKey;
    btn.textContent = QUICK_MIX_PRESETS[presetKey].label;
    btn.addEventListener("click", () => applyQuickMix(presetKey));
    mixRow.appendChild(btn);
  });
  mixSection.append(mixLabel, mixRow);

  // Surface Theme Section
  const themeSection = document.createElement("section");
  themeSection.className = "theme-studio-section";
  const themeLabel = document.createElement("div");
  themeLabel.className = "theme-studio-label";
  themeLabel.textContent = "Surface Theme";
  const themeGrid = document.createElement("div");
  themeGrid.className = "theme-studio-theme-grid";

  for (const themeKey of SURFACE_THEME_ORDER) {
    const meta = SURFACE_THEME_META[themeKey];
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "theme-studio-theme-btn";
    btn.dataset.studioTheme = themeKey;
    btn.title = meta.desc;

    const swatch = document.createElement("span");
    swatch.className = "theme-studio-theme-dot";
    swatch.style.background = meta.swatch;
    swatch.setAttribute("aria-hidden", "true");

    const text = document.createElement("span");
    text.textContent = meta.label;

    btn.append(swatch, text);
    btn.addEventListener("click", () => saveSurfaceTheme(themeKey));
    themeGrid.appendChild(btn);
  }
  themeSection.append(themeLabel, themeGrid);

  // Accent Palette Section
  const accentSection = document.createElement("section");
  accentSection.className = "theme-studio-section";
  const accentLabel = document.createElement("div");
  accentLabel.className = "theme-studio-label";
  accentLabel.textContent = "Accent Palette";
  const accentRow = document.createElement("div");
  accentRow.className = "theme-studio-accent-row";

  for (const accentKey of ACCENT_ORDER) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "theme-studio-swatch-btn";
    btn.dataset.studioAccent = accentKey;
    btn.title = ACCENT_LABELS[accentKey];

    const dot = document.createElement("span");
    dot.className = "theme-studio-swatch-dot";
    dot.style.background = ACCENT_SWATCH_COLORS[accentKey];
    dot.setAttribute("aria-hidden", "true");

    const text = document.createElement("span");
    text.textContent = accentKey.charAt(0).toUpperCase() + accentKey.slice(1);

    btn.append(dot, text);
    btn.addEventListener("click", () => {
      setAccentTheme(accentKey);
      syncThemeStudioUI();
    });
    accentRow.appendChild(btn);
  }
  accentSection.append(accentLabel, accentRow);

  // 6 Modular Effects Section
  const fxSection = document.createElement("section");
  fxSection.className = "theme-studio-section";
  const fxLabel = document.createElement("div");
  fxLabel.className = "theme-studio-label";
  fxLabel.textContent = "Modular Visual Effects";
  const fxList = document.createElement("div");
  fxList.className = "theme-studio-fx-list";

  for (const item of VISUAL_EFFECT_META) {
    const row = document.createElement("button");
    row.type = "button";
    row.role = "switch";
    row.className = "theme-studio-fx-row";
    row.dataset.studioFx = item.key;

    const top = document.createElement("span");
    top.className = "theme-studio-fx-top";
    const name = document.createElement("span");
    name.className = "theme-studio-fx-name";
    name.textContent = item.label;

    const pill = document.createElement("span");
    pill.className = "theme-studio-switch";
    pill.setAttribute("aria-hidden", "true");

    top.append(name, pill);

    const desc = document.createElement("span");
    desc.className = "theme-studio-fx-desc";
    desc.textContent = item.desc;

    row.append(top, desc);
    row.addEventListener("click", () => {
      toggleVisualEffect(item.key);
    });
    fxList.appendChild(row);
  }
  fxSection.append(fxLabel, fxList);

  // Studio Tuning Section (Density · FX Intensity · Corner Radius)
  const tuningSection = document.createElement("section");
  tuningSection.className = "theme-studio-section";
  const tuningGrid = document.createElement("div");
  tuningGrid.className = "theme-studio-tuning-grid";

  const makeSegGroup = <T extends string>(
    labelText: string,
    attr: "studioDensity" | "studioIntensity" | "studioRadius",
    options: readonly { value: T; label: string }[],
    onPick: (val: T) => void
  ): HTMLElement => {
    const wrap = document.createElement("div");
    wrap.className = "theme-studio-tuning-col";
    const lbl = document.createElement("div");
    lbl.className = "theme-studio-label";
    lbl.textContent = labelText;
    const track = document.createElement("div");
    track.className = "theme-studio-seg-track";
    for (const opt of options) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "theme-studio-seg-btn";
      b.dataset[attr] = opt.value;
      b.textContent = opt.label;
      b.addEventListener("click", () => onPick(opt.value));
      track.appendChild(b);
    }
    wrap.append(lbl, track);
    return wrap;
  };

  tuningGrid.append(
    makeSegGroup<UiDensity>(
      "Density",
      "studioDensity",
      [
        { value: "compact", label: "Compact" },
        { value: "default", label: "Std" },
        { value: "comfortable", label: "Comfy" },
      ],
      (density) => saveStudioTuning({ density })
    ),
    makeSegGroup<FxIntensity>(
      "FX Intensity",
      "studioIntensity",
      [
        { value: "subtle", label: "Subtle" },
        { value: "normal", label: "Norm" },
        { value: "vivid", label: "Vivid" },
      ],
      (intensity) => saveStudioTuning({ intensity })
    ),
    makeSegGroup<RadiusProfile>(
      "Corners",
      "studioRadius",
      [
        { value: "sharp", label: "Sharp" },
        { value: "bento", label: "Bento" },
        { value: "soft", label: "Soft" },
      ],
      (radius) => saveStudioTuning({ radius })
    )
  );
  tuningSection.appendChild(tuningGrid);

  popover.append(header, mixSection, themeSection, accentSection, tuningSection, fxSection);
}

export function initEffectsEngine(): void {
  loadThemeAndEffects();
  buildThemeStudioPopover();
  attachPointerAndRippleEngine();
  syncThemeStudioUI();
}
