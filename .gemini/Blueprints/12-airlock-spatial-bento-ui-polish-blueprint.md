# Blueprint 12 — Airlock Spatial Bento UI Polish (De-Boxed Modern Studio)

> **Status:** Proposed Design (Ready for Approval & Implementation)  
> **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
> **Scope:** Pure CSS & Design Token refinement (zero HTML ID/JS breaking changes)  
> **Design Basis:** `frontend-design`, `ui-ux-pro-max`, and `design-system` guidelines + live screenshot audit (`Live Monitor` & `MCP Bridge`)

---

## 1. Visual Diagnosis (Why It Currently Feels "Boxy / Kotak-Kotak")

1. **Accidental Focus Rectangle on Page Headings:** `switchTab()` moves focus to `<h1 tabindex="-1">` (`Live Monitor`, `MCP Bridge & Security`), which matches `[tabindex]:focus-visible` and draws a stark white border box around every view title.
2. **Rigid Edge-to-Edge Hairline Walls:**
   - **Live Monitor:** Full-bleed horizontal rules chop the header, telemetry band, table, and bottom split; vertical sticks chop `Server | Tunnel | Seal | Workspace` and split `Background Command Jobs | Active LSP Servers` like a wireframe grid.
   - **MCP Bridge:** A full-height `1px` vertical line divides `Embedded MCP Server` and `Remote Tunnel Exposure`, sitting directly under a full-width horizontal sub-tab divider.
   - **Diff & Audit:** A hard full-height vertical wall splits the audit list and diff inspector with zero breathing room.
3. **Nested Box-in-Box Chrome:** `.signal-conduit-bar` wraps boxed nodes, and sub-tabs sit on a flat 2015-style bottom border instead of modern tonal pill grouping.

---

## 2. Design Direction — *Spatial Bento Studio*

Shift from **flat hairline grid divisions** to **floating tonal Bento surfaces** separated by deliberate whitespace (`12px–16px` gaps), generous concentric radii (`12px–14px`), and subtle top-rim specular depth (`inset 0 1px 0 rgba(255, 255, 255, 0.055)`), while keeping every pixel compatible with all 5 themes, 6 accents, and 6 modular effects.

### Key Architectural Upgrades

1. **Programmatic Focus Hygiene (`01-base-shell.css`):**
   - Add `[tabindex="-1"]:focus, [tabindex="-1"]:focus-visible { outline: none; }` so screen-reader/keyboard focus transitions remain intact without boxing page `<h1>` titles.
   - Keep crisp keyboard `:focus-visible` rings on all interactive buttons, links, inputs, and selects, upgraded with a soft tonal halo (`box-shadow: 0 0 0 2px var(--accent-tint)`).

2. **Floating Segmented Pill Sub-Tabs (`02-surfaces-controls.css`):**
   - Replace the full-bleed underlined `.subtab-bar` (`border-bottom: 1px solid ...`) with an inline floating segmented pill track (`margin: 0 20px 4px`, `padding: 3px`, `border-radius: 10px`, `background: color-mix(in oklab, var(--bg-rail) 82%, transparent)`, `border: 1px solid var(--border-subtle)`).
   - Active sub-tab elevates as a clean rounded pill (`background: var(--bg-elevated)`, `border-radius: 7px`, subtle `box-shadow` and `color: var(--text-primary)`).

3. **Live Monitor — Floating Bento Telemetry (`04-telemetry-views.css`):**
   - **Telemetry Band:** Remove full-bleed top/bottom border walls; float `.monitor-telemetry-band` as a rounded Bento card (`margin: 4px 20px 0`, `border-radius: 14px`, `padding: 14px 18px`) with 4 borderless metric tiles (`border-left: 0`, subtle tonal background pill on hover) and a cleanly separated sparkline panel (soft vertical spacer, no hard line).
   - **HTTP Traffic Stream:** Give `.monitor-traffic-wrap` a crisp `14px` radius, subtle elevated header (`backdrop-filter`), and softer row dividers (`color-mix(in oklab, var(--border-subtle) 55%, transparent)`).
   - **Bottom Split:** Remove `.monitor-bottom-split` top wall and `.monitor-subpanel-bordered` vertical wall; replace with `gap: 14px; padding: 0 20px 18px 20px;` where `Background Command Jobs` and `Active LSP Servers` sit as two independent floating Bento cards (`border-radius: 14px`, `background: color-mix(in oklab, var(--bg-elevated) 52%, var(--bg-rail))`, `border: 1px solid var(--border-subtle)`).

4. **MCP Bridge & Hub & Tools — De-Boxed 2-Column Bento (`04-telemetry-views.css`):**
   - **Signal Conduit:** Soften `.signal-conduit-bar` (`border-radius: 14px`, subtle gradient tint, `padding: 10px 14px`) with borderless resting `.conduit-node` items that softly lift on hover.
   - **Bridge Split Grid:** Replace the vertical divider wall (`.split-col-bordered`) with `gap: 16px; padding: 14px 20px 20px 20px;`, turning each `.split-col` into a floating rounded studio card (`border-radius: 14px`, `padding: 18px 20px`, `background: color-mix(in oklab, var(--bg-elevated) 50%, var(--bg-rail))`, `border: 1px solid var(--border-subtle)`).
   - **Subpanel Sections (Security, WebMCP, OAuth, Skills, Plugins):** Float `.subpanel-section` as a clean `14px` rounded Bento surface (`margin: 14px 20px 20px 20px; padding: 18px 20px;`).

5. **Diff & Audit — Floating 2-Pane Workbench (`04-telemetry-views.css`):**
   - Give `.audit-layout` `gap: 12px; padding: 12px 16px;` and turn `.audit-list-pane` + `.diff-pane` into two cleanly rounded (`14px`) floating panes with `border: 1px solid var(--border-subtle)` instead of a hard full-height vertical seam.

6. **Control & Input Micro-Polish (`02-surfaces-controls.css`, `01-base-shell.css`):**
   - Increase concentric radii slightly (`--radius-xl: 14px`, `--radius-lg: 11px`, `--radius-md: 8px`) for a more contemporary desktop feel (Raycast / Linear / Arc polish).
   - Soften sidebar `+ New Chat` button and active nav pill with subtle tonal depth instead of stark wireframe outlines.

---

## 3. Implementation Plan (Pure CSS, ~1 Turn)

1. `src/tokens.css` — Refine concentric radii (`--radius-xl: 14px`, `--radius-lg: 11px`, `--radius-md: 8px`) and add `--surface-bento` semantic surface token.
2. `src/styles/01-base-shell.css` — Fix `[tabindex="-1"]:focus` heading box bug, polish sidebar rail & `+ New Chat` tonal depth.
3. `src/styles/02-surfaces-controls.css` — Upgrade `.subtab-bar` to floating segmented pills and polish input/select/button resting borders & focus halos.
4. `src/styles/04-telemetry-views.css` — Convert Live Monitor, MCP Bridge, Hub & Tools, and Diff & Audit from rigid hairline grids into floating Spatial Bento cards.
5. Run `npm run build` (`tsc && vite build`) to confirm clean CSS bundle and zero regressions.
