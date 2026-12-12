(function () {
  "use strict";

  const TAB_IDS = ["tab-corpus", "tab-evidence"];
  const PAGE_SIZE = 8;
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
        setStatus("Notebook workspace added.", false);
        await loadAllData();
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
          state.documents = [];
          renderCorpusView();
          setStatus("Workspace removed. Add a folder to begin.", true);
        }
      }
    } catch (err) {
      setStatus("Failed to remove workspace: " + (err instanceof Error ? err.message : String(err)), true);
    } finally {
      if (btn) btn.disabled = false;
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

    if (!tbody) return;
    if (!state.workspace) {
      renderCorpusPagination(0, 1);
      tbody.replaceChildren(
        makeEmptyRow(6, "No Notebook Workspace configured. Click + Folder to select a research or PDF directory.")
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
      const metaParts = [secondaryTitle, doc.author || "", doc.year ? String(doc.year) : ""]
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
      setStatus("Partial load: " + String(firstErr.reason), true);
    } else {
      setStatus("Workspace synchronized.", false);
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
      const jobRes = job && job.result && typeof job.result === "object" ? job.result : null;
      const jobRemaining = jobRes ? Number(jobRes.remaining || 0) : 0;
      if (statusEl) {
        if (job.status === "completed" && jobRes) {
          const subCount = Number(jobRes.subdirectories || 0);
          const subSuffix = subCount > 0 ? " across " + String(subCount) + " subfolder(s)" : "";
          const remSuffix =
            jobRemaining > 0 ? " (" + String(jobRemaining) + " remaining — run sync again)" : "";
          statusEl.textContent =
            "Indexed " +
            String(jobRes.indexed || 0) +
            ", skipped " +
            String(jobRes.skipped || 0) +
            ", removed " +
            String(jobRes.deleted || 0) +
            subSuffix +
            "." +
            remSuffix;
        } else {
          statusEl.textContent =
            job.status === "completed"
              ? "Background corpus sync completed."
              : "Sync finished with status: " + String(job.status);
        }
      }
      await loadAllData();
      if (jobRemaining > 0) {
        setStatus(
          "Partial sync: " + String(jobRemaining) + " document(s) remaining. Run Sync Local Corpus again.",
          true
        );
      }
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
        const subCount = Number(res.subdirectories || 0);
        const resRemaining = Number(res.remaining || 0);
        const subSuffix = subCount > 0 ? " across " + String(subCount) + " subfolder(s)" : "";
        const remSuffix =
          resRemaining > 0 ? " (" + String(resRemaining) + " remaining — run sync again)" : "";
        if (statusEl) {
          statusEl.textContent =
            "Indexed " +
            String(res.indexed || 0) +
            ", skipped " +
            String(res.skipped || 0) +
            ", removed " +
            String(res.deleted || 0) +
            subSuffix +
            "." +
            remSuffix;
        }
        await loadAllData();
        if (resRemaining > 0) {
          setStatus(
            "Partial sync: " + String(resRemaining) + " document(s) remaining. Run Sync Local Corpus again.",
            true
          );
        }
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

    const searchInput = byId("corpus-search");
    if (searchInput) {
      searchInput.addEventListener("input", () => {
        state.searchQuery = searchInput.value || "";
        state.currentPage = 1;
        renderCorpusView();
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
