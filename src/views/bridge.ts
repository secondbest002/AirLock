import { invoke } from "@tauri-apps/api/core";
import {
  $,
  activateSubTab,
  copyToClipboard,
  initSubTabs,
  maskToken,
  setToast,
  syncRailIndicator,
} from "../dom";
import {
  PRESET_CATEGORY_LABELS,
  buildAntigravityCliCommand,
  generateClientPreset,
  getVisibleClientPresets,
  type PresetCategory,
} from "../presets";
import { isFullMode, loadAppearance, onUiModeChange, syncAppearanceUI } from "../effects";
import {
  computeActiveWebMcpCount,
  getCoreBuiltinTools,
  renderHubBuiltinTools,
} from "./bridge/tools-catalog";
import {
  UI_STORAGE_KEYS,
  exportUiPreferencesJson,
  importUiPreferencesJson,
  readStorage,
} from "../storage";
import type {
  DashboardSnapshot,
  DiagnosticReport,
  HttpTrafficEntry,
  McpToolSurface,
  OAuthClientSummary,
} from "../types";
import {
  openAddMcpModal,
  openDiagnosticModal,
  openPresetConfigModal,
  openTrafficInspectorModal,
} from "./modals";

import { SIM_DEFAULTS } from "./bridge/simulator-presets";
import {
  renderActiveLspServers,
  renderBackgroundJobs,
  updateJobIncremental,
} from "./bridge/jobs";
import { renderDownstreamMcps } from "./bridge/downstream";
import { bindPlaygroundHandlers, syncPlaygroundWorkspaces } from "./bridge/playground";
export { updateJobIncremental };


let secretsVisible = false;
let trafficSearchQuery = "";
let trafficStatusFilter = "all";
let lastPulseAt = 0;
let pulseClearTimer: number | null = null;
const MIN_PULSE_GAP_MS = 180;

function renderSignalPipeline(snap: DashboardSnapshot): void {
  const pill = document.getElementById("pipeline-live-pill");
  if (pill) {
    pill.textContent = snap.server_running ? `ONLINE · :${snap.server_port}` : "OFFLINE";
    pill.className = `badge ${snap.server_running ? "badge-ok" : "badge-muted"}`;
  }

  const reqCount = (snap.http_traffic ?? []).length;
  const oauthCount = (snap.oauth_clients ?? []).length;
  const tunnelLabel = snap.tunnel_running
    ? snap.tunnel_url
      ? "Tunnel ONLINE"
      : "Tunnel STARTING"
    : "Local Only";

  const mounted = snap.workspaces ?? [];
  const enabledWs = mounted.filter((w) => w.enabled);
  const defWs = mounted.find((w) => w.is_default) ?? enabledWs[0] ?? null;
  const defAlias = defWs ? defWs.alias : "workspace";
  const lspCount = (snap.active_lsp_servers ?? []).length;

  const clientVal = document.getElementById("pipe-client-val");
  const clientSub = document.getElementById("pipe-client-sub");
  if (clientVal) clientVal.textContent = `${reqCount} reqs`;
  if (clientSub) clientSub.textContent = `${oauthCount} OAuth`;

  const transVal = document.getElementById("pipe-transport-val");
  const transSub = document.getElementById("pipe-transport-sub");
  if (transVal) transVal.textContent = `127.0.0.1:${snap.server_port}`;
  if (transSub) transSub.textContent = tunnelLabel;

  const sealVal = document.getElementById("pipe-seal-val");
  const sealSub = document.getElementById("pipe-seal-sub");
  if (sealVal) sealVal.textContent = snap.guardrail_mode.toUpperCase();
  if (sealSub) {
    sealSub.textContent = snap.allow_sensitive_reads
      ? "Bearer + OAuth 2.1"
      : "Bearer + OAuth · Guard ON";
  }

  const wsVal = document.getElementById("pipe-ws-val");
  const wsSub = document.getElementById("pipe-ws-sub");
  if (wsVal) wsVal.textContent = `@${defAlias}`;
  if (wsSub) wsSub.textContent = `${enabledWs.length || 1} mounted · ${lspCount} LSP`;

  const monActiveJobs = document.getElementById("mon-kpi-active-jobs");
  if (monActiveJobs) {
    const runningCount = (snap.background_jobs ?? []).filter((j) => j.status === "running").length;
    monActiveJobs.textContent = String(runningCount);
  }
}

function renderTrafficSparkline(traffic: HttpTrafficEntry[]): void {
  const svg = document.getElementById("traffic-sparkline");
  if (!svg) return;

  const bucketCount = 24;
  const buckets = new Array<number>(bucketCount).fill(0);
  const recent = traffic.slice(-60);

  if (recent.length > 0 && recent.length <= bucketCount) {
    const startIdx = bucketCount - recent.length;
    for (let i = 0; i < recent.length; i++) {
      buckets[startIdx + i] = 1;
    }
  } else if (recent.length > bucketCount) {
    for (let i = 0; i < recent.length; i++) {
      const b = Math.min(bucketCount - 1, Math.floor((i * bucketCount) / recent.length));
      buckets[b] += 1;
    }
  }

  const peak = Math.max(0, ...buckets);
  const avgMs =
    recent.length > 0
      ? Math.round(recent.reduce((sum, item) => sum + item.duration_ms, 0) / recent.length)
      : 0;
  const errCount = recent.filter((item) => item.status >= 400).length;

  const peakEl = document.getElementById("spark-peak-label");
  const avgEl = document.getElementById("spark-avg-ms-label");
  const errEl = document.getElementById("spark-err-rate-label");
  if (peakEl) peakEl.textContent = `Peak ${peak}`;
  if (avgEl) avgEl.textContent = `Avg ${avgMs}ms`;
  if (errEl) errEl.textContent = `${errCount} err`;

  const kpiReq = document.getElementById("mon-kpi-requests");
  const kpiLat = document.getElementById("mon-kpi-latency");
  const kpiErr = document.getElementById("mon-kpi-err-rate");
  if (kpiReq) kpiReq.textContent = String(traffic.length);
  if (kpiLat) kpiLat.textContent = `${avgMs} ms`;
  if (kpiErr) {
    const pct = recent.length > 0 ? ((errCount / recent.length) * 100).toFixed(1) : "0.0";
    kpiErr.textContent = `${pct}%`;
  }

  const svgNs = "http://www.w3.org/2000/svg";
  const width = 240;
  const height = 36;
  const padY = 4;
  const usableH = height - padY * 2;
  const maxVal = Math.max(1, peak);

  const slotW = width / bucketCount;
  const barW = Number((slotW * 0.62).toFixed(1));
  const nodes: SVGElement[] = [];

  buckets.forEach((val, idx) => {
    const ratio = val > 0 ? Math.max(0.18, val / maxVal) : 0.08;
    const barH = Number((ratio * usableH).toFixed(1));
    const x = Number((idx * slotW + (slotW - barW) / 2).toFixed(1));
    const y = Number((height - padY - barH).toFixed(1));

    const rect = document.createElementNS(svgNs, "rect");
    rect.setAttribute("x", String(x));
    rect.setAttribute("y", String(y));
    rect.setAttribute("width", String(barW));
    rect.setAttribute("height", String(barH));
    rect.setAttribute("rx", "1.5");
    if (val === 0) {
      rect.setAttribute("fill", "var(--border-default)");
      rect.setAttribute("opacity", "0.4");
    } else if (errCount > 0 && idx === bucketCount - 1) {
      rect.setAttribute("fill", "var(--status-danger)");
      rect.setAttribute("opacity", "0.9");
    } else {
      rect.setAttribute("fill", "var(--status-ok)");
      rect.setAttribute("opacity", idx >= bucketCount - 4 ? "0.95" : "0.78");
    }
    nodes.push(rect);
  });
  svg.replaceChildren(...nodes);
}

