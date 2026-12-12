import { switchTab } from "../../dom";
import type { BuiltinToolSummary, DashboardSnapshot } from "../../types";

export type HubToolFilter = "core" | "code" | "all";

let activeHubFilter: HubToolFilter = "core";
let showLegacyTools = false;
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

  const badges = el("div", "tool-catalog-badges");
  if (tool.in_compact) {
    badges.appendChild(el("span", "tool-pill tool-pill-compact", "Compact"));
  }
  if (tool.legacy_of) {
    badges.appendChild(el("span", "tool-pill tool-pill-legacy", `→ ${tool.legacy_of}`));
  }
  if (tool.read_only) {
    badges.appendChild(el("span", "tool-pill tool-pill-ro", "RO"));
  }
  left.appendChild(badges);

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

  document.getElementById("btn-hub-open-codeair-tools")?.addEventListener("click", () => {
    switchTab("codeair");
    window.dispatchEvent(new CustomEvent("airlock:codeair-subtab", { detail: { subtab: "tools" } }));
  });
}

export function renderHubBuiltinTools(snap: DashboardSnapshot): void {
  latestSnap = snap;
  bindHubToolControls();
  syncSimulatorToolSelect(snap);

  const allTools = getBuiltinTools(snap);
  const coreTools = allTools.filter((t) => t.owner_pack === "core");
  const codeTools = allTools.filter((t) => t.owner_pack === "code");

  const heading = document.getElementById("active-tools-heading");
  const desc = document.getElementById("active-tools-desc");
  const grid = document.getElementById("hub-builtin-tools-grid");
  const openCodeAirBtn = document.getElementById("btn-hub-open-codeair-tools");
  const legacyWrap = document.getElementById("hub-tools-legacy-wrap");

  // Update filter buttons active state & counts
  document
    .querySelectorAll<HTMLButtonElement>("#hub-tools-filter-bar [data-hub-tool-filter]")
    .forEach((btn) => {
      const key = btn.dataset.hubToolFilter as HubToolFilter | undefined;
      const isActive = key === activeHubFilter;
      btn.classList.toggle("active", isActive);
      btn.setAttribute("aria-pressed", isActive ? "true" : "false");
      if (key === "core") btn.textContent = `Core (${coreTools.length})`;
      if (key === "code") btn.textContent = `CodeAir (${codeTools.length})`;
      if (key === "all") btn.textContent = `All (${allTools.length})`;
    });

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

  const visible =
    hasLegacyInScope && !showLegacyTools
      ? scoped.filter((t) => !t.legacy_of)
      : scoped;

  if (openCodeAirBtn) {
    openCodeAirBtn.hidden = activeHubFilter !== "code";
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
        "Combined audit view of Core Platform and CodeAir built-in tools. Domain packs (e.g. NotebookAir) expose their own MCP tools inside their Apps tab.";
    }
  }

  if (grid) {
    renderToolCatalogList(
      grid,
      visible,
      "No built-in tools matched the active filter."
    );
  }
}

export function resetHubToolsCatalogStateForTest(): void {
  activeHubFilter = "core";
  showLegacyTools = false;
  hubControlsBound = false;
  latestSnap = null;
}
