import "@fontsource-variable/inter";
import "@fontsource-variable/jetbrains-mono";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import {
  $,
  activateSubTab,
  copyToClipboard,
  getActiveTab,
  onTabChange,
  positionGuardrailGlider,
  setToast,
  switchTab,
  syncRailIndicator,
} from "./dom";
import {
  COLOR_SCHEME_META,
  COLOR_SCHEME_ORDER,
  getPerfTier,
  getUiDensity,
  initAppearanceEngine,
  isFullMode,
  onUiModeChange,
  saveColorScheme,
  saveUiDensity,
  setPerfTier,
  toggleUiMode,
} from "./effects";
import type {
  AuditAddedPayload,
  CommandPaletteAction,
  DashboardSnapshot,
  DiagnosticReport,
  GuardrailMode,
  HooksStatusSummary,
  HttpTrafficEntry,
  JobSummary,
  PendingElicitation,
  PendingOAuthInfo,
  PendingToolApproval,
} from "./types";
import { initAuditView, renderAuditList, appendAuditIncremental } from "./views/audit";
import { getCoreBuiltinTools } from "./views/bridge/tools-catalog";
import { initCodeAirView, renderCodeAirView } from "./views/codeair";
import { initHandoffModal, openCrossPackHandoffModal } from "./views/handoff-modal";
import {
  handleAutomationUpdatedEvent,
  initAutomationsView,
  openNewAutomationModal,
  renderAutomationsView,
} from "./views/automations";
import {
  appendTrafficIncremental,
  appendTunnelLogIncremental,
  initBridgeView,
  renderBridgeView,
  updateJobIncremental,
} from "./views/bridge";
import {
  initCommandPalette,
  openCommandPalette,
  registerCommandPaletteActions,
  type UnifiedPaletteAction,
} from "./views/command-palette";
import {
  enqueueMcpElicitation,
  enqueueOAuthConsent,
  enqueueToolApproval,
  handleJobUpdatedForModal,
  handleMcpElicitationResolvedEvent,
  reconcilePendingModalsFromSnapshot,
  handleOAuthResolvedEvent,
  handleToolApprovalResolvedEvent,
  initModals,
  openAddMcpModal,
  openDiagnosticModal,
  openHooksTrustModal,
} from "./views/modals";
import {
  initPluginsView,
  openCreateSkillModal,
  openInstallPluginModal,
  renderPluginsView,
} from "./views/plugins";
import { initGlobalCustomSelects } from "./components/custom-select";
import { initPackHost, openPackApp, renderPackHostView } from "./views/pack-host";
import { initWorkspaceView, renderWorkspaceView } from "./views/workspace";

let currentSnapshot: DashboardSnapshot | null = null;
let pendingDeferredSnapshot: DashboardSnapshot | null = null;
let ecoCoalesceTimer: ReturnType<typeof setTimeout> | null = null;
let lastSnapshotRenderMs = 0;

const ECO_SNAPSHOT_RENDER_MIN_INTERVAL_MS = 250;

function flushDeferredSnapshot(): void {
  if (ecoCoalesceTimer !== null) {
    clearTimeout(ecoCoalesceTimer);
    ecoCoalesceTimer = null;
  }
  if (pendingDeferredSnapshot && !document.hidden) {
    const next = pendingDeferredSnapshot;
    pendingDeferredSnapshot = null;
    lastSnapshotRenderMs = Date.now();
    renderSnapshot(next);
  }
}

function scheduleSnapshotRender(snap: DashboardSnapshot): void {
  if (snap.perf_tier === "eco" || snap.perf_tier === "standard") {
    setPerfTier(snap.perf_tier);
  }
  // Skip full DOM re-renders while the window is hidden (minimized / tray); flush on visibilitychange.
  if (document.hidden) {
    currentSnapshot = snap;
    pendingDeferredSnapshot = snap;
    return;
  }
  if (getPerfTier() === "eco") {
    const elapsed = Date.now() - lastSnapshotRenderMs;
    if (elapsed < ECO_SNAPSHOT_RENDER_MIN_INTERVAL_MS) {
      pendingDeferredSnapshot = snap;
      if (ecoCoalesceTimer === null) {
        ecoCoalesceTimer = setTimeout(
          flushDeferredSnapshot,
          ECO_SNAPSHOT_RENDER_MIN_INTERVAL_MS - elapsed
        );
      }
      return;
    }
  }
  pendingDeferredSnapshot = null;
  lastSnapshotRenderMs = Date.now();
  renderSnapshot(snap);
}

function getSnap(): DashboardSnapshot | null {
  return currentSnapshot;
}

function renderStatusbarMeta(snap: DashboardSnapshot): void {
  const guard = snap.allow_sensitive_reads ? "OFF" : "ON";
  const builtinCount = snap.builtin_tools_count ?? snap.builtin_tools?.length ?? 0;
  const toolsTotal = builtinCount + (snap.aggregated_tools_count ?? 0);
  $("statusbar-meta").textContent =
    `Port ${snap.server_port} · Guard ${guard} · ${toolsTotal} tools`;
}