function triggerPipelinePulse(entry: HttpTrafficEntry): void {
  const now = performance.now();
  if (now - lastPulseAt < MIN_PULSE_GAP_MS) return;
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  lastPulseAt = now;

  const preview = entry.response_preview ?? "";
  const pulseColor =
    entry.status >= 400
      ? "var(--status-danger)"
      : preview.includes("AUTO_PROMOTED_TO_BACKGROUND_JOB") || preview.includes("[HARNESS_HINT:")
        ? "var(--status-warn)"
        : "var(--accent-fg)";

  const pipelineEl = document.getElementById("airlock-signal-pipeline");
  if (pipelineEl && pipelineEl.getBoundingClientRect().width > 0) {
    const packetIds = ["conduit-packet-1", "conduit-packet-2", "conduit-packet-3"];
    packetIds.forEach((id, idx) => {
      const circle = document.getElementById(id);
      if (!circle || typeof circle.animate !== "function") return;
      circle.setAttribute("fill", pulseColor);
      circle.animate(
        [
          { transform: "translateX(0px)", opacity: 0 },
          { opacity: 1, offset: 0.16 },
          { transform: "translateX(225px)", opacity: 0.95, offset: 0.84 },
          { transform: "translateX(225px)", opacity: 0 },
        ],
        {
          duration: 420,
          delay: idx * 105,
          easing: "cubic-bezier(0.16, 1, 0.3, 1)",
          fill: "none",
        }
      );
    });
  }

  const pipeNodes = document.querySelectorAll<HTMLElement>(".pipeline-node, .conduit-node");
  pipeNodes.forEach((n) => n.classList.add("is-pulsing"));
  const monDot = document.getElementById("monitor-pulse-dot");
  monDot?.classList.add("is-pulsing");
  if (pulseClearTimer !== null) {
    window.clearTimeout(pulseClearTimer);
  }
  pulseClearTimer = window.setTimeout(() => {
    pipeNodes.forEach((n) => n.classList.remove("is-pulsing"));
    monDot?.classList.remove("is-pulsing");
  }, 520);
}

function renderSecrets(snap: DashboardSnapshot): void {
  const tokenEl = $("mcp-auth-token");
  tokenEl.textContent = secretsVisible ? snap.auth_token : maskToken(snap.auth_token);

  const tunnelUrlEl = $("public-tunnel-url");
  if (snap.tunnel_url) {
    tunnelUrlEl.textContent = secretsVisible
      ? `${snap.tunnel_url}/mcp/${snap.auth_token}`
      : `${snap.tunnel_url}/mcp/${maskToken(snap.auth_token)}`;
  } else {
    tunnelUrlEl.textContent = snap.tunnel_status;
  }

  const toggleBtn = $("btn-toggle-secrets");
  toggleBtn.setAttribute("aria-pressed", secretsVisible ? "true" : "false");
  toggleBtn.innerHTML = secretsVisible
    ? `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19m-6.72-1.07a3 3 0 1 1-4.24-4.24"></path><line x1="1" y1="1" x2="23" y2="23"></line></svg> Hide`
    : `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"></path><circle cx="12" cy="12" r="3"></circle></svg> Show`;
}

function updateCloudflareNamedVisibility(): void {
  const provider = ($("tunnel-provider-select") as HTMLSelectElement).value;
  $("cf-named-fields").hidden = provider !== "cloudflare_named";
}

function matchesTrafficFilter(item: HttpTrafficEntry): boolean {
  if (trafficStatusFilter === "2xx" && item.status >= 300) {
    return false;
  }
  if (trafficStatusFilter === "err" && item.status < 400) {
    return false;
  }
  const q = trafficSearchQuery.trim().toLowerCase();
  if (!q) return true;
  const hay = `${item.method} ${item.path} ${item.rpc_method ?? ""} ${item.note} ${item.status}`.toLowerCase();
  return hay.includes(q);
}

function buildTrafficRow(item: HttpTrafficEntry): HTMLTableRowElement {
  const tr = document.createElement("tr");
  tr.className = "traffic-row-clickable";
  tr.tabIndex = 0;
  tr.title = "Click to view raw request & response payload";
  const openModal = (): void => openTrafficInspectorModal(item);
  tr.addEventListener("click", openModal);
  tr.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openModal();
    }
  });

  const tdTime = document.createElement("td");
  tdTime.textContent = item.timestamp;

  const tdMethod = document.createElement("td");
  tdMethod.textContent = item.method;

  const tdRpc = document.createElement("td");
  tdRpc.textContent = item.rpc_method ? `${item.path} · ${item.rpc_method}` : item.path;

  const tdStatus = document.createElement("td");
  tdStatus.textContent = String(item.status);
  tdStatus.className =
    item.status < 300 ? "http-ok" : item.status < 400 ? "http-warn" : "http-err";

  const tdDur = document.createElement("td");
  tdDur.textContent = `${item.duration_ms}ms`;

  const tdNote = document.createElement("td");
  const noteSpan = document.createElement("span");
  noteSpan.textContent = item.note;
  tdNote.appendChild(noteSpan);

  const preview = item.response_preview ?? "";
  const badges: Array<{ label: string; cls: string; title: string }> = [];
  if (preview.includes("[HARNESS_HINT:")) {
    badges.push({
      label: "HARNESS",
      cls: "status-online",
      title: "WebMCP Session Harness injected a steering hint",
    });
  }
  if (preview.includes("=== WORKSPACE RULES")) {
    badges.push({
      label: "RULES",
      cls: "status-online",
      title: "Workspace GEMINI.md rules injected automatically",
    });
  }
  if (preview.includes("AUTO_PROMOTED_TO_BACKGROUND_JOB")) {
    badges.push({
      label: "AUTO-JOB",
      cls: "status-warn",
      title: "Slow execution auto-promoted to background JobManager",
    });
  }
  for (const b of badges) {
    const tag = document.createElement("span");
    tag.className = `status-dot ${b.cls}`;
    tag.style.marginLeft = "6px";
    tag.style.fontSize = "10px";
    tag.textContent = b.label;
    tag.title = b.title;
    tdNote.appendChild(tag);
  }

  tr.append(tdTime, tdMethod, tdRpc, tdStatus, tdDur, tdNote);
  return tr;
}

let cachedOAuthClients: OAuthClientSummary[] = [];
let oauthSearchQuery = "";
let oauthFilterMode: "all" | "active" | "idle" = "all";
let lastOAuthOnSnapshot: ((snap: DashboardSnapshot) => void) | null = null;

function shortClientId(id: string): string {
  if (id.length <= 16) return id;
  return `${id.slice(0, 8)}…${id.slice(-4)}`;
}

