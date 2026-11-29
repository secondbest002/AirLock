# Blueprint 13 — Airlock Deep UI Polish & Studio Micro-Craft (v0.2.0 Final Pass)

> **Status:** Proposed Design (Ready for Approval & Implementation)  
> **Target Workspace:** `@tauri-mcp-hub` (`D:\tauri-mcp-hub`)  
> **Predecessors:** Blueprint 11 (`11-airlock-visual-effects-theme-lab-blueprint.md`) & Blueprint 12 (`12-airlock-spatial-bento-ui-polish-blueprint.md`)  
> **Scope:** Pure CSS & Design Token refinement (zero HTML ID/JS breaking changes, zero Local Agent prompt behavior changes)  
> **Design Basis:** `frontend-design`, `ui-ux-pro-max`, and `design-system` guidelines + full 5-stylesheet live audit (`src/tokens.css`, `01-base-shell.css`–`05-overlays-modals.css`)

---

## 1. Live Codebase Audit — Remaining Visual & Ergonomic Gaps

After Blueprint 11 (5 themes, 6 accents, 6 modular `fx-*` effects) and Blueprint 12 (Spatial Bento cards on Live Monitor & MCP Bridge + 5 micro-craft upgrades), a full audit of `src/styles/*.css` revealed **6 concrete polish gaps** that keep the remaining views slightly behind Live Monitor and MCP Bridge in visual cohesion:

1. **Un-Bento'd Hub & Tools Workbench (`04-telemetry-views.css:221-252`, `909-926`):**
   - `.hub-aggregator-wrap` and `.hub-simulator-workbench` are still separated by a flat full-bleed wall (`border-top: 1px solid var(--border-subtle)`) instead of floating `14px` Bento surfaces.
   - `.plugin-source-tabs` and `.skill-filter-group` still render as loose standalone buttons rather than a compact segmented pill track matching `.subtab-bar`.
2. **Local Agent Studio Transcript & Markdown Rhythm (`03-agent-studio.css:228-605`, `939-975`):**
   - `.msg-card.msg-user` uses flat `var(--bg-elevated)` with no subtle accent anchoring, making user prompts blend into tool cards on long transcripts.
   - `.md-heading` (`line 471`) lacks display tracking (`-0.015em`) and breathing room; `.md-quote` (`line 488`) has sharp square right corners; `.md-inline-code` (`line 496`) lacks a hairline border (low separation on `frosted`/`noir` themes); `.md-code-block` (`line 505`) lacks recessed depth; `.md-table tbody tr` lacks hover row tracking.
   - `.thought-box` (`line 341`) and `.tool-step-card` (`line 400`) lack an open-state border highlight and animated disclosure indicator.
   - `.agent-drawer` (`line 940`) and `.artifacts-panel` (`05-overlays-modals.css:161-237`) still use legacy flat rail edges and bottom-underlined `.art-tab` strips instead of pill tabs and Bento cards.
3. **Diff & Audit Code-Review Ergonomics (`04-telemetry-views.css:571-905`):**
   - `.audit-item.selected` (`line 682`) uses `border-left: 2px solid var(--accent)` rather than the inset `3px` glowing accent bar established in the left sidebar (`01-base-shell.css`).
   - `.diff-pane-header` (`line 571`) uses flat `var(--bg-rail)` instead of an elevated translucent studio header.
   - `.diff-viewer` (`line 818`) lacks a subtle line-number gutter divider on `.diff-ln` and soft line hover highlighting on `.diff-line` / `.diff-split-cell`, reducing scan speed in wide diffs.
4. **Overlays, `<dialog>` Modals, Command Palette & Toasts (`05-overlays-modals.css:4-48`, `481-633`, `02-surfaces-controls.css:467-509`):**
   - `.workspace-dropdown` (`05-overlays-modals.css:4`) lacks `backdrop-filter` blur and uses `--radius-lg` instead of concentric `--radius-xl`.
   - `.modal-dialog` (`05-overlays-modals.css:481-538`) lacks a top specular rim and smooth `@starting-style` scale-in entrance (only the backdrop transitions).
   - `.palette-item.selected` (`05-overlays-modals.css:611`) uses plain `--bg-elevated` instead of accent-tinted selection, and `.palette-hint` (`line 622`) renders as bare muted text instead of crisp `<kbd>`-style shortcut chips.
   - `.toast-item` (`02-surfaces-controls.css:478`) lacks translucent blur and specular top rim.
