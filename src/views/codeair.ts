import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { copyToClipboard, setToast, switchTab } from "../dom";
import type {
  AuditEntry,
  DashboardSnapshot,
  GuardrailMode,
  HandoffEnvelope,
  JobSummary,
  WorkspaceSummary,
} from "../types";
import { openCrossPackHandoffModal } from "./handoff-modal";
import { openJobLogsModal } from "./modals";
import {
  computeActiveWebMcpCount,
  getCodeBuiltinTools,
  getCoreBuiltinTools,
  renderToolCatalogList,
} from "./bridge/tools-catalog";

type CodeAirSubTab = "overview" | "workspaces" | "lsp" | "jobs" | "checkpoints";
type OverviewActivityFilter = "all" | "jobs" | "edits";
type WorkspacesFilter = "all" | "enabled";
type JobsFilter = "all" | "running" | "done" | "failed";

let initialized = false;
let activeSubTab: CodeAirSubTab = "overview";
let codeAirToolsDrawerOpen = false;
let overviewActivityFilter: OverviewActivityFilter = "all";
let workspacesSearchQuery = "";
let workspacesFilter: WorkspacesFilter = "all";
let lspSearchQuery = "";
let jobsFilter: JobsFilter = "all";
let selectedJobId: string | null = null;

let codeAirAbortController: AbortController | null = null;
let getSnapRef: (() => DashboardSnapshot | null) | null = null;
let onSnapshotRef: ((snap: DashboardSnapshot) => void) | null = null;
let onRefreshRef: (() => Promise<void>) | null = null;
let cachedHandoffs: HandoffEnvelope[] = [];

function createEl<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

function getActiveCodeWorkspace(snap: DashboardSnapshot): WorkspaceSummary | null {
  return snap.workspaces.find((w) => w.is_default) ?? snap.workspaces[0] ?? null;
}

function buildCodeAirWebMcpUrl(snap: DashboardSnapshot): string {
  const base =
    snap.tunnel_running && snap.tunnel_url
      ? snap.tunnel_url.replace(/\/+$/, "")
      : `http://127.0.0.1:${snap.server_port}`;
  return `${base}/pack/code/mcp`;
}

function isCodeAuditEntry(entry: AuditEntry): boolean {
  if (entry.pack_id) {
    return entry.pack_id === "code" || entry.pack_id === "handoff";
  }
  return !entry.tool_name.includes("__");
}

function createSegmentedControl<T extends string>(
  items: Array<{ value: T; label: string }>,
  activeValue: T,
  onChange: (next: T) => void,
  ariaLabel: string
): HTMLElement {
  const group = createEl("div", "codeair-seg-group");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", ariaLabel);
  for (const item of items) {
    const btn = createEl(
      "button",
      `codeair-seg-btn${item.value === activeValue ? " active" : ""}`,
      item.label
    );
    btn.type = "button";
    btn.setAttribute("aria-pressed", item.value === activeValue ? "true" : "false");
    btn.addEventListener("click", () => {
      if (item.value === activeValue) return;
      onChange(item.value);
    });
    group.appendChild(btn);
  }
  return group;
}

/* =================================================================
   HEADER TOOLS DRAWER (Parity with NotebookAir / pack-host)
   ================================================================= */

function renderCodeAirToolsDrawer(snap: DashboardSnapshot): void {
  const btn = document.getElementById("btn-codeair-tools") as HTMLButtonElement | null;
  const countBadge = document.getElementById("codeair-tools-count");
  const drawer = document.getElementById("codeair-tools-drawer");

  const codeTools = getCodeBuiltinTools(snap);
  const coreTools = getCoreBuiltinTools(snap);
  const primaryCodeTools = codeTools.filter((t) => !t.legacy_of);
  const legacyCodeTools = codeTools.filter((t) => Boolean(t.legacy_of));
  const isCompact = (snap.webmcp_default_profile ?? "compact") === "compact";
  const visibleCodeCount = isCompact ? primaryCodeTools.length : codeTools.length;
  const activeCount = computeActiveWebMcpCount(snap);

  if (countBadge) {
    countBadge.textContent = String(visibleCodeCount);
  }
  if (btn) {
    btn.setAttribute("aria-expanded", codeAirToolsDrawerOpen ? "true" : "false");
    btn.classList.toggle("active", codeAirToolsDrawerOpen);
  }
  if (!drawer) return;

  drawer.hidden = !codeAirToolsDrawerOpen;
  if (!codeAirToolsDrawerOpen) return;

  drawer.replaceChildren();

  const header = createEl("div", "pack-tools-drawer-hdr");
  const hTitle = createEl("strong", "", `CodeAir Active Tools (${primaryCodeTools.length})`);
  const hSub = createEl(
    "span",
    "mono-muted",
    `?pack=code · WebMCP Profile: ${isCompact ? "Compact" : "Full"} (${activeCount} active in schema)`
  );
  header.append(hTitle, hSub);
  drawer.appendChild(header);

  const sections = createEl("div", "pack-tools-drawer-sections");

  const primarySec = createEl("div", "pack-tools-section");
  const primaryList = createEl("ul", "builtin-tools-grid");
  renderToolCatalogList(
    primaryList,
    primaryCodeTools,
    "No CodeAir tools reported by backend yet."
  );
  primarySec.appendChild(primaryList);
  sections.appendChild(primarySec);

  if (legacyCodeTools.length > 0) {
    const legacyDetails = createEl("details", "codeair-drawer-details");
    if (!isCompact) {
      legacyDetails.open = true;
    }
    const legacySummary = createEl(
      "summary",
      "codeair-tools-summary",
      `Granular / Full-Profile Tools (${legacyCodeTools.length}) — superseded by unified tools in Compact mode`
    );
    const legacyList = createEl("ul", "builtin-tools-grid");
    renderToolCatalogList(legacyList, legacyCodeTools, "");
    legacyDetails.append(legacySummary, legacyList);
    sections.appendChild(legacyDetails);
  }

  if (coreTools.length > 0) {
    const coreDetails = createEl("details", "codeair-drawer-details");
    const coreSummary = createEl(
      "summary",
      "codeair-tools-summary",
      `Inherited Core Platform Tools (${coreTools.length}) — shared from AirLock Core`
    );
    const coreList = createEl("ul", "builtin-tools-grid");
    renderToolCatalogList(coreList, coreTools, "");
    coreDetails.append(coreSummary, coreList);
    sections.appendChild(coreDetails);
  }

  drawer.appendChild(sections);
}

