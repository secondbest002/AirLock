import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { copyToClipboard, setToast, switchTab } from "../dom";
import type {
  AuditEntry,
  DashboardSnapshot,
  GuardrailMode,
  HandoffEnvelope,
  WorkspaceSummary,
} from "../types";
import { openCrossPackHandoffModal } from "./handoff-modal";
import {
  computeActiveWebMcpCount,
  getCodeBuiltinTools,
  getCoreBuiltinTools,
  renderToolCatalogList,
} from "./bridge/tools-catalog";

type CodeAirSubTab = "overview" | "workspaces" | "lsp" | "jobs" | "checkpoints" | "tools";

let initialized = false;
let activeSubTab: CodeAirSubTab = "overview";
let codeAirSubtabEventListener: ((event: Event) => void) | null = null;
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
  return `${base}/mcp?pack=code`;
}

function isCodeAuditEntry(entry: AuditEntry): boolean {
  if (entry.pack_id) {
    return entry.pack_id === "code" || entry.pack_id === "handoff";
  }
  return !entry.tool_name.includes("__");
}

function renderOverview(container: HTMLElement, snap: DashboardSnapshot): void {
  const activeWs = getActiveCodeWorkspace(snap);
  const enabledWsCount = snap.workspaces.filter((w) => w.enabled).length;
  const lspServers = snap.active_lsp_servers ?? [];
  const warmLspCount = lspServers.filter((s) => s.status === "running" || s.status === "warm").length;
  const diagTotal = lspServers.reduce((acc, s) => acc + (s.diagnostics_count ?? 0), 0);
  const openDocsTotal = lspServers.reduce((acc, s) => acc + (s.open_docs_count ?? 0), 0);
  const jobs = snap.background_jobs ?? [];
  const runningJobs = jobs.filter((j) => j.status === "running").length;
  const completedJobs = jobs.filter((j) => j.status === "completed").length;

  // Top KPI Row (4 compact monochrome cards matching Unified_Codeair header)
  const kpiGrid = createEl("div", "codeair-kpi-grid");

  // KPI 1: Active Workspaces
  const kpiGit = createEl("div", "card codeair-kpi-card");
  const kpiGitHdr = createEl("div", "codeair-kpi-hdr");
  const wsDot = createEl("span", `codeair-status-dot${enabledWsCount > 0 ? " ok" : ""}`);
  wsDot.setAttribute("aria-hidden", "true");
  kpiGitHdr.append(
    createEl("span", "codeair-kpi-label", "Active Workspaces"),
    wsDot
  );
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
      ? Array.from(new Set(lspServers.map((s) => s.lang_id))).slice(0, 3).join(" + ")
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
  wsHdr.append(createEl("h2", "card-title", "Code Workspaces"));
  const addBtn = createEl("button", "btn btn-secondary btn-xs", "+ Add Workspace");
  addBtn.type = "button";
  addBtn.addEventListener("click", () => {
    void handleAddCodeWorkspace();
  });
  wsHdr.appendChild(addBtn);
  wsCard.appendChild(wsHdr);

  const wsList = createEl("div", "codeair-ws-list");
  if (snap.workspaces.length === 0) {
    wsList.appendChild(
      createEl("div", "chat-empty", "No CodeAir workspaces mounted yet.")
    );
  } else {
    for (const ws of snap.workspaces) {
      wsList.appendChild(buildWorkspaceRow(ws, false));
    }
  }
  wsCard.appendChild(wsList);

  // Right: Live Jobs & Recent Edits
  const actCard = createEl("div", "card codeair-section-card");
  const actHdr = createEl("div", "codeair-section-hdr");
  actHdr.append(createEl("h2", "card-title", "Live Jobs & Recent Edits"));
  const auditBtn = createEl("button", "btn btn-secondary btn-xs", "Open Audit");
  auditBtn.type = "button";
  auditBtn.addEventListener("click", () => switchTab("audit"));
  actHdr.appendChild(auditBtn);
  actCard.appendChild(actHdr);

  const actList = createEl("div", "codeair-activity-list");
  const recentLogs = [...snap.audit_logs].reverse().filter(isCodeAuditEntry).slice(0, 8);
  if (recentLogs.length === 0 && jobs.length === 0) {
    actList.appendChild(
      createEl("div", "chat-empty", "No recent CodeAir edits or jobs in this session.")
    );
  } else {
    for (const job of jobs.slice(0, 3)) {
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
      row.append(left, createEl("span", "rail-pill", job.status));
      actList.appendChild(row);
    }

    for (const entry of recentLogs) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl("span", "mono-text codeair-activity-title", entry.tool_name),
        createEl("span", "codeair-activity-meta", entry.summary)
      );
      const right = createEl("div", "codeair-activity-actions");
      if (entry.reverted) {
        right.appendChild(createEl("span", "rail-pill", "Reverted"));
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
        right.appendChild(createEl("span", "rail-pill", entry.pack_id ?? "code"));
      }
      row.append(left, right);
      actList.appendChild(row);
    }
  }
  actCard.appendChild(actList);

  splitGrid.append(wsCard, actCard);
  container.appendChild(splitGrid);
}