function formatRedirectUri(uris: string[]): { display: string; full: string } {
  if (!uris || uris.length === 0) return { display: "—", full: "" };
  const full = uris.join(", ");
  const first = uris[0].replace(/^https?:\/\//i, "");
  const suffix = uris.length > 1 ? ` (+${uris.length - 1})` : "";
  return { display: `${first}${suffix}`, full };
}

function isOAuthClientActive(client: OAuthClientSummary): boolean {
  return client.active_access_tokens > 0 || client.active_refresh_tokens > 0;
}

function renderOAuthClientsView(): void {
  const tbody = $("oauth-clients-body");
  tbody.innerHTML = "";

  const clients = cachedOAuthClients;
  const onSnapshot = lastOAuthOnSnapshot;

  const revokeAllBtn = $("btn-revoke-all-oauth") as HTMLButtonElement;
  revokeAllBtn.disabled = clients.length === 0;
  const oauthCountEl = document.getElementById("bridge-oauth-count");
  if (oauthCountEl) oauthCountEl.textContent = String(clients.length);

  const activeCount = clients.filter(isOAuthClientActive).length;
  const idleCount = clients.length - activeCount;
  const trustedCount = clients.filter((c) => c.trusted).length;
  const onceCount = clients.length - trustedCount;
  const totalAccess = clients.reduce((sum, c) => sum + (c.active_access_tokens || 0), 0);
  const totalRefresh = clients.reduce((sum, c) => sum + (c.active_refresh_tokens || 0), 0);

  const kpiTotal = document.getElementById("oauth-kpi-total");
  const kpiTotalSub = document.getElementById("oauth-kpi-total-sub");
  const kpiTrust = document.getElementById("oauth-kpi-trust");
  const kpiTokens = document.getElementById("oauth-kpi-tokens");
  if (kpiTotal) kpiTotal.textContent = String(clients.length);
  if (kpiTotalSub) kpiTotalSub.textContent = `${activeCount} active · ${idleCount} idle`;
  if (kpiTrust) kpiTrust.textContent = `${trustedCount} Trusted · ${onceCount} Once`;
  if (kpiTokens) kpiTokens.textContent = `${totalAccess} Access · ${totalRefresh} Refresh`;

  const countAll = document.getElementById("oauth-count-all");
  const countActive = document.getElementById("oauth-count-active");
  const countIdle = document.getElementById("oauth-count-idle");
  if (countAll) countAll.textContent = String(clients.length);
  if (countActive) countActive.textContent = String(activeCount);
  if (countIdle) countIdle.textContent = String(idleCount);

  if (clients.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 5;
    td.className = "traffic-empty";
    td.textContent = "No OAuth clients registered yet.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  const q = oauthSearchQuery.trim().toLowerCase();
  const filtered = clients.filter((client) => {
    const active = isOAuthClientActive(client);
    if (oauthFilterMode === "active" && !active) return false;
    if (oauthFilterMode === "idle" && active) return false;
    if (!q) return true;
    const hay = [
      client.client_name ?? "",
      client.client_id,
      client.trusted ? "trusted" : "once",
      ...(client.redirect_uris ?? []),
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });

  if (filtered.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 5;
    td.className = "traffic-empty";
    td.textContent = "No OAuth clients match the current filter.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const client of filtered) {
    const tr = document.createElement("tr");
    const active = isOAuthClientActive(client);

    const tdClient = document.createElement("td");
    const clientWrap = document.createElement("div");
    clientWrap.className = "oauth-client-cell";

    const displayName = client.client_name ? client.client_name : client.client_id;
    const avatar = document.createElement("span");
    avatar.className = "oauth-client-avatar";
    avatar.textContent = displayName.trim().slice(0, 1).toUpperCase() || "O";

    const meta = document.createElement("div");
    meta.className = "oauth-client-meta";

    const nameEl = document.createElement("span");
    nameEl.className = "oauth-client-name";
    nameEl.textContent = displayName;
    nameEl.title = displayName;

    const idRow = document.createElement("span");
    idRow.className = "oauth-client-id-row";

    const idText = document.createElement("code");
    idText.className = "oauth-client-id";
    idText.textContent = shortClientId(client.client_id);
    idText.title = client.client_id;

    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "oauth-copy-id-btn";
    copyBtn.title = `Copy Client ID (${client.client_id})`;
    copyBtn.setAttribute("aria-label", `Copy client ID ${client.client_id}`);
    copyBtn.textContent = "Copy";
    copyBtn.addEventListener("click", () => {
      void copyToClipboard(client.client_id, "OAuth Client ID");
    });

    idRow.append(idText, copyBtn);
    meta.append(nameEl, idRow);
    clientWrap.append(avatar, meta);
    tdClient.appendChild(clientWrap);

    const tdTrust = document.createElement("td");
    const pill = document.createElement("span");
    pill.className = `oauth-trust-pill ${client.trusted ? "is-trusted" : "is-once"}`;
    pill.textContent = client.trusted ? "TRUSTED" : "ONCE";
    tdTrust.appendChild(pill);

    const tdTokens = document.createElement("td");
    const tokenSpan = document.createElement("span");
    tokenSpan.className = `oauth-tokens-text ${active ? "is-active" : "is-idle"}`;
    tokenSpan.textContent = `${client.active_access_tokens} access · ${client.active_refresh_tokens} refresh`;
    tdTokens.appendChild(tokenSpan);

    const tdRedirect = document.createElement("td");
    const uriInfo = formatRedirectUri(client.redirect_uris);
    const uriEl = document.createElement("span");
    uriEl.className = "oauth-uri-cell";
    uriEl.textContent = uriInfo.display;
    if (uriInfo.full) uriEl.title = uriInfo.full;
    tdRedirect.appendChild(uriEl);

    const tdAction = document.createElement("td");
    tdAction.className = "oauth-col-right";
    const revokeBtn = document.createElement("button");
    revokeBtn.type = "button";
    revokeBtn.className = "btn btn-secondary btn-xs oauth-revoke-btn";
    revokeBtn.textContent = "Revoke";
    revokeBtn.addEventListener("click", async () => {
      try {
        const snap = await invoke<DashboardSnapshot>("revoke_oauth_client", {
          clientId: client.client_id,
        });
        if (onSnapshot) onSnapshot(snap);
        setToast(`Client OAuth ${shortClientId(client.client_id)} dicabut.`);
      } catch (err) {
        setToast(`Failed to revoke client: ${String(err)}`);
      }
    });
    tdAction.appendChild(revokeBtn);

    tr.append(tdClient, tdTrust, tdTokens, tdRedirect, tdAction);
    tbody.appendChild(tr);
  }
}

function renderOAuthClients(
  clients: OAuthClientSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  cachedOAuthClients = clients;
  lastOAuthOnSnapshot = onSnapshot;
  renderOAuthClientsView();
}

export function renderHttpTraffic(traffic: HttpTrafficEntry[]): void {
  renderTrafficSparkline(traffic);
  const tbody = $("http-traffic-body") as HTMLTableSectionElement;
  const filtered = [...traffic].reverse().filter(matchesTrafficFilter);
  $("traffic-count-label").textContent =
    filtered.length === traffic.length
      ? `${traffic.length} requests`
      : `${filtered.length} / ${traffic.length} requests`;
  const railMon = document.getElementById("rail-monitor-count");
  if (railMon) railMon.textContent = String(traffic.length);

  tbody.innerHTML = "";

  if (filtered.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 6;
    td.className = "traffic-empty";
    td.textContent =
      traffic.length === 0
        ? "No HTTP traffic recorded in this session."
        : "No traffic matches the filter.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const item of filtered) {
    tbody.appendChild(buildTrafficRow(item));
  }
}

export function appendTrafficIncremental(
  snap: DashboardSnapshot | null,
  entry: HttpTrafficEntry
): void {
  if (snap) {
    snap.http_traffic.push(entry);
    if (snap.http_traffic.length > 60) {
      snap.http_traffic.splice(0, snap.http_traffic.length - 60);
    }
    const visibleCount = snap.http_traffic.filter(matchesTrafficFilter).length;
    $("traffic-count-label").textContent =
      visibleCount === snap.http_traffic.length
        ? `${snap.http_traffic.length} requests`
        : `${visibleCount} / ${snap.http_traffic.length} requests`;
    const railMon = document.getElementById("rail-monitor-count");
    if (railMon) railMon.textContent = String(snap.http_traffic.length);
    const pipeClientVal = document.getElementById("pipe-client-val");
    if (pipeClientVal) pipeClientVal.textContent = `${snap.http_traffic.length} reqs`;
  }

  renderTrafficSparkline(snap ? snap.http_traffic : [entry]);
  triggerPipelinePulse(entry);

  if (!matchesTrafficFilter(entry)) {
    return;
  }

  const tbody = $("http-traffic-body") as HTMLTableSectionElement;
  const emptyCell = tbody.querySelector(".traffic-empty");
  if (emptyCell) {
    tbody.innerHTML = "";
  }

  tbody.prepend(buildTrafficRow(entry));
  while (tbody.rows.length > 60) {
    tbody.deleteRow(tbody.rows.length - 1);
  }
}

export function appendTunnelLogIncremental(
  snap: DashboardSnapshot | null,
  line: string
): void {
  if (snap) {
    snap.tunnel_logs.push(line);
    if (snap.tunnel_logs.length > 120) {
      snap.tunnel_logs.splice(0, snap.tunnel_logs.length - 120);
    }
  }
  const pre = $("tunnel-logs-pre");
  if (pre.textContent === "No tunnel logs yet.") {
    pre.textContent = line;
  } else {
    pre.textContent = `${pre.textContent}\n${line}`;
  }
  pre.scrollTop = pre.scrollHeight;
}


export function renderBridgeView(
  snap: DashboardSnapshot,
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  const hubSub = document.getElementById("hub-tools-subtitle");
  if (hubSub) {
    const nsCode = document.createElement("code");
    nsCode.className = "md-inline-code";
    nsCode.textContent = "namespace__tool";
    const coreCount = getCoreBuiltinTools(snap).length;
    const totalCount = snap.builtin_tools?.length ?? snap.builtin_tools_count ?? 0;
    const toolsSummary =
      coreCount > 0
        ? `${coreCount} Core tools (${totalCount} total across packs)`
        : `${totalCount} token-saving tools`;
    hubSub.replaceChildren(
      document.createTextNode("Merge downstream MCP servers ("),
      nsCode,
      document.createTextNode(`), manage Agent Plugins & Skills, and inspect ${toolsSummary}.`)
    );
  }
  renderHubBuiltinTools(snap);
  $("local-mcp-url").textContent = `http://127.0.0.1:${snap.server_port}/mcp`;

  const portInput = $("server-port-input") as HTMLInputElement;
  if (document.activeElement !== portInput) {
    portInput.value = String(snap.server_port);
  }

  renderSecrets(snap);
  renderGeminiDirectConnect(snap);

  const webmcpBadge = $("bridge-webmcp-profile-badge");
  const isCompact = (snap.webmcp_default_profile ?? "compact") === "compact";
  const rawExecMode = snap.webmcp_execution_mode ?? "chat";
  const execMode = (["chat", "task", "efficiency", "accuracy", "hardcore"] as const).includes(
    rawExecMode
  )
    ? rawExecMode
    : "chat";
  const rawSurface = snap.webmcp_tool_surface ?? "implement";
  const toolSurface: McpToolSurface = (["implement", "audit", "core"] as const).includes(
    rawSurface
  )
    ? rawSurface
    : "implement";
  const compactCount = computeActiveWebMcpCount(snap);
  const modeLabel = execMode.charAt(0).toUpperCase() + execMode.slice(1);
  webmcpBadge.textContent = isCompact
    ? `Compact · ${modeLabel} (${compactCount} tools)`
    : `Full · ${modeLabel}`;
  webmcpBadge.className = "bridge-meta-text";

  const webmcpProfileSel = $("webmcp-profile-select") as HTMLSelectElement;
  if (document.activeElement !== webmcpProfileSel) {
    webmcpProfileSel.value = snap.webmcp_default_profile ?? "compact";
  }
  const webmcpModeSel = $("webmcp-mode-select") as HTMLSelectElement;
  if (document.activeElement !== webmcpModeSel) {
    webmcpModeSel.value = execMode;
  }
  const webmcpSurfaceSel = $("webmcp-surface-select") as HTMLSelectElement;
  if (document.activeElement !== webmcpSurfaceSel) {
    webmcpSurfaceSel.value = toolSurface;
  }
  const promoteInput = $("webmcp-promote-input") as HTMLInputElement;
  if (document.activeElement !== promoteInput) {
    promoteInput.value = String(snap.webmcp_auto_promote_secs ?? 18);
  }
  const pollInput = $("webmcp-poll-input") as HTMLInputElement;
  if (document.activeElement !== pollInput) {
    pollInput.value = String(snap.webmcp_poll_wait_secs ?? 22);
  }
  const rpcTimeoutInput = $("webmcp-rpc-timeout-input") as HTMLInputElement;
  if (document.activeElement !== rpcTimeoutInput) {
    rpcTimeoutInput.value = String(snap.webmcp_rpc_timeout_secs ?? 32);
  }
  const maxCharsInput = $("webmcp-max-chars-input") as HTMLInputElement;
  if (document.activeElement !== maxCharsInput) {
    maxCharsInput.value = String(snap.webmcp_max_output_chars ?? 6000);
  }
  ($("toggle-webmcp-sse") as HTMLInputElement).checked = Boolean(snap.webmcp_sse_keepalive);
  ($("toggle-webmcp-write-delegation") as HTMLInputElement).checked = Boolean(
    snap.webmcp_allow_write_delegation
  );
  ($("toggle-webmcp-expose-skills") as HTMLInputElement).checked = Boolean(
    snap.webmcp_expose_skills
  );
  ($("toggle-webmcp-session-harness") as HTMLInputElement).checked = Boolean(
    snap.webmcp_session_harness
  );
  ($("toggle-webmcp-auto-verify-edit") as HTMLInputElement).checked = Boolean(
    snap.webmcp_auto_verify_on_edit
  );
  ($("toggle-webmcp-auto-handoff") as HTMLInputElement).checked =
    snap.webmcp_auto_handoff_dir ?? true;
  ($("toggle-webmcp-allow-image") as HTMLInputElement).checked = Boolean(
    snap.webmcp_allow_image_content
  );

  const btnServer = $("btn-toggle-server");
  btnServer.textContent = snap.server_running ? "Stop Server" : "Start Server";
  btnServer.className = `btn ${snap.server_running ? "btn-danger-subtle" : "btn-mono-primary"}`;

  const btnTunnel = $("btn-toggle-tunnel");
  btnTunnel.textContent = snap.tunnel_running ? "Stop Tunnel" : "Start Tunnel";
  btnTunnel.className = `btn ${snap.tunnel_running ? "btn-danger-subtle" : "btn-secondary"} btn-xs`;

  const tunnelStatusPill = document.getElementById("bridge-tunnel-status-pill");
  const tunnelStatusText = document.getElementById("bridge-tunnel-status-text");
  if (tunnelStatusPill) {
    tunnelStatusPill.classList.toggle("is-online", Boolean(snap.tunnel_running && snap.tunnel_url));
  }
  if (tunnelStatusText) {
    tunnelStatusText.textContent = snap.tunnel_running
      ? snap.tunnel_url
        ? "Active"
        : "Starting"
      : "Inactive";
  }

  const providerSel = $("tunnel-provider-select") as HTMLSelectElement;
  if (snap.tunnel_running || document.activeElement !== providerSel) {
    providerSel.value = snap.tunnel_provider;
  }
  providerSel.disabled = snap.tunnel_running;
  updateCloudflareNamedVisibility();

  const cfTokenInput = $("cf-named-token") as HTMLInputElement;
  cfTokenInput.placeholder = snap.has_cloudflare_token
    ? "Token saved (enter new to replace)"
    : "eyJhIjoi...";
  const cfUrlInput = $("cf-named-url") as HTMLInputElement;
  if (document.activeElement !== cfUrlInput) {
    cfUrlInput.value = snap.cloudflare_public_url;
  }

  const logsPre = $("tunnel-logs-pre");
  logsPre.textContent =
    snap.tunnel_logs.length > 0 ? snap.tunnel_logs.join("\n") : "No tunnel logs yet.";
  logsPre.scrollTop = logsPre.scrollHeight;

  ($("idle-timeout-select") as HTMLSelectElement).value = String(snap.idle_timeout_mins);
  ($("toggle-close-to-tray") as HTMLInputElement).checked = snap.close_to_tray;
  ($("toggle-sensitive-guard") as HTMLInputElement).checked = !snap.allow_sensitive_reads;

  const cmdPolicy = snap.command_execution_policy ?? "guarded";
  ($("command-policy-select") as HTMLSelectElement).value = cmdPolicy;
  $("command-allowlist-box").hidden = cmdPolicy !== "allowlist";
  const allowlistInput = $("command-allowlist-input") as HTMLTextAreaElement;
  if (document.activeElement !== allowlistInput) {
    allowlistInput.value = (snap.command_allowlist ?? []).join(", ");
  }

  renderOAuthClients(snap.oauth_clients ?? [], onSnapshot);
  renderActiveLspServers(snap.active_lsp_servers ?? [], onSnapshot);
  renderBackgroundJobs(snap.background_jobs ?? [], onSnapshot);
  renderDownstreamMcps(snap.downstream_mcps ?? [], onSnapshot, snap.plugins ?? []);
  syncPlaygroundWorkspaces(snap);
  renderHttpTraffic(snap.http_traffic ?? []);
  renderSignalPipeline(snap);
}

function renderGeminiDirectConnect(snap: DashboardSnapshot): void {
  const webBadge = document.getElementById("direct-gemini-web-badge");
  const webPreview = document.getElementById("direct-gemini-web-preview");
  const agyPreview = document.getElementById("direct-agy-preview");
  const tunnelBase = snap.tunnel_url ? snap.tunnel_url.replace(/\/+$/, "") : "";

  if (webBadge) {
    if (tunnelBase) {
      const isQuick = tunnelBase.includes(".trycloudflare.com");
      webBadge.textContent = isQuick ? "Quick Tunnel" : "OAuth 2.1";
      webBadge.className = `badge ${isQuick ? "badge-warn" : "badge-neutral"}`;
    } else {
      webBadge.textContent = "Tunnel Needed";
      webBadge.className = "badge badge-neutral";
    }
  }
  if (webPreview) {
    webPreview.textContent = tunnelBase
      ? `${tunnelBase}/mcp?profile=compact`
      : "Start Remote Tunnel to generate permanent HTTPS URL";
  }
  if (agyPreview) {
    const localUrl = `http://127.0.0.1:${snap.server_port}/mcp`;
    agyPreview.textContent = `agy mcp add airlock ${localUrl} --header "Authorization: Bearer ${maskToken(snap.auth_token)}"`;
  }
}

export function initBridgeView(
  getSnap: () => DashboardSnapshot | null,
  onSnapshot: (snap: DashboardSnapshot) => void,
  onRefresh: () => Promise<void>
): void {
  initSubTabs("bridge");
  initSubTabs("hub");

  const presetSel = $("mcp-preset-select") as HTMLSelectElement;
  const populatePresetSelect = (): void => {
    const prevValue = presetSel.value;
    presetSel.replaceChildren();
    const visiblePresets = getVisibleClientPresets(isFullMode());
    const presetCategories: PresetCategory[] = ["web", "ide", "cli"];
    for (const cat of presetCategories) {
      const groupPresets = visiblePresets.filter((p) => p.category === cat);
      if (groupPresets.length === 0) continue;
      const optGroup = document.createElement("optgroup");
      optGroup.label = PRESET_CATEGORY_LABELS[cat];
      for (const opt of groupPresets) {
        const el = document.createElement("option");
        el.value = opt.id;
        el.textContent = opt.label;
        optGroup.appendChild(el);
      }
      presetSel.appendChild(optGroup);
    }
    if (visiblePresets.some((p) => p.id === prevValue)) {
      presetSel.value = prevValue;
    } else if (visiblePresets[0]) {
      presetSel.value = visiblePresets[0].id;
    }
  };
  populatePresetSelect();
  onUiModeChange(() => populatePresetSelect());

  document.getElementById("btn-direct-copy-gemini-web")?.addEventListener("click", async () => {
    const snap = getSnap();
    if (!snap) return;
    const tunnelBase = snap.tunnel_url ? snap.tunnel_url.replace(/\/+$/, "") : "";
    if (!tunnelBase) {
      setToast("Start Remote Tunnel first to copy the Gemini Web HTTPS URL.", "warn");
      return;
    }
    await copyToClipboard(`${tunnelBase}/mcp?profile=compact`, "Gemini WebMCP URL");
  });

  document.getElementById("btn-direct-more-gemini-web")?.addEventListener("click", () => {
    openPresetConfigModal("gemini-web", getSnap);
  });

  document.getElementById("btn-direct-copy-agy-cli")?.addEventListener("click", async () => {
    const snap = getSnap();
    if (!snap) return;
    await copyToClipboard(buildAntigravityCliCommand(snap, false), "Antigravity (agy) CLI command");
  });

  document.getElementById("btn-direct-copy-agy-json")?.addEventListener("click", async () => {
    const snap = getSnap();
    if (!snap) return;
    const generated = generateClientPreset("antigravity", snap, false);
    await copyToClipboard(generated.content, "Antigravity mcp_config.json");
  });

  document.querySelectorAll<HTMLButtonElement>(".pipeline-node[data-pipeline-target], .conduit-node[data-pipeline-target]").forEach((node) => {
    node.addEventListener("click", () => {
      const target = node.dataset.pipelineTarget;
      if (target === "client") {
        if (isFullMode()) {
          activateSubTab("bridge", "oauth");
          document.getElementById("oauth-clients-body")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
        } else {
          activateSubTab("bridge", "connection");
          document.getElementById("gemini-direct-connect")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
        }
        return;
      }
      if (target === "transport") {
        activateSubTab("bridge", "connection");
        const portEl = document.getElementById("server-port-input");
        portEl?.scrollIntoView({ behavior: "smooth", block: "center" });
        portEl?.focus({ preventScroll: true });
        return;
      }
      if (target === "seal") {
        activateSubTab("bridge", "security");
        const policyEl = document.getElementById("command-policy-select");
        policyEl?.scrollIntoView({ behavior: "smooth", block: "center" });
        policyEl?.focus({ preventScroll: true });
        return;
      }
      if (target === "workspace") {
        const wsBtn = document.getElementById("btn-recent-workspaces");
        wsBtn?.click();
      }
    });
  });

  $("btn-toggle-server").addEventListener("click", async () => {
    try {
      const running = getSnap()?.server_running ?? false;
      const snap = await invoke<DashboardSnapshot>(running ? "stop_mcp_server" : "start_mcp_server");
      onSnapshot(snap);
      setToast(
        snap.server_running
          ? `MCP Server active on 127.0.0.1:${snap.server_port}`
          : "MCP Server stopped."
      );
    } catch (err) {
      setToast(`Server error: ${String(err)}`);
    }
  });

  $("btn-apply-port").addEventListener("click", async () => {
    const portVal = Number(($("server-port-input") as HTMLInputElement).value);
    if (!Number.isInteger(portVal) || portVal < 1024 || portVal > 65535) {
      setToast("Port must be a number between 1024 and 65535.");
      return;
    }
    try {
      const snap = await invoke<DashboardSnapshot>("set_server_port", { port: portVal });
      onSnapshot(snap);
      setToast(`MCP Server moved to port ${snap.server_port}.`);
    } catch (err) {
      setToast(`Failed to change port: ${String(err)}`);
    }
  });

  $("tunnel-provider-select").addEventListener("change", () => {
    updateCloudflareNamedVisibility();
  });

  $("btn-save-cf-named").addEventListener("click", async () => {
    const tokenEl = $("cf-named-token") as HTMLInputElement;
    const urlEl = $("cf-named-url") as HTMLInputElement;
    try {
      const snap = await invoke<DashboardSnapshot>("configure_cloudflare_named", {
        token: tokenEl.value.trim(),
        publicUrl: urlEl.value.trim(),
      });
      tokenEl.value = "";
      onSnapshot(snap);
      setToast("Cloudflare Named Tunnel configuration saved.");
    } catch (err) {
      setToast(`Failed to save Named Tunnel: ${String(err)}`);
    }
  });

  $("btn-clear-cf-named").addEventListener("click", async () => {
    try {
      const snap = await invoke<DashboardSnapshot>("configure_cloudflare_named", {
        token: "__CLEAR__",
        publicUrl: "",
      });
      ($("cf-named-token") as HTMLInputElement).value = "";
      ($("cf-named-url") as HTMLInputElement).value = "";
      onSnapshot(snap);
      setToast("Cloudflare Named Tunnel token cleared.");
    } catch (err) {
      setToast(`Failed to clear token: ${String(err)}`);
    }
  });

  $("btn-clear-tunnel-logs").addEventListener("click", async () => {
    const snap = await invoke<DashboardSnapshot>("clear_tunnel_logs");
    onSnapshot(snap);
    setToast("Tunnel logs cleared.");
  });

  $("btn-toggle-tunnel").addEventListener("click", async () => {
    try {
      const running = getSnap()?.tunnel_running ?? false;
      const provider = ($("tunnel-provider-select") as HTMLSelectElement).value;
      const snap = await invoke<DashboardSnapshot>(
        running ? "stop_tunnel" : "start_tunnel",
        running ? {} : { provider }
      );
      onSnapshot(snap);
      setToast(snap.tunnel_running ? `Tunnel (${provider}) active.` : "Tunnel stopped.");
    } catch (err) {
      setToast(`Tunnel error: ${String(err)}`);
    }
  });

  $("btn-toggle-secrets").addEventListener("click", () => {
    secretsVisible = !secretsVisible;
    const snap = getSnap();
    if (snap) renderSecrets(snap);
  });

  $("btn-rotate-token").addEventListener("click", async () => {
    const snap = await invoke<DashboardSnapshot>("rotate_auth_token");
    onSnapshot(snap);
    setToast("New Bearer Token generated.");
  });

  $("idle-timeout-select").addEventListener("change", async (e) => {
    const mins = Number((e.target as HTMLSelectElement).value);
    const snap = await invoke<DashboardSnapshot>("set_idle_timeout", { mins });
    onSnapshot(snap);
    setToast(mins > 0 ? `Auto-Kill Idle set to ${mins} min.` : "Auto-Kill Idle disabled.");
  });

  $("toggle-close-to-tray").addEventListener("change", async (e) => {
    const closeToTray = (e.target as HTMLInputElement).checked;
    try {
      const snap = await invoke<DashboardSnapshot>("update_app_settings", { closeToTray });
      onSnapshot(snap);
      setToast(
        closeToTray
          ? "Minimize to Tray on close enabled."
          : "Closing window will exit the application."
      );
    } catch (err) {
      setToast(`Failed to save settings: ${String(err)}`);
    }
  });

  $("toggle-sensitive-guard").addEventListener("change", async (e) => {
    const guardEnabled = (e.target as HTMLInputElement).checked;
    try {
      const snap = await invoke<DashboardSnapshot>("update_app_settings", {
        allowSensitiveReads: !guardEnabled,
      });
      onSnapshot(snap);
      setToast(
        guardEnabled
          ? "Sensitive File Guard enabled (.env, *.key, auth.json blocked)."
          : "Warning: Sensitive File Guard disabled."
      );
    } catch (err) {
      setToast(`Failed to save settings: ${String(err)}`);
    }
  });

  $("command-policy-select").addEventListener("change", async (e) => {
    const policy = (e.target as HTMLSelectElement).value;
    $("command-allowlist-box").hidden = policy !== "allowlist";
    try {
      const snap = await invoke<DashboardSnapshot>("update_app_settings", {
        commandExecutionPolicy: policy,
      });
      onSnapshot(snap);
      const label =
        policy === "allowlist"
          ? "Strict Allowlist (safe prefixes only & block chaining)"
          : policy === "hitl"
            ? "Always HITL (require shell confirmation)"
            : "Guarded (hardened blocklist)";
      setToast(`Command Policy: ${label}`, policy === "guarded" ? "info" : "warn");
    } catch (err) {
      setToast(`Failed to save Command Policy: ${String(err)}`, "warn");
    }
  });

  $("btn-save-command-allowlist").addEventListener("click", async () => {
    const raw = ($("command-allowlist-input") as HTMLTextAreaElement).value;
    const entries = raw
      .split(/[,\n]/)
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    try {
      const snap = await invoke<DashboardSnapshot>("update_app_settings", {
        commandAllowlist: entries,
      });
      onSnapshot(snap);
      setToast(`Command Allowlist saved (${snap.command_allowlist.length} prefixes).`, "info");
    } catch (err) {
      setToast(`Failed to save Command Allowlist: ${String(err)}`, "warn");
    }
  });

  const saveWebmcpSettings = async (patch: Record<string, unknown>, label?: string): Promise<void> => {
    try {
      const snap = await invoke<DashboardSnapshot>("update_webmcp_settings", patch);
      onSnapshot(snap);
      if (label) {
        setToast(label, "info");
      }
    } catch (err) {
      setToast(`Failed to save WebMCP settings: ${String(err)}`, "warn");
    }
  };

  $("webmcp-profile-select").addEventListener("change", async (e) => {
    const profile = (e.target as HTMLSelectElement).value;
    await saveWebmcpSettings(
      { webmcpDefaultProfile: profile },
      profile === "compact"
        ? "WebMCP default profile: Compact (context-saving & anti-timeout)."
        : "WebMCP default profile: Full (all granular tools)."
    );
  });

  $("webmcp-mode-select").addEventListener("change", async (e) => {
    const mode = (e.target as HTMLSelectElement).value;
    const modeMessages: Record<string, string> = {
      chat: "WebMCP Execution Mode: Chat Mode (multi-turn self-pacing).",
      task: "WebMCP Execution Mode: Task Mode (autonomous milestone, 30 calls / 10k floor, auto-SSE).",
      efficiency: "WebMCP Execution Mode: Efficiency Mode (token-saving, trunc <=4.5k, auto-escalate on >3 files or repeated errors).",
      accuracy: "WebMCP Execution Mode: Accuracy Mode (zero-assumption, verify LSP/tests, 10k floor, auto-SSE).",
      hardcore: "WebMCP Execution Mode: Hardcore Mode (deep impact analysis, circuit-breaker 3x edit, hostile review, 14k floor).",
    };
    await saveWebmcpSettings(
      { webmcpExecutionMode: mode },
      modeMessages[mode] ?? `WebMCP Execution Mode: ${mode}.`
    );
  });

  $("webmcp-surface-select").addEventListener("change", async (e) => {
    const surface = (e.target as HTMLSelectElement).value as McpToolSurface;
    const surfaceMessages: Record<McpToolSurface, string> = {
      implement: "WebMCP Tool Surface: Implement (all profile tools + enabled downstream).",
      audit: "WebMCP Tool Surface: Audit (read-only built-ins & read-only downstream).",
      core: "WebMCP Tool Surface: Core (built-ins only, zero downstream tools).",
    };
    await saveWebmcpSettings(
      { webmcpToolSurface: surface },
      surfaceMessages[surface] ?? `WebMCP Tool Surface: ${surface}.`
    );
  });

  $("btn-copy-antigravity-handoff").addEventListener("click", async () => {
    try {
      const prompt = await invoke<string>("get_antigravity_handoff_prompt", {});
      await copyToClipboard(prompt, "Antigravity Handoff Prompt");
      setToast("Antigravity handoff prompt copied & .airlock/HANDOFF.md synced.", "info");
    } catch (err) {
      setToast(`Failed to copy Antigravity handoff: ${String(err)}`, "warn");
    }
  });

  $("toggle-webmcp-sse").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpSseKeepalive: enabled },
      enabled ? "WebMCP SSE keepalive enabled." : "WebMCP SSE keepalive disabled."
    );
  });

  $("toggle-webmcp-write-delegation").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpAllowWriteDelegation: enabled },
      enabled
        ? "Local Agent write delegation (mode=execute) enabled."
        : "Local Agent write delegation disabled (read_only mode only)."
    );
  });

  $("toggle-webmcp-expose-skills").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpExposeSkills: enabled },
      enabled
        ? "Skill tools exposed in Compact profile."
        : "Skill tools hidden in Compact profile (skill:// resources remain active)."
    );
  });

  $("toggle-webmcp-session-harness").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpSessionHarness: enabled },
      enabled
        ? "WebMCP Session Harness & loop guard enabled."
        : "WebMCP Session Harness disabled."
    );
  });

  $("toggle-webmcp-auto-verify-edit").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpAutoVerifyOnEdit: enabled },
      enabled
        ? "Auto warm-LSP verify after WebMCP edits enabled."
        : "Auto warm-LSP verify after WebMCP edits disabled."
    );
  });

  $("toggle-webmcp-auto-handoff").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpAutoHandoffDir: enabled },
      enabled
        ? "Auto-Export .airlock/HANDOFF.md enabled."
        : "Auto-Export .airlock/HANDOFF.md disabled."
    );
  });
  $("toggle-webmcp-allow-image").addEventListener("change", async (e) => {
    const enabled = (e.target as HTMLInputElement).checked;
    await saveWebmcpSettings(
      { webmcpAllowImageContent: enabled },
      enabled
        ? "Inline Image Content in WebMCP enabled."
        : "Inline Image Content in WebMCP disabled (cached in .airlock)."
    );
  });

  $("btn-save-webmcp").addEventListener("click", async () => {
    const profile = ($("webmcp-profile-select") as HTMLSelectElement).value;
    const mode = ($("webmcp-mode-select") as HTMLSelectElement).value;
    const surface = ($("webmcp-surface-select") as HTMLSelectElement).value;
    const autoPromoteSecs = Number(($("webmcp-promote-input") as HTMLInputElement).value) || 18;
    const pollWaitSecs = Number(($("webmcp-poll-input") as HTMLInputElement).value) || 22;
    const rpcTimeoutSecs = Number(($("webmcp-rpc-timeout-input") as HTMLInputElement).value) || 32;
    const maxOutputChars = Number(($("webmcp-max-chars-input") as HTMLInputElement).value) || 6000;
    await saveWebmcpSettings(
      {
        webmcpDefaultProfile: profile,
        webmcpExecutionMode: mode,
        webmcpToolSurface: surface,
        webmcpAutoPromoteSecs: autoPromoteSecs,
        webmcpPollWaitSecs: pollWaitSecs,
        webmcpRpcTimeoutSecs: rpcTimeoutSecs,
        webmcpMaxOutputChars: maxOutputChars,
        webmcpSseKeepalive: ($("toggle-webmcp-sse") as HTMLInputElement).checked,
        webmcpAllowWriteDelegation: ($("toggle-webmcp-write-delegation") as HTMLInputElement).checked,
        webmcpExposeSkills: ($("toggle-webmcp-expose-skills") as HTMLInputElement).checked,
        webmcpSessionHarness: ($("toggle-webmcp-session-harness") as HTMLInputElement).checked,
        webmcpAutoVerifyOnEdit: ($("toggle-webmcp-auto-verify-edit") as HTMLInputElement).checked,
        webmcpAutoHandoffDir: ($("toggle-webmcp-auto-handoff") as HTMLInputElement).checked,
        webmcpAllowImageContent: ($("toggle-webmcp-allow-image") as HTMLInputElement).checked,
      },
      "WebMCP Optimization settings saved."
    );
  });

  $("btn-reset-command-allowlist").addEventListener("click", async () => {
    try {
      const snap = await invoke<DashboardSnapshot>("update_app_settings", {
        commandAllowlist: [],
      });
      onSnapshot(snap);
      ($("command-allowlist-input") as HTMLTextAreaElement).value =
        snap.command_allowlist.join(", ");
      setToast("Command Allowlist restored to defaults.", "info");
    } catch (err) {
      setToast(`Failed to reset Command Allowlist: ${String(err)}`, "warn");
    }
  });

  $("btn-revoke-all-oauth").addEventListener("click", async () => {
    try {
      const snap = await invoke<DashboardSnapshot>("revoke_all_oauth");
      onSnapshot(snap);
      setToast("All OAuth clients and tokens revoked.");
    } catch (err) {
      setToast(`Failed to revoke all OAuth clients: ${String(err)}`);
    }
  });

  const oauthSearchInput = document.getElementById("oauth-search") as HTMLInputElement | null;
  if (oauthSearchInput) {
    oauthSearchInput.addEventListener("input", () => {
      oauthSearchQuery = oauthSearchInput.value || "";
      renderOAuthClientsView();
    });
  }

  document.querySelectorAll<HTMLButtonElement>("[data-oauth-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const mode = (btn.dataset.oauthFilter as "all" | "active" | "idle") || "all";
      oauthFilterMode = mode;
      document.querySelectorAll<HTMLButtonElement>("[data-oauth-filter]").forEach((el) => {
        const isActive = el.dataset.oauthFilter === mode;
        el.classList.toggle("is-active", isActive);
        el.setAttribute("aria-pressed", isActive ? "true" : "false");
      });
      renderOAuthClientsView();
    });
  });

  $("btn-copy-mcp-url").addEventListener("click", async () => {
    const snap = getSnap();
    if (!snap) return;
    const baseUrl = snap.tunnel_url ?? `http://127.0.0.1:${snap.server_port}`;
    await copyToClipboard(`${baseUrl}/mcp/${snap.auth_token}`, "MCP Endpoint + Token");
  });

  $("btn-copy-preset").addEventListener("click", () => {
    openPresetConfigModal(presetSel.value, getSnap, (selectedId) => {
      presetSel.value = selectedId;
    });
  });

  $("btn-self-diag").addEventListener("click", async () => {
    try {
      setToast("Running MCP self-diagnostic...");
      const report = await invoke<DiagnosticReport>("run_self_diagnostic");
      openDiagnosticModal(report);
      setToast(`Diagnostics complete (${report.latency_ms}ms).`);
    } catch (err) {
      setToast(`Diagnostics failed: ${String(err)}`);
    }
  });

  $("traffic-filter-input").addEventListener("input", (e) => {
    trafficSearchQuery = (e.target as HTMLInputElement).value;
    const snap = getSnap();
    if (snap) renderHttpTraffic(snap.http_traffic);
  });

  $("traffic-status-filter").addEventListener("change", (e) => {
    trafficStatusFilter = (e.target as HTMLSelectElement).value;
    const snap = getSnap();
    if (snap) renderHttpTraffic(snap.http_traffic);
  });

  $("btn-clear-traffic").addEventListener("click", async () => {
    const snap = await invoke<DashboardSnapshot>("clear_http_traffic");
    onSnapshot(snap);
    setToast("HTTP traffic history cleared.");
  });

  $("btn-clear-finished-jobs").addEventListener("click", async () => {
    try {
      const snap = await invoke<DashboardSnapshot>("clear_finished_jobs");
      onSnapshot(snap);
      setToast("Cleared finished background jobs.");
    } catch (err) {
      setToast(`Failed to clear jobs: ${String(err)}`);
    }
  });

  $("btn-stop-all-lsp").addEventListener("click", async () => {
    try {
      const snap = await invoke<DashboardSnapshot>("stop_lsp_server", { key: null });
      onSnapshot(snap);
      setToast("All active LSP servers stopped.");
    } catch (err) {
      setToast(`Failed to stop LSP servers: ${String(err)}`);
    }
  });

  $("btn-add-mcp").addEventListener("click", () => {
    openAddMcpModal();
  });

  const simSelect = $("sim-tool-select") as HTMLSelectElement;
  const simArgs = $("sim-args-input") as HTMLTextAreaElement;
  simArgs.value = SIM_DEFAULTS[simSelect.value] ?? "{}";

  simSelect.addEventListener("change", () => {
    simArgs.value = SIM_DEFAULTS[simSelect.value] ?? "{}";
  });

  document.querySelectorAll<HTMLButtonElement>(".sim-preset-pill[data-sim-tool]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const toolName = btn.dataset.simTool;
      if (!toolName) return;
      simSelect.value = toolName;
      simSelect.dispatchEvent(new Event("change"));
    });
  });

  bindPlaygroundHandlers(onRefresh);

  $("btn-copy-sim-rpc").addEventListener("click", async () => {
    try {
      const parsed = JSON.parse(simArgs.value);
      const rpc = {
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: {
          name: simSelect.value,
          arguments: parsed,
        },
      };
      await copyToClipboard(JSON.stringify(rpc, null, 2), "JSON-RPC Payload");
    } catch (err) {
      setToast(`Invalid JSON arguments: ${String(err)}`);
    }
  });

  const downloadJsonFile = (filename: string, content: string): void => {
    const blob = new Blob([content], { type: "application/json;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  };

  const vaultPassInput = document.getElementById("vault-passphrase-input") as HTMLInputElement | null;
  const vaultFileInput = document.getElementById("file-import-vault") as HTMLInputElement | null;

  document.getElementById("btn-export-vault")?.addEventListener("click", async () => {
    const passphrase = vaultPassInput?.value ?? "";
    if (passphrase.length < 8) {
      setToast("Enter a passphrase of at least 8 characters to export the vault.", "warn");
      return;
    }
    try {
      const encrypted = await invoke<string>("export_encrypted_vault", { passphrase });
      downloadJsonFile("airlock-vault.enc.json", encrypted);
      if (vaultPassInput) vaultPassInput.value = "";
      setToast("Encrypted Vault exported to airlock-vault.enc.json.");
    } catch (err) {
      setToast(`Failed to export vault: ${String(err)}`, "warn");
    }
  });

  document.getElementById("btn-import-vault")?.addEventListener("click", () => {
    const passphrase = vaultPassInput?.value ?? "";
    if (!passphrase) {
      setToast("Enter the vault passphrase before choosing a file.", "warn");
      return;
    }
    if (vaultFileInput) {
      vaultFileInput.value = "";
      vaultFileInput.click();
    }
  });

  vaultFileInput?.addEventListener("change", async () => {
    const file = vaultFileInput.files?.[0];
    if (!file) return;
    const passphrase = vaultPassInput?.value ?? "";
    try {
      const payload = await file.text();
      const snap = await invoke<DashboardSnapshot>("import_encrypted_vault", {
        payload,
        passphrase,
      });
      if (vaultPassInput) vaultPassInput.value = "";
      onSnapshot(snap);
      setToast("Encrypted Vault imported and activated.");
    } catch (err) {
      setToast(`Failed to import vault: ${String(err)}`, "warn");
    }
  });

  const settingsFileInput = document.getElementById("file-import-settings") as HTMLInputElement | null;

  document.getElementById("btn-export-settings")?.addEventListener("click", async () => {
    try {
      const jsonStr = await invoke<string>("export_settings_json");
      downloadJsonFile("airlock-settings.json", jsonStr);
      setToast("Settings (without secrets) exported to airlock-settings.json.");
    } catch (err) {
      setToast(`Failed to export settings: ${String(err)}`, "warn");
    }
  });

  document.getElementById("btn-import-settings")?.addEventListener("click", () => {
    if (settingsFileInput) {
      settingsFileInput.value = "";
      settingsFileInput.click();
    }
  });

  settingsFileInput?.addEventListener("change", async () => {
    const file = settingsFileInput.files?.[0];
    if (!file) return;
    try {
      const payload = await file.text();
      const snap = await invoke<DashboardSnapshot>("import_settings_json", { payload });
      onSnapshot(snap);
      setToast("Settings imported successfully.");
    } catch (err) {
      setToast(`Failed to import settings: ${String(err)}`, "warn");
    }
  });

  const uiPrefsFileInput = document.getElementById("file-import-ui-prefs") as HTMLInputElement | null;

  document.getElementById("btn-export-ui-prefs")?.addEventListener("click", () => {
    const bundle = exportUiPreferencesJson();
    downloadJsonFile("airlock-ui-prefs.json", bundle);
    setToast("UI preferences exported to airlock-ui-prefs.json.");
  });

  document.getElementById("btn-import-ui-prefs")?.addEventListener("click", () => {
    if (uiPrefsFileInput) {
      uiPrefsFileInput.value = "";
      uiPrefsFileInput.click();
    }
  });

  uiPrefsFileInput?.addEventListener("change", async () => {
    const file = uiPrefsFileInput.files?.[0];
    if (!file) return;
    try {
      const raw = await file.text();
      const count = importUiPreferencesJson(raw);
      loadAppearance();
      syncAppearanceUI();
      const collapsed = readStorage(UI_STORAGE_KEYS.railCollapsed) === "1";
      const shell = document.getElementById("app-shell");
      shell?.classList.toggle("rail-collapsed", collapsed);
      document
        .getElementById("btn-toggle-rail")
        ?.setAttribute("aria-expanded", collapsed ? "false" : "true");
      requestAnimationFrame(syncRailIndicator);
      setToast(`UI Studio preferences imported (${count} items).`);
    } catch (err) {
      setToast(`Failed to import UI preferences: ${String(err)}`, "warn");
    }
  });
}