/* =================================================================
   TAB 1: OVERVIEW
   ================================================================= */

function renderOverview(container: HTMLElement, snap: DashboardSnapshot): void {
  const activeWs = getActiveCodeWorkspace(snap);
  const enabledWsCount = snap.workspaces.filter((w) => w.enabled).length;
  const lspServers = snap.active_lsp_servers ?? [];
  const warmLspCount = lspServers.filter(
    (s) => s.status === "running" || s.status === "warm"
  ).length;
  const diagTotal = lspServers.reduce((acc, s) => acc + (s.diagnostics_count ?? 0), 0);
  const openDocsTotal = lspServers.reduce((acc, s) => acc + (s.open_docs_count ?? 0), 0);
  const jobs = snap.background_jobs ?? [];
  const runningJobs = jobs.filter((j) => j.status === "running").length;
  const completedJobs = jobs.filter((j) => j.status === "completed").length;

  // Top KPI Row (4 compact monochrome cards)
  const kpiGrid = createEl("div", "codeair-kpi-grid");

  // KPI 1: Active Workspace
  const kpiGit = createEl("div", "card codeair-kpi-card");
  const kpiGitHdr = createEl("div", "codeair-kpi-hdr");
  const wsDot = createEl(
    "span",
    `codeair-status-dot${enabledWsCount > 0 ? " is-active" : ""}`
  );
  kpiGitHdr.append(createEl("span", "codeair-kpi-label", "Active Workspace"), wsDot);
  kpiGit.append(
    kpiGitHdr,
    createEl("div", "codeair-kpi-val", activeWs ? `@${activeWs.alias}` : "No workspace"),
    createEl(
      "div",
      "codeair-kpi-sub",
      `${enabledWsCount} mounted · ${snap.git_branch ?? "detached"} · ${snap.guardrail_mode}`
    )
  );

  // KPI 2: LSP Intelligence
  const kpiLsp = createEl("div", "card codeair-kpi-card");
  const kpiLspHdr = createEl("div", "codeair-kpi-hdr");
  const langNames =
    lspServers.length > 0
      ? Array.from(new Set(lspServers.map((s) => s.lang_id)))
          .slice(0, 3)
          .join(" + ")
      : "On-demand";
  kpiLspHdr.append(
    createEl("span", "codeair-kpi-label", "LSP Intelligence"),
    createEl("span", "rail-pill", langNames)
  );
  kpiLsp.append(
    kpiLspHdr,
    createEl("div", "codeair-kpi-val", warmLspCount > 0 ? "Ready" : "Idle"),
    createEl(
      "div",
      "codeair-kpi-sub",
      `${openDocsTotal} open docs · ${diagTotal} diagnostics`
    )
  );

  // KPI 3: Running Jobs
  const kpiJobs = createEl("div", "card codeair-kpi-card");
  const kpiJobsHdr = createEl("div", "codeair-kpi-hdr");
  kpiJobsHdr.append(
    createEl("span", "codeair-kpi-label", "Running Jobs"),
    createEl("span", "rail-pill", `${completedJobs} completed`)
  );
  kpiJobs.append(
    kpiJobsHdr,
    createEl("div", "codeair-kpi-val", `${runningJobs} active`),
    createEl("div", "codeair-kpi-sub", "Background command jobs")
  );

  // KPI 4: Checkpoints & Savings
  const kpiCp = createEl("div", "card codeair-kpi-card");
  const kpiCpHdr = createEl("div", "codeair-kpi-hdr");
  kpiCpHdr.append(
    createEl("span", "codeair-kpi-label", "Checkpoints"),
    createEl("span", "rail-pill", ".airlock/HANDOFF.md")
  );
  kpiCp.append(
    kpiCpHdr,
    createEl("div", "codeair-kpi-val", `${snap.audit_logs.length} events`),
    createEl(
      "div",
      "codeair-kpi-sub",
      `${snap.metrics.tokens_saved_total.toLocaleString("en-US")} tokens saved`
    )
  );

  kpiGrid.append(kpiGit, kpiLsp, kpiJobs, kpiCp);
  container.appendChild(kpiGrid);

  // Bottom 2-Column Split Grid
  const splitGrid = createEl("div", "codeair-split-grid");

  // Left: Code Workspaces
  const wsCard = createEl("div", "card codeair-section-card");
  const wsHdr = createEl("div", "codeair-section-hdr");
  const wsHdrLeft = createEl("div", "codeair-section-title-group");
  wsHdrLeft.append(
    createEl("h2", "card-title", "Code Workspaces"),
    createEl("span", "codeair-count-pill", String(snap.workspaces.length))
  );
  const addBtn = createEl("button", "btn btn-secondary btn-xs", "+ Add Workspace");
  addBtn.type = "button";
  addBtn.addEventListener("click", () => {
    void handleAddCodeWorkspace();
  });
  wsHdr.append(wsHdrLeft, addBtn);
  wsCard.appendChild(wsHdr);

  const wsList = createEl("div", "codeair-ws-list");
  if (snap.workspaces.length === 0) {
    wsList.appendChild(
      createEl("div", "codeair-empty", "No CodeAir workspaces mounted yet.")
    );
  } else {
    for (const ws of snap.workspaces) {
      wsList.appendChild(buildOverviewWorkspaceRow(ws, snap.git_branch));
    }
  }
  wsCard.appendChild(wsList);

  // Right: Live Jobs & Recent Edits
  const actCard = createEl("div", "card codeair-section-card");
  const actHdr = createEl("div", "codeair-section-hdr");
  actHdr.append(createEl("h2", "card-title", "Live Jobs & Recent Edits"));

  const actHdrControls = createEl("div", "codeair-hdr-controls");
  const actFilter = createSegmentedControl<OverviewActivityFilter>(
    [
      { value: "all", label: "All" },
      { value: "jobs", label: "Jobs" },
      { value: "edits", label: "Edits" },
    ],
    overviewActivityFilter,
    (next) => {
      overviewActivityFilter = next;
      renderCodeAirView(snap);
    },
    "Filter recent activity"
  );
  const auditBtn = createEl("button", "btn btn-secondary btn-xs", "Open Audit");
  auditBtn.type = "button";
  auditBtn.addEventListener("click", () => switchTab("audit"));
  actHdrControls.append(actFilter, auditBtn);
  actHdr.appendChild(actHdrControls);
  actCard.appendChild(actHdr);

  const actList = createEl("div", "codeair-activity-list");
  const recentLogs = [...snap.audit_logs].reverse().filter(isCodeAuditEntry).slice(0, 8);
  const showJobs = overviewActivityFilter === "all" || overviewActivityFilter === "jobs";
  const showEdits = overviewActivityFilter === "all" || overviewActivityFilter === "edits";
  const visibleJobs = showJobs ? jobs.slice(0, 4) : [];
  const visibleLogs = showEdits ? recentLogs : [];

  if (visibleJobs.length === 0 && visibleLogs.length === 0) {
    actList.appendChild(
      createEl("div", "codeair-empty", "No recent CodeAir edits or jobs matching this filter.")
    );
  } else {
    for (const job of visibleJobs) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl("span", "mono-text codeair-activity-title", job.label || job.command),
        createEl(
          "span",
          "codeair-activity-meta",
          `job · ${job.status} · ${job.elapsed_secs}s · ${job.line_count} lines`
        )
      );
      const right = createEl("div", "codeair-activity-actions");
      const pill = createEl(
        "span",
        `codeair-mono-pill${job.status === "running" ? " is-solid" : ""}`,
        job.status.toUpperCase()
      );
      right.appendChild(pill);
      row.append(left, right);
      actList.appendChild(row);
    }

    for (const entry of visibleLogs) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl("span", "mono-text codeair-activity-title", entry.tool_name),
        createEl("span", "codeair-activity-meta", entry.summary)
      );
      const right = createEl("div", "codeair-activity-actions");
      if (entry.reverted) {
        right.appendChild(createEl("span", "codeair-mono-pill", "REVERTED"));
      } else if (entry.can_revert) {
        const revBtn = createEl("button", "btn btn-secondary btn-xs", "Revert");
        revBtn.type = "button";
        revBtn.addEventListener("click", async () => {
          try {
            const msg = await invoke<string>("revert_audit_entry", {
              auditId: entry.id,
              force: false,
            });
            setToast(msg);
            if (onRefreshRef) await onRefreshRef();
          } catch (err) {
            setToast(`Revert failed: ${String(err)}`, "warn");
          }
        });
        right.appendChild(revBtn);
      } else {
        right.appendChild(createEl("span", "codeair-mono-pill", entry.pack_id ?? "code"));
      }
      row.append(left, right);
      actList.appendChild(row);
    }
  }
  actCard.appendChild(actList);

  splitGrid.append(wsCard, actCard);
  container.appendChild(splitGrid);
}