function buildWorkspaceRow(ws: WorkspaceSummary, showFullControls: boolean): HTMLElement {
  const row = createEl("div", `codeair-ws-row${ws.is_default ? " is-default" : ""}`);
  const info = createEl("div", "codeair-ws-info");

  const titleRow = createEl("div", "codeair-ws-title-row");
  titleRow.append(createEl("span", "mono-text codeair-ws-alias", `@${ws.alias}`));
  if (ws.is_default) {
    titleRow.appendChild(createEl("span", "rail-pill", "active"));
  }
  titleRow.appendChild(createEl("span", "rail-pill", ws.effective_guardrail));

  const pathEl = createEl("div", "mono-text codeair-ws-path", ws.path);
  pathEl.title = ws.path;
  info.append(titleRow, pathEl);

  const actions = createEl("div", "codeair-ws-actions");
  if (!ws.is_default) {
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

  if (showFullControls) {
    const guardSel = createEl("select", "mono-select codeair-guard-select");
    guardSel.setAttribute("aria-label", `Guardrail override for @${ws.alias}`);
    const opts: Array<{ value: string; label: string }> = [
      { value: "", label: "Inherit Global" },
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
      try {
        const next = await invoke<DashboardSnapshot>("update_workspace_policy", {
          workspaceId: ws.id,
          guardrailOverride: (guardSel.value || null) as GuardrailMode | null,
        });
        if (onSnapshotRef) onSnapshotRef(next);
        setToast(`Updated guardrail for @${ws.alias}`);
      } catch (err) {
        setToast(`Policy update failed: ${String(err)}`, "warn");
      }
    });
    actions.appendChild(guardSel);

    if (!ws.is_default) {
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
      actions.appendChild(rmBtn);
    }
  }

  row.append(info, actions);
  return row;
}

function renderWorkspacesTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  hdr.append(
    createEl("h2", "card-title", "CodeAir Workspaces (pack=code)"),
  );
  const addBtn = createEl("button", "btn btn-primary btn-xs", "+ Add Code Workspace");
  addBtn.type = "button";
  addBtn.addEventListener("click", () => {
    void handleAddCodeWorkspace();
  });
  hdr.appendChild(addBtn);
  card.appendChild(hdr);

  card.appendChild(
    createEl(
      "p",
      "view-subtitle codeair-tab-note",
      "Strict 1 Workspace = 1 Primary Pack isolation is enforced by AirLock Core. Use Handoff to share snapshots with NotebookAir."
    )
  );

  const list = createEl("div", "codeair-ws-list");
  if (snap.workspaces.length === 0) {
    list.appendChild(createEl("div", "chat-empty", "No CodeAir workspaces configured."));
  } else {
    for (const ws of snap.workspaces) {
      list.appendChild(buildWorkspaceRow(ws, true));
    }
  }
  card.appendChild(list);
  container.appendChild(card);
}

function renderLspTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  hdr.append(
    createEl("h2", "card-title", "LSP & AST Language Servers"),
    createEl("span", "rail-pill", `${(snap.active_lsp_servers ?? []).length} active`)
  );
  card.appendChild(hdr);

  const servers = snap.active_lsp_servers ?? [];
  if (servers.length === 0) {
    card.appendChild(
      createEl(
        "div",
        "chat-empty",
        "No warm LSP servers running. Language servers start automatically on the first lsp_query call."
      )
    );
  } else {
    const list = createEl("div", "codeair-activity-list");
    for (const srv of servers) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl("span", "mono-text codeair-activity-title", `${srv.lang_id} · @${srv.workspace_alias}`),
        createEl(
          "span",
          "codeair-activity-meta",
          `${srv.command} · ${srv.open_docs_count} open docs · ${srv.diagnostics_count} diagnostics · idle ${srv.idle_secs}s`
        )
      );
      row.append(left, createEl("span", "rail-pill", srv.status));
      list.appendChild(row);
    }
    card.appendChild(list);
  }
  container.appendChild(card);
}

function renderJobsTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  hdr.append(createEl("h2", "card-title", "Background Command Jobs"));
  const monBtn = createEl("button", "btn btn-secondary btn-xs", "Open Live Monitor");
  monBtn.type = "button";
  monBtn.addEventListener("click", () => switchTab("monitor"));
  hdr.appendChild(monBtn);
  card.appendChild(hdr);

  const jobs = snap.background_jobs ?? [];
  if (jobs.length === 0) {
    card.appendChild(
      createEl("div", "chat-empty", "No background command jobs recorded in this session.")
    );
  } else {
    const list = createEl("div", "codeair-activity-list");
    for (const job of jobs) {
      const row = createEl("div", "codeair-activity-row");
      const left = createEl("div", "codeair-activity-main");
      left.append(
        createEl("span", "mono-text codeair-activity-title", job.label || job.command),
        createEl(
          "span",
          "codeair-activity-meta",
          `${job.workspace_alias ? `@${job.workspace_alias} · ` : ""}${job.elapsed_secs}s · ${job.line_count} lines${job.exit_code !== null ? ` · exit ${job.exit_code}` : ""}`
        )
      );
      row.append(left, createEl("span", "rail-pill", job.status));
      list.appendChild(row);
    }
    card.appendChild(list);
  }
  container.appendChild(card);
}