5. **Hardcoded Color Token Violation (`02-surfaces-controls.css:294`):**
   - `.btn-secondary:hover:not(:disabled)` uses hardcoded `background: #222630;`, which causes an abrupt slate flash on `frosted`, `liquid`, and `noir` themes instead of adapting via semantic tokens.
6. **Passive Toggle Switches (`02-surfaces-controls.css:385-460`):**
   - `.toggle-row` uses flat `var(--bg-rail)` and does not visually respond when its child `.tactile-switch` is `:checked` (easily solved with native CSS `:has(.tactile-switch:checked)` and zero JS).

---

## 2. Design Direction — *Cohesive Precision Studio (Final Polish Pass)*

Extend Blueprint 12's **Spatial Bento Studio** language uniformly to every secondary view, inspector drawer, modal, and markdown element—maintaining strict restraint (no 3D tilt, no top-window seal strip, no decorative clutter) and 100% compatibility across all **5 themes** (`obsidian`, `frosted`, `cyber`, `liquid`, `noir`), **6 accents** (`amber`, `mint`, `cyan`, `rose`, `blue`, `mono`), and **6 `fx-*` effects**.

### Pillar A — Design Token Hygiene & Semantic Hover (`src/tokens.css`, `02-surfaces-controls.css`)
- **Add semantic hover & recessed surface tokens in `src/tokens.css`:**
  - `--bg-elevated-hover: color-mix(in oklab, var(--bg-elevated) 86%, var(--text-primary) 7%);`
  - `--shadow-recessed: inset 0 2px 6px rgba(0, 0, 0, 0.28);`
  - `--rim-specular: inset 0 1px 0 rgba(255, 255, 255, 0.06);`
- **Replace hardcoded hex in `02-surfaces-controls.css:294`:**
  - `.btn-secondary:hover:not(:disabled)` → `background: var(--bg-elevated-hover);`
- **Upgrade `.toggle-row` & `.tactile-switch` (`02-surfaces-controls.css:392-460`):**
  - `.toggle-row`: `background: color-mix(in oklab, var(--bg-surface) 74%, var(--bg-rail)); border-color: var(--border-soft);`
  - `.toggle-row:has(.tactile-switch:checked)`: `border-color: color-mix(in oklab, var(--accent) 30%, var(--border-soft)); background: color-mix(in oklab, var(--accent) 5%, var(--bg-surface));`
  - `.tactile-switch:checked::after`: add soft accent halo `box-shadow: 0 0 8px color-mix(in oklab, var(--accent) 50%, transparent);`
- **Upgrade `.toast-item` (`02-surfaces-controls.css:478-492`):**
  - Add `background: var(--bg-glass-elevated); backdrop-filter: blur(14px); border-color: var(--border-soft); box-shadow: var(--shadow-elevated), var(--rim-specular);`

### Pillar B — Hub & Tools Spatial Bento Parity (`04-telemetry-views.css`)
- **De-box Hub & Tools (`lines 221-252`):**
  - Convert `.hub-aggregator-wrap` and `.hub-simulator-workbench` into floating Bento cards (`margin: 12px 20px 0 20px; padding: 16px 20px; border-radius: var(--radius-xl); background: var(--surface-bento); border: 1px solid var(--border-soft); box-shadow: var(--shadow-card);`, with `margin-bottom: 20px` on `.hub-simulator-workbench` and removing `border-top: 1px solid var(--border-subtle)`).
  - Give `.mono-pre` (`line 254`) recessed depth (`border-color: var(--border-soft); box-shadow: var(--shadow-recessed);`).
- **Unified Segmented Filter Tracks (`lines 909-926`):**
  - Wrap `.plugin-source-tabs` and `.skill-filter-group` in a subtle recessed pill track:
    `padding: 3px; border-radius: var(--radius-lg); background: color-mix(in oklab, var(--bg-code) 78%, var(--bg-rail)); border: 1px solid var(--border-soft); gap: 2px;`
  - Inside these tracks, `.btn` gets `border-color: transparent; background: transparent;` at rest and `.btn.active` elevates with `background: var(--bg-elevated); border-color: var(--border-default); color: var(--text-primary); box-shadow: var(--shadow-card);`.

