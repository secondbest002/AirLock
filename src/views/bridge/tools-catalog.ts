import { switchTab } from "../../dom";
import type { BuiltinToolSummary, DashboardSnapshot } from "../../types";

export type HubToolFilter = "core" | "code" | "all" | `pack:${string}`;

let activeHubFilter: HubToolFilter = "core";
let showLegacyTools = false;
let hubSearchQuery = "";
let hubControlsBound = false;
let latestSnap: DashboardSnapshot | null = null;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function getBuiltinTools(snap: DashboardSnapshot): BuiltinToolSummary[] {
  return Array.isArray(snap.builtin_tools) ? snap.builtin_tools : [];
}

export function getCoreBuiltinTools(snap: DashboardSnapshot): BuiltinToolSummary[] {
  return getBuiltinTools(snap).filter((t) => t.owner_pack === "core");
}

export function getCodeBuiltinTools(snap: DashboardSnapshot): BuiltinToolSummary[] {
  return getBuiltinTools(snap).filter((t) => t.owner_pack === "code");
}

export function computeActiveWebMcpCount(snap: DashboardSnapshot): number {
  const tools = getBuiltinTools(snap);
  const isCompact = (snap.webmcp_default_profile ?? "compact") === "compact";
  const exposeSkills = snap.webmcp_expose_skills ?? true;
  if (tools.length === 0) {
    return isCompact
      ? 10 + (exposeSkills ? 3 : 0) + (snap.has_api_key ? 1 : 0)
      : snap.builtin_tools_count ?? 28;
  }
  if (!isCompact) {
    return tools.length;
  }
  return tools.filter((t) => {
    if (!t.in_compact) return false;
    if (t.is_skill_tool && !exposeSkills) return false;
    return true;
  }).length;
}

export function createToolCatalogItem(tool: BuiltinToolSummary): HTMLLIElement {
  const li = el("li", `tool-catalog-item${tool.legacy_of ? " is-legacy" : ""}`);
  if (tool.description) {
    li.title = tool.description;
  }

  const left = el("div", "tool-catalog-main");
  const code = el("code", undefined, tool.name);
  left.appendChild(code);

  if (tool.legacy_of) {
    left.appendChild(el("span", "tool-legacy-note", `→ ${tool.legacy_of}`));
  }

  const tag = el("span", "tool-catalog-tag", tool.short_tag);
  li.append(left, tag);
  return li;
}

export function renderToolCatalogList(
  container: HTMLElement,
  tools: BuiltinToolSummary[],
  emptyText: string
): void {
  container.replaceChildren();
  if (tools.length === 0) {
    container.appendChild(el("li", "tool-catalog-empty", emptyText));
    return;
  }
  const frag = document.createDocumentFragment();
  for (const tool of tools) {
    frag.appendChild(createToolCatalogItem(tool));
  }
  container.appendChild(frag);
}

export function syncSimulatorToolSelect(snap: DashboardSnapshot): void {
  const select = document.getElementById("sim-tool-select") as HTMLSelectElement | null;
  if (!select) return;
  const tools = getBuiltinTools(snap);
  if (tools.length === 0) return;

  const prevValue = select.value;
  const coreTools = tools.filter((t) => t.owner_pack === "core");
  const codeTools = tools.filter((t) => t.owner_pack === "code");

  const frag = document.createDocumentFragment();
  const appendGroup = (label: string, list: BuiltinToolSummary[]) => {
    if (list.length === 0) return;
    const group = document.createElement("optgroup");
    group.label = label;
    for (const t of list) {
      const opt = document.createElement("option");
      opt.value = t.name;
      opt.textContent = t.legacy_of ? `${t.name} (full)` : t.name;
      group.appendChild(opt);
    }
    frag.appendChild(group);
  };

  appendGroup("Core Platform", coreTools);
  appendGroup("CodeAir Pack", codeTools);

  select.replaceChildren(frag);
  if (prevValue && tools.some((t) => t.name === prevValue)) {
    select.value = prevValue;
  }
}