type ViewKey = "bridge" | "plugins" | "pack-host" | "codeair" | "audit" | "automations";
const dirtyViews = new Set<ViewKey>();

function viewsForTab(tabName: string): ViewKey[] {
  if (tabName.startsWith("pack:")) {
    return ["pack-host"];
  }
  switch (tabName) {
    case "hub":
      return ["bridge", "plugins"];
    case "monitor":
      return ["bridge"];
    case "audit":
      return ["audit"];
    case "automations":
      return isFullMode() ? ["automations"] : [];
    case "codeair":
      return ["codeair"];
    case "bridge":
    default:
      return ["bridge"];
  }
}

function renderSingleView(view: ViewKey, snap: DashboardSnapshot): void {
  switch (view) {
    case "bridge":
      renderBridgeView(snap, renderSnapshot);
      break;
    case "plugins":
      renderPluginsView(snap, renderSnapshot);
      break;
    case "pack-host":
      renderPackHostView(snap);
      break;
    case "codeair":
      renderCodeAirView(snap);
      break;
    case "audit":
      renderAuditList(snap.audit_logs, getSnap);
      break;
    case "automations":
      if (isFullMode()) {
        renderAutomationsView(snap);
      }
      break;
  }
}

function markAllViewsDirty(): void {
  dirtyViews.add("bridge");
  dirtyViews.add("plugins");
  dirtyViews.add("pack-host");
  dirtyViews.add("codeair");
  dirtyViews.add("audit");
  if (isFullMode()) {
    dirtyViews.add("automations");
  }
}

function flushDirtyViewsForTab(tabName: string, snap: DashboardSnapshot): void {
  for (const view of viewsForTab(tabName)) {
    if (dirtyViews.delete(view)) {
      renderSingleView(view, snap);
    }
  }
}

function renderSnapshot(snap: DashboardSnapshot): void {
  currentSnapshot = snap;
  if (snap.perf_tier === "eco" || snap.perf_tier === "standard") {
    setPerfTier(snap.perf_tier);
  }

  document.documentElement.dataset.guardrail = snap.guardrail_mode;

  const track = $("guardrail-track");
  track.dataset.mode = snap.guardrail_mode;
  document.querySelectorAll<HTMLButtonElement>(".guardrail-btn").forEach((btn) => {
    const active = btn.dataset.guardrail === snap.guardrail_mode;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  });
  positionGuardrailGlider();

  $("rail-server-dot").className = `live-dot ${snap.server_running ? "online" : "offline"}`;
  $("rail-server-label").textContent = snap.server_running ? "Online" : "Offline";
  $("status-server-badge").textContent = snap.server_running ? `:${snap.server_port}` : "OFF";
  $("rail-port-pill").textContent = `:${snap.server_port}`;

  const bridgePill = document.getElementById("bridge-server-pill");
  if (bridgePill) {
    const bridgeStatusText = document.getElementById("bridge-server-status-text");
    bridgePill.classList.toggle("is-online", snap.server_running);
    if (bridgeStatusText) {
      bridgeStatusText.textContent = snap.server_running
        ? `Running · :${snap.server_port}`
        : "Offline";
    } else {
      bridgePill.textContent = snap.server_running ? `Running · :${snap.server_port}` : "Offline";
    }
  }

  const tunnelBadge = $("status-tunnel-badge");
  if (snap.tunnel_running) {
    tunnelBadge.textContent = snap.tunnel_url
      ? snap.tunnel_provider === "tailscale"
        ? "Tailscale"
        : "Cloudflare"
      : "Starting";
    tunnelBadge.hidden = false;
  } else {
    tunnelBadge.textContent = "Idle";
    tunnelBadge.hidden = true;
  }

  $("metric-tokens-saved").textContent = snap.metrics.tokens_saved_total.toLocaleString("en-US");
  $("metric-turns-saved").textContent = snap.metrics.turns_saved_total.toLocaleString("en-US");

  const builtinCount = snap.builtin_tools?.length ?? snap.builtin_tools_count ?? 0;
  const coreTools = getCoreBuiltinTools(snap);
  const coreCount = coreTools.length > 0 ? coreTools.length : builtinCount;
  const aggCount = snap.aggregated_tools_count ?? 0;
  $("rail-hub-count").textContent = aggCount > 0 ? `${coreCount}+${aggCount}` : String(coreCount);
  const builtinTabBadge = document.getElementById("hub-builtin-count");
  if (builtinTabBadge) {
    builtinTabBadge.textContent = String(coreCount);
  }
  $("rail-monitor-count").textContent = String((snap.http_traffic ?? []).length);
  $("audit-count-badge").textContent = String(snap.audit_logs.length);
  const autoCountEl = document.getElementById("rail-automations-count");
  if (autoCountEl) {
    autoCountEl.textContent = String(snap.automations_active_count ?? 0);
  }

  renderStatusbarMeta(snap);
  renderWorkspaceView(snap, renderSnapshot);
  markAllViewsDirty();
  flushDirtyViewsForTab(getActiveTab(), snap);

  const hooksBtn = document.getElementById("btn-hooks-trust") as HTMLButtonElement | null;
  const hs = snap.hooks_status;
  if (hooksBtn) {
    if (hs && hs.hooks_file_exists && !hs.trusted) {
      hooksBtn.hidden = false;
      hooksBtn.textContent = hs.hash_changed ? "Hooks: Changed" : "Hooks: Untrusted";
    } else {
      hooksBtn.hidden = true;
    }
  }

  reconcilePendingModalsFromSnapshot(snap);
  for (const pending of snap.pending_oauth_requests ?? []) {
    enqueueOAuthConsent(pending);
  }
  for (const pendingTool of snap.pending_tool_approvals ?? []) {
    enqueueToolApproval(pendingTool);
  }
  for (const pendingElic of snap.pending_elicitations ?? []) {
    enqueueMcpElicitation(pendingElic);
  }
}