function buildOverviewWorkspaceRow(
  ws: WorkspaceSummary,
  gitBranch: string | null
): HTMLElement {
  const row = createEl("div", `codeair-ws-row${ws.is_default ? " is-default" : ""}`);
  const info = createEl("div", "codeair-ws-info");

  const titleRow = createEl("div", "codeair-ws-title-row");
  titleRow.append(createEl("span", "mono-text codeair-ws-alias", `@${ws.alias}`));
  if (ws.is_default) {
    titleRow.appendChild(createEl("span", "codeair-mono-pill is-solid", "DEFAULT"));
  }
  titleRow.appendChild(createEl("span", "codeair-mono-pill", ws.effective_guardrail));
  if (ws.is_default && gitBranch) {
    titleRow.appendChild(createEl("span", "codeair-branch-tag", gitBranch));
  }

  const pathEl = createEl("div", "mono-text codeair-ws-path", ws.path);
  pathEl.title = ws.path;
  info.append(titleRow, pathEl);

  const actions = createEl("div", "codeair-ws-actions");
  if (ws.is_default) {
    actions.appendChild(createEl("span", "codeair-status-dot is-active"));
  } else {
    const defBtn = createEl("button", "btn btn-secondary btn-xs", "Set Active");
    defBtn.type = "button";
    defBtn.addEventListener("click", async () => {
      try {
        await invoke("set_default_pack_workspace", {
          packId: "code",
          workspaceId: ws.id,
        });
        setToast(`Active CodeAir workspace: @${ws.alias}`);
        if (onRefreshRef) await onRefreshRef();
      } catch (err) {
        setToast(`Failed to switch workspace: ${String(err)}`, "warn");
      }
    });
    actions.appendChild(defBtn);
  }

  row.append(info, actions);
  return row;
}

/* =================================================================
   TAB 2: WORKSPACES
   ================================================================= */

function renderWorkspacesTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const enabledCount = snap.workspaces.filter((w) => w.enabled).length;

  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  const hdrTitleWrap = createEl("div");
  hdrTitleWrap.append(
    createEl("h2", "card-title", "Mounted Code Workspaces"),
    createEl(
      "p",
      "codeair-card-sub",
      `${enabledCount} of ${snap.workspaces.length} active · Strict 1 Workspace = 1 Primary Pack isolation`
    )
  );
  hdr.appendChild(hdrTitleWrap);
  card.appendChild(hdr);

  const tableHost = createEl("div", "codeair-ws-table-host");
  card.appendChild(tableHost);

  const renderWorkspaceRows = (): void => {
    tableHost.replaceChildren();
    const q = workspacesSearchQuery.trim().toLowerCase();
    const filtered = snap.workspaces.filter((ws) => {
      if (workspacesFilter === "enabled" && !ws.enabled) return false;
      if (!q) return true;
      return ws.alias.toLowerCase().includes(q) || ws.path.toLowerCase().includes(q);
    });

    if (filtered.length === 0) {
      tableHost.appendChild(
        createEl(
          "div",
          "codeair-empty",
          snap.workspaces.length === 0
            ? "No CodeAir workspaces configured yet. Click + Add Workspace to mount a repository."
            : "No workspaces match your current search or filter."
        )
      );
      return;
    }

    const tableWrap = createEl("div", "codeair-ws-table-wrap");
    const table = createEl("table", "codeair-ws-table");
    const thead = document.createElement("thead");
    const headRow = document.createElement("tr");
    for (const col of ["ALIAS", "MOUNT PATH", "GUARDRAIL MODE", "STATE", "ACTIONS"]) {
      headRow.appendChild(createEl("th", "", col));
    }
    thead.appendChild(headRow);
    table.appendChild(thead);

    const tbody = document.createElement("tbody");
    for (const ws of filtered) {
      const tr = document.createElement("tr");
      if (ws.is_default) tr.className = "is-default";

      // Alias cell
      const tdAlias = document.createElement("td");
      const aliasWrap = createEl("div", "codeair-ws-title-row");
      aliasWrap.appendChild(createEl("span", "mono-text codeair-ws-alias", `@${ws.alias}`));
      if (ws.is_default) {
        aliasWrap.appendChild(createEl("span", "codeair-mono-pill is-solid", "DEFAULT"));
      }
      tdAlias.appendChild(aliasWrap);

      // Path cell
      const tdPath = document.createElement("td");
      const pathSpan = createEl("span", "mono-text codeair-ws-path", ws.path);
      pathSpan.title = ws.path;
      tdPath.appendChild(pathSpan);

      // Guardrail cell
      const tdGuard = document.createElement("td");
      const guardSel = createEl("select", "mono-select codeair-guard-select");
      guardSel.setAttribute("aria-label", `Guardrail override for @${ws.alias}`);
      const opts: Array<{ value: string; label: string }> = [
        { value: "", label: `Inherit (${snap.guardrail_mode})` },
        { value: "read_only", label: "Read-Only" },
        { value: "safe_edit", label: "Safe-Edit" },
        { value: "autonomous", label: "Autonomous" },
      ];
      for (const o of opts) {
        const optEl = document.createElement("option");
        optEl.value = o.value;
        optEl.textContent = o.label;
        if ((ws.guardrail_override ?? "") === o.value) optEl.selected = true;
        guardSel.appendChild(optEl);
      }
      guardSel.addEventListener("change", async () => {
        const chosen = (guardSel.value || "inherit") as "inherit" | GuardrailMode;
        try {
          const next = await invoke<DashboardSnapshot>("update_workspace", {
            id: ws.id,
            alias: null,
            enabled: null,
            guardrailOverride: chosen,
            allowSensitiveOverride: null,
            pinned: null,
          });
          if (onSnapshotRef) onSnapshotRef(next);
          setToast(`Updated guardrail for @${ws.alias}: ${chosen}`);
        } catch (err) {
          setToast(`Policy update failed: ${String(err)}`, "warn");
        }
      });
      tdGuard.appendChild(guardSel);

      // State cell
      const tdState = document.createElement("td");
      const statePill = createEl(
        "span",
        `codeair-state-pill${ws.enabled ? " is-enabled" : ""}`,
        ws.enabled ? "ACTIVE" : "PAUSED"
      );
      tdState.appendChild(statePill);

      // Actions cell
      const tdAct = document.createElement("td");
      const actRow = createEl("div", "codeair-ws-actions");
      if (!ws.is_default) {
        const defBtn = createEl("button", "btn btn-secondary btn-xs", "Set Default");
        defBtn.type = "button";
        defBtn.addEventListener("click", async () => {
          try {
            await invoke("set_default_pack_workspace", {
              packId: "code",
              workspaceId: ws.id,
            });
            setToast(`Active CodeAir workspace: @${ws.alias}`);
            if (onRefreshRef) await onRefreshRef();
          } catch (err) {
            setToast(`Failed to switch workspace: ${String(err)}`, "warn");
          }
        });
        actRow.appendChild(defBtn);

        const rmBtn = createEl("button", "btn btn-secondary btn-xs", "Remove");
        rmBtn.type = "button";
        rmBtn.addEventListener("click", async () => {
          try {
            await invoke("remove_pack_workspace_unified", {
              packId: "code",
              workspaceId: ws.id,
            });
            setToast(`Removed @${ws.alias} from CodeAir`);
            if (onRefreshRef) await onRefreshRef();
          } catch (err) {
            setToast(`Remove failed: ${String(err)}`, "warn");
          }
        });
        actRow.appendChild(rmBtn);
      } else {
        actRow.appendChild(createEl("span", "codeair-muted-label", "Primary"));
      }
      tdAct.appendChild(actRow);

      tr.append(tdAlias, tdPath, tdGuard, tdState, tdAct);
      tbody.appendChild(tr);
    }

    table.appendChild(tbody);
    tableWrap.appendChild(table);
    tableHost.appendChild(tableWrap);
  };

  // Top Toolbar: Search + Segmented Filter + Primary Add Button
  const toolbar = createEl("div", "codeair-toolbar");
  const searchInput = createEl("input", "codeair-search-input");
  searchInput.type = "search";
  searchInput.placeholder = "Filter workspaces by alias or path...";
  searchInput.setAttribute("aria-label", "Filter workspaces by alias or path");
  searchInput.value = workspacesSearchQuery;
  searchInput.addEventListener("input", () => {
    workspacesSearchQuery = searchInput.value;
    renderWorkspaceRows();
  });

  const filterGroup = createSegmentedControl<WorkspacesFilter>(
    [
      { value: "all", label: `All (${snap.workspaces.length})` },
      { value: "enabled", label: `Enabled (${enabledCount})` },
    ],
    workspacesFilter,
    (next) => {
      workspacesFilter = next;
      renderCodeAirView(snap);
    },
    "Filter workspaces by state"
  );

  const addBtn = createEl("button", "btn btn-primary btn-xs", "+ Add Workspace");
  addBtn.type = "button";
  addBtn.addEventListener("click", () => {
    void handleAddCodeWorkspace();
  });

  toolbar.append(searchInput, filterGroup, addBtn);
  container.appendChild(toolbar);

  renderWorkspaceRows();
  container.appendChild(card);

  // Subtle Sandbox Footer Strip
  const footer = createEl(
    "div",
    "codeair-sandbox-footer",
    "Jailed Sandbox Active · Symlink Escape Protection Enabled · Cross-Pack Handoffs are strictly read-only"
  );
  container.appendChild(footer);
}

