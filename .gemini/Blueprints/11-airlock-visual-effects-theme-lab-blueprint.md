# Blueprint 11 — Airlock Visual Effects & Theme Lab Engine

> **Status:** Ready for Implementation  
> **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
> **Target Version:** `v0.2.0` (post-`v0.1.1`)  
> **Design Basis:** Interactive Visual Effects & Theme Lab v2 (`airlock-theme-preview.html`) + `frontend-design` & `ui-ux-pro-max` guidelines

---

## 1. Objective & Design Direction

Upgrade Airlock's desktop UI from the flat *Precision Studio v3* baseline into a customizable, tactile **Visual Effects & Theme Engine** that preserves WCAG AA+ dark-mode contrast (`>= 4.5:1`), strict Vanilla TypeScript (zero framework bloat), CSP safety, and smooth performance on low-power hardware (e.g., Intel Celeron N4000).

### Core Capabilities
1. **5 Distinct Surface Themes** (`:root[data-theme="..."]`):
   - `obsidian` *(Default)* — Aerospace charcoal graphite (`#090A0F`–`#171B28`) with specular `1px` top-edge highlights.
   - `frosted` — Translucent layered glass/Mica surfaces (`rgba(11–24, ...)` + `backdrop-filter: blur(22px) saturate(145%)`).
   - `cyber` — Deep telemetry console (`#040C12`–`#0B202E`) with crisp cyan-tinted structural hairlines.
   - `liquid` — Dark translucent studio paired with animated ambient aurora mesh gradients.
   - `noir` — Stealth high-contrast monochrome (`#060608`–`#141419`) with silver-chrome borders.
2. **6 Accent Palettes** (`:root[data-accent="..."]`, backward-compatible with existing `blue | mint | amber | mono`):
   - `amber` (`#F59E0B`), `mint` (`#10B981`), `cyan` (`#0EA5E9`), `rose` (`#F43F5E`), `blue` (`#3B82F6`), `mono` (`#E4E4E7`).
3. **8 Modular Visual Effects** (individually toggleable via `document.body.classList` + 4 Quick Mix presets):
   1. `fx-sheen` — **1px Cursor Hairline Sheen** (CSS mask compositing border trace following pointer `--spot-x`/`--spot-y`).
   2. `fx-spotlight` — **Surface Spotlight** (soft inner radial highlight following pointer inside `.fx-card`).
   3. `fx-tilt` — **3D Magnetic Tilt** (subtle `±4.5deg` perspective tilt on hovered cards, auto-reset on `pointerleave`).
   4. `fx-aurora` — **Aurora Mesh Backdrop** (slow-drifting multi-radial ambient gradient behind translucent panes).
   5. `fx-dots` — **Micro-Dot Matrix** (radial-masked `20px` instrument dot grid on the center studio canvas).
   6. `fx-seal` — **Guardrail Pulse Edge** (`2.5px` breathing top-edge luminous strip synced to `:root[data-guardrail="autonomous|safe_edit|read_only"]`).
   7. `fx-beam` — **Composer Energy Beam** (CSS `@property --beam-angle` conic-gradient border beam active while Local Agent is streaming).
   8. `fx-glass` — **Frosted Glass Blur** (`backdrop-filter` glass elevation on window & cards) + **Click Ripple** tactile feedback on buttons.
4. **4 Quick Mix Presets:**
   - `balanced` *(Default on fresh install — GPU-friendly)*: `obsidian` + `amber` + `[sheen, seal, beam]`
   - `max`: `liquid` + `amber` + all 8 effects
   - `scifi`: `cyber` + `cyan` + `[sheen, spotlight, dots, seal, beam]`
   - `glass`: `frosted` + `mint` + `[sheen, spotlight, aurora, glass, seal]`
   - `clean`: `noir` + `mono` + `[sheen, seal]`

---

## 2. Engineering Invariants & Performance Guardrails

- **Vanilla TypeScript (`strict: true`, `noUnusedLocals`, `noUnusedParameters`):** Zero new npm runtime dependencies.
- **XSS & CSP Compliance (`src-tauri/tauri.conf.json`):**
  - Never inject dynamic strings via `innerHTML`; build popover controls and ripple dots strictly via `document.createElement` + `textContent`.
  - Keep micro-grain/dot patterns compatible with `img-src 'self' data: blob:` and `style-src 'self' 'unsafe-inline'`.