function renderCheckpointsTab(container: HTMLElement): void {
  const card = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-section-hdr");
  hdr.append(createEl("h2", "card-title", "Cross-Pack Handoffs & Checkpoints"));
  const refreshBtn = createEl("button", "btn btn-secondary btn-xs", "Refresh");
  refreshBtn.type = "button";
  refreshBtn.addEventListener("click", () => {
    void loadCodeAirHandoffs();
  });
  hdr.appendChild(refreshBtn);
  card.appendChild(hdr);

  if (cachedHandoffs.length === 0) {
    card.appendChild(
      createEl(
        "div",
        "chat-empty",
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
      } else {
        right.appendChild(createEl("span", "rail-pill", env.status));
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

function renderToolsTab(container: HTMLElement, snap: DashboardSnapshot): void {
  const codeTools = getCodeBuiltinTools(snap);
  const coreTools = getCoreBuiltinTools(snap);
  const primaryCodeTools = codeTools.filter((t) => !t.legacy_of);
  const legacyCodeTools = codeTools.filter((t) => Boolean(t.legacy_of));
  const isCompact = (snap.webmcp_default_profile ?? "compact") === "compact";
  const activeCount = computeActiveWebMcpCount(snap);

  const summaryCard = createEl("div", "card codeair-section-card");
  const hdr = createEl("div", "codeair-card-hdr");
  const titleWrap = createEl("div");
  titleWrap.append(
    createEl("h2", "card-heading", `CodeAir Active Tools (${primaryCodeTools.length})`),
    createEl(
      "p",
      "card-desc",
      `Software engineering tools exposed on ?pack=code · WebMCP Profile: ${isCompact ? "Compact" : "Full"} (${activeCount} active in schema).`
    )
  );
  const profileBadge = createEl(
    "span",
    "badge badge-muted mono-pill",
    isCompact ? "Compact Profile" : "Full Profile"
  );
  hdr.append(titleWrap, profileBadge);

  const primaryList = createEl("ul", "builtin-tools-grid");
  renderToolCatalogList(
    primaryList,
    primaryCodeTools,
    "No CodeAir tools reported by backend yet."
  );
  summaryCard.append(hdr, primaryList);
  container.appendChild(summaryCard);

  if (legacyCodeTools.length > 0) {
    const legacyDetails = createEl("details", "card codeair-section-card codeair-tools-details");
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
    container.appendChild(legacyDetails);
  }

  if (coreTools.length > 0) {
    const coreDetails = createEl("details", "card codeair-section-card codeair-tools-details");
    const coreSummary = createEl(
      "summary",
      "codeair-tools-summary",
      `Inherited Core Platform Tools (${coreTools.length}) — shared from AirLock Core`
    );
    const coreList = createEl("ul", "builtin-tools-grid");
    renderToolCatalogList(coreList, coreTools, "");
    coreDetails.append(coreSummary, coreList);
    container.appendChild(coreDetails);
  }
}

export function renderCodeAirView(snap: DashboardSnapshot): void {
  const subtitle = document.getElementById("codeair-workspace-subtitle");
  if (subtitle) {
    subtitle.textContent = "Software engineering workspaces, LSP intelligence, and checkpoints.";
  }

  const enabledWsCount = snap.workspaces.filter((w) => w.enabled).length;
  const lspServers = snap.active_lsp_servers ?? [];
  const warmLspCount = lspServers.filter(
    (s) => s.status === "running" || s.status === "warm"
  ).length;
  const statusPill = document.getElementById("codeair-status-pill");
  if (statusPill) {
    statusPill.textContent = `LSP: ${warmLspCount > 0 ? "Active" : "Idle"} · ${enabledWsCount} Workspace${enabledWsCount === 1 ? "" : "s"}`;
  }

  const toolsCountBadge = document.getElementById("codeair-tools-count");
  if (toolsCountBadge) {
    const codeTools = getCodeBuiltinTools(snap);
    const isCompact = (snap.webmcp_default_profile ?? "compact") === "compact";
    const visibleCodeCount = isCompact
      ? codeTools.filter((t) => !t.legacy_of).length
      : codeTools.length;
    toolsCountBadge.textContent = String(visibleCodeCount);
  }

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
      renderCheckpointsTab(body);
      break;
    case "tools":
      renderToolsTab(body, snap);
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

  const subtabBtns = Array.from(
    document.querySelectorAll<HTMLButtonElement>("#codeair-subtabs [data-codeair-subtab]")
  );
  subtabBtns.forEach((btn, idx) => {
    btn.addEventListener("click", () => {
      const next = btn.dataset.codeairSubtab as CodeAirSubTab | undefined;
      if (!next) return;
      activeSubTab = next;
      const snap = getSnapRef?.();
      if (snap) renderCodeAirView(snap);
      if (next === "checkpoints") {
        void loadCodeAirHandoffs();
      }
      btn.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    });

    btn.addEventListener("keydown", (event) => {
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
    });
  });

  document.getElementById("btn-codeair-copy-url")?.addEventListener("click", () => {
    const snap = getSnapRef?.();
    if (!snap) return;
    void copyToClipboard(buildCodeAirWebMcpUrl(snap), "CodeAir WebMCP URL (?pack=code)");
  });

  document.getElementById("btn-codeair-refresh")?.addEventListener("click", () => {
    void onRefreshRef?.();
  });

  document.getElementById("btn-codeair-handoff")?.addEventListener("click", () => {
    const snap = getSnapRef?.();
    const activeWs = snap ? getActiveCodeWorkspace(snap) : null;
    void openCrossPackHandoffModal({
      sourcePackId: "code",
      sourceWorkspaceId: activeWs?.id,
      sourceWorkspaceAlias: activeWs?.alias,
    });
  });

  codeAirSubtabEventListener = (event: Event) => {
    const ce = event as CustomEvent<{ subtab?: string }>;
    const target = ce.detail?.subtab as CodeAirSubTab | undefined;
    if (!target) return;
    activeSubTab = target;
    const snap = getSnapRef?.();
    if (snap) renderCodeAirView(snap);
  };
  window.addEventListener("airlock:codeair-subtab", codeAirSubtabEventListener);
}

export function resetCodeAirViewStateForTest(): void {
  if (codeAirSubtabEventListener) {
    window.removeEventListener("airlock:codeair-subtab", codeAirSubtabEventListener);
    codeAirSubtabEventListener = null;
  }
  initialized = false;
  activeSubTab = "overview";
  getSnapRef = null;
  onSnapshotRef = null;
  onRefreshRef = null;
  cachedHandoffs = [];
}