/* =================================================================
   TAB 3: LSP & SYMBOLS
   ================================================================= */

function renderLspTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const servers = snap.active_lsp_servers ?? [];
  const warmCount = servers.filter((s) => s.status === "running" || s.status === "warm").length;
  const openDocsTotal = servers.reduce((acc, s) => acc + (s.open_docs_count ?? 0), 0);
  const diagTotal = servers.reduce((acc, s) => acc + (s.diagnostics_count ?? 0), 0);

  // Top 3-Stat Monochrome Strip
  const statStrip = createEl("div", "codeair-stat-strip");
  const stat1 = createEl("div", "codeair-stat-chip");
  stat1.append(
    createEl("span", `codeair-status-dot${warmCount > 0 ? " is-active" : ""}`),
    createEl("span", "codeair-stat-label", "Warm Servers:"),
    createEl("strong", "mono-text", String(warmCount))
  );
  const stat2 = createEl("div", "codeair-stat-chip");
  stat2.append(
    createEl("span", "codeair-stat-label", "Open Documents:"),
    createEl("strong", "mono-text", String(openDocsTotal))
  );
  const stat3 = createEl("div", "codeair-stat-chip");
  stat3.append(
    createEl("span", "codeair-stat-label", "Diagnostics:"),
    createEl("strong", "mono-text", String(diagTotal))
  );
  statStrip.append(stat1, stat2, stat3);
  container.appendChild(statStrip);

  // 2-Column Studio Split
  const split = createEl("div", "codeair-workbench-grid");

  // Left: Active Language Servers
  const leftCard = createEl("div", "card codeair-section-card");
  const leftHdr = createEl("div", "codeair-section-hdr");
  leftHdr.append(
    createEl("h2", "card-title", "Active Language Servers"),
    createEl("span", "codeair-mono-pill", `${servers.length} registered`)
  );
  leftCard.appendChild(leftHdr);

  const q = lspSearchQuery.trim().toLowerCase();
  const filteredServers = servers.filter(
    (s) =>
      !q ||
      s.lang_id.toLowerCase().includes(q) ||
      s.workspace_alias.toLowerCase().includes(q) ||
      s.command.toLowerCase().includes(q)
  );

  if (filteredServers.length === 0) {
    leftCard.appendChild(
      createEl(
        "div",
        "codeair-empty",
        servers.length === 0
          ? "No warm LSP servers running. Language servers start automatically on the first lsp_query call."
          : "No language servers match your filter."
      )
    );
  } else {
    const list = createEl("div", "codeair-activity-list");
    for (const srv of filteredServers) {
      const isWarm = srv.status === "running" || srv.status === "warm";
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");

      const titleLine = createEl("div", "codeair-ws-title-row");
      titleLine.append(
        createEl("span", `codeair-status-dot${isWarm ? " is-active" : ""}`),
        createEl("span", "mono-text codeair-activity-title", `${srv.lang_id} · @${srv.workspace_alias}`),
        createEl("span", `codeair-mono-pill${isWarm ? " is-solid" : ""}`, srv.status.toUpperCase())
      );

      left.append(
        titleLine,
        createEl(
          "span",
          "codeair-activity-meta",
          `${srv.command} · ${srv.open_docs_count} open docs · ${srv.diagnostics_count} diagnostics · idle ${srv.idle_secs}s`
        )
      );

      const actions = createEl("div", "codeair-activity-actions");
      const stopBtn = createEl("button", "btn btn-secondary btn-xs", "Stop");
      stopBtn.type = "button";
      stopBtn.addEventListener("click", async () => {
        stopBtn.disabled = true;
        try {
          const next = await invoke<DashboardSnapshot>("stop_lsp_server", { key: srv.key });
          if (onSnapshotRef) onSnapshotRef(next);
          setToast(`LSP '${srv.lang_id}' (@${srv.workspace_alias}) stopped.`);
        } catch (err) {
          stopBtn.disabled = false;
          setToast(`Failed to stop LSP: ${String(err)}`, "warn");
        }
      });
      actions.appendChild(stopBtn);
      row.append(left, actions);
      list.appendChild(row);
    }
    leftCard.appendChild(list);
  }

  // Right: Diagnostics & Symbol Index
  const rightCard = createEl("div", "card codeair-section-card");
  const rightHdr = createEl("div", "codeair-section-hdr");
  rightHdr.appendChild(createEl("h2", "card-title", "Diagnostics & Symbol Index"));
  rightCard.appendChild(rightHdr);

  const lspSearch = createEl("input", "codeair-search-input");
  lspSearch.type = "search";
  lspSearch.placeholder = "Filter language, command, or @workspace...";
  lspSearch.setAttribute("aria-label", "Filter language servers");
  lspSearch.value = lspSearchQuery;
  lspSearch.addEventListener("input", () => {
    lspSearchQuery = lspSearch.value;
    renderCodeAirView(snap);
    const nextInput = document.querySelector<HTMLInputElement>("#codeair-body .codeair-search-input");
    if (nextInput) {
      nextInput.focus();
      nextInput.setSelectionRange(nextInput.value.length, nextInput.value.length);
    }
  });
  rightCard.appendChild(lspSearch);

  if (servers.length === 0) {
    rightCard.appendChild(
      createEl(
        "div",
        "codeair-empty",
        "On-demand AST & LSP intelligence activates automatically when an agent runs lsp_query (diagnostics, definition, references, impact, or rename)."
      )
    );
  } else {
    const diagList = createEl("div", "codeair-activity-list");
    for (const srv of servers) {
      const row = createEl("div", "codeair-activity-row");
      const main = createEl("div", "codeair-activity-main");
      main.append(
        createEl("span", "mono-text codeair-activity-title", `${srv.lang_id} (@${srv.workspace_alias})`),
        createEl(
          "span",
          "codeair-activity-meta",
          `${srv.open_docs_count} tracked files · ${srv.diagnostics_count} reported diagnostics`
        )
      );
      row.append(
        main,
        createEl(
          "span",
          "codeair-mono-pill",
          srv.diagnostics_count === 0 ? "CLEAN" : `${srv.diagnostics_count} ISSUES`
        )
      );
      diagList.appendChild(row);
    }
    rightCard.appendChild(diagList);
  }

  split.append(leftCard, rightCard);
  container.appendChild(split);
}

