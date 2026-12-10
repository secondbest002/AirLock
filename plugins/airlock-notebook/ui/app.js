(function () {
  "use strict";

  const TAB_IDS = ["tab-corpus", "tab-evidence"];
  const pendingRequests = new Map();

  const state = {
    nonce: "",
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
  };

  function byId(id) {
    return document.getElementById(id);
  }

  function setStatus(message) {
    const el = byId("global-status");
    if (el) {
      el.textContent = message;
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

  function postToHost(payload) {
    if (!window.parent || window.parent === window) {
      return;
    }
    window.parent.postMessage(payload, "*");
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
      parsed = { raw: rawText };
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

  function applyPackWorkspaces(pwState) {
    const select = byId("ws-select");
    const pathHint = byId("ws-path-hint");
    const removeBtn = byId("btn-remove-ws");
    const syncBtn = byId("btn-sync-corpus");
    if (!select) return;

    const normalized =
      pwState && Array.isArray(pwState.workspaces)
        ? pwState
        : { pack_id: "notebook", active_id: null, workspaces: [] };
    state.packWorkspaces = normalized;

    const list = normalized.workspaces;
    const nodes = [];

    if (list.length === 0) {
      const opt = document.createElement("option");
      opt.value = "";
      opt.textContent = "No notebook folder added";
      nodes.push(opt);
      state.workspaceId = "";
      state.workspace = "";
      if (pathHint) {
        pathHint.textContent = "Click + Add Folder to bind a research directory";
        pathHint.title = "";
      }
      if (removeBtn) removeBtn.setAttribute("hidden", "");
      if (syncBtn) syncBtn.disabled = true;
    } else {
      const activeEntry =
        list.find((w) => w.id === normalized.active_id) || list[0];
      list.forEach((ws) => {
        const opt = document.createElement("option");
        opt.value = ws.id;
        opt.textContent = ws.name + (ws.exists === false ? " (missing)" : "");
        nodes.push(opt);
      });
      state.workspaceId = activeEntry.id;
      state.workspace = activeEntry.path;
      if (pathHint) {
        pathHint.textContent = activeEntry.path;
        pathHint.title = activeEntry.path;
      }
      if (removeBtn) removeBtn.removeAttribute("hidden");
      if (syncBtn) syncBtn.disabled = activeEntry.exists === false;
    }

    select.replaceChildren(...nodes);
    select.value = state.workspaceId;
  }

  async function handleAddWorkspaceFolder() {
    const btn = byId("btn-add-ws");
    if (btn) btn.disabled = true;
    try {
      const res = await callHost("airlock:pick_pack_workspace_folder", {}, 120000);
      if (res && !res.cancelled && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        setStatus("Notebook workspace added.");
        await loadAllData();
      }
    } catch (err) {
      setStatus("Failed to add folder: " + (err instanceof Error ? err.message : String(err)));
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
      setStatus("Failed to switch workspace: " + (err instanceof Error ? err.message : String(err)));
    }
  }

  async function handleRemoveWorkspace() {
    if (!state.workspaceId) return;
    const btn = byId("btn-remove-ws");
    if (btn) btn.disabled = true;
    try {
      const res = await callHost("airlock:remove_pack_workspace", {
        workspaceId: state.workspaceId,
      });
      if (res && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        if (state.workspace) {
          await loadAllData();
        } else {
          const tbody = byId("corpus-body");
          if (tbody) {
            tbody.replaceChildren(
              makeEmptyRow(
                6,
                "No Notebook Workspace configured. Click + Add Folder to select a research or PDF directory."
              )
            );
          }
          setStatus("Workspace removed. Add a folder to begin.");
        }
      }
    } catch (err) {
      setStatus("Failed to remove workspace: " + (err instanceof Error ? err.message : String(err)));
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  function renderCorpus(data) {
    const tbody = byId("corpus-body");
    const statusEl = byId("corpus-status");
    const docs = Array.isArray(data.documents) ? data.documents : [];

    if (statusEl) {
      statusEl.textContent =
        docs.length === 0
          ? "No documents indexed in this workspace."
          : String(docs.length) + " indexed document(s).";
    }

    if (!tbody) return;
    if (docs.length === 0) {
      tbody.replaceChildren(
        makeEmptyRow(6, "Run Sync Local Corpus after placing PDFs in the workspace.")
      );
      return;
    }

    const rows = docs.map((doc) => {
      const tr = document.createElement("tr");

      const tdDoc = document.createElement("td");
      const titleDiv = document.createElement("div");
      titleDiv.className = "nb-doc-title";
      titleDiv.textContent = doc.title || doc.filename || "Untitled document";
      const metaDiv = document.createElement("div");
      metaDiv.className = "nb-doc-meta";
      const metaParts = [doc.author || "", doc.year ? String(doc.year) : "", doc.rel_path || ""]
        .filter(Boolean)
        .join(" · ");
      metaDiv.textContent = metaParts || doc.filename || "";
      tdDoc.append(titleDiv, metaDiv);

      const tdCite = document.createElement("td");
      tdCite.className = "nb-mono";
      tdCite.textContent = doc.citekey || "—";

      const tdPages = document.createElement("td");
      tdPages.className = "nb-num";
      tdPages.textContent = String(doc.page_count || 0);

      const tdTier = document.createElement("td");
      tdTier.appendChild(makeBadge(doc.parser_tier || "lite", "info"));

      const tdRetract = document.createElement("td");
      const rStatus = doc.retraction_status || "unknown";
      const rVariant =
        rStatus === "retracted"
          ? "danger"
          : rStatus === "clear" || rStatus === "ok"
          ? "ok"
          : rStatus === "warning"
          ? "warn"
          : "muted";
      const badge = makeBadge(rStatus, rVariant);
      if (doc.retraction_note) {
        badge.title = doc.retraction_note;
      }
      tdRetract.appendChild(badge);

      const tdAction = document.createElement("td");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "nb-btn nb-btn-secondary nb-btn-sm";
      btn.textContent = "Preview Page";
      btn.disabled = !doc.id;
      btn.addEventListener("click", () => {
        activateTab("tab-evidence", false);
        loadPagePreview(doc.id, 1, doc.citekey || doc.filename || "Page 1");
      });
      tdAction.appendChild(btn);

      tr.append(tdDoc, tdCite, tdPages, tdTier, tdRetract, tdAction);
      return tr;
    });

    tbody.replaceChildren(...rows);
  }

  function renderStateSummary(stateData) {
    const docsEl = byId("kpi-docs");
    const verEl = byId("kpi-verified");
    const unvEl = byId("kpi-unverified");
    const matEl = byId("kpi-matrix");

    if (docsEl) docsEl.textContent = String(stateData.docs ?? 0);
    if (verEl) verEl.textContent = String(stateData.verified ?? 0);
    if (unvEl) unvEl.textContent = String(stateData.unverified ?? 0);
    if (matEl) {
      const pct = typeof stateData.matrix_fill_pct === "number" ? stateData.matrix_fill_pct : 0;
      matEl.textContent = String(pct) + "%";
    }
  }

  function ledgerStatusVariant(status) {
    if (status === "VERIFIED") return "ok";
    if (status === "PAGE_WRONG" || status === "UNVERIFIED") return "warn";
    if (status === "QUOTE_MISMATCH") return "danger";
    return "muted";
  }

  function renderLedger(ledgerData) {
    const tbody = byId("ledger-body");
    if (!tbody) return;
    const claims = Array.isArray(ledgerData.claims) ? ledgerData.claims : [];
    if (claims.length === 0) {
      tbody.replaceChildren(
        makeEmptyRow(5, "No claims recorded in the Evidence Ledger yet.")
      );
      return;
    }

    const rows = claims.map((claim) => {
      const tr = document.createElement("tr");

      const tdId = document.createElement("td");
      tdId.className = "nb-mono";
      tdId.textContent = claim.claim_id || "—";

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
        (claim.citekey || "—") + (claim.page_no ? " (p." + String(claim.page_no) + ")" : "");

      const tdStatus = document.createElement("td");
      const statusText = claim.status || "UNVERIFIED";
      const simText =
        typeof claim.similarity === "number" && claim.similarity > 0
          ? " · " + String(Math.round(claim.similarity * 100)) + "%"
          : "";
      tdStatus.appendChild(makeBadge(statusText + simText, ledgerStatusVariant(statusText)));

      const tdPreview = document.createElement("td");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "nb-btn nb-btn-secondary nb-btn-sm";
      btn.textContent = "Preview Crop";
      btn.disabled = !claim.doc_id;
      btn.addEventListener("click", () => {
        loadPagePreview(
          claim.doc_id,
          claim.page_no || 1,
          (claim.claim_id || "Claim") + " · " + (claim.citekey || "")
        );
      });
      tdPreview.appendChild(btn);

      tr.append(tdId, tdClaim, tdCite, tdStatus, tdPreview);
      return tr;
    });

    tbody.replaceChildren(...rows);
  }

  function renderMatrixGaps(matrixData) {
    const box = byId("matrix-gap-summary");
    if (!box) return;
    if (!matrixData || !matrixData.exists) {
      const p = document.createElement("p");
      p.className = "nb-muted-text";
      p.textContent = "No literature matrix built yet.";
      box.replaceChildren(p);
      return;
    }

    const summaryP = document.createElement("p");
    summaryP.className = "nb-muted-text";
    summaryP.textContent =
      String(matrixData.rows_count || 0) +
      " papers · " +
      String(matrixData.fill_pct || 0) +
      "% filled · " +
      String(matrixData.total_gaps || 0) +
      " total gaps";

    const list = document.createElement("ul");
    list.className = "nb-gap-list";
    const colGaps = matrixData.column_gaps && typeof matrixData.column_gaps === "object"
      ? Object.entries(matrixData.column_gaps)
      : [];

    if (colGaps.length === 0) {
      const li = document.createElement("li");
      li.textContent = "All matrix columns populated.";
      list.appendChild(li);
    } else {
      colGaps.slice(0, 6).forEach(([col, count]) => {
        const li = document.createElement("li");
        li.textContent = col + ": " + String(count) + " gap(s)";
        list.appendChild(li);
      });
    }

    box.replaceChildren(summaryP, list);
  }

  async function loadPagePreview(docId, pageNum, label) {
    const metaEl = byId("crop-preview-meta");
    const imgEl = byId("crop-preview-img");
    if (!docId || !metaEl || !imgEl) return;

    metaEl.textContent = "Rendering " + label + " (page " + String(pageNum || 1) + ")...";
    imgEl.setAttribute("hidden", "");

    try {
      const data = await invokeTool("notebook_read", {
        doc_id: docId,
        view: "render_page",
        page_num: pageNum || 1,
        dpi: 120,
        include_base64: true,
      });
      if (data && data.image_data_url) {
        imgEl.src = data.image_data_url;
        imgEl.alt = "Rendered PDF page " + String(data.page_num || pageNum || 1) + " for " + label;
        imgEl.removeAttribute("hidden");
        metaEl.textContent =
          label +
          " · page " +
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

  async function loadAllData() {
    if (!state.nonce) return;
    if (!state.workspace) {
      const tbody = byId("corpus-body");
      if (tbody) {
        tbody.replaceChildren(
          makeEmptyRow(
            6,
            "No Notebook Workspace configured. Click + Add Folder to select a research or PDF directory."
          )
        );
      }
      setStatus("Add a Notebook Workspace folder to index PDFs and evidence.");
      return;
    }

    setStatus("Loading workspace corpus, state, ledger, and matrix...");
    const results = await Promise.allSettled([
      invokeTool("notebook_sync", { mode: "list_docs" }),
      invokeTool("notebook_job", { action: "state" }),
      invokeTool("notebook_ledger", { action: "query", limit: 30 }),
      invokeTool("notebook_matrix", { action: "query_gaps" }),
    ]);

    if (results[0].status === "fulfilled") {
      renderCorpus(results[0].value);
    }
    if (results[1].status === "fulfilled") {
      renderStateSummary(results[1].value);
    }
    if (results[2].status === "fulfilled") {
      renderLedger(results[2].value);
    }
    if (results[3].status === "fulfilled") {
      renderMatrixGaps(results[3].value);
    }

    const firstErr = results.find((r) => r.status === "rejected");
    if (firstErr && firstErr.status === "rejected") {
      setStatus("Partial load: " + String(firstErr.reason));
    } else {
      setStatus("Workspace synchronized.");
    }
  }

  async function pollBackgroundSync(jobId) {
    if (state.syncPollTimer) {
      window.clearTimeout(state.syncPollTimer);
      state.syncPollTimer = null;
    }
    try {
      const job = await invokeTool("notebook_job", { action: "status", job_id: jobId });
      const statusEl = byId("corpus-status");
      if (job.status === "working" || job.status === "pending") {
        const pct = typeof job.progress === "number" ? Math.round(job.progress * 100) : 0;
        if (statusEl) {
          statusEl.textContent =
            "Background sync " + String(pct) + "% (" + (job.message || "working") + ")...";
        }
        state.syncPollTimer = window.setTimeout(() => {
          pollBackgroundSync(jobId);
        }, 1200);
        return;
      }
      if (statusEl) {
        statusEl.textContent =
          job.status === "completed"
            ? "Background corpus sync completed."
            : "Sync finished with status: " + String(job.status);
      }
      await loadAllData();
    } catch (err) {
      setStatus("Sync job poll failed: " + (err instanceof Error ? err.message : String(err)));
    }
  }

  async function handleSyncCorpus() {
    const btn = byId("btn-sync-corpus");
    const statusEl = byId("corpus-status");
    if (!state.workspace) {
      setStatus("No workspace selected.");
      return;
    }
    if (btn) btn.disabled = true;
    if (statusEl) statusEl.textContent = "Indexing local workspace PDFs...";

    try {
      const res = await invokeTool("notebook_sync", {
        mode: "local_pdf",
        ocr_fallback: false,
      });
      if (res.status === "working" && res.job_id) {
        if (statusEl) statusEl.textContent = "Promoted to background job " + res.job_id + "...";
        await pollBackgroundSync(res.job_id);
      } else {
        if (statusEl) {
          statusEl.textContent =
            "Indexed " +
            String(res.indexed || 0) +
            ", skipped " +
            String(res.skipped || 0) +
            ", removed " +
            String(res.deleted || 0) +
            ".";
        }
        await loadAllData();
      }
    } catch (err) {
      if (statusEl) {
        statusEl.textContent = "Sync error: " + (err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (btn) btn.disabled = false;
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
      if (typeof data.nonce !== "string" || !data.nonce) {
        return;
      }
      const isSameHandshake = state.nonce === data.nonce;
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

    const wsSelect = byId("ws-select");
    if (wsSelect) {
      wsSelect.addEventListener("change", () => {
        if (wsSelect.value) {
          handleSelectWorkspace(wsSelect.value);
        }
      });
    }

    const addWsBtn = byId("btn-add-ws");
    if (addWsBtn) addWsBtn.addEventListener("click", handleAddWorkspaceFolder);

    const removeWsBtn = byId("btn-remove-ws");
    if (removeWsBtn) removeWsBtn.addEventListener("click", handleRemoveWorkspace);

    const syncBtn = byId("btn-sync-corpus");
    if (syncBtn) syncBtn.addEventListener("click", handleSyncCorpus);

    const refreshBtn = byId("btn-refresh");
    if (refreshBtn) refreshBtn.addEventListener("click", loadAllData);

    window.addEventListener("message", handleHostMessage);
    postToHost({ type: "airlock:ready" });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
