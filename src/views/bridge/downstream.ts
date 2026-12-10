import { invoke } from "@tauri-apps/api/core";
import { $, setToast } from "../../dom";
import type { DashboardSnapshot, DownstreamMcpSummary, PluginSummary } from "../../types";
import { startPluginRuntimeSetup } from "../plugins";

export function formatDownstreamDisplayName(name: string, namespace: string): string {
  const cleanName = name.trim();
  const cleanNs = namespace.trim();
  if (!cleanNs) return cleanName;
  const suffix = ` (${cleanNs})`;
  if (cleanName.toLowerCase().endsWith(suffix.toLowerCase())) {
    const base = cleanName.slice(0, -suffix.length).trim();
    if (base) return base;
  }
  return cleanName;
}

export function renderDownstreamMcps(
  servers: DownstreamMcpSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void,
  plugins: PluginSummary[] = []
): void {
  const aggCountEl = document.getElementById("hub-agg-count");
  if (aggCountEl) aggCountEl.textContent = String(servers.length);

  const tbody = $("mcp-hub-body") as HTMLTableSectionElement;
  tbody.innerHTML = "";
  if (servers.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 6;
    td.className = "traffic-empty";
    td.textContent = "No downstream MCP servers configured.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  const pluginMap = new Map(plugins.map((p) => [p.id, p]));

  for (const srv of servers) {
    const tr = document.createElement("tr");

    const tdName = document.createElement("td");
    tdName.dataset.label = "Server";
    const nameTitle = document.createElement("div");
    nameTitle.className = "client-name";
    nameTitle.textContent = formatDownstreamDisplayName(srv.name, srv.namespace);
    if (srv.plugin_id) {
      const plgBadge = document.createElement("span");
      plgBadge.className = "plugin-managed-pill";
      plgBadge.textContent = "Plugin";
      nameTitle.appendChild(document.createTextNode(" "));
      nameTitle.appendChild(plgBadge);
    }
    tdName.appendChild(nameTitle);
    const fullEndpoint =
      srv.transport === "stdio"
        ? `${srv.command} ${srv.args.join(" ")}`.trim()
        : srv.url;
    const endpointSub = document.createElement("div");
    endpointSub.className = "client-sub cell-truncate";
    endpointSub.title = fullEndpoint;
    endpointSub.textContent = fullEndpoint;
    tdName.appendChild(endpointSub);
    if (srv.last_error) {
      const errDiv = document.createElement("div");
      errDiv.className = "mcp-err-note";
      errDiv.title = srv.last_error;
      errDiv.textContent = srv.last_error;
      tdName.appendChild(errDiv);
    }

    const tdNs = document.createElement("td");
    tdNs.dataset.label = "Namespace";
    tdNs.className = "mono-cell";
    tdNs.textContent = `${srv.namespace}__`;

    const tdTr = document.createElement("td");
    tdTr.dataset.label = "Transport";
    tdTr.className = "mono-cell";
    tdTr.textContent = srv.transport.toUpperCase();

    const tdTools = document.createElement("td");
    tdTools.dataset.label = "Tools";
    tdTools.className = "mono-cell";
    tdTools.textContent = String(srv.tools_count);

    const tdStatus = document.createElement("td");
    tdStatus.dataset.label = "Status";
    const badge = document.createElement("span");
    const statusLower = (srv.status ?? "").trim().toLowerCase();
    if (statusLower === "connected") {
      badge.className = "hub-status-pill is-online";
      badge.textContent = "Connected";
    } else if (statusLower === "needs_runtime") {
      badge.className = "badge badge-warn";
      badge.textContent = "NEEDS RUNTIME";
    } else if (statusLower === "syncing") {
      badge.className = "badge badge-info";
      badge.textContent = "SYNCING...";
    } else if (statusLower === "error") {
      badge.className = "badge badge-danger";
      badge.textContent = "ERROR";
    } else if (statusLower === "idle") {
      badge.className = "hub-status-pill is-idle";
      badge.textContent = "Idle";
    } else {
      badge.className = "hub-status-pill is-idle";
      badge.textContent = srv.status ? srv.status.toUpperCase() : "IDLE";
    }
    tdStatus.appendChild(badge);

    const tdAct = document.createElement("td");
    tdAct.dataset.label = "Action";
    const actWrap = document.createElement("div");
    actWrap.className = "hub-actions-wrap";

    const linkedPlugin = srv.plugin_id ? pluginMap.get(srv.plugin_id) : undefined;
    if (
      linkedPlugin?.runtime_kind &&
      (statusLower === "needs_runtime" || statusLower === "error")
    ) {
      const setupBtn = document.createElement("button");
      setupBtn.type = "button";
      setupBtn.className = "btn btn-primary btn-xs";
      setupBtn.textContent = "Setup Runtime";
      setupBtn.setAttribute("aria-label", `Setup runtime for ${linkedPlugin.name}`);
      setupBtn.addEventListener("click", async () => {
        setupBtn.disabled = true;
        setupBtn.textContent = "Starting...";
        try {
          await startPluginRuntimeSetup(
            linkedPlugin.id,
            linkedPlugin.name,
            linkedPlugin.enabled_extras ?? [],
            onSnapshot
          );
        } catch (err) {
          setToast(`Failed to sync plugin runtime: ${String(err)}`, "warn");
          setupBtn.disabled = false;
          setupBtn.textContent = "Setup Runtime";
        }
      });
      actWrap.appendChild(setupBtn);
    }

    const refBtn = document.createElement("button");
    refBtn.type = "button";
    refBtn.className = "btn btn-secondary btn-xs";
    refBtn.textContent = "Refresh";
    refBtn.addEventListener("click", async () => {
      try {
        const next = await invoke<DashboardSnapshot>("refresh_downstream_mcp", { id: srv.id });
        onSnapshot(next);
        setToast(`Refreshed server '${srv.name}'.`);
      } catch (err) {
        setToast(`Refresh failed: ${String(err)}`, "warn");
      }
    });

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "btn btn-secondary btn-xs hub-btn-danger-subtle";
    delBtn.textContent = "Remove";
    if (srv.plugin_id) {
      delBtn.disabled = true;
      delBtn.title = "Managed by plugin — remove from Installed Plugins";
    } else {
      delBtn.addEventListener("click", async () => {
        try {
          const next = await invoke<DashboardSnapshot>("remove_downstream_mcp", { id: srv.id });
          onSnapshot(next);
          setToast(`Removed server '${srv.name}'.`);
        } catch (err) {
          setToast(`Remove failed: ${String(err)}`, "warn");
        }
      });
    }

    actWrap.append(refBtn, delBtn);
    tdAct.appendChild(actWrap);
    tr.append(tdName, tdNs, tdTr, tdTools, tdStatus, tdAct);
    tbody.appendChild(tr);
  }
}