async function refreshDashboard(): Promise<void> {
  const snap = await invoke<DashboardSnapshot>("get_dashboard_state");
  renderSnapshot(snap);
}

function toggleRail(): void {
  const shell = $("app-shell");
  const collapsed = shell.classList.toggle("rail-collapsed");
  $("btn-toggle-rail").setAttribute("aria-expanded", collapsed ? "false" : "true");
  try {
    localStorage.setItem("airlock_rail_collapsed", collapsed ? "1" : "0");
  } catch {
    // ignore storage errors
  }
  requestAnimationFrame(syncRailIndicator);
}

function buildPaletteActions(): CommandPaletteAction[] {
  const snap = currentSnapshot;
  const full = isFullMode();
  const actions: CommandPaletteAction[] = [
    ...(full
      ? [
          {
            id: "tab-automations",
            label: "Open View: Task Automations",
            hint: "Ctrl+5",
            run: () => switchTab("automations"),
          },
          {
            id: "new-automation",
            label: "Create New Task Automation",
            hint: "Automations",
            run: () => {
              switchTab("automations");
              openNewAutomationModal();
            },
          },
          {
            id: "tab-monitor",
            label: "Open View: Live Monitor",
            hint: "Ctrl+3",
            run: () => switchTab("monitor"),
          },
        ]
      : []),
    {
      id: "tab-bridge",
      label: "Open View: MCP Bridge & Security",
      hint: "Ctrl+1",
      run: () => switchTab("bridge"),
    },
    {
      id: "tab-hub",
      label: "Open View: Hub & Tools",
      hint: "Ctrl+2",
      run: () => switchTab("hub"),
    },
    {
      id: "tab-hub-memory",
      label: "Open View: Hub -> Memory Ledger",
      hint: "Hub",
      run: () => {
        switchTab("hub");
        activateSubTab("hub", "memory");
      },
    },
    {
      id: "tab-audit",
      label: "Open View: Diff & Audit Log",
      hint: full ? "Ctrl+4" : "Ctrl+3",
      run: () => switchTab("audit"),
    },
    {
      id: "tab-codeair",
      label: "Open App: CodeAir Studio (?pack=code)",
      hint: "Apps",
      run: () => switchTab("codeair"),
    },
    {
      id: "action-cross-pack-handoff",
      label: "Cross-Pack Handoff: Deliver Artifact via Core Bus",
      hint: "Handoff ↗",
      run: () => {
        void openCrossPackHandoffModal({ sourcePackId: "code" });
      },
    },
    {
      id: "toggle-ui-mode",
      label: full
        ? "UI Mode: Switch to Focus"
        : "UI Mode: Switch to Full",
      hint: full ? "Currently Full" : "Currently Focus",
      run: () => {
        toggleUiMode();
      },
    },
    {
      id: "toggle-rail",
      label: "Toggle Left Sidebar Rail",
      hint: "[",
      run: () => toggleRail(),
    },
    {
      id: "open-theme-studio",
      label: "Open Appearance Settings",
      hint: "Theme & Density",
      run: () => {
        const pop = document.getElementById("theme-studio-popover") as HTMLElement | null;
        if (pop && "togglePopover" in pop) {
          (pop as HTMLElement & { togglePopover: () => void }).togglePopover();
        }
      },
    },
    ...COLOR_SCHEME_ORDER.map((scheme) => ({
      id: `color-scheme-${scheme}`,
      label: `Theme: ${COLOR_SCHEME_META[scheme].label}`,
      hint: COLOR_SCHEME_META[scheme].desc,
      run: () => saveColorScheme(scheme),
    })),
    {
      id: "toggle-density",
      label: "Density: Toggle Compact / Default",
      hint: "Appearance",
      run: () => saveUiDensity(getUiDensity() === "compact" ? "default" : "compact"),
    },
    {
      id: "toggle-server",
      label: snap?.server_running ? "Stop MCP Server" : "Start MCP Server",
      hint: `Port ${snap?.server_port ?? 9494}`,
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>(
            snap?.server_running ? "stop_mcp_server" : "start_mcp_server"
          );
          renderSnapshot(next);
        } catch (err) {
          setToast(`Server toggle failed: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "toggle-tunnel",
      label: snap?.tunnel_running ? "Stop Remote Tunnel" : "Start Remote Tunnel",
      hint: snap?.tunnel_provider ?? "cloudflare",
      run: async () => {
        try {
          const provider = ($("tunnel-provider-select") as HTMLSelectElement).value;
          const next = await invoke<DashboardSnapshot>(
            snap?.tunnel_running ? "stop_tunnel" : "start_tunnel",
            snap?.tunnel_running ? {} : { provider }
          );
          renderSnapshot(next);
        } catch (err) {
          setToast(`Tunnel toggle failed: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "self-diag",
      label: "Jalankan MCP Self-Diagnostic",
      hint: "Health + Initialize + Tools",
      run: async () => {
        try {
          const report = await invoke<DiagnosticReport>("run_self_diagnostic");
          openDiagnosticModal(report);
        } catch (err) {
          setToast(`Self-diagnostic failed: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "copy-mcp-url",
      label: "Copy MCP Endpoint + Token",
      hint: "Clipboard",
      run: async () => {
        if (!currentSnapshot) return;
        const base =
          currentSnapshot.tunnel_url ?? `http://127.0.0.1:${currentSnapshot.server_port}`;
        await copyToClipboard(`${base}/mcp/${currentSnapshot.auth_token}`, "MCP Endpoint + Token");
      },
    },
    {
      id: "open-ws-vscode",
      label: "Open Active Workspace in VS Code",
      hint: currentSnapshot?.workspace_root ?? "",
      run: async () => {
        try {
          const msg = await invoke<string>("open_in_editor", {
            relPath: null,
            mode: "vscode",
          });
          setToast(msg);
        } catch (err) {
          setToast(`Failed to open VS Code: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "open-ws-explorer",
      label: "Open Active Workspace in Explorer",
      hint: "File Manager",
      run: async () => {
        try {
          const msg = await invoke<string>("open_in_editor", {
            relPath: null,
            mode: "explorer",
          });
          setToast(msg);
        } catch (err) {
          setToast(`Failed to open Explorer: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "guardrail-read-only",
      label: "Guardrail Mode: Read-Only",
      hint: "Block all mutations",
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>("set_guardrail_mode", {
            mode: "read_only",
          });
          renderSnapshot(next);
          setToast("Guardrail Mode: Read-Only.");
        } catch (err) {
          setToast(`Failed to set guardrail mode: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "guardrail-safe-edit",
      label: "Guardrail Mode: Safe Edit (HITL)",
      hint: "Popup konfirmasi shell/delete/commit",
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>("set_guardrail_mode", {
            mode: "safe_edit",
          });
          renderSnapshot(next);
          setToast("Guardrail Mode: Safe Edit.", "warn");
        } catch (err) {
          setToast(`Failed to set guardrail mode: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "guardrail-autonomous",
      label: "Guardrail Mode: Autonomous",
      hint: "Run automatically inside jailed workspace",
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>("set_guardrail_mode", {
            mode: "autonomous",
          });
          renderSnapshot(next);
          setToast("Guardrail Mode: Autonomous.");
        } catch (err) {
          setToast(`Failed to set guardrail mode: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "add-downstream-mcp",
      label: "Add Downstream MCP Server",
      hint: "Hub & Tools",
      run: () => {
        switchTab("hub");
        activateSubTab("hub", "aggregator");
        openAddMcpModal();
      },
    },
    {
      id: "install-agent-plugin",
      label: "Install Agent Plugin (1.0.0)",
      hint: "Hub & Plugins",
      run: () => {
        switchTab("hub");
        activateSubTab("hub", "plugins");
        openInstallPluginModal();
      },
    },
    {
      id: "rescan-agent-skills",
      label: "Rescan Agent Skills (SKILL.md)",
      hint: "Skills Catalog",
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>("rescan_skills");
          renderSnapshot(next);
          switchTab("hub");
          activateSubTab("hub", "skills");
          setToast(`Skills rescanned (${next.skills.length} found).`);
        } catch (err) {
          setToast(`Failed to rescan skills: ${String(err)}`, "warn");
        }
      },
    },
    {
      id: "new-global-skill",
      label: "Create New Global Skill (SKILL.md)",
      hint: "Skills Catalog",
      run: () => {
        switchTab("hub");
        activateSubTab("hub", "skills");
        openCreateSkillModal();
      },
    },
    {
      id: "inspect-workspace-hooks",
      label: "Inspect Workspace Lifecycle Hooks (.airlock/hooks.json)",
      hint: "Trust Gate",
      run: async () => {
        try {
          const status = await invoke<HooksStatusSummary>("get_workspace_hooks_status");
          openHooksTrustModal(status, renderSnapshot);
        } catch (err) {
          setToast(`Failed to read hooks status: ${String(err)}`, "warn");
        }
      },
    },
  ];

  actions.push({
    id: "add-mounted-workspace",
    label: "Add Mounted Workspace Folder...",
    hint: "Multi-Workspace",
    run: async () => {
      try {
        const picked = await open({
          directory: true,
          multiple: false,
          title: "Add Mounted Workspace Folder",
        });
        if (typeof picked === "string") {
          const next = await invoke<DashboardSnapshot>("add_workspace", {
            path: picked,
            alias: null,
            guardrailOverride: null,
            setDefault: false,
          });
          renderSnapshot(next);
          setToast(`Mounted: ${picked}`);
        }
      } catch (err) {
        setToast(`Failed to mount workspace: ${String(err)}`, "warn");
      }
    },
  });

  for (const ws of snap?.workspaces ?? []) {
    if (ws.enabled && !ws.is_default) {
      actions.push({
        id: `switch-default-ws-${ws.id}`,
        label: `Switch Default Workspace -> @${ws.alias}`,
        hint: ws.path,
        run: async () => {
          try {
            const next = await invoke<DashboardSnapshot>("set_default_workspace", { id: ws.id });
            renderSnapshot(next);
            setToast(`Default workspace: @${ws.alias}`);
          } catch (err) {
            setToast(`Failed to switch default workspace: ${String(err)}`, "warn");
          }
        },
      });
    }
  }

  for (const plg of snap?.plugins ?? []) {
    if (plg.enabled && plg.trusted !== false && plg.has_ui) {
      const appTitle = plg.ui_title ?? plg.pack_display_name ?? plg.name;
      actions.push({
        id: `open-pack-app-${plg.id}`,
        label: `Open App: ${appTitle}`,
        hint: plg.pack_id ? `Pack: ${plg.pack_id}` : "Pack App",
        run: () => openPackApp(plg.id),
      });
    }
  }

  for (const ws of snap?.pinned_workspaces ?? []) {
    actions.push({
      id: `switch-pin-${ws}`,
      label: `Switch Workspace (Pinned): ${ws}`,
      hint: "Workspace",
      run: async () => {
        try {
          const next = await invoke<DashboardSnapshot>("set_workspace_root", { path: ws });
          renderSnapshot(next);
        } catch (err) {
          setToast(`Failed to switch workspace: ${String(err)}`, "warn");
        }
      },
    });
  }

  return actions;
}

function classifyCorePaletteGroup(actionId: string): UnifiedPaletteAction["group"] {
  if (
    actionId.startsWith("tab-") ||
    actionId.startsWith("subtab-") ||
    actionId === "toggle-rail"
  ) {
    return "Navigation";
  }
  if (actionId.startsWith("open-pack-app-")) {
    return "AirPacks";
  }
  if (actionId.startsWith("handoff-")) {
    return "Cross-Pack Handoff";
  }
  if (actionId === "toggle-perf-tier") {
    return "Performance";
  }
  return "Navigation";
}

function buildUnifiedCorePaletteActions(): UnifiedPaletteAction[] {
  const currentTier = getPerfTier();
  const nextTier = currentTier === "eco" ? "standard" : "eco";

  const coreActions: UnifiedPaletteAction[] = buildPaletteActions()
    .filter((act) => !act.id.startsWith("open-pack-app-"))
    .map((act) => ({
      ...act,
      group: classifyCorePaletteGroup(act.id),
      shortcut: act.hint.startsWith("Ctrl+") || act.hint === "[" ? act.hint : undefined,
    }));

  coreActions.push({
    id: "handoff-open-code",
    label: "Cross-Pack Handoff (CodeAir -> AirPack)",
    hint: "Send context between packs",
    group: "Cross-Pack Handoff",
    keywords: ["handoff", "cross-pack", "codeair", "notebook", "image", "transfer"],
    run: () => {
      void openCrossPackHandoffModal({ sourcePackId: "code" });
    },
  });

  coreActions.push({
    id: "toggle-perf-tier",
    label:
      nextTier === "eco"
        ? "Switch Performance Tier: Eco Mode (Low-End Hardware)"
        : "Switch Performance Tier: Standard Mode",
    hint: `Current: ${currentTier === "eco" ? "Eco" : "Standard"}`,
    group: "Performance",
    keywords: ["eco", "standard", "performance", "tier", "celeron", "low-end", "gpu"],
    run: () => {
      setPerfTier(nextTier);
      setToast(
        `Performance Tier: ${nextTier === "eco" ? "Eco (Low-End Hardware)" : "Standard"}`
      );
    },
  });

  return coreActions;
}

function buildWindowMaxIcon(maximized: boolean): SVGSVGElement {
  const svgNs = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(svgNs, "svg");
  svg.setAttribute("viewBox", "0 0 12 12");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("width", "8");
  svg.setAttribute("height", "8");
  svg.setAttribute("stroke-width", "1.8");
  svg.setAttribute("stroke-linecap", "round");

  if (maximized) {
    const minus = document.createElementNS(svgNs, "path");
    minus.setAttribute("d", "M3.5 8.5L8.5 3.5M4.5 3.5h4v4");
    svg.append(minus);
  } else {
    const h = document.createElementNS(svgNs, "line");
    h.setAttribute("x1", "2.5");
    h.setAttribute("y1", "6");
    h.setAttribute("x2", "9.5");
    h.setAttribute("y2", "6");
    const v = document.createElementNS(svgNs, "line");
    v.setAttribute("x1", "6");
    v.setAttribute("y1", "2.5");
    v.setAttribute("x2", "6");
    v.setAttribute("y2", "9.5");
    svg.append(h, v);
  }
  return svg;
}

function initFramelessWindowControls(): void {
  const controls = document.getElementById("window-controls");
  const isTauri = Boolean(
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
  );
  const isPreview = import.meta.env.MODE === "preview";
  if (!controls || (!isTauri && !isPreview)) return;

  controls.hidden = false;
  const win = getCurrentWindow();
  const minBtn = $("win-btn-min");
  const maxBtn = $("win-btn-max");
  const closeBtn = $("win-btn-close");
  const spacer = document.querySelector<HTMLElement>(".cmdbar-spacer");

  const syncMaxState = async (): Promise<void> => {
    try {
      const max = await win.isMaximized();
      maxBtn.setAttribute("aria-label", max ? "Restore window" : "Maximize window");
      maxBtn.title = max ? "Restore" : "Maximize";
      maxBtn.replaceChildren(buildWindowMaxIcon(max));
    } catch {
      // ignore outside native window context
    }
  };

  minBtn.addEventListener("click", () => {
    (minBtn as HTMLButtonElement).blur();
    void win.minimize().catch(() => {});
  });
  maxBtn.addEventListener("click", () => {
    (maxBtn as HTMLButtonElement).blur();
    void win.toggleMaximize().then(() => syncMaxState()).catch(() => {});
  });
  closeBtn.addEventListener("click", () => {
    void win.close().catch(() => {});
  });
  spacer?.addEventListener("dblclick", () => {
    void win.toggleMaximize().then(() => syncMaxState()).catch(() => {});
  });

  window.addEventListener("blur", () => {
    controls.classList.add("is-unfocused");
  });
  window.addEventListener("focus", () => {
    controls.classList.remove("is-unfocused");
  });

  void syncMaxState();
  void win.onResized(() => {
    void syncMaxState();
  });
}

async function init(): Promise<void> {
  initAppearanceEngine();
  initFramelessWindowControls();

  try {
    if (localStorage.getItem("airlock_rail_collapsed") === "1") {
      $("app-shell").classList.add("rail-collapsed");
      $("btn-toggle-rail").setAttribute("aria-expanded", "false");
    }
  } catch {
    // ignore storage errors
  }

  $("btn-toggle-rail").addEventListener("click", toggleRail);

  $("statusbar-jobs-pill").addEventListener("click", () => {
    if (!isFullMode()) {
      toggleUiMode(false);
    }
    switchTab("monitor");
    document
      .getElementById("jobs-monitor-card")
      ?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  });

  const applyUiModeConstraints = (): void => {
    const full = isFullMode();
    const bridgeBtn = document.getElementById("tab-btn-bridge");
    const hubBtn = document.getElementById("tab-btn-hub");
    const auditBtn = document.getElementById("tab-btn-audit");
    if (bridgeBtn) bridgeBtn.title = "MCP Bridge (Ctrl+1)";
    if (hubBtn) hubBtn.title = "Hub & Tools (Ctrl+2)";
    if (auditBtn) auditBtn.title = full ? "Diff & Audit (Ctrl+4)" : "Diff & Audit (Ctrl+3)";

    if (!full) {
      const activeRail = document.querySelector<HTMLButtonElement>(".rail-btn.active");
      const activeTab = activeRail?.dataset.tab;
      if (activeTab === "monitor" || activeTab === "automations") {
        switchTab("bridge");
      }
      const activeBridgeSub = document.querySelector<HTMLButtonElement>(
        '.subtab-btn.active[data-subtab-group="bridge"]'
      );
      if (activeBridgeSub?.dataset.subtabKey === "oauth") {
        activateSubTab("bridge", "connection");
      }
      const activeHubSub = document.querySelector<HTMLButtonElement>(
        '.subtab-btn.active[data-subtab-group="hub"]'
      );
      if (activeHubSub?.dataset.subtabKey === "builtin") {
        activateSubTab("hub", "aggregator");
      }
    } else if (currentSnapshot) {
      renderAutomationsView(currentSnapshot);
    }
    requestAnimationFrame(syncRailIndicator);
  };

  onUiModeChange(() => applyUiModeConstraints());
  onTabChange((tabName) => {
    if (currentSnapshot) {
      flushDirtyViewsForTab(tabName, currentSnapshot);
    }
  });
  applyUiModeConstraints();

  $("rail-server-toggle").addEventListener("click", async () => {
    try {
      const running = currentSnapshot?.server_running ?? false;
      const next = await invoke<DashboardSnapshot>(
        running ? "stop_mcp_server" : "start_mcp_server"
      );
      renderSnapshot(next);
      setToast(
        next.server_running
          ? `MCP Server active on 127.0.0.1:${next.server_port}`
          : "MCP Server stopped.",
        next.server_running ? "info" : "offline"
      );
    } catch (err) {
      setToast(`Server error: ${String(err)}`, "warn");
    }
  });

  document.querySelectorAll<HTMLButtonElement>(".rail-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      if (btn.dataset.tab) switchTab(btn.dataset.tab);
    });
  });

  document.querySelectorAll<HTMLButtonElement>(".guardrail-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const mode = btn.dataset.guardrail as GuardrailMode | undefined;
      if (!mode) return;
      try {
        const next = await invoke<DashboardSnapshot>("set_guardrail_mode", { mode });
        renderSnapshot(next);
        setToast(`Guardrail Mode: ${mode}`, mode === "safe_edit" ? "warn" : "info");
      } catch (err) {
        setToast(`Failed to update guardrail mode: ${String(err)}`, "warn");
      }
    });
  });

  $("btn-open-palette").addEventListener("click", () => openCommandPalette());

  document.getElementById("btn-hooks-trust")?.addEventListener("click", async () => {
    try {
      const status =
        currentSnapshot?.hooks_status ??
        (await invoke<HooksStatusSummary>("get_workspace_hooks_status"));
      openHooksTrustModal(status, renderSnapshot);
    } catch (err) {
      setToast(`Failed to read hooks status: ${String(err)}`, "warn");
    }
  });

  initModals(renderSnapshot, buildPaletteActions);
  initCommandPalette();
  registerCommandPaletteActions("core", buildUnifiedCorePaletteActions);
  initWorkspaceView(getSnap, renderSnapshot);
  initBridgeView(getSnap, renderSnapshot, refreshDashboard);
  initPluginsView(getSnap, renderSnapshot);
  initPackHost(getSnap);
  initHandoffModal(getSnap, refreshDashboard);
  initCodeAirView(getSnap, renderSnapshot, refreshDashboard);
  initAuditView(getSnap, refreshDashboard);
  initAutomationsView(getSnap, renderSnapshot);
  initGlobalCustomSelects();

  document.addEventListener("keydown", (e) => {
    const tabMap: Record<string, string> = isFullMode()
      ? {
          "1": "bridge",
          "2": "hub",
          "3": "monitor",
          "4": "audit",
          "5": "automations",
        }
      : {
          "1": "bridge",
          "2": "hub",
          "3": "audit",
        };
    if ((e.ctrlKey || e.metaKey) && tabMap[e.key]) {
      e.preventDefault();
      switchTab(tabMap[e.key]);
      return;
    }
    const activeTag = document.activeElement?.tagName;
    if (
      e.key === "[" &&
      activeTag !== "INPUT" &&
      activeTag !== "TEXTAREA" &&
      activeTag !== "SELECT"
    ) {
      toggleRail();
      return;
    }
    if (
      e.key === "?" &&
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey &&
      activeTag !== "INPUT" &&
      activeTag !== "TEXTAREA" &&
      activeTag !== "SELECT" &&
      !(document.activeElement as HTMLElement | null)?.isContentEditable
    ) {
      const dlg = document.getElementById("shortcuts-dialog") as HTMLDialogElement | null;
      if (dlg && !dlg.open) {
        dlg.showModal();
      }
      return;
    }
    if (e.key === "Escape") {
      const anyDialogOpen = Array.from(document.querySelectorAll("dialog")).some((d) => d.open);
      if (!anyDialogOpen) {
        const wsDropdown = $("workspace-dropdown");
        if (!wsDropdown.hidden) {
          wsDropdown.hidden = true;
          const toggleBtn = $("btn-recent-workspaces");
          toggleBtn.setAttribute("aria-expanded", "false");
          toggleBtn.focus();
          return;
        }
      }
    }
  });

  window.addEventListener("resize", () => {
    positionGuardrailGlider();
    syncRailIndicator();
  });

  const shortcutsCloseBtn = document.getElementById("btn-close-shortcuts");
  shortcutsCloseBtn?.addEventListener("click", () => {
    const dlg = document.getElementById("shortcuts-dialog") as HTMLDialogElement | null;
    dlg?.close();
  });

  const isTauri = Boolean(
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
  );
  const isPreview = import.meta.env.MODE === "preview";

  if (isTauri || isPreview) {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) {
        flushDeferredSnapshot();
      }
    });

    await listen<DashboardSnapshot>("dashboard-updated", (event) => {
      scheduleSnapshotRender(event.payload);
    });

    await listen<HttpTrafficEntry>("http-traffic-added", (event) => {
      appendTrafficIncremental(currentSnapshot, event.payload);
    });

    await listen<AuditAddedPayload>("audit-added", (event) => {
      appendAuditIncremental(currentSnapshot, event.payload, getSnap);
    });

    await listen<string>("tunnel-log-added", (event) => {
      appendTunnelLogIncremental(currentSnapshot, event.payload);
    });

    await listen<string>("tunnel-dropped", (event) => {
      setToast(
        `Tunnel (${event.payload}) disconnected unexpectedly. Open MCP Bridge to reconnect.`,
        "warn"
      );
    });

    await listen<PendingOAuthInfo>("oauth-consent-request", (event) => {
      enqueueOAuthConsent(event.payload);
    });

    await listen<string>("oauth-consent-resolved", (event) => {
      handleOAuthResolvedEvent(event.payload);
    });

    await listen<PendingToolApproval>("tool-approval-request", (event) => {
      enqueueToolApproval(event.payload);
    });

    await listen<string>("tool-approval-resolved", (event) => {
      handleToolApprovalResolvedEvent(event.payload);
    });

    await listen<PendingElicitation>("mcp-elicitation-request", (event) => {
      enqueueMcpElicitation(event.payload);
    });

    await listen<string>("mcp-elicitation-resolved", (event) => {
      handleMcpElicitationResolvedEvent(event.payload);
    });

    await listen<JobSummary>("job-updated", (event) => {
      updateJobIncremental(currentSnapshot, event.payload, renderSnapshot);
      handleJobUpdatedForModal(event.payload);
    });

    await listen<unknown>("automation-updated", () => {
      void handleAutomationUpdatedEvent();
    });

    await listen<HooksStatusSummary>("hooks-trust-required", (event) => {
      const hooksBtn = document.getElementById("btn-hooks-trust") as HTMLButtonElement | null;
      if (hooksBtn) {
        hooksBtn.hidden = false;
        hooksBtn.textContent = event.payload.hash_changed ? "Hooks: Changed" : "Hooks: Untrusted";
      }
      setToast(
        `Hooks @${event.payload.workspace_alias} are not trusted yet. Open Command Palette (Ctrl+K) to inspect.`,
        "warn"
      );
    });

    await refreshDashboard();

    if (isPreview) {
      const { mountPreviewController } = await import("./dev/preview-toolbar");
      await mountPreviewController(renderSnapshot);
    }

    if (isTauri) {
      void invoke<{
      current_version: string;
      latest_version: string;
      update_available: boolean;
      release_url: string;
      asset_name: string | null;
      asset_download_url: string | null;
      checksums_download_url: string | null;
      portable_mode: boolean;
    }>("check_for_updates")
      .then((res) => {
        if (res.update_available) {
          const edition = res.portable_mode ? "Portable" : "Installer";
          if (res.asset_name && res.asset_download_url && res.checksums_download_url) {
            setToast(
              `AirLock v${res.latest_version} available (${edition}). Click the button below to download & verify SHA-256.`,
              "info",
              {
                actionLabel: "Download & Verify Update",
                onAction: async () => {
                  setToast(`Mengunduh & memverifikasi ${res.asset_name}...`, "info");
                  try {
                    const dl = await invoke<{
                      asset_name: string;
                      saved_path: string;
                      sha256_hex: string;
                      verified: boolean;
                      portable_mode: boolean;
                    }>("download_and_verify_update", {
                      assetName: res.asset_name,
                      assetUrl: res.asset_download_url,
                      checksumsUrl: res.checksums_download_url,
                      portableMode: res.portable_mode,
                    });
                    const msg = await invoke<string>("launch_verified_update", {
                      savedPath: dl.saved_path,
                      portableMode: dl.portable_mode,
                    });
                    setToast(`SHA-256 terverifikasi (${dl.sha256_hex.slice(0, 12)}...). ${msg}`, "info");
                  } catch (err) {
                    setToast(`Verified update failed: ${String(err)}`, "warn");
                  }
                },
              }
            );
          } else {
            setToast(
              `AirLock v${res.latest_version} available (${edition}). Check GitHub Releases to update.`,
              "info"
            );
          }
        }
      })
      .catch(() => {
        // Silent ignore when offline or rate-limited
      });
    }
  }
  requestAnimationFrame(() => {
    positionGuardrailGlider();
    syncRailIndicator();
  });
}

void init();
