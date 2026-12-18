(function () {
  "use strict";

  const TAB_IDS = ["tab-corpus", "tab-evidence"];
  const PAGE_SIZE = 8;
  const pendingRequests = new Map();

  const state = {
    nonce: "",
    hostOrigin: "",
    namespace: "notebook",
    workspace: "",
    workspaceId: "",
    packWorkspaces: {
      pack_id: "notebook",
      active_id: null,
      workspaces: [],
    },
    activeTabId: "tab-corpus",
    requestSeq: 0,
    syncPollTimer: null,
    activeSyncJobId: null,
    syncCancelled: false,
    syncInFlight: false,
    autoSyncOnAdd: true,
    wsPopoverOpen: false,
    documents: [],
    searchQuery: "",
    filterStatus: "all",
    currentPage: 1,
    lastSyncedLabel: "",
    claims: [],
    ledgerQuery: "",
    ledgerFilter: "all",
    selectedClaimId: null,
    previewZoom: 100,
  };

  function byId(id) {
    return document.getElementById(id);
  }

  function setStatus(message, visible) {
    const el = byId("global-status");
    if (el) {
      el.textContent = message;
      el.hidden = !visible;
    }
  }

  function makeBadge(label, variant) {
    const span = document.createElement("span");
    span.className = "nb-badge nb-badge-" + variant;
    span.textContent = label;
    return span;
  }

  function makeEmptyRow(colSpan, text) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = colSpan;
    td.className = "nb-empty-cell";
    td.textContent = text;
    tr.appendChild(td);
    return tr;
  }

  function nextRequestId() {
    state.requestSeq += 1;
    return "nb-req-" + String(state.requestSeq) + "-" + String(Date.now());
  }

  function isAllowedHostOrigin(origin) {
    if (typeof origin !== "string" || !origin || origin === "null") {
      return false;
    }
    if (
      window.location &&
      window.location.origin &&
      window.location.origin !== "null" &&
      origin === window.location.origin
    ) {
      return true;
    }
    return /^(?:tauri:\/\/localhost|https?:\/\/(?:tauri\.localhost|localhost(?::\d+)?|127\.0\.0\.1(?::\d+)?))$/i.test(
      origin
    );
  }

  function resolveInitialHostOrigin() {
    if (document.referrer) {
      try {
        const refOrigin = new URL(document.referrer).origin;
        if (isAllowedHostOrigin(refOrigin)) {
          return refOrigin;
        }
      } catch (_err) {
        // ignore malformed referrer
      }
    }
    if (window.location && isAllowedHostOrigin(window.location.origin)) {
      return window.location.origin;
    }
    return "";
  }

  function postToHost(payload) {
    if (!window.parent || window.parent === window) {
      return;
    }
    const targetOrigin = state.hostOrigin || resolveInitialHostOrigin();
    if (!targetOrigin) {
      // Only allow wildcard for the unauthenticated handshake ping before airlock:init
      if (payload && payload.type === "airlock:ready") {
        window.parent.postMessage(payload, "*");
      }
      return;
    }
    window.parent.postMessage(payload, targetOrigin);
  }

  function callHost(type, extraPayload, timeoutMs) {
    if (!state.nonce) {
      return Promise.reject(new Error("Host handshake has not completed yet."));
    }
    const requestId = nextRequestId();
    const limitMs = typeof timeoutMs === "number" ? timeoutMs : 30000;

    return new Promise((resolve, reject) => {
      const timer = window.setTimeout(() => {
        pendingRequests.delete(requestId);
        reject(new Error("Host request timed out: " + type));
      }, limitMs);

      pendingRequests.set(requestId, { resolve, reject, timer });
      postToHost(
        Object.assign(
          {
            type,
            nonce: state.nonce,
            requestId,
          },
          extraPayload || {}
        )
      );
    });
  }

  async function invokeTool(tool, args) {
    const toolName = state.namespace + "__" + tool;
    const wsArg = state.workspace || undefined;
    const result = await callHost("airlock:invoke_pack_tool", {
      toolName,
      args: Object.assign({ workspace: wsArg }, args || {}),
      workspace: state.workspace || null,
    });
    const rawText = result && typeof result.text === "string" ? result.text : "{}";
    let parsed;
    try {
      parsed = JSON.parse(rawText);
    } catch (_err) {
      if (result && result.is_error) {
        throw new Error(rawText || "Pack tool execution failed.");
      }
      throw new Error("Invalid or truncated JSON response from " + toolName + ".");
    }
    if (result && result.is_error) {
      const msg = parsed && parsed.error ? parsed.error : rawText;
      throw new Error(msg || "Pack tool execution failed.");
    }
    if (parsed && parsed.error && !parsed.status) {
      throw new Error(parsed.error);
    }
    return parsed;
  }

  function applyTheme(data) {
    const root = document.documentElement;
    if (data.colorScheme === "light" || data.colorScheme === "dark") {
      root.setAttribute("data-color-scheme", data.colorScheme);
    }
    if (data.density === "compact" || data.density === "default") {
      root.setAttribute("data-density", data.density);
    }
    if (data.cssVars && typeof data.cssVars === "object") {
      Object.entries(data.cssVars).forEach(([key, val]) => {
        if (typeof key === "string" && key.startsWith("--") && typeof val === "string") {
          root.style.setProperty(key, val);
        }
      });
    }
  }

  function activateTab(tabId, focusTab) {
    state.activeTabId = tabId;
    TAB_IDS.forEach((id) => {
      const tab = byId(id);
      if (!tab) return;
      const isSelected = id === tabId;
      tab.setAttribute("aria-selected", isSelected ? "true" : "false");
      tab.setAttribute("tabindex", isSelected ? "0" : "-1");
      if (isSelected) {
        tab.setAttribute("focusgroupstart", "");
      } else {
        tab.removeAttribute("focusgroupstart");
      }
      const panelId = tab.getAttribute("aria-controls");
      const panel = panelId ? byId(panelId) : null;
      if (panel) {
        if (isSelected) {
          panel.removeAttribute("hidden");
        } else {
          panel.setAttribute("hidden", "until-found");
        }
      }
      if (isSelected && focusTab) {
        tab.focus();
      }
    });
  }

  function bindTabs() {
    TAB_IDS.forEach((id, index) => {
      const tab = byId(id);
      if (!tab) return;
      tab.addEventListener("click", () => activateTab(id, false));
      tab.addEventListener("keydown", (event) => {
        let nextIndex = null;
        if (event.key === "ArrowRight") {
          nextIndex = (index + 1) % TAB_IDS.length;
        } else if (event.key === "ArrowLeft") {
          nextIndex = (index - 1 + TAB_IDS.length) % TAB_IDS.length;
        } else if (event.key === "Home") {
          nextIndex = 0;
        } else if (event.key === "End") {
          nextIndex = TAB_IDS.length - 1;
        }
        if (nextIndex !== null) {
          event.preventDefault();
          activateTab(TAB_IDS[nextIndex], true);
        }
      });
    });

    const panelToTab = {
      "panel-corpus": "tab-corpus",
      "panel-evidence": "tab-evidence",
    };
    Object.entries(panelToTab).forEach(([panelId, tabId]) => {
      const panel = byId(panelId);
      if (!panel) return;
      panel.addEventListener("beforematch", () => {
        activateTab(tabId, false);
      });
    });
  }

  function setWsPopoverOpen(open) {
    const trigger = byId("ws-popover-trigger");
    const panel = byId("ws-popover-panel");
    state.wsPopoverOpen = Boolean(open);
    if (trigger) {
      trigger.setAttribute("aria-expanded", state.wsPopoverOpen ? "true" : "false");
    }
    if (panel) {
      panel.hidden = !state.wsPopoverOpen;
    }
  }

  function createCheckSvg() {
    const svgNs = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNs, "svg");
    svg.setAttribute("width", "13");
    svg.setAttribute("height", "13");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "2.2");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    const poly = document.createElementNS(svgNs, "polyline");
    poly.setAttribute("points", "20 6 9 17 4 12");
    svg.appendChild(poly);
    return svg;
  }

  function createUnlinkSvg() {
    const svgNs = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNs, "svg");
    svg.setAttribute("width", "13");
    svg.setAttribute("height", "13");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.9");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    const l1 = document.createElementNS(svgNs, "line");
    l1.setAttribute("x1", "18");
    l1.setAttribute("y1", "6");
    l1.setAttribute("x2", "6");
    l1.setAttribute("y2", "18");
    const l2 = document.createElementNS(svgNs, "line");
    l2.setAttribute("x1", "6");
    l2.setAttribute("y1", "6");
    l2.setAttribute("x2", "18");
    l2.setAttribute("y2", "18");
    svg.append(l1, l2);
    return svg;
  }

  function updateWsTriggerCount(count) {
    const countEl = byId("ws-trigger-count");
    if (!countEl) return;
    if (!state.workspace || count <= 0) {
      countEl.hidden = true;
      countEl.textContent = "0";
    } else {
      countEl.textContent = String(count);
      countEl.hidden = false;
    }
  }

  function applyPackWorkspaces(pwState) {
    const triggerName = byId("ws-trigger-name");
    const totalEl = byId("ws-folder-total");
    const listEl = byId("ws-folder-list");
    const pathHint = byId("ws-path-hint");
    const syncBtn = byId("btn-sync-corpus");

    const normalized =
      pwState && Array.isArray(pwState.workspaces)
        ? pwState
        : { pack_id: "notebook", active_id: null, workspaces: [] };
    state.packWorkspaces = normalized;

    const list = normalized.workspaces;
    if (totalEl) totalEl.textContent = String(list.length);

    if (list.length === 0) {
      state.workspaceId = "";
      state.workspace = "";
      if (triggerName) triggerName.textContent = "Add Research Folder";
      updateWsTriggerCount(0);
      if (pathHint) {
        pathHint.textContent = "Open Research Folders to bind a local directory";
        pathHint.title = "";
      }
      if (syncBtn) syncBtn.disabled = true;
    } else {
      const activeEntry =
        list.find((w) => w.id === normalized.active_id) || list[0];
      state.workspaceId = activeEntry.id;
      state.workspace = activeEntry.path;
      if (triggerName) {
        triggerName.textContent =
          activeEntry.name + (activeEntry.exists === false ? " (missing)" : "");
      }
      if (pathHint) {
        pathHint.textContent = activeEntry.path;
        pathHint.title = activeEntry.path;
      }
      if (syncBtn) syncBtn.disabled = activeEntry.exists === false;
    }

    if (!listEl) return;
    if (list.length === 0) {
      const empty = document.createElement("div");
      empty.className = "nb-ws-folder-empty";
      empty.textContent = "No research folders bound yet.";
      listEl.replaceChildren(empty);
      return;
    }

    const items = list.map((ws) => {
      const isActive = ws.id === state.workspaceId;
      const row = document.createElement("div");
      row.className = "nb-ws-folder-item" + (isActive ? " is-active" : "");
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", isActive ? "true" : "false");

      const selectBtn = document.createElement("button");
      selectBtn.type = "button";
      selectBtn.className = "nb-ws-folder-select";
      selectBtn.addEventListener("click", () => {
        setWsPopoverOpen(false);
        if (ws.id !== state.workspaceId) {
          handleSelectWorkspace(ws.id);
        }
      });

      const checkSpan = document.createElement("span");
      checkSpan.className = "nb-ws-folder-check";
      if (isActive) {
        checkSpan.appendChild(createCheckSvg());
      }

      const meta = document.createElement("span");
      meta.className = "nb-ws-folder-meta";
      const nameSpan = document.createElement("span");
      nameSpan.className = "nb-ws-folder-name";
      nameSpan.textContent = ws.name + (ws.exists === false ? " (missing)" : "");
      const pathSpan = document.createElement("span");
      pathSpan.className = "nb-ws-folder-path";
      pathSpan.textContent = ws.path || "";
      pathSpan.title = ws.path || "";
      meta.append(nameSpan, pathSpan);

      selectBtn.append(checkSpan, meta);

      const actions = document.createElement("div");
      actions.className = "nb-ws-folder-actions";

      if (isActive && state.documents.length > 0) {
        const badge = document.createElement("span");
        badge.className = "nb-ws-folder-badge";
        badge.textContent = String(state.documents.length) + " PDFs";
        actions.appendChild(badge);
      }

      const unlinkBtn = document.createElement("button");
      unlinkBtn.type = "button";
      unlinkBtn.className = "nb-ws-unlink-btn";
      unlinkBtn.title = "Unlink " + ws.name;
      unlinkBtn.setAttribute("aria-label", "Unlink " + ws.name);
      unlinkBtn.appendChild(createUnlinkSvg());
      unlinkBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        handleRemoveWorkspace(ws.id);
      });
      actions.appendChild(unlinkBtn);

      row.append(selectBtn, actions);
      return row;
    });

    listEl.replaceChildren(...items);
  }

  async function handleAddWorkspaceFolder() {
    const btn = byId("btn-add-ws");
    if (btn) btn.disabled = true;
    try {
      const res = await callHost("airlock:pick_pack_workspace_folder", {}, 120000);
      if (res && !res.cancelled && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        setWsPopoverOpen(false);
        setStatus("Notebook workspace added.", false);
        await loadAllData();
        if (state.autoSyncOnAdd && state.workspace) {
          await handleSyncCorpus();
        }
      }
    } catch (err) {
      setStatus("Failed to add folder: " + (err instanceof Error ? err.message : String(err)), true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function handleSelectWorkspace(workspaceId) {
    if (!workspaceId) return;
    try {
      const res = await callHost("airlock:set_active_pack_workspace", { workspaceId });
      if (res && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        await loadAllData();
      }
    } catch (err) {
      setStatus("Failed to switch workspace: " + (err instanceof Error ? err.message : String(err)), true);
    }
  }

  async function handleRemoveWorkspace(targetWorkspaceId) {
    const idToRemove = targetWorkspaceId || state.workspaceId;
    if (!idToRemove) return;
    try {
      const res = await callHost("airlock:remove_pack_workspace", {
        workspaceId: idToRemove,
      });
      if (res && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        if (state.workspace) {
          await loadAllData();
        } else {
          state.documents = [];
          renderCorpusView();
          setStatus("Workspace unlinked. Select or add a folder to begin.", true);
        }
      }
    } catch (err) {
      setStatus("Failed to remove workspace: " + (err instanceof Error ? err.message : String(err)), true);
    }
  }

  function createPdfDocIcon() {
    const svgNs = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNs, "svg");
    svg.setAttribute("class", "nb-doc-icon");
    svg.setAttribute("width", "16");
    svg.setAttribute("height", "16");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.75");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(svgNs, "path");
    path.setAttribute("d", "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z");
    const poly = document.createElementNS(svgNs, "polyline");
    poly.setAttribute("points", "14 2 14 8 20 8");
    const l1 = document.createElementNS(svgNs, "line");
    l1.setAttribute("x1", "8");
    l1.setAttribute("y1", "13");
    l1.setAttribute("x2", "16");
    l1.setAttribute("y2", "13");
    const l2 = document.createElementNS(svgNs, "line");
    l2.setAttribute("x1", "8");
    l2.setAttribute("y1", "17");
    l2.setAttribute("x2", "13");
    l2.setAttribute("y2", "17");
    svg.append(path, poly, l1, l2);
    return svg;
  }

  function resolveRetractionMeta(status) {
    const raw = (status || "unknown").trim().toLowerCase();
    if (raw === "retracted") {
      return { bucket: "flagged", variant: "danger", label: "Retracted" };
    }
    if (raw === "warning") {
      return { bucket: "flagged", variant: "warn", label: "Warning" };
    }
    if (raw === "clear" || raw === "ok") {
      return { bucket: "clear", variant: "ok", label: "Clear" };
    }
    return { bucket: "unknown", variant: "muted", label: "Unknown" };
  }

  function renderCorpusPagination(totalFiltered, totalPages) {
    const footer = byId("corpus-footer");
    const showingEl = byId("corpus-showing");
    const pagEl = byId("corpus-pagination");
    if (!footer || !showingEl || !pagEl) return;

    if (totalFiltered === 0) {
      footer.hidden = true;
      pagEl.replaceChildren();
      return;
    }

    const startIdx = (state.currentPage - 1) * PAGE_SIZE + 1;
    const endIdx = Math.min(state.currentPage * PAGE_SIZE, totalFiltered);
    const totalAll = state.documents.length;
    showingEl.textContent =
      totalFiltered === totalAll
        ? "Showing " + String(startIdx) + "–" + String(endIdx) + " of " + String(totalFiltered) + " document(s)"
        : "Showing " + String(startIdx) + "–" + String(endIdx) + " of " + String(totalFiltered) + " matching (" + String(totalAll) + " total)";

    const btns = [];
    const makePageBtn = (label, page, disabled, active) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "nb-page-btn" + (active ? " active" : "");
      b.textContent = label;
      b.disabled = disabled;
      if (!disabled && !active) {
        b.addEventListener("click", () => {
          state.currentPage = page;
          renderCorpusView();
        });
      }
      return b;
    };

    btns.push(makePageBtn("<", state.currentPage - 1, state.currentPage <= 1, false));
    for (let p = 1; p <= totalPages; p += 1) {
      btns.push(makePageBtn(String(p), p, false, p === state.currentPage));
    }
    btns.push(makePageBtn(">", state.currentPage + 1, state.currentPage >= totalPages, false));

    pagEl.replaceChildren(...btns);
    footer.hidden = false;
  }

  function renderCorpusView() {
    const tbody = byId("corpus-body");
    const statusEl = byId("corpus-status");
    const docs = state.documents;

    if (statusEl) {
      if (!state.workspace) {
        statusEl.textContent = "Add a folder to begin.";
      } else if (docs.length === 0) {
        statusEl.textContent = "No documents indexed in this workspace.";
      } else {
        const syncedSuffix = state.lastSyncedLabel ? " · Last synced " + state.lastSyncedLabel : "";
        statusEl.textContent = String(docs.length) + " indexed document(s)" + syncedSuffix;
      }
    }
    updateWsTriggerCount(docs.length);

    if (!tbody) return;
    if (!state.workspace) {
      renderCorpusPagination(0, 1);
      tbody.replaceChildren(
        makeEmptyRow(6, "No Notebook Workspace configured. Open Research Folders to bind a PDF directory.")
      );
      return;
    }

    if (docs.length === 0) {
      renderCorpusPagination(0, 1);
      tbody.replaceChildren(
        makeEmptyRow(6, "Run Sync Local Corpus after placing PDFs in the workspace.")
      );
      return;
    }

    const q = state.searchQuery.trim().toLowerCase();
    const filtered = docs.filter((doc) => {
      const rMeta = resolveRetractionMeta(doc.retraction_status);
      if (state.filterStatus !== "all" && rMeta.bucket !== state.filterStatus) {
        return false;
      }
      if (!q) return true;
      const haystack = [doc.title, doc.filename, doc.author, doc.citekey, doc.rel_path]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });

    if (filtered.length === 0) {
      renderCorpusPagination(0, 1);
      tbody.replaceChildren(
        makeEmptyRow(6, "No matching documents for the current search or filter.")
      );
      return;
    }

    const totalPages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
    if (state.currentPage > totalPages) state.currentPage = totalPages;
    if (state.currentPage < 1) state.currentPage = 1;

    const startOffset = (state.currentPage - 1) * PAGE_SIZE;
    const pageDocs = filtered.slice(startOffset, startOffset + PAGE_SIZE);

    const rows = pageDocs.map((doc) => {
      const tr = document.createElement("tr");

      const tdDoc = document.createElement("td");
      const cellWrap = document.createElement("div");
      cellWrap.className = "nb-doc-cell";
      const infoWrap = document.createElement("div");
      infoWrap.className = "nb-doc-info";

      const primaryName = doc.filename || doc.title || "Untitled document";
      const titleDiv = document.createElement("div");
      titleDiv.className = "nb-doc-title";
      titleDiv.textContent = primaryName;

      const metaDiv = document.createElement("div");
      metaDiv.className = "nb-doc-meta";
      const secondaryTitle = doc.filename && doc.title && doc.title !== doc.filename ? doc.title : "";
      const relFolder =
        doc.rel_path && doc.rel_path.includes("/")
          ? doc.rel_path.slice(0, doc.rel_path.lastIndexOf("/"))
          : "";
      const metaParts = [secondaryTitle, doc.author || "", doc.year ? String(doc.year) : "", relFolder]
        .filter(Boolean);
      if (metaParts.length === 0 && doc.rel_path) {
        metaParts.push(doc.rel_path);
      }
      metaDiv.textContent = metaParts.join(" · ");

      infoWrap.append(titleDiv, metaDiv);
      cellWrap.append(createPdfDocIcon(), infoWrap);
      tdDoc.appendChild(cellWrap);

      const tdCite = document.createElement("td");
      const citeChip = document.createElement("span");
      citeChip.className = "nb-citekey-chip";
      citeChip.textContent = doc.citekey || "—";
      tdCite.appendChild(citeChip);

      const tdPages = document.createElement("td");
      tdPages.className = "nb-num";
      tdPages.textContent = String(doc.page_count || 0);

      const tdTier = document.createElement("td");
      tdTier.appendChild(makeBadge(doc.parser_tier || "lite", "info"));

      const tdRetract = document.createElement("td");
      const rMeta = resolveRetractionMeta(doc.retraction_status);
      const retractWrap = document.createElement("span");
      retractWrap.className = "nb-retract-status";
      const dot = document.createElement("span");
      dot.className = "nb-retract-dot is-" + rMeta.variant;
      dot.setAttribute("aria-hidden", "true");
      const rText = document.createElement("span");
      rText.textContent = rMeta.label;
      if (doc.retraction_note) {
        retractWrap.title = doc.retraction_note;
      }
      retractWrap.append(dot, rText);
      tdRetract.appendChild(retractWrap);

      const tdAction = document.createElement("td");
      const actionGroup = document.createElement("div");
      actionGroup.className = "nb-action-group";

      const viewBtn = document.createElement("button");
      viewBtn.type = "button";
      viewBtn.className = "nb-btn nb-btn-secondary nb-btn-sm";
      viewBtn.textContent = "View";
      viewBtn.disabled = !doc.id;
      viewBtn.addEventListener("click", () => {
        activateTab("tab-evidence", false);
        loadPagePreview(doc.id, 1, doc.citekey || doc.filename || "Page 1");
      });

      const citeBtn = document.createElement("button");
      citeBtn.type = "button";
      citeBtn.className = "nb-btn nb-btn-secondary nb-btn-sm";
      citeBtn.textContent = "Cite";
      citeBtn.disabled = !doc.citekey;
      citeBtn.addEventListener("click", async () => {
        if (!doc.citekey) return;
        try {
          await callHost("airlock:copy_text", {
            text: "@" + doc.citekey,
            label: "Citekey",
          });
          citeBtn.textContent = "Copied";
          window.setTimeout(() => {
            citeBtn.textContent = "Cite";
          }, 1200);
        } catch (err) {
          setStatus("Copy citekey failed: " + (err instanceof Error ? err.message : String(err)), true);
        }
      });

      actionGroup.append(viewBtn, citeBtn);
      tdAction.appendChild(actionGroup);

      tr.append(tdDoc, tdCite, tdPages, tdTier, tdRetract, tdAction);
      return tr;
    });

    tbody.replaceChildren(...rows);
    renderCorpusPagination(filtered.length, totalPages);
  }

  function renderCorpus(data) {
    state.documents = Array.isArray(data && data.documents) ? data.documents : [];
    state.currentPage = 1;
    state.lastSyncedLabel = new Date().toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
    });
    renderCorpusView();
  }

  function renderStateSummary(stateData) {
    const docsEl = byId("kpi-docs");
    const docsSubEl = byId("kpi-docs-sub");
    const verEl = byId("kpi-verified");
    const verSubEl = byId("kpi-verified-sub");
    const unvEl = byId("kpi-unverified");
    const unvPillEl = byId("kpi-unverified-pill");
    const matEl = byId("kpi-matrix");
    const matBarEl = byId("kpi-matrix-bar");
    const matSubEl = byId("kpi-matrix-sub");

    const docs = Number(stateData.docs ?? 0);
    const verified = Number(stateData.verified ?? 0);
    const unverified = Number(stateData.unverified ?? 0);
    const totalClaims = verified + unverified;
    const groundedPct = totalClaims > 0 ? Math.round((verified / totalClaims) * 100) : 0;
    const matrixPct = typeof stateData.matrix_fill_pct === "number" ? Math.max(0, Math.min(100, stateData.matrix_fill_pct)) : 0;

    if (docsEl) docsEl.textContent = String(docs);
    if (docsSubEl) {
      docsSubEl.textContent =
        docs > 0 ? String(docs) + " document(s) indexed" : "Run Sync Local Corpus to index";
    }
    if (verEl) verEl.textContent = String(verified);
    if (verSubEl) verSubEl.textContent = String(groundedPct) + "% grounded";
    if (unvEl) unvEl.textContent = String(unverified);
    if (unvPillEl) unvPillEl.textContent = String(unverified) + " need review";
    if (matEl) matEl.textContent = String(matrixPct) + "%";
    if (matBarEl) matBarEl.style.width = String(matrixPct) + "%";
    if (matSubEl && matrixPct === 0) {
      matSubEl.textContent = "No matrix built yet";
    }

    const cDocs = byId("corpus-kpi-docs");
    const cDocsSub = byId("corpus-kpi-docs-sub");
    const cClaims = byId("corpus-kpi-claims");
    const cClaimsSub = byId("corpus-kpi-claims-sub");
    const cMat = byId("corpus-kpi-matrix");
    const cMatFill = byId("corpus-kpi-matrix-fill");
    const cHealth = byId("corpus-kpi-health");
    const cHealthDot = byId("corpus-kpi-health-dot");
    const cHealthSub = byId("corpus-kpi-health-sub");

    if (cDocs) cDocs.textContent = String(docs);
    if (cDocsSub) {
      cDocsSub.textContent = docs > 0 ? String(docs) + " verified docs" : "Run Sync Local Corpus";
    }
    if (cClaims) cClaims.textContent = String(verified);
    if (cClaimsSub) cClaimsSub.textContent = String(groundedPct) + "% grounded";
    if (cMat) cMat.textContent = String(matrixPct) + "%";
    if (cMatFill) cMatFill.style.width = String(matrixPct) + "%";
    if (cHealth && !state.syncInFlight) {
      cHealth.textContent = state.workspace ? "Ready" : "Unbound";
    }
    if (cHealthDot) {
      cHealthDot.classList.toggle("is-syncing", Boolean(state.syncInFlight));
    }
    if (cHealthSub && !state.syncInFlight) {
      cHealthSub.textContent = state.lastSyncedLabel ? "Synced " + state.lastSyncedLabel : "Local SQLite FTS5";
    }
  }

  function isClaimVerified(status) {
    return String(status || "").toUpperCase() === "VERIFIED";
  }

  function makeMonoStatusPill(label, verified) {
    const span = document.createElement("span");
    span.className = "nb-status-pill " + (verified ? "nb-status-pill-verified" : "nb-status-pill-flagged");
    span.textContent = label;
    return span;
  }

  function renderLedgerView() {
    const tbody = byId("ledger-body");
    if (!tbody) return;

    const allClaims = Array.isArray(state.claims) ? state.claims : [];
    const verifiedCount = allClaims.filter((c) => isClaimVerified(c.status)).length;
    const flaggedCount = allClaims.length - verifiedCount;

    const totalPill = byId("ledger-total-pill");
    const countAll = byId("ledger-count-all");
    const countVer = byId("ledger-count-verified");
    const countFlag = byId("ledger-count-flagged");
    const showingEl = byId("ledger-showing");

    if (totalPill) totalPill.textContent = String(allClaims.length) + " total";
    if (countAll) countAll.textContent = String(allClaims.length);
    if (countVer) countVer.textContent = String(verifiedCount);
    if (countFlag) countFlag.textContent = String(flaggedCount);

    const q = (state.ledgerQuery || "").trim().toLowerCase();
    const filtered = allClaims.filter((claim) => {
      const verified = isClaimVerified(claim.status);
      if (state.ledgerFilter === "verified" && !verified) return false;
      if (state.ledgerFilter === "flagged" && verified) return false;
      if (!q) return true;
      const hay = [claim.claim_id, claim.statement, claim.verbatim_quote, claim.citekey, claim.status]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return hay.includes(q);
    });

    if (showingEl) {
      showingEl.textContent =
        allClaims.length > 0
          ? "Showing " + String(filtered.length) + " of " + String(allClaims.length)
          : "";
    }

    if (allClaims.length === 0) {
      tbody.replaceChildren(
        makeEmptyRow(5, "No claims recorded in the Evidence Ledger yet.")
      );
      return;
    }

    if (filtered.length === 0) {
      tbody.replaceChildren(
        makeEmptyRow(5, "No claims match the current filter.")
      );
      return;
    }

    const rows = filtered.map((claim) => {
      const tr = document.createElement("tr");
      const claimKey = claim.claim_id || "";
      if (state.selectedClaimId && claimKey && state.selectedClaimId === claimKey) {
        tr.classList.add("is-active");
      }

      const tdId = document.createElement("td");
      tdId.className = "nb-mono";
      tdId.textContent = claimKey || "—";

      const tdClaim = document.createElement("td");
      const stmtDiv = document.createElement("div");
      stmtDiv.className = "nb-doc-title";
      stmtDiv.textContent = claim.statement || "";
      const quoteDiv = document.createElement("div");
      quoteDiv.className = "nb-doc-meta";
      quoteDiv.textContent = claim.verbatim_quote ? "\"" + claim.verbatim_quote + "\"" : "";
      tdClaim.append(stmtDiv, quoteDiv);

      const tdCite = document.createElement("td");
      tdCite.className = "nb-mono";
      tdCite.textContent =
        (claim.citekey || "—") + (claim.page_no ? " · p." + String(claim.page_no) : "");

      const tdStatus = document.createElement("td");
      const statusText = String(claim.status || "UNVERIFIED").toUpperCase();
      const simText =
        typeof claim.similarity === "number" && claim.similarity > 0
          ? " " + String(Math.round(claim.similarity * 100)) + "%"
          : "";
      tdStatus.appendChild(makeMonoStatusPill(statusText + simText, isClaimVerified(statusText)));

      const tdPreview = document.createElement("td");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "nb-btn nb-btn-secondary nb-btn-sm";
      btn.textContent = "Inspect";
      btn.disabled = !claim.doc_id;
      btn.addEventListener("click", () => {
        state.selectedClaimId = claimKey || null;
        renderLedgerView();
        loadPagePreview(
          claim.doc_id,
          claim.page_no || 1,
          (claimKey || "Claim") + " · " + (claim.citekey || "")
        );
      });
      tdPreview.appendChild(btn);

      tr.append(tdId, tdClaim, tdCite, tdStatus, tdPreview);
      return tr;
    });

    tbody.replaceChildren(...rows);
  }

  function renderLedger(ledgerData) {
    state.claims = Array.isArray(ledgerData && ledgerData.claims) ? ledgerData.claims : [];
    renderLedgerView();
  }

  function renderMatrixGaps(matrixData) {
    const box = byId("matrix-gap-summary");
    const gapPill = byId("matrix-gap-pill");
    const matSubEl = byId("kpi-matrix-sub");
    if (!box) return;

    if (!matrixData || !matrixData.exists) {
      if (gapPill) gapPill.textContent = "0 gaps";
      if (matSubEl) matSubEl.textContent = "No matrix built yet";
      const p = document.createElement("p");
      p.className = "nb-muted-text";
      p.textContent = "No literature matrix built yet.";
      box.replaceChildren(p);
      return;
    }

    const rowsCount = Number(matrixData.rows_count || 0);
    const fillPct = Number(matrixData.fill_pct || 0);
    const totalGaps = Number(matrixData.total_gaps || 0);

    if (gapPill) gapPill.textContent = String(totalGaps) + " gaps";
    if (matSubEl) {
      matSubEl.textContent = String(rowsCount) + " papers · " + String(totalGaps) + " gaps";
    }

    const colGaps =
      matrixData.column_gaps && typeof matrixData.column_gaps === "object"
        ? Object.entries(matrixData.column_gaps)
        : [];

    const barsWrap = document.createElement("div");
    barsWrap.className = "nb-matrix-bars";

    if (colGaps.length === 0) {
      const p = document.createElement("p");
      p.className = "nb-muted-text";
      p.textContent = "All matrix columns populated.";
      barsWrap.appendChild(p);
    } else {
      colGaps.slice(0, 6).forEach(([col, gapCount]) => {
        const gaps = Number(gapCount || 0);
        const colPct = rowsCount > 0 ? Math.max(0, Math.min(100, Math.round(((rowsCount - gaps) / rowsCount) * 100))) : 0;

        const row = document.createElement("div");
        row.className = "nb-matrix-row";
        row.title = col + ": " + String(gaps) + " gap(s)";

        const nameEl = document.createElement("span");
        nameEl.className = "nb-matrix-col-name";
        nameEl.textContent = col;

        const track = document.createElement("div");
        track.className = "nb-progress-track";
        const fill = document.createElement("div");
        fill.className = "nb-progress-fill" + (colPct < 60 ? " is-low" : "");
        fill.style.width = String(colPct) + "%";
        track.appendChild(fill);

        const valEl = document.createElement("span");
        valEl.className = "nb-matrix-col-val nb-num";
        valEl.textContent = String(colPct) + "%";

        row.append(nameEl, track, valEl);
        barsWrap.appendChild(row);
      });
    }

    const foot = document.createElement("p");
    foot.className = "nb-matrix-summary-foot";
    foot.textContent =
      String(rowsCount) +
      " documents · " +
      String(fillPct) +
      "% total matrix fill · " +
      String(totalGaps) +
      " gap(s)";

    box.replaceChildren(barsWrap, foot);
  }

  function applyPreviewZoom() {
    const imgEl = byId("crop-preview-img");
    const zoomLabel = byId("btn-preview-zoom-reset");
    if (zoomLabel) zoomLabel.textContent = String(state.previewZoom) + "%";
    if (imgEl) {
      imgEl.style.width = String(state.previewZoom) + "%";
    }
  }

  async function loadPagePreview(docId, pageNum, label) {
    const metaEl = byId("crop-preview-meta");
    const imgEl = byId("crop-preview-img");
    const emptyEl = byId("crop-preview-empty");
    if (!docId || !metaEl || !imgEl) return;

    metaEl.textContent = "Rendering " + label + " · p." + String(pageNum || 1) + "...";
    imgEl.setAttribute("hidden", "");
    if (emptyEl) emptyEl.removeAttribute("hidden");

    try {
      const data = await invokeTool("notebook_read", {
        doc_id: docId,
        view: "render_page",
        page_num: pageNum || 1,
        dpi: 120,
        include_base64: true,
      });
      if (data && data.image_data_url) {
        imgEl.loading = "lazy";
        imgEl.decoding = "async";
        imgEl.src = data.image_data_url;
        imgEl.alt = "Rendered PDF page " + String(data.page_num || pageNum || 1) + " for " + label;
        imgEl.removeAttribute("hidden");
        if (emptyEl) emptyEl.setAttribute("hidden", "");
        applyPreviewZoom();
        metaEl.textContent =
          label +
          " · p." +
          String(data.page_num || pageNum || 1) +
          " (" +
          String(data.width || "?") +
          "×" +
          String(data.height || "?") +
          "px)";
      } else {
        metaEl.textContent = "Renderer returned no inline preview image.";
      }
    } catch (err) {
      metaEl.textContent = "Preview failed: " + (err instanceof Error ? err.message : String(err));
    }
  }

  async function fetchAllIndexedDocuments() {
    const allDocs = [];
    let offset = 0;
    const pageLimit = 200;
    for (let guard = 0; guard < 50; guard += 1) {
      const page = await invokeTool("notebook_sync", {
        mode: "list_docs",
        limit: pageLimit,
        offset,
        compact: true,
      });
      const docs = Array.isArray(page && page.documents) ? page.documents : [];
      allDocs.push(...docs);
      if (!page || !page.has_more || docs.length === 0) {
        break;
      }
      offset = typeof page.next_offset === "number" ? page.next_offset : offset + docs.length;
    }
    return { mode: "list_docs", count: allDocs.length, documents: allDocs };
  }

  function formatSyncDiagnosticsSuffix(res) {
    if (!res || typeof res !== "object") return "";
    const notes = [];
    const errCount = Array.isArray(res.errors) ? res.errors.length : 0;
    if (errCount > 0) notes.push(String(errCount) + " error(s)");
    const osErrCount = Array.isArray(res.skipped_os_errors) ? res.skipped_os_errors.length : 0;
    if (osErrCount > 0) notes.push(String(osErrCount) + " OS/path error(s)");
    const unsupObj = res.skipped_unsupported_ext && typeof res.skipped_unsupported_ext === "object"
      ? res.skipped_unsupported_ext
      : null;
    if (unsupObj) {
      const totalUnsup = Object.values(unsupObj).reduce((acc, v) => acc + Number(v || 0), 0);
      if (totalUnsup > 0) notes.push(String(totalUnsup) + " unsupported file(s)");
    }
    return notes.length > 0 ? " · Warnings: " + notes.join(", ") : "";
  }

  async function loadAllData() {
    if (!state.nonce) return;
    if (!state.workspace) {
      state.documents = [];
      renderCorpusView();
      setStatus("Add a Notebook Workspace folder to index PDFs and evidence.", true);
      return;
    }

    setStatus("Loading workspace corpus, state, ledger, and matrix...", false);
    const results = await Promise.allSettled([
      fetchAllIndexedDocuments(),
      invokeTool("notebook_job", { action: "state" }),
      invokeTool("notebook_ledger", { action: "query", limit: 30 }),
      invokeTool("notebook_matrix", { action: "query_gaps" }),
    ]);

    if (results[0].status === "fulfilled") {
      renderCorpus(results[0].value);
    }
    if (results[1].status === "fulfilled") {
      renderStateSummary(results[1].value);
      const stVal = results[1].value;
      if (stVal && Number(stVal.working_jobs || 0) > 0 && !state.syncInFlight) {
        try {
          const latestJob = await invokeTool("notebook_job", { action: "status" });
          if (latestJob && latestJob.status === "working" && latestJob.job_id) {
            state.syncInFlight = true;
            setSyncBanner(true, latestJob.message || "Resuming active background sync...", Math.round((Number(latestJob.progress || 0.1)) * 100));
            pollBackgroundSync(latestJob.job_id, 0);
          }
        } catch (_err) {
          // ignore resume failure
        }
      }
    }
    if (results[2].status === "fulfilled") {
      renderLedger(results[2].value);
    }
    if (results[3].status === "fulfilled") {
      renderMatrixGaps(results[3].value);
    }

    const firstErr = results.find((r) => r.status === "rejected");
    if (firstErr && firstErr.status === "rejected") {
      setStatus("Partial load: " + String(firstErr.reason), true);
    } else {
      setStatus("Workspace synchronized.", false);
    }
  }

  function setSyncBanner(visible, label, pct) {
    const banner = byId("sync-progress-banner");
    const labelEl = byId("sync-progress-label");
    const fillEl = byId("sync-progress-fill");
    if (labelEl && typeof label === "string") {
      labelEl.textContent = label;
    }
    if (fillEl && typeof pct === "number") {
      const clamped = Math.max(3, Math.min(100, Math.round(pct)));
      fillEl.style.width = String(clamped) + "%";
    }
    if (banner) {
      banner.hidden = !visible;
    }
  }

  async function handleCancelSync() {
    state.syncCancelled = true;
    const cancelBtn = byId("btn-cancel-sync");
    if (cancelBtn) cancelBtn.disabled = true;
    const jobId = state.activeSyncJobId;
    if (jobId) {
      try {
        await invokeTool("notebook_job", { action: "cancel", job_id: jobId });
      } catch (_err) {
        // Ignore cancellation race if job already finished
      }
    }
    setSyncBanner(true, "Cancelling sync...", 100);
  }

  async function pollBackgroundSync(jobId, continuationDepth) {
    const depth = Number(continuationDepth || 0);
    if (state.syncPollTimer) {
      window.clearTimeout(state.syncPollTimer);
      state.syncPollTimer = null;
    }
    state.activeSyncJobId = jobId;
    try {
      const job = await invokeTool("notebook_job", { action: "status", job_id: jobId });
      const statusEl = byId("corpus-status");
      if (job.status === "working" || job.status === "pending") {
        const pct = typeof job.progress === "number" ? Math.round(job.progress * 100) : 5;
        const msg = job.message || "Indexing PDFs...";
        setSyncBanner(true, "Syncing corpus (" + String(pct) + "%) — " + msg, pct);
        if (statusEl) {
          statusEl.textContent = "Background sync " + String(pct) + "%...";
        }
        state.syncPollTimer = window.setTimeout(() => {
          pollBackgroundSync(jobId, depth);
        }, 1200);
        return;
      }

      state.activeSyncJobId = null;
      const jobRes = job && job.result && typeof job.result === "object" ? job.result : null;
      const jobRemaining = jobRes ? Number(jobRes.remaining || 0) : 0;

      if (jobRemaining > 0 && !state.syncCancelled && depth < 40) {
        setSyncBanner(
          true,
          "Continuing sync automatically (" + String(jobRemaining) + " remaining)...",
          15
        );
        await loadAllData();
        await handleSyncCorpus({ isContinuation: true, continuationDepth: depth + 1 });
        return;
      }

      setSyncBanner(false);
      state.syncInFlight = false;
      const btn = byId("btn-sync-corpus");
      const cancelBtn = byId("btn-cancel-sync");
      if (btn) btn.disabled = false;
      if (cancelBtn) cancelBtn.disabled = false;

      if (statusEl) {
        if (job.status === "cancelled" || state.syncCancelled) {
          statusEl.textContent = "Sync cancelled.";
        } else if (job.status === "completed" && jobRes) {
          const subCount = Number(jobRes.subdirectories || 0);
          const subSuffix = subCount > 0 ? " across " + String(subCount) + " subfolder(s)" : "";
          const diagSuffix = formatSyncDiagnosticsSuffix(jobRes);
          statusEl.textContent =
            "Indexed " +
            String(jobRes.indexed || 0) +
            ", skipped " +
            String(jobRes.skipped || 0) +
            ", removed " +
            String(jobRes.deleted || 0) +
            subSuffix +
            diagSuffix +
            ".";
        } else {
          statusEl.textContent =
            job.status === "completed"
              ? "Background corpus sync completed."
              : "Sync finished with status: " + String(job.status);
        }
      }
      await loadAllData();
      setStatus("", false);
    } catch (err) {
      state.activeSyncJobId = null;
      state.syncInFlight = false;
      setSyncBanner(false);
      const btn = byId("btn-sync-corpus");
      const cancelBtn = byId("btn-cancel-sync");
      if (btn) btn.disabled = false;
      if (cancelBtn) cancelBtn.disabled = false;
      setStatus("Sync job poll failed: " + (err instanceof Error ? err.message : String(err)), true);
    }
  }

  async function handleSyncCorpus(opts) {
    const options = opts && typeof opts === "object" ? opts : {};
    const isContinuation = Boolean(options.isContinuation);
    const depth = Number(options.continuationDepth || 0);
    const btn = byId("btn-sync-corpus");
    const cancelBtn = byId("btn-cancel-sync");
    const statusEl = byId("corpus-status");
    if (!state.workspace) {
      setStatus("No workspace selected.", true);
      return;
    }
    if (state.syncInFlight && !isContinuation) {
      return;
    }
    state.syncInFlight = true;
    if (!isContinuation) {
      state.syncCancelled = false;
    }
    if (btn) btn.disabled = true;
    if (cancelBtn) cancelBtn.disabled = false;
    setSyncBanner(
      true,
      isContinuation ? "Continuing local corpus sync..." : "Indexing local workspace PDFs...",
      isContinuation ? 15 : 8
    );
    if (statusEl) statusEl.textContent = "Indexing local workspace PDFs...";

    let handedOffToPoll = false;
    try {
      const res = await invokeTool("notebook_sync", {
        mode: "local_pdf",
        ocr_fallback: false,
        max_seconds: 0,
      });
      if (res.status === "working" && res.job_id) {
        handedOffToPoll = true;
        setSyncBanner(true, "Syncing corpus in background...", 12);
        if (statusEl) statusEl.textContent = "Background sync running...";
        await pollBackgroundSync(res.job_id, depth);
      } else {
        const resRemaining = Number(res.remaining || 0);
        if (resRemaining > 0 && !state.syncCancelled && depth < 40) {
          handedOffToPoll = true;
          setSyncBanner(
            true,
            "Continuing sync automatically (" + String(resRemaining) + " remaining)...",
            20
          );
          await loadAllData();
          await handleSyncCorpus({ isContinuation: true, continuationDepth: depth + 1 });
          return;
        }
        const subCount = Number(res.subdirectories || 0);
        const subSuffix = subCount > 0 ? " across " + String(subCount) + " subfolder(s)" : "";
        const diagSuffix = formatSyncDiagnosticsSuffix(res);
        if (statusEl) {
          statusEl.textContent =
            "Indexed " +
            String(res.indexed || 0) +
            ", skipped " +
            String(res.skipped || 0) +
            ", removed " +
            String(res.deleted || 0) +
            subSuffix +
            diagSuffix +
            ".";
        }
        await loadAllData();
        setStatus("", false);
      }
    } catch (err) {
      if (statusEl) {
        statusEl.textContent = "Sync error: " + (err instanceof Error ? err.message : String(err));
      }
      setStatus("Sync error: " + (err instanceof Error ? err.message : String(err)), true);
    } finally {
      if (!handedOffToPoll) {
        state.syncInFlight = false;
        state.activeSyncJobId = null;
        setSyncBanner(false);
        if (btn) btn.disabled = false;
        if (cancelBtn) cancelBtn.disabled = false;
      }
    }
  }

  async function handleCopyWebmcpUrl() {
    try {
      await callHost("airlock:copy_webmcp_url");
      setStatus("WebMCP server URL copied to clipboard.");
    } catch (err) {
      setStatus("Copy failed: " + (err instanceof Error ? err.message : String(err)));
    }
  }

  function handleHostMessage(event) {
    if (event.source !== window.parent) {
      return;
    }
    const data = event.data;
    if (!data || typeof data !== "object") {
      return;
    }

    if (data.type === "airlock:init") {
      if (!isAllowedHostOrigin(event.origin)) {
        return;
      }
      if (typeof data.nonce !== "string" || !data.nonce) {
        return;
      }
      const isSameHandshake = state.nonce === data.nonce;
      state.hostOrigin = event.origin;
      state.nonce = data.nonce;
      const meta = data.meta || {};
      if (Array.isArray(meta.namespaces) && meta.namespaces.length > 0) {
        state.namespace = meta.namespaces[0];
      }
      applyPackWorkspaces(meta.packWorkspaces);
      if (!isSameHandshake) {
        loadAllData();
      }
      return;
    }

    if (!state.nonce || data.nonce !== state.nonce) {
      return;
    }
    if (state.hostOrigin && event.origin !== state.hostOrigin) {
      return;
    }

    if (data.type === "airlock:pack_workspaces") {
      applyPackWorkspaces(data.packWorkspaces);
      loadAllData();
      return;
    }

    if (data.type === "airlock:theme") {
      applyTheme(data);
      return;
    }

    if (data.type === "airlock:response" && data.requestId) {
      const pending = pendingRequests.get(data.requestId);
      if (!pending) return;
      pendingRequests.delete(data.requestId);
      window.clearTimeout(pending.timer);
      if (data.ok) {
        pending.resolve(data.result);
      } else {
        pending.reject(new Error(data.error || "Unknown host error"));
      }
    }
  }

  function init() {
    bindTabs();
    activateTab("tab-corpus", false);

    const wsTrigger = byId("ws-popover-trigger");
    const wsPanel = byId("ws-popover-panel");
    if (wsTrigger && wsPanel) {
      wsTrigger.addEventListener("click", (ev) => {
        ev.stopPropagation();
        setWsPopoverOpen(!state.wsPopoverOpen);
      });
      document.addEventListener("click", (ev) => {
        if (!state.wsPopoverOpen) return;
        const target = ev.target;
        if (target instanceof Node && !wsPanel.contains(target) && !wsTrigger.contains(target)) {
          setWsPopoverOpen(false);
        }
      });
      document.addEventListener("keydown", (ev) => {
        if (ev.key === "Escape" && state.wsPopoverOpen) {
          setWsPopoverOpen(false);
          wsTrigger.focus();
        }
      });
    }

    const autoSyncChk = byId("chk-auto-sync-add");
    if (autoSyncChk) {
      state.autoSyncOnAdd = Boolean(autoSyncChk.checked);
      autoSyncChk.addEventListener("change", () => {
        state.autoSyncOnAdd = Boolean(autoSyncChk.checked);
      });
    }

    const addWsBtn = byId("btn-add-ws");
    if (addWsBtn) addWsBtn.addEventListener("click", handleAddWorkspaceFolder);

    const cancelSyncBtn = byId("btn-cancel-sync");
    if (cancelSyncBtn) cancelSyncBtn.addEventListener("click", handleCancelSync);

    const syncBtn = byId("btn-sync-corpus");
    if (syncBtn) syncBtn.addEventListener("click", () => handleSyncCorpus());

    const searchInput = byId("corpus-search");
    if (searchInput) {
      searchInput.addEventListener("input", () => {
        state.searchQuery = searchInput.value || "";
        state.currentPage = 1;
        renderCorpusView();
      });
      document.addEventListener("keydown", (ev) => {
        if (ev.key !== "/" || ev.ctrlKey || ev.metaKey || ev.altKey) return;
        const activeTag = document.activeElement ? document.activeElement.tagName : "";
        if (activeTag === "INPUT" || activeTag === "TEXTAREA" || activeTag === "SELECT") return;
        if (state.activeTabId !== "tab-corpus") return;
        ev.preventDefault();
        searchInput.focus();
      });
    }

    const filterSelect = byId("corpus-filter");
    if (filterSelect) {
      filterSelect.addEventListener("change", () => {
        state.filterStatus = filterSelect.value || "all";
        state.currentPage = 1;
        renderCorpusView();
      });
    }

    const ledgerSearch = byId("ledger-search");
    if (ledgerSearch) {
      ledgerSearch.addEventListener("input", () => {
        state.ledgerQuery = ledgerSearch.value || "";
        renderLedgerView();
      });
    }

    document.querySelectorAll("[data-ledger-filter]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const nextFilter = btn.getAttribute("data-ledger-filter") || "all";
        state.ledgerFilter = nextFilter;
        document.querySelectorAll("[data-ledger-filter]").forEach((el) => {
          const active = el.getAttribute("data-ledger-filter") === nextFilter;
          el.classList.toggle("is-active", active);
          el.setAttribute("aria-pressed", active ? "true" : "false");
        });
        renderLedgerView();
      });
    });

    const zoomOutBtn = byId("btn-preview-zoom-out");
    if (zoomOutBtn) {
      zoomOutBtn.addEventListener("click", () => {
        state.previewZoom = Math.max(75, state.previewZoom - 25);
        applyPreviewZoom();
      });
    }

    const zoomInBtn = byId("btn-preview-zoom-in");
    if (zoomInBtn) {
      zoomInBtn.addEventListener("click", () => {
        state.previewZoom = Math.min(200, state.previewZoom + 25);
        applyPreviewZoom();
      });
    }

    const zoomResetBtn = byId("btn-preview-zoom-reset");
    if (zoomResetBtn) {
      zoomResetBtn.addEventListener("click", () => {
        state.previewZoom = 100;
        applyPreviewZoom();
      });
    }

    window.addEventListener("message", handleHostMessage);
    postToHost({ type: "airlock:ready" });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