### Pillar C — Local Agent Studio Bubbles, Markdown & Side Panels (`03-agent-studio.css`, `05-overlays-modals.css`)
- **User Prompt Anchor (`03-agent-studio.css:270-275`):**
  - `.msg-card.msg-user`: `padding: 12px 16px; border-radius: var(--radius-xl); background: color-mix(in oklab, var(--accent) 7%, var(--bg-elevated)); border: 1px solid color-mix(in oklab, var(--accent) 22%, var(--border-soft)); box-shadow: var(--shadow-card);`
- **Launchpad Tactile Hover (`03-agent-studio.css:228-248`):**
  - Add `transform` transition and hover lift (`transform: translateY(-1px); box-shadow: var(--shadow-card); border-color: var(--accent-border);`) guarded by `@media (prefers-reduced-motion: no-preference)`.
- **Markdown Prose & Code Craft (`03-agent-studio.css:463-605`):**
  - `.md-heading`: `margin: 14px 0 6px 0; letter-spacing: -0.015em; line-height: 1.3;`
  - `.md-quote`: `margin: 8px 0; padding: 7px 12px; border-left: 3px solid var(--accent); border-radius: 0 var(--radius-md) var(--radius-md) 0;`
  - `.md-inline-code`: add `border: 1px solid var(--border-soft); padding: 1px 6px;`
  - `.md-code-block`: `border-color: var(--border-soft); box-shadow: var(--shadow-recessed);` and `.md-code-hdr` elevated tint `background: color-mix(in oklab, var(--bg-elevated) 72%, var(--bg-rail));`.
  - `.md-table-wrap`: `border-color: var(--border-soft); border-radius: var(--radius-lg);` + `.md-table tbody tr:hover td { background: color-mix(in oklab, var(--bg-elevated) 55%, transparent); }`.
- **Reasoning & Tool Disclosure Polish (`03-agent-studio.css:341-458`):**
  - `.thought-box`: `background: color-mix(in oklab, var(--bg-rail) 84%, var(--bg-surface)); border-color: var(--border-soft); border-radius: var(--radius-lg);` + `[open]` border highlight (`border-color: var(--border-default)`).
  - `.thought-accordion.is-streaming .thought-pulse-dot`: gentle opacity/scale pulse under `prefers-reduced-motion: no-preference`.
  - `.tool-step-card[open]`: `border-color: var(--accent-border); background: color-mix(in oklab, var(--bg-elevated) 75%, var(--bg-rail));`
- **Docked Artifacts Panel & Agent Config Drawer (`05-overlays-modals.css:161-289`, `03-agent-studio.css:940-975`):**
  - `.art-tablist`: replace bottom-underline `.art-tab[aria-selected="true"]::after` with compact pill tabs (`padding: 6px 10px; gap: 4px;`) where `[aria-selected="true"]` uses `background: var(--bg-elevated); border-radius: var(--radius-md); color: var(--text-primary); box-shadow: var(--shadow-card);`.
  - `.art-md-body`: `border-color: var(--border-soft); border-radius: var(--radius-lg); box-shadow: var(--shadow-recessed);`
  - `.agent-drawer > .card`: `border-radius: var(--radius-xl); background: var(--surface-bento); border-color: var(--border-soft); box-shadow: var(--shadow-card);`

### Pillar D — Diff & Audit Workbench Ergonomics (`04-telemetry-views.css`)
- **Sidebar-Consistent Active Audit Indicator (`lines 642-686`):**
  - Give `.audit-item` `border-left: 1px solid transparent;` and add `.audit-item.selected::before` (`3px` glowing accent pill bar matching `.nav-item.active::before` in `01-base-shell.css`), with `.audit-item.selected` using `background: color-mix(in oklab, var(--accent) 9%, var(--bg-elevated)); border-color: color-mix(in oklab, var(--accent) 26%, var(--border-soft));`.
- **Diff Pane Studio Header & Line Legibility (`lines 571-580`, `818-905`):**
  - `.diff-pane-header`: `background: color-mix(in oklab, var(--bg-elevated) 65%, var(--bg-rail)); border-bottom-color: var(--border-soft);`
  - `.diff-ln`: add subtle right gutter border `border-right: 1px solid color-mix(in oklab, var(--border-subtle) 55%, transparent); margin-right: 4px; opacity: 0.78;`
  - `.diff-line:hover`, `.diff-split-cell:hover`: subtle row highlight `background: color-mix(in oklab, var(--text-primary) 4%, transparent);` (preserving stronger tint on `.diff-add:hover` and `.diff-del:hover`).
  - `.diff-hunk`: add crisp top/bottom hairline `border-top: 1px solid color-mix(in oklab, var(--accent) 18%, transparent); border-bottom: 1px solid color-mix(in oklab, var(--accent) 18%, transparent); font-weight: 500;`.