/* =================================================================
   TAB 4: JOBS
   ================================================================= */

function isFailedJob(job: JobSummary): boolean {
  return job.status === "failed" || job.status === "killed" || job.status === "timed_out";
}

function renderJobsTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const jobs = snap.background_jobs ?? [];
  const runningCount = jobs.filter((j) => j.status === "running").length;
  const doneCount = jobs.filter((j) => j.status === "completed").length;
  const failedCount = jobs.filter(isFailedJob).length;

  // Top Toolbar
  const toolbar = createEl("div", "codeair-toolbar");
  const filterGroup = createSegmentedControl<JobsFilter>(
    [
      { value: "all", label: `All (${jobs.length})` },
      { value: "running", label: `Running (${runningCount})` },
      { value: "done", label: `Done (${doneCount})` },
      { value: "failed", label: `Failed (${failedCount})` },
    ],
    jobsFilter,
    (next) => {
      jobsFilter = next;
      renderCodeAirView(snap);
    },
    "Filter background jobs"
  );
  const monBtn = createEl("button", "btn btn-secondary btn-xs", "Open Live Monitor");
  monBtn.type = "button";
  monBtn.addEventListener("click", () => switchTab("monitor"));
  toolbar.append(filterGroup, monBtn);
  container.appendChild(toolbar);

  const filteredJobs = jobs.filter((job) => {
    if (jobsFilter === "running") return job.status === "running";
    if (jobsFilter === "done") return job.status === "completed";
    if (jobsFilter === "failed") return isFailedJob(job);
    return true;
  });

  if (
    filteredJobs.length > 0 &&
    (!selectedJobId || !filteredJobs.some((j) => j.job_id === selectedJobId))
  ) {
    selectedJobId = filteredJobs[0].job_id;
  }
  const selectedJob = filteredJobs.find((j) => j.job_id === selectedJobId) ?? null;

  // 2-Column Split Workbench
  const workbench = createEl("div", "codeair-workbench-grid codeair-jobs-grid");

  // Left: Job List
  const listCard = createEl("div", "card codeair-section-card");
  const listHdr = createEl("div", "codeair-section-hdr");
  listHdr.append(
    createEl("h2", "card-title", "Background Command Jobs"),
    createEl("span", "codeair-count-pill", String(filteredJobs.length))
  );
  listCard.appendChild(listHdr);

  if (filteredJobs.length === 0) {
    listCard.appendChild(
      createEl(
        "div",
        "codeair-empty",
        jobs.length === 0
          ? "No background command jobs recorded in this session."
          : "No jobs match this status filter."
      )
    );
  } else {
    const list = createEl("div", "codeair-activity-list");
    for (const job of filteredJobs) {
      const isSelected = selectedJob?.job_id === job.job_id;
      const isRunning = job.status === "running";
      const row = createEl(
        "div",
        `codeair-activity-row codeair-job-row${isSelected ? " is-selected" : ""}`
      );
      row.tabIndex = 0;
      row.setAttribute("role", "button");
      row.addEventListener("click", (e) => {
        if ((e.target as HTMLElement | null)?.closest("button")) return;
        selectedJobId = job.job_id;
        renderCodeAirView(snap);
      });
      row.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          selectedJobId = job.job_id;
          renderCodeAirView(snap);
        }
      });

      const left = createEl("div", "codeair-activity-main");
      const titleText = job.workspace_alias
        ? `${job.label || job.command} — @${job.workspace_alias}`
        : job.label || job.command;
      left.append(
        createEl("span", "mono-text codeair-activity-title", titleText),
        createEl(
          "span",
          "codeair-activity-meta",
          `${job.elapsed_secs}s · ${job.line_count} lines${job.exit_code !== null ? ` · exit ${job.exit_code}` : ""}`
        )
      );

      const right = createEl("div", "codeair-activity-actions");
      const statusLabel = isRunning
        ? "RUNNING"
        : job.exit_code !== null
          ? `EXIT ${job.exit_code}`
          : job.status.toUpperCase();
      right.appendChild(
        createEl("span", `codeair-mono-pill${isRunning ? " is-solid" : ""}`, statusLabel)
      );

      if (isRunning) {
        const stopBtn = createEl("button", "btn btn-secondary btn-xs", "Stop");
        stopBtn.type = "button";
        stopBtn.addEventListener("click", async (e) => {
          e.stopPropagation();
          try {
            await invoke("stop_background_job", { jobId: job.job_id });
            const next = await invoke<DashboardSnapshot>("get_dashboard_state");
            if (onSnapshotRef) onSnapshotRef(next);
            setToast(`Job ${job.job_id} stopped.`);
          } catch (err) {
            setToast(`Failed to stop job: ${String(err)}`, "warn");
          }
        });
        right.appendChild(stopBtn);
      }

      row.append(left, right);
      list.appendChild(row);
    }
    listCard.appendChild(list);
  }

  // Right: Live Output Stream Preview
  const termCard = createEl("div", "card codeair-section-card codeair-terminal-card");
  const termHdr = createEl("div", "codeair-section-hdr");
  const termTitle = selectedJob
    ? `${selectedJob.label || selectedJob.command} · ${selectedJob.job_id}`
    : "Live Output Stream";
  termHdr.appendChild(createEl("h2", "card-title mono-text", termTitle));

  const termActions = createEl("div", "codeair-hdr-controls");
  if (selectedJob) {
    const copyCmdBtn = createEl("button", "btn btn-secondary btn-xs", "Copy Command");
    copyCmdBtn.type = "button";
    copyCmdBtn.addEventListener("click", () => {
      void copyToClipboard(selectedJob.command, "Job command");
    });
    const fullLogsBtn = createEl("button", "btn btn-secondary btn-xs", "Open Full Logs");
    fullLogsBtn.type = "button";
    fullLogsBtn.addEventListener("click", () => {
      void openJobLogsModal(selectedJob);
    });
    termActions.append(copyCmdBtn, fullLogsBtn);
  }
  termHdr.appendChild(termActions);
  termCard.appendChild(termHdr);

  if (!selectedJob) {
    termCard.appendChild(
      createEl("div", "codeair-empty", "Select a job on the left to inspect its command and output stream.")
    );
  } else {
    const pre = createEl("pre", "codeair-terminal-pre");
    const lines = [
      `$ ${selectedJob.command}`,
      `# status: ${selectedJob.status}${selectedJob.exit_code !== null ? ` (exit ${selectedJob.exit_code})` : ""} · elapsed ${selectedJob.elapsed_secs}s · ${selectedJob.line_count} lines`,
      "",
      selectedJob.last_line?.trim()
        ? selectedJob.last_line.trim()
        : selectedJob.status === "running"
          ? "(waiting for output...)"
          : "(no output captured — click Open Full Logs to inspect buffer)",
    ];
    pre.textContent = lines.join("\n");
    termCard.appendChild(pre);
  }

  workbench.append(listCard, termCard);
  container.appendChild(workbench);
}