function bindHubToolControls(): void {
  if (hubControlsBound) return;
  const filterWrap = document.getElementById("hub-tools-filter-bar");
  if (!filterWrap) return;
  hubControlsBound = true;

  filterWrap.addEventListener("click", (event) => {
    const btn = (event.target as HTMLElement | null)?.closest<HTMLButtonElement>(
      "[data-hub-tool-filter]"
    );
    if (!btn) return;
    const next = btn.dataset.hubToolFilter as HubToolFilter | undefined;
    if (!next) return;
    activeHubFilter = next;
    if (latestSnap) {
      renderHubBuiltinTools(latestSnap);
    }
  });

  const legacyToggle = document.getElementById("hub-tools-legacy-toggle") as HTMLInputElement | null;
  legacyToggle?.addEventListener("change", () => {
    showLegacyTools = legacyToggle.checked;
    if (latestSnap) {
      renderHubBuiltinTools(latestSnap);
    }
  });

  const searchInput = document.getElementById("hub-tools-search-input") as HTMLInputElement | null;
  searchInput?.addEventListener("input", () => {
    hubSearchQuery = searchInput.value.trim().toLowerCase();
    if (latestSnap) {
      renderHubBuiltinTools(latestSnap);
    }
  });

  document.getElementById("btn-hub-open-codeair-tools")?.addEventListener("click", () => {
    if (activeHubFilter.startsWith("pack:")) {
      switchTab(activeHubFilter);
      return;
    }
    switchTab("codeair");
    window.dispatchEvent(new CustomEvent("airlock:codeair-subtab", { detail: { subtab: "tools" } }));
  });
}

function getInstalledPackFilters(snap: DashboardSnapshot): Array<{
  key: HubToolFilter;
  pluginId: string;
  label: string;
  toolsCount: number;
  downstreams: Array<{ name: string; tools_count: number; status: string }>;
}> {
  const plugins = (snap.plugins ?? []).filter(
    (p) => p.enabled && Boolean(p.has_ui) && p.id !== "codeair"
  );
  const downstreams = snap.downstream_mcps ?? [];
  return plugins.map((plugin) => {
    const matched = downstreams.filter((d) => d.plugin_id === plugin.id);
    const toolsCount = matched.reduce((acc, d) => acc + (d.tools_count ?? 0), 0);
    return {
      key: `pack:${plugin.id}` as HubToolFilter,
      pluginId: plugin.id,
      label: plugin.ui_title || plugin.pack_display_name || plugin.name || plugin.id,
      toolsCount,
      downstreams: matched.map((d) => ({
        name: d.name,
        tools_count: d.tools_count ?? 0,
        status: d.status ?? "idle",
      })),
    };
  });
}

function makeFilterIconSvg(key: HubToolFilter, label: string): SVGSVGElement | null {
  const ns = "http://www.w3.org/2000/svg";
  const lower = `${key} ${label}`.toLowerCase();
  if (key === "all") return null;

  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "filter-btn-icon");
  svg.setAttribute("width", "13");
  svg.setAttribute("height", "13");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");

  if (key === "core") {
    const p1 = document.createElementNS(ns, "path");
    p1.setAttribute("d", "M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z");
    const p2 = document.createElementNS(ns, "path");
    p2.setAttribute("d", "m3.3 7 8.7 5 8.7-5");
    const p3 = document.createElementNS(ns, "path");
    p3.setAttribute("d", "M12 22V12");
    svg.append(p1, p2, p3);
    return svg;
  }

  if (key === "code") {
    const p1 = document.createElementNS(ns, "polyline");
    p1.setAttribute("points", "16 18 22 12 16 6");
    const p2 = document.createElementNS(ns, "polyline");
    p2.setAttribute("points", "8 6 2 12 8 18");
    svg.append(p1, p2);
    return svg;
  }

  if (lower.includes("notebook")) {
    const p1 = document.createElementNS(ns, "path");
    p1.setAttribute("d", "M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z");
    const p2 = document.createElementNS(ns, "path");
    p2.setAttribute("d", "M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z");
    svg.append(p1, p2);
    return svg;
  }

  if (lower.includes("image")) {
    const r = document.createElementNS(ns, "rect");
    r.setAttribute("x", "3");
    r.setAttribute("y", "3");
    r.setAttribute("width", "18");
    r.setAttribute("height", "18");
    r.setAttribute("rx", "2");
    const c = document.createElementNS(ns, "circle");
    c.setAttribute("cx", "9");
    c.setAttribute("cy", "9");
    c.setAttribute("r", "2");
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", "m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21");
    svg.append(r, c, p);
    return svg;
  }

  const r1 = document.createElementNS(ns, "rect");
  r1.setAttribute("x", "3");
  r1.setAttribute("y", "3");
  r1.setAttribute("width", "7");
  r1.setAttribute("height", "7");
  r1.setAttribute("rx", "1.5");
  const r2 = document.createElementNS(ns, "rect");
  r2.setAttribute("x", "14");
  r2.setAttribute("y", "3");
  r2.setAttribute("width", "7");
  r2.setAttribute("height", "7");
  r2.setAttribute("rx", "1.5");
  const r3 = document.createElementNS(ns, "rect");
  r3.setAttribute("x", "3");
  r3.setAttribute("y", "14");
  r3.setAttribute("width", "7");
  r3.setAttribute("height", "7");
  r3.setAttribute("rx", "1.5");
  const r4 = document.createElementNS(ns, "rect");
  r4.setAttribute("x", "14");
  r4.setAttribute("y", "14");
  r4.setAttribute("width", "7");
  r4.setAttribute("height", "7");
  r4.setAttribute("rx", "1.5");
  svg.append(r1, r2, r3, r4);
  return svg;
}