### Pillar E — Top-Layer Modals, Command Palette & Workspace Popover (`05-overlays-modals.css`)
- **Workspace Popover (`lines 4-48`):**
  - `.workspace-dropdown`: `border-radius: var(--radius-xl); backdrop-filter: blur(18px) saturate(135%); border-color: var(--border-soft); box-shadow: var(--shadow-elevated), var(--rim-specular);`
  - `.ws-mounted-card`: `border-radius: var(--radius-lg); transition: border-color var(--dur-fast) ease, background-color var(--dur-fast) ease;` + subtle hover border highlight.
- **Native `<dialog>` Entrance & Rim (`lines 460-538`):**
  - `.modal-dialog`: concentric `border-radius: 16px`, specular rim `box-shadow: var(--shadow-elevated), var(--rim-specular);`, and smooth `@starting-style` scale+fade (`transform: translateY(6px) scale(0.98)` → `translateY(0) scale(1)`), with `prefers-reduced-motion: reduce` fallback to opacity-only.
  - `.modal-header` & `.modal-footer`: align background tint (`color-mix(in oklab, var(--bg-elevated) 55%, var(--bg-rail))`) and `--border-soft` dividers.
- **Command Palette Polish (`lines 581-633`):**
  - `.palette-item.selected`: `background: var(--accent-tint); border-color: var(--accent-border);`
  - `.palette-hint`: style as crisp `<kbd>` keycaps (`padding: 2px 6px; border-radius: var(--radius-sm); background: var(--bg-code); border: 1px solid var(--border-soft); font-size: 10.5px;`).

---

## 3. Phased Implementation Plan (Atomic Surgical Edits)

All changes can be applied cleanly in **2 batched `multi_surgical_edit` passes** with zero HTML or TypeScript changes:

| Pass | Target Files | Scope |
| :--- | :--- | :--- |
| **Pass 1** | `src/tokens.css`, `src/styles/02-surfaces-controls.css`, `src/styles/03-agent-studio.css` | Semantic `--bg-elevated-hover`/`--shadow-recessed`/`--rim-specular` tokens, fix `#222630` hex, `:has()` toggle rows, toast glass, user message anchor, markdown prose/code/tables, thought & tool-step polish, agent drawer Bento cards. |
| **Pass 2** | `src/styles/04-telemetry-views.css`, `src/styles/05-overlays-modals.css`, `design-system/airlock/MASTER.md` | Hub & Tools Bento cards + segmented filter tracks, Diff & Audit glowing indicator + gutter/hover ergonomics, Artifacts pill tabs, Workspace dropdown glass, `<dialog>` `@starting-style` entrance, Command Palette `<kbd>` chips, and design-system spec sync. |

---

## 4. Verification & Acceptance Criteria

1. **Build Gate (Mandatory):**
   ```powershell
   npm run build
   ```
   Must pass `tsc && vite build` with exit code `0` and zero CSS/TS warnings.
2. **Multi-Theme Visual Matrix Check:**
   - Switch across all 5 themes (`obsidian`, `frosted`, `cyber`, `liquid`, `noir`) and verify `.btn-secondary:hover`, `.msg-card.msg-user`, `.toggle-row:has(:checked)`, `.modal-dialog`, and `.diff-viewer` preserve WCAG AA text contrast and zero hardcoded dark-slate flashes.
   - Verify all 6 accents (`amber`, `mint`, `cyan`, `rose`, `blue`, `mono`) propagate cleanly to `.audit-item.selected::before`, `.palette-item.selected`, `.tactile-switch:checked`, and `.msg-card.msg-user`.
3. **Reduced-Motion & Focus Accessibility:**
   - Verify `@media (prefers-reduced-motion: reduce)` disables hover transforms, pulse animations, and modal scale motion.
   - Verify no focus-ring regressions on buttons, inputs, dialogs, or keyboard-navigated Command Palette items.
4. **Zero Behavioral Regression:**
   - Zero changes to HTML IDs, `src/dom.ts`, `src/views/agent.ts`, or Rust backend commands.