/* =================================================================
   TAB 5: CHECKPOINTS
   ================================================================= */

function renderCheckpointsTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const activeWs = getActiveCodeWorkspace(snap);

  // Top Featured Card: Active Session Checkpoint
  const heroCard = createEl("div", "card codeair-section-card codeair-checkpoint-hero");
  const heroTop = createEl("div", "codeair-section-hdr");
  const badgeRow = createEl("div", "codeair-badge-row");
  badgeRow.append(
    createEl("span", "codeair-mono-pill", ".airlock/HANDOFF.md"),
    createEl(
      "span",
      "codeair-mono-pill is-solid",
      activeWs ? `@${activeWs.alias}` : "NO WORKSPACE"
    ),
    createEl("span", "codeair-mono-pill", `HEAD ${snap.git_branch ?? "detached"}`)
  );

  const heroActions = createEl("div", "codeair-hdr-controls");
  const auditBtn = createEl("button", "btn btn-secondary btn-xs", "Open Diff & Audit");
  auditBtn.type = "button";
  auditBtn.addEventListener("click", () => switchTab("audit"));
  const handoffBtn = createEl("button", "btn btn-primary btn-xs", "New Handoff ↗");
  handoffBtn.type = "button";
  handoffBtn.addEventListener("click", () => {
    void openCrossPackHandoffModal({
      sourcePackId: "code",
      sourceWorkspaceId: activeWs?.id,
      sourceWorkspaceAlias: activeWs?.alias,
    });
  });
  heroActions.append(auditBtn, handoffBtn);
  heroTop.append(badgeRow, heroActions);

  heroCard.append(
    heroTop,
    createEl("h2", "codeair-hero-title", "Active Session Checkpoint & Snapshot Ledger"),
    createEl(
      "p",
      "codeair-card-sub",
      `${snap.audit_logs.length} recorded audit events · ${snap.metrics.tokens_saved_total.toLocaleString("en-US")} tokens saved · Persistent handoffs live in .airlock/HANDOFF.md`
    )
  );
  container.appendChild(heroCard);

  // Bottom Card: Cross-Pack Handoffs
  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  const hdrLeft = createEl("div", "codeair-section-title-group");
  hdrLeft.append(
    createEl("h2", "card-title", "Cross-Pack Handoffs"),
    createEl("span", "codeair-count-pill", String(cachedHandoffs.length))
  );
  const refreshBtn = createEl("button", "btn btn-secondary btn-xs", "Refresh");
  refreshBtn.type = "button";
  refreshBtn.addEventListener("click", () => {
    void loadCodeAirHandoffs();
  });
  hdr.append(hdrLeft, refreshBtn);
  card.appendChild(hdr);

  if (cachedHandoffs.length === 0) {
    card.appendChild(
      createEl(
        "div",
        "codeair-empty",
        "No Cross-Pack Handoffs yet. Click Handoff ↗ in the header to send a read-only snapshot to another AirPack."
      )
    );
  } else {
    const list = createEl("div", "codeair-activity-list");
    for (const env of cachedHandoffs) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl(
          "span",
          "mono-text codeair-activity-title",
          `${env.source_pack_id} (@${env.source_workspace_alias}) → ${env.target_pack_id} (@${env.target_workspace_alias}) · ${env.title}`
        ),
        createEl("span", "codeair-activity-meta", env.intent_note || env.staged_rel_path || env.id)
      );
      const right = createEl("div", "codeair-activity-actions");
      right.appendChild(
        createEl(
          "span",
          `codeair-mono-pill${env.status === "delivered" ? " is-solid" : ""}`,
          env.status.toUpperCase()
        )
      );
      if (env.status === "delivered") {
        const revBtn = createEl("button", "btn btn-secondary btn-xs", "Revert");
        revBtn.type = "button";
        revBtn.addEventListener("click", async () => {
          try {
            await invoke<HandoffEnvelope>("revert_cross_pack_handoff", {
              handoffId: env.id,
            });
            setToast(`Reverted handoff ${env.id}`);
            await loadCodeAirHandoffs();
            if (onRefreshRef) await onRefreshRef();
          } catch (err) {
            setToast(`Revert failed: ${String(err)}`, "warn");
          }
        });
        right.appendChild(revBtn);
      }
      row.append(left, right);
      list.appendChild(row);
    }
    card.appendChild(list);
  }
  container.appendChild(card);
}