function makeFilterButton(
  key: HubToolFilter,
  label: string,
  count: number,
  isActive: boolean
): HTMLButtonElement {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = `filter-btn${isActive ? " active" : ""}`;
  btn.dataset.hubToolFilter = key;
  btn.setAttribute("aria-pressed", isActive ? "true" : "false");
  btn.title = `${label} (${count})`;

  const icon = makeFilterIconSvg(key, label);
  if (icon) btn.appendChild(icon);
  btn.appendChild(el("span", "filter-btn-label", label));
  return btn;
}

export function renderHubBuiltinTools(snap: DashboardSnapshot): void {
  latestSnap = snap;
  bindHubToolControls();
  syncSimulatorToolSelect(snap);

  const allTools = getBuiltinTools(snap);
  const coreTools = allTools.filter((t) => t.owner_pack === "core");
  const codeTools = allTools.filter((t) => t.owner_pack === "code");
  const installedPacks = getInstalledPackFilters(snap);

  if (
    activeHubFilter.startsWith("pack:") &&
    !installedPacks.some((p) => p.key === activeHubFilter)
  ) {
    activeHubFilter = "core";
  }

  const heading = document.getElementById("active-tools-heading");
  const desc = document.getElementById("active-tools-desc");
  const grid = document.getElementById("hub-builtin-tools-grid");
  const filterBar = document.getElementById("hub-tools-filter-bar");
  const openCodeAirBtn = document.getElementById("btn-hub-open-codeair-tools");
  const legacyWrap = document.getElementById("hub-tools-legacy-wrap");

  const packToolsTotal = installedPacks.reduce((acc, p) => acc + p.toolsCount, 0);
  const combinedTotal = allTools.length + packToolsTotal;

  if (filterBar) {
    const frag = document.createDocumentFragment();
    frag.appendChild(makeFilterButton("all", "All", combinedTotal, activeHubFilter === "all"));
    frag.appendChild(makeFilterButton("core", "Core", coreTools.length, activeHubFilter === "core"));
    frag.appendChild(makeFilterButton("code", "CodeAir", codeTools.length, activeHubFilter === "code"));
    for (const pack of installedPacks) {
      frag.appendChild(
        makeFilterButton(pack.key, pack.label, pack.toolsCount, activeHubFilter === pack.key)
      );
    }
    filterBar.replaceChildren(frag);
  }

  const activePack = installedPacks.find((p) => p.key === activeHubFilter) ?? null;

  if (activePack) {
    if (legacyWrap) legacyWrap.hidden = true;
    if (openCodeAirBtn) {
      openCodeAirBtn.hidden = false;
      openCodeAirBtn.textContent = `Open in ${activePack.label} →`;
    }
    if (heading) {
      heading.textContent = `${activePack.label} Pack Tools (${activePack.toolsCount})`;
    }
    if (desc) {
      desc.textContent = `Downstream MCP servers and tools owned by the ${activePack.label} AirPack. Core Platform tools are inherited automatically.`;
    }
    if (grid) {
      grid.replaceChildren();
      const filteredDownstreams = hubSearchQuery
        ? activePack.downstreams.filter(
            (d) =>
              d.name.toLowerCase().includes(hubSearchQuery) ||
              d.status.toLowerCase().includes(hubSearchQuery)
          )
        : activePack.downstreams;

      if (filteredDownstreams.length === 0) {
        grid.appendChild(
          el(
            "li",
            "tool-catalog-empty",
            hubSearchQuery
              ? `No ${activePack.label} tools matched "${hubSearchQuery}".`
              : `No active downstream MCP servers reported for ${activePack.label} yet.`
          )
        );
      } else {
        const frag = document.createDocumentFragment();
        for (const ds of filteredDownstreams) {
          const li = el("li", "tool-catalog-item");
          const left = el("div", "tool-catalog-main");
          left.appendChild(el("code", undefined, ds.name));
          const tag = el("span", "tool-catalog-tag", `${ds.tools_count} tools · ${ds.status}`);
          li.append(left, tag);
          frag.appendChild(li);
        }
        grid.appendChild(frag);
      }
    }
    return;
  }

  const scoped =
    activeHubFilter === "core"
      ? coreTools
      : activeHubFilter === "code"
        ? codeTools
        : allTools;

  const hasLegacyInScope = scoped.some((t) => Boolean(t.legacy_of));
  if (legacyWrap) {
    legacyWrap.hidden = !hasLegacyInScope;
  }
  const legacyToggle = document.getElementById("hub-tools-legacy-toggle") as HTMLInputElement | null;
  if (legacyToggle) {
    legacyToggle.checked = showLegacyTools;
  }

  const withoutLegacy =
    hasLegacyInScope && !showLegacyTools
      ? scoped.filter((t) => !t.legacy_of)
      : scoped;

  const visible = hubSearchQuery
    ? withoutLegacy.filter(
        (t) =>
          t.name.toLowerCase().includes(hubSearchQuery) ||
          (t.short_tag ?? "").toLowerCase().includes(hubSearchQuery) ||
          (t.description ?? "").toLowerCase().includes(hubSearchQuery)
      )
    : withoutLegacy;

  if (openCodeAirBtn) {
    openCodeAirBtn.hidden = activeHubFilter !== "code";
    openCodeAirBtn.textContent = "Open in CodeAir →";
  }

  if (heading) {
    const profileLabel =
      (snap.webmcp_default_profile ?? "compact") === "compact" ? "Compact" : "Full";
    if (activeHubFilter === "core") {
      heading.textContent = `Core Platform Tools (${visible.length})`;
    } else if (activeHubFilter === "code") {
      heading.textContent = `CodeAir Pack Tools (${visible.length} of ${codeTools.length})`;
    } else {
      heading.textContent = `All Built-In Tools (${visible.length} of ${allTools.length} · ${profileLabel})`;
    }
  }

  if (desc) {
    if (activeHubFilter === "core") {
      desc.textContent =
        "Cross-pack AirLock Host tools shared across Core, CodeAir, and installed AirPacks (workspaces, handoffs, skills, memory, discovery).";
    } else if (activeHubFilter === "code") {
      desc.textContent =
        "Software engineering tools owned by CodeAir (?pack=code). Granular Full-profile tools are hidden unless 'Show Legacy' is enabled.";
    } else {
      desc.textContent =
        "Combined audit view of Core Platform, CodeAir, and installed AirPack tools.";
    }
  }

  if (grid) {
    renderToolCatalogList(
      grid,
      visible,
      hubSearchQuery
        ? `No tools matched "${hubSearchQuery}".`
        : "No built-in tools matched the active filter."
    );
  }
}

export function resetHubToolsCatalogStateForTest(): void {
  activeHubFilter = "core";
  showLegacyTools = false;
  hubSearchQuery = "";
  hubControlsBound = false;
  latestSnap = null;
}
