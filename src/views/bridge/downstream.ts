import { invoke } from "@tauri-apps/api/core";
import { $, setToast } from "../../dom";
import type { DashboardSnapshot, DownstreamMcpSummary } from "../../types";

export function renderDownstreamMcps(
  servers: DownstreamMcpSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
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
    td.textContent = "Belum ada downstream MCP server terdaftar.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const srv of servers) {
    const tr = document.createElement("tr");

    const tdName = document.createElement("td");
    const nameTitle = document.createElement("div");
    nameTitle.className = "client-name";
    nameTitle.textContent = srv.name;
    if (srv.plugin_id) {
      const plgBadge = document.createElement("span");
      plgBadge.className = "plugin-managed-pill";
      plgBadge.textContent = "Plugin";
      nameTitle.appendChild(document.createTextNode(" "));
      nameTitle.appendChild(plgBadge);
    }
    tdName.appendChild(nameTitle);
    const endpointSub = document.createElement("div");
    endpointSub.className = "client-sub";
    endpointSub.textContent =
      srv.transport === "stdio"
        ? `${srv.command} ${srv.args.join(" ")}`.trim()
        : srv.url;
    tdName.appendChild(endpointSub);
    if (srv.last_error) {
      const errDiv = document.createElement("div");
      errDiv.className = "mcp-err-note";
      errDiv.title = srv.last_error;
      errDiv.textContent = srv.last_error;
      tdName.appendChild(errDiv);
    }

    const tdNs = document.createElement("td");
    tdNs.className = "mono-cell";
    tdNs.textContent = `${srv.namespace}__`;

    const tdTr = document.createElement("td");
    tdTr.className = "mono-cell";
    tdTr.textContent = srv.transport.toUpperCase();

    const tdTools = document.createElement("td");
    tdTools.className = "mono-cell";
    tdTools.textContent = String(srv.tools_count);

    const tdStatus = document.createElement("td");
    const badge = document.createElement("span");
    badge.className = `status-dot ${
      srv.status === "connected"
        ? "status-online"
        : srv.status === "error"
          ? "status-offline"
          : "status-warn"
    }`;
    badge.textContent = srv.status.toUpperCase();
    tdStatus.appendChild(badge);

    const tdAct = document.createElement("td");
    const actWrap = document.createElement("div");
    actWrap.className = "btn-row";

    const refBtn = document.createElement("button");
    refBtn.type = "button";
    refBtn.className = "btn btn-secondary btn-xs";
    refBtn.textContent = "Refresh";
    refBtn.addEventListener("click", async () => {
      try {
        const next = await invoke<DashboardSnapshot>("refresh_downstream_mcp", { id: srv.id });
        onSnapshot(next);
        setToast(`Server '${srv.name}' diperbarui.`);
      } catch (err) {
        setToast(`Refresh gagal: ${String(err)}`);
      }
    });

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "btn btn-danger btn-xs";
    delBtn.textContent = "Remove";
    if (srv.plugin_id) {
      delBtn.disabled = true;
      delBtn.title = "Dikelola oleh plugin — hapus lewat panel Plugins";
    } else {
      delBtn.addEventListener("click", async () => {
        try {
          const next = await invoke<DashboardSnapshot>("remove_downstream_mcp", { id: srv.id });
          onSnapshot(next);
          setToast(`Server '${srv.name}' dihapus.`);
        } catch (err) {
          setToast(`Remove gagal: ${String(err)}`);
        }
      });
    }

    actWrap.append(refBtn, delBtn);
    tdAct.appendChild(actWrap);
    tr.append(tdName, tdNs, tdTr, tdTools, tdStatus, tdAct);
    tbody.appendChild(tr);
  }
}