async function handleAddCodeWorkspace(): Promise<void> {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "Select CodeAir Workspace Folder",
    });
    if (!selected || typeof selected !== "string") return;
    await invoke("register_pack_workspace", {
      packId: "code",
      path: selected,
      alias: null,
      setDefault: false,
      guardrailOverride: null,
    });
    setToast("Added CodeAir workspace.");
    if (onRefreshRef) await onRefreshRef();
  } catch (err) {
    setToast(`Failed to add workspace: ${String(err)}`, "warn");
  }
}

async function loadCodeAirHandoffs(): Promise<void> {
  try {
    cachedHandoffs = await invoke<HandoffEnvelope[]>("list_cross_pack_handoffs", {
      packId: "code",
      limit: 25,
    });
  } catch {
    cachedHandoffs = [];
  }
  const snap = getSnapRef?.();
  if (snap && activeSubTab === "checkpoints") {
    renderCodeAirView(snap);
  }
}

export function renderCodeAirView(snap: DashboardSnapshot): void {
  const subtitle = document.getElementById("codeair-workspace-subtitle");
  if (subtitle) {
    subtitle.textContent = "Software engineering workspaces, LSP intelligence, and checkpoints.";
  }

  renderCodeAirToolsDrawer(snap);

  document
    .querySelectorAll<HTMLButtonElement>('#codeair-subtabs [data-codeair-subtab]')
    .forEach((btn) => {
      const active = btn.dataset.codeairSubtab === activeSubTab;
      btn.classList.toggle("active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
      btn.toggleAttribute("focusgroupstart", active);
    });

  const body = document.getElementById("codeair-body");
  if (!body) return;
  body.replaceChildren();

  switch (activeSubTab) {
    case "overview":
      renderOverview(body, snap);
      break;
    case "workspaces":
      renderWorkspacesTab(body, snap);
      break;
    case "lsp":
      renderLspTab(body, snap);
      break;
    case "jobs":
      renderJobsTab(body, snap);
      break;
    case "checkpoints":
      renderCheckpointsTab(body, snap);
      break;
  }
}

export function initCodeAirView(
  getSnap: () => DashboardSnapshot | null,
  onSnapshot: (snap: DashboardSnapshot) => void,
  onRefresh: () => Promise<void>
): void {
  getSnapRef = getSnap;
  onSnapshotRef = onSnapshot;
  onRefreshRef = onRefresh;
  if (initialized) return;
  initialized = true;
  codeAirAbortController?.abort();
  codeAirAbortController = new AbortController();
  const { signal } = codeAirAbortController;

  const subtabBtns = Array.from(
    document.querySelectorAll<HTMLButtonElement>("#codeair-subtabs [data-codeair-subtab]")
  );
  subtabBtns.forEach((btn, idx) => {
    btn.addEventListener(
      "click",
      () => {
        const next = btn.dataset.codeairSubtab as CodeAirSubTab | undefined;
        if (!next) return;
        activeSubTab = next;
        const snap = getSnapRef?.();
        if (snap) renderCodeAirView(snap);
        if (next === "checkpoints") {
          void loadCodeAirHandoffs();
        }
        btn.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      },
      { signal }
    );

    btn.addEventListener(
      "keydown",
      (event) => {
        let targetIdx: number | null = null;
        if (event.key === "ArrowRight") {
          targetIdx = (idx + 1) % subtabBtns.length;
        } else if (event.key === "ArrowLeft") {
          targetIdx = (idx - 1 + subtabBtns.length) % subtabBtns.length;
        } else if (event.key === "Home") {
          targetIdx = 0;
        } else if (event.key === "End") {
          targetIdx = subtabBtns.length - 1;
        }
        if (targetIdx !== null && subtabBtns[targetIdx]) {
          event.preventDefault();
          subtabBtns[targetIdx].click();
          subtabBtns[targetIdx].focus();
        }
      },
      { signal }
    );
  });

  document.getElementById("btn-codeair-tools")?.addEventListener(
    "click",
    () => {
      codeAirToolsDrawerOpen = !codeAirToolsDrawerOpen;
      const snap = getSnapRef?.();
      if (snap) renderCodeAirToolsDrawer(snap);
    },
    { signal }
  );

  document.getElementById("btn-codeair-copy-url")?.addEventListener(
    "click",
    () => {
      const snap = getSnapRef?.();
      if (!snap) return;
      void copyToClipboard(buildCodeAirWebMcpUrl(snap), "CodeAir WebMCP URL (/pack/code/mcp)");
    },
    { signal }
  );

  document.getElementById("btn-codeair-refresh")?.addEventListener(
    "click",
    () => {
      void onRefreshRef?.();
    },
    { signal }
  );

  document.getElementById("btn-codeair-handoff")?.addEventListener(
    "click",
    () => {
      const snap = getSnapRef?.();
      const activeWs = snap ? getActiveCodeWorkspace(snap) : null;
      void openCrossPackHandoffModal({
        sourcePackId: "code",
        sourceWorkspaceId: activeWs?.id,
        sourceWorkspaceAlias: activeWs?.alias,
      });
    },
    { signal }
  );

  window.addEventListener(
    "airlock:codeair-subtab",
    (event: Event) => {
      const ce = event as CustomEvent<{ subtab?: string }>;
      const rawTarget = ce.detail?.subtab;
      if (!rawTarget) return;
      const snap = getSnapRef?.();
      if (rawTarget === "tools") {
        codeAirToolsDrawerOpen = true;
        if (snap) renderCodeAirToolsDrawer(snap);
        return;
      }
      activeSubTab = rawTarget as CodeAirSubTab;
      if (snap) renderCodeAirView(snap);
    },
    { signal }
  );
}

export function resetCodeAirViewStateForTest(): void {
  if (codeAirAbortController) {
    codeAirAbortController.abort();
    codeAirAbortController = null;
  }
  initialized = false;
  activeSubTab = "overview";
  codeAirToolsDrawerOpen = false;
  overviewActivityFilter = "all";
  workspacesSearchQuery = "";
  workspacesFilter = "all";
  lspSearchQuery = "";
  jobsFilter = "all";
  selectedJobId = null;
  getSnapRef = null;
  onSnapshotRef = null;
  onRefreshRef = null;
  cachedHandoffs = [];
}