- **Low-Power GPU Budget (Celeron N4000 / WebView2):**
  - Throttle `pointermove` updates inside a single `requestAnimationFrame` loop; only update `.fx-card` elements currently intersecting the viewport/hovered container (avoid querying all offscreen cards on every mouse pixel).
  - Default preset enables lightweight GPU effects (`sheen`, `seal`, `beam`); heavy blur/aurora/tilt remain 1-click opt-in via the Theme & Effects popover.
  - Always honor `@media (prefers-reduced-motion: reduce)` by disabling `spin-beam`, `seal-breathe`, `aurora-drift`, and `fx-tilt`.
- **Backward Compatibility:**
  - Preserve existing `localStorage` key `airlock_accent` and all existing DOM IDs/classes.
  - Add new keys `airlock_surface_theme` and `airlock_fx_flags` wrapped in `try/catch` with safe fallbacks.

---

## 3. Phased Implementation Plan

### Phase 1 — Design Tokens & CSS Effect Layers
**Files:**
- `src/tokens.css`
- `design-system/airlock/tokens.css` (mirror)
- `design-system/airlock/MASTER.md`

**Changes:**
1. Declare `@property --beam-angle` at top of `src/tokens.css`.
2. Add `:root[data-theme="obsidian|frosted|cyber|liquid|noir"]` surface token overrides and `:root[data-accent="cyan|rose"]` (plus `--accent-2` secondary harmony token for each accent).
3. Define modular effect CSS rules gated by `body.fx-sheen`, `body.fx-spotlight`, `body.fx-aurora`, `body.fx-dots`, `body.fx-seal`, `body.fx-beam`, `body.fx-glass`, plus `@media (prefers-reduced-motion: reduce)` safety overrides.

### Phase 2 — Effect Controller & State Persistence (`src/effects.ts` + `src/dom.ts`)
**Files:**
- `src/effects.ts` *(new module, ~160 LOC)*
- `src/dom.ts`

**Changes:**
1. Export typed `SurfaceTheme`, `VisualEffectKey`, `VisualEffectsState`, `QuickMixPreset` and persistence helpers (`loadThemeAndEffects()`, `saveSurfaceTheme()`, `toggleVisualEffect()`, `applyQuickMix()`).
2. Implement rAF-throttled pointer tracking on `#app-shell` / `.main-workspace` updating `--spot-x`/`--spot-y` and optional `3D Magnetic Tilt` (`fx-tilt`) on `.fx-card` targets, with clean reset on `pointerleave`.
3. Implement DOM-safe tactile click ripple listener for primary buttons (`.btn-primary`, `.nav-item`, `.pill-btn`).
4. Expand `AccentTheme` in `src/dom.ts` to `"blue" | "mint" | "cyan" | "amber" | "rose" | "mono"` without breaking existing `nextAccentTheme()` callers.

### Phase 3 — Shell Integration & Native `[popover]` Theme Studio UI
**Files:**
- `index.html`
- `src/styles/01-base-shell.css`
- `src/styles/02-surfaces-controls.css`
- `src/styles/03-agent-studio.css`
- `src/main.ts`

**Changes:**
1. Mount non-interactive background/overlay primitives in `index.html`: `.aurora-bg`, `.ambient-seal-strip`, and `.dot-matrix-layer` inside the main studio pane.
2. Add `.fx-card` to chat message bubbles, status cards, and primary dashboard cards; wrap the Local Agent composer in `.composer-shell` and toggle `.streaming` whenever `agentRunning` is active.
3. Add a native HTML `[popover]` **Theme & Effects Studio** panel anchored to the bottom statusbar `Accent` button (replacing the blind cycle click or offering cycle + popover) containing:
   - 5 Theme buttons + 6 Accent swatches + 4 Quick Mix buttons
   - 8 labeled effect toggles with concise 1-line Indonesian descriptions so every effect is immediately understandable.
4. Wire `initEffectsEngine()` and popover event handlers in `src/main.ts`.

### Phase 4 — Verification & Release Prep
1. Run `npm run build` (`tsc && vite build`) locally to verify zero TypeScript strict errors and clean Vite bundle.
2. Verify in `npm run dev` / preview that:
   - Switching all 5 themes, 6 accents, and 8 effects persists across reload.
   - `Guardrail` switcher (`Read | Safe | Auto`) dynamically updates `.ambient-seal-strip` color.
   - Local Agent streaming activates and deactivates the Composer Energy Beam cleanly.
   - `prefers-reduced-motion: reduce` disables all continuous animations and 3D tilt.
3. Bump version to `0.2.0` (`package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`), commit, push to `origin/main`, and trigger GitHub Actions **Release Windows (NSIS + Portable)** for remote compilation.
