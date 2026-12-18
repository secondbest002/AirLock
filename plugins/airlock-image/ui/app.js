(function () {
  "use strict";

  const TAB_IDS = ["tab-library", "tab-prompt", "tab-sheet", "tab-process", "tab-tools"];
  const PANEL_BY_TAB = {
    "tab-library": "panel-library",
    "tab-prompt": "panel-prompt",
    "tab-sheet": "panel-sheet",
    "tab-process": "panel-process",
    "tab-tools": "panel-tools",
  };
  const DEFAULT_ROLES = [
    "SUBJECT",
    "OUTFIT",
    "LIGHTING",
    "BACKGROUND",
    "COMPOSITION",
    "PALETTE",
    "ANGLE 45",
    "PROFILE",
    "DETAIL",
  ];

  const ACTIVE_TOOLS_META = [
    { name: "image_library", badge: "RO · Compact", desc: "FTS5 search, browse, inspect, ImageHash dedup, <=512px thumbnail preview, and folder scan." },
    { name: "image_bible", badge: "Compact", desc: "Character/Style/Product Bible: Canon Anchor, 4-6 ref slots, and Semantic Locking tokens." },
    { name: "image_prompt", badge: "Compact", desc: "Calibrated Nano Banana 3 (6-block) & GPT Image 2.6 (Change/Preserve) prompt studio + Active Queue." },
    { name: "image_ingest", badge: "Compact", desc: "Downloads + Win32 Clipboard watcher, staging inbox, SHA-256 dedup, accept & bind-to-prompt." },
    { name: "image_contact_sheet", badge: "Compact", desc: "Role-tagged 2x2/3x2/3x3 contact sheets, 3-angle turnarounds, non-destructive markup & compare." },
    { name: "image_process", badge: "Compact", desc: "Aspect-lock resize, format convert, EXIF/GPS strip, export presets, .pk3 packer & .mdl inspect." },
    { name: "image_versions", badge: "Compact", desc: "Immutable SHA-256 version history, non-destructive rollback, reversible trash & handoff bundle." },
  ];

  const BUNDLED_SKILLS_META = [
    { name: "prompt-craft-multigen", badge: "Skill", desc: "Job-first 6-block Nano Banana 3 briefs & labeled Change/Preserve GPT Image 2.6 prompts." },
    { name: "character-style-consistency", badge: "Skill", desc: "Canon Anchor + 4-6 reference sweet spot + Semantic Locking token workflow." },
    { name: "visual-curation-contact-sheet", badge: "Skill", desc: "Role-tagged reference grids, non-destructive callout markup & A/B curation." },
    { name: "xash3d-hd-materials", badge: "Optional", desc: "Optional Xash3D FWGS HD TGA 24/32-bit, .mdl texture matcher & .pk3 packaging." },
  ];

  const CORE_TOOLS_META = [
    { name: "list_workspaces", badge: "Core · RO", desc: "List mounted AirLock workspaces and guardrails." },
    { name: "list_skills", badge: "Core · RO", desc: "Discover active workspace and plugin Agent Skills." },
    { name: "load_skill", badge: "Core · RO", desc: "Progressive disclosure loader for SKILL.md." },
    { name: "read_skill_resource", badge: "Core · RO", desc: "Read jailed reference guides inside a skill folder." },
    { name: "session_checkpoint", badge: "Core", desc: "Save/load cross-session state and handoff prompts." },
    { name: "memory_ops", badge: "Core", desc: "Workspace procedural memory read/write." },
    { name: "handoff_create", badge: "Core", desc: "Transfer verified asset bundles to CodeAir or NotebookAir." },
    { name: "pack_workspaces", badge: "Core", desc: "Isolated studio folder bindings for pack=image." },
    { name: "audit_log", badge: "Core · RO", desc: "Inspect pack-scoped tool invocation telemetry." },
  ];

  const state = {
    nonce: "",
    hostOrigin: "",
    namespace: "image",
    workspaceId: "",
    workspace: "",
    packWorkspaces: { pack_id: "image", active_id: null, workspaces: [] },
    activeTab: "tab-library",
    requestSeq: 0,
    autoScanOnAdd: true,
    scanInFlight: false,
    activeScanJobId: null,
    autoBootstrappedWorkspaces: new Set(),
    watcherRunning: false,
    lastInboxCount: -1,
    inbox: [],
    assets: [],
    gridRenderLimit: 60,
    thumbs: new Map(),
    selectedAssetId: "",
    lightboxAssetId: "",
    selectedAssetVersions: [],
    selectedVersionId: "",
    bibles: [],
    activeBibleId: "",
    activePromptId: "",
    targetGenerator: "nano-banana-3",
    jobMode: "create",
    sheetGrid: "2x2",
    sheetSlots: [],
    sheetMarkups: [],
    activeMarkupTool: "circle",
    drawing: null,
    pendingCalloutPos: null,
    exportPreset: "web-social-clean",
    batchQueueIds: [],
  };

  const pendingRequests = new Map();
  let toastTimer = null;
  let toastIsError = false;
  let inspectorSeq = 0;
  let watcherPollTimer = null;
  let watcherPollInFlight = false;
  let gridThumbObserver = null;

  function byId(id) {
    return document.getElementById(id);
  }

  function hideToast() {
    const el = byId("ia-toast");
    if (!el) return;
    el.setAttribute("hidden", "");
    el.classList.remove("is-error");
    toastIsError = false;
    if (toastTimer) {
      window.clearTimeout(toastTimer);
      toastTimer = null;
    }
  }

  function showToast(msg, isError) {
    const el = byId("ia-toast");
    if (!el) return;
    const errFlag = Boolean(isError);
    if (!errFlag && toastIsError && !el.hasAttribute("hidden")) {
      return;
    }
    const msgEl = byId("ia-toast-msg");
    if (msgEl) {
      msgEl.textContent = String(msg || "");
    } else {
      el.textContent = String(msg || "");
    }
    toastIsError = errFlag;
    el.classList.toggle("is-error", errFlag);
    el.setAttribute("role", errFlag ? "alert" : "status");
    el.setAttribute("aria-live", errFlag ? "assertive" : "polite");
    el.style.borderColor = errFlag ? "var(--accent)" : "var(--border-strong)";
    el.removeAttribute("hidden");
    if (toastTimer) window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => {
      hideToast();
    }, errFlag ? 9000 : 3600);
  }

  function makePill(text, extraClass) {
    const span = document.createElement("span");
    span.className = "ia-pill" + (extraClass ? " " + extraClass : "");
    span.textContent = text;
    return span;
  }

  function nextRequestId() {
    state.requestSeq += 1;
    return "ia-req-" + String(state.requestSeq) + "-" + String(Date.now());
  }

  function isAllowedHostOrigin(origin) {
    if (typeof origin !== "string" || !origin || origin === "null") return false;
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
        if (isAllowedHostOrigin(refOrigin)) return refOrigin;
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
    if (!window.parent || window.parent === window) return;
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
          { type, nonce: state.nonce, requestId },
          extraPayload || {}
        )
      );
    });
  }

  async function invokeTool(tool, args) {
    const toolName = state.namespace + "__" + tool;
    const payloadArgs = Object.assign({}, args || {});
    if (state.workspace && !payloadArgs.library_root) {
      payloadArgs.library_root = state.workspace;
    }
    const result = await callHost("airlock:invoke_pack_tool", {
      toolName,
      args: payloadArgs,
      workspace: state.workspace || null,
    });
    const rawText = result && typeof result.text === "string" ? result.text : "{}";
    let parsed;
    try {
      parsed = JSON.parse(rawText);
    } catch (_err) {
      if (result && result.is_error) {
        throw new Error(rawText || "Tool call failed.");
      }
      throw new Error("Invalid or truncated JSON response from " + toolName + ".");
    }
    if (result && result.is_error) {
      throw new Error((parsed && parsed.error) || rawText || "Tool call failed.");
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

  function updateContextualStatusPill() {
    const pill = byId("contextual-status-pill");
    const dot = byId("status-dot");
    const text = byId("status-pill-text");
    if (!dot || !text) return;

    const pendingCount = state.inbox.length;
    const isWatching = Boolean(state.watcherRunning);

    if (state.activeTab === "tab-library" || state.activeTab === "tab-prompt") {
      text.textContent = isWatching ? "Watching" : "Paused";
      dot.classList.toggle("ia-dot-ok", isWatching);
      if (pill) {
        pill.title =
          (isWatching ? "Auto-Ingest Watcher active" : "Auto-Ingest Watcher paused") +
          (pendingCount > 0 ? " · " + String(pendingCount) + " pending" : "") +
          " — click to toggle";
      }
    } else if (state.activeTab === "tab-sheet") {
      const label = state.sheetGrid.replace("x", "×");
      text.textContent = label + " Grid · 2048px";
      dot.classList.add("ia-dot-ok");
      if (pill) pill.title = "Contact sheet output resolution";
    } else if (state.activeTab === "tab-process") {
      text.textContent = String(state.batchQueueIds.length) + " Queued";
      dot.classList.toggle("ia-dot-ok", state.batchQueueIds.length > 0);
      if (pill) pill.title = "Assets queued for batch processing";
    } else {
      text.textContent = "MCP Ready · 7 Tools";
      dot.classList.add("ia-dot-ok");
      if (pill) pill.title = "ImageAir MCP server ready";
    }
  }

  function activateTab(tabId, focusTab) {
    if (!PANEL_BY_TAB[tabId]) return;
    state.activeTab = tabId;

    TAB_IDS.forEach((id) => {
      const btn = byId(id);
      const panel = byId(PANEL_BY_TAB[id]);
      const selected = id === tabId;
      if (btn) {
        btn.setAttribute("aria-selected", selected ? "true" : "false");
        btn.tabIndex = selected ? 0 : -1;
        if (selected && focusTab) btn.focus();
      }
      if (panel) {
        if (selected) {
          panel.removeAttribute("hidden");
        } else {
          panel.setAttribute("hidden", "until-found");
        }
      }
    });

    updateContextualStatusPill();
    if (tabId === "tab-sheet") {
      resizeMarkupCanvas();
      redrawMarkupCanvas();
    }
  }

  function bindTabs() {
    TAB_IDS.forEach((tabId, index) => {
      const btn = byId(tabId);
      if (!btn) return;
      btn.addEventListener("click", () => activateTab(tabId, false));
      btn.addEventListener("keydown", (event) => {
        let nextIndex = null;
        if (event.key === "ArrowRight") nextIndex = (index + 1) % TAB_IDS.length;
        else if (event.key === "ArrowLeft") nextIndex = (index - 1 + TAB_IDS.length) % TAB_IDS.length;
        else if (event.key === "Home") nextIndex = 0;
        else if (event.key === "End") nextIndex = TAB_IDS.length - 1;
        if (nextIndex !== null) {
          event.preventDefault();
          activateTab(TAB_IDS[nextIndex], true);
        }
      });

      const panel = byId(PANEL_BY_TAB[tabId]);
      if (panel) {
        panel.addEventListener("beforematch", () => activateTab(tabId, false));
      }
    });
  }

  function applyPackWorkspaces(pwState) {
    const select = byId("ws-select");
    const pathHint = byId("ws-path-hint");
    const removeBtn = byId("btn-remove-ws");
    if (!select) return;

    const normalized =
      pwState && Array.isArray(pwState.workspaces)
        ? pwState
        : { pack_id: "image", active_id: null, workspaces: [] };
    state.packWorkspaces = normalized;

    const list = normalized.workspaces;
    const nodes = [];
    if (list.length === 0) {
      const opt = document.createElement("option");
      opt.value = "";
      opt.textContent = "Studio Library";
      nodes.push(opt);
      state.workspaceId = "";
      state.workspace = "";
      if (pathHint) pathHint.textContent = "Click + Folder to bind an ImageAir library";
      if (removeBtn) removeBtn.setAttribute("hidden", "");
    } else {
      const activeEntry = list.find((w) => w.id === normalized.active_id) || list[0];
      list.forEach((ws) => {
        const opt = document.createElement("option");
        opt.value = ws.id;
        opt.textContent = ws.name + (ws.exists === false ? " (missing)" : "");
        nodes.push(opt);
      });
      const unbindOpt = document.createElement("option");
      unbindOpt.value = "__unbind__";
      unbindOpt.textContent = "Unbind \"" + activeEntry.name + "\"…";
      nodes.push(unbindOpt);
      state.workspaceId = activeEntry.id;
      state.workspace = activeEntry.path;
      select.title = activeEntry.path;
      if (pathHint) {
        pathHint.textContent = activeEntry.path;
        pathHint.title = activeEntry.path;
      }
      if (removeBtn) removeBtn.removeAttribute("hidden");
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
        showToast("Studio Library folder bound.");
        await loadAllData();
        if (state.autoScanOnAdd && state.workspace) {
          await handleScanLibrary();
        }
      }
    } catch (err) {
      showToast("Failed to add folder: " + String(err.message || err), true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function handleSelectWorkspace(workspaceId) {
    if (!workspaceId) return;
    if (workspaceId === "__unbind__") {
      const select = byId("ws-select");
      if (select) select.value = state.workspaceId;
      await handleRemoveWorkspace();
      return;
    }
    try {
      const res = await callHost("airlock:set_active_pack_workspace", { workspaceId });
      if (res && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        await loadAllData();
        await maybeAutoBootstrapWorkspaceScan();
      }
    } catch (err) {
      showToast("Failed to switch library: " + String(err.message || err), true);
    }
  }

  async function handleRemoveWorkspace() {
    if (!state.workspaceId) return;
    try {
      const res = await callHost("airlock:remove_pack_workspace", { workspaceId: state.workspaceId });
      if (res && res.packWorkspaces) {
        applyPackWorkspaces(res.packWorkspaces);
        await loadAllData();
      }
    } catch (err) {
      showToast("Failed to unbind folder: " + String(err.message || err), true);
    }
  }

  /* ================= TAB 1: LIBRARY & AUTO-INGEST ================= */

  function syncWatcherPolling() {
    if (watcherPollTimer) {
      window.clearInterval(watcherPollTimer);
      watcherPollTimer = null;
    }
    if (!state.watcherRunning) return;
    watcherPollTimer = window.setInterval(async () => {
      if (watcherPollInFlight || !state.watcherRunning) return;
      if (document.visibilityState !== "visible") return;
      if (state.activeTab !== "tab-library" && state.activeTab !== "tab-prompt") return;
      watcherPollInFlight = true;
      try {
        const st = await invokeTool("image_ingest", { op: "status" });
        const running = Boolean(st && (st.running ?? (st.watching_downloads || st.watching_clipboard)));
        const counts = (st && st.inbox_counts) || {};
        const activeCount = Number(counts.pending || 0) + Number(counts.bound || 0);
        if (running !== state.watcherRunning) {
          state.watcherRunning = running;
          updateContextualStatusPill();
          if (!running) syncWatcherPolling();
        }
        if (activeCount !== state.lastInboxCount) {
          state.lastInboxCount = activeCount;
          const inboxRes = await invokeTool("image_ingest", { op: "inbox_list", limit: 20 });
          state.inbox = Array.isArray(inboxRes.items) ? inboxRes.items : [];
          renderInbox();
          updateContextualStatusPill();
        }
      } catch (_err) {
        // Silent background poll retry on next tick
      } finally {
        watcherPollInFlight = false;
      }
    }, 4500);
  }

  async function loadWatcherAndInbox() {
    try {
      const st = await invokeTool("image_ingest", { op: "status" });
      state.watcherRunning = Boolean(st && (st.running ?? (st.watching_downloads || st.watching_clipboard)));
      const counts = (st && st.inbox_counts) || {};
      state.lastInboxCount = Number(counts.pending || 0) + Number(counts.bound || 0);
      const inboxRes = await invokeTool("image_ingest", { op: "inbox_list", limit: 20 });
      state.inbox = Array.isArray(inboxRes.items) ? inboxRes.items : [];
    } catch (_err) {
      state.inbox = [];
    }
    renderInbox();
    updateContextualStatusPill();
    syncWatcherPolling();
  }

  function makeGeneratorIcon(rawTag) {
    const tag = String(rawTag || "").toLowerCase();
    const wrap = document.createElement("span");
    wrap.className = "ia-gen-icon";

    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("width", "13");
    svg.setAttribute("height", "13");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.7");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");

    let label = rawTag || "Manual";
    if (tag.includes("banana") || tag.includes("gemini")) {
      label = "Nano Banana 3";
      const body = document.createElementNS(ns, "path");
      body.setAttribute("d", "M4 17.5c4.8 2.6 11.4.8 14.5-4.3 1.4-2.3 1.8-4.9 1.3-7.2-.2-.9-1.4-1.1-1.9-.3-2.2 3.8-6.4 7.7-12.5 8.8-1.4.2-2.2 2.2-1.4 3z");
      const stem = document.createElementNS(ns, "path");
      stem.setAttribute("d", "M19.2 5.4l1-1.9");
      svg.append(body, stem);
    } else if (tag.includes("gpt") || tag.includes("openai")) {
      label = "GPT Image 2.6";
      const hex = document.createElementNS(ns, "polygon");
      hex.setAttribute("points", "12 2.5 20 7.2 20 16.8 12 21.5 4 16.8 4 7.2");
      const inner = document.createElementNS(ns, "circle");
      inner.setAttribute("cx", "12");
      inner.setAttribute("cy", "12");
      inner.setAttribute("r", "3");
      svg.append(hex, inner);
    } else {
      label = rawTag ? String(rawTag) : "Manual / Local";
      const rect = document.createElementNS(ns, "rect");
      rect.setAttribute("x", "3.5");
      rect.setAttribute("y", "4.5");
      rect.setAttribute("width", "17");
      rect.setAttribute("height", "15");
      rect.setAttribute("rx", "2");
      const mtn = document.createElementNS(ns, "path");
      mtn.setAttribute("d", "M7 15.5l3.2-3.5 2.5 2.5 2.3-2.5 2 3.5");
      svg.append(rect, mtn);
    }

    wrap.title = "Generator: " + label;
    wrap.setAttribute("aria-label", "Generator: " + label);
    wrap.appendChild(svg);
    return wrap;
  }

  function makeC2paIcon() {
    const wrap = document.createElement("span");
    wrap.className = "ia-c2pa-icon";
    wrap.title = "C2PA Content Credentials verified";
    wrap.setAttribute("aria-label", "C2PA Content Credentials verified");

    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("width", "12");
    svg.setAttribute("height", "12");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.75");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");

    const shield = document.createElementNS(ns, "path");
    shield.setAttribute("d", "M12 2.5l7.5 3.2v5.8c0 4.9-3.2 8.9-7.5 10.2-4.3-1.3-7.5-5.3-7.5-10.2V5.7L12 2.5z");
    const check = document.createElementNS(ns, "polyline");
    check.setAttribute("points", "9 12.2 11.1 14.3 15.3 10.1");
    svg.append(shield, check);
    wrap.appendChild(svg);
    return wrap;
  }

  function renderInbox() {
    const listEl = byId("inbox-list");
    if (!listEl) return;

    if (state.inbox.length === 0) {
      const empty = document.createElement("div");
      empty.className = "ia-empty-inline";
      const dot = document.createElement("span");
      dot.className = "ia-dot" + (state.watcherRunning ? " ia-dot-ok" : "");
      dot.setAttribute("aria-hidden", "true");
      const msg = document.createElement("span");
      msg.textContent = state.watcherRunning
        ? "Watching for new downloads or clipboard drafts."
        : "Watcher paused — click Watching in the header to resume, or click Scan.";
      empty.append(dot, msg);
      listEl.replaceChildren(empty);
      return;
    }

    const rows = state.inbox.map((item) => {
      const row = document.createElement("div");
      row.className = "ia-inbox-item";

      const meta = document.createElement("div");
      meta.className = "ia-inbox-meta";

      const dot = document.createElement("span");
      dot.className = "ia-dot ia-dot-ok";
      dot.setAttribute("aria-hidden", "true");

      const draftLabel = document.createElement("span");
      draftLabel.className = "ia-inbox-label";
      draftLabel.textContent = "New draft";

      const fileName =
        item.filename ||
        (item.staging_path ? String(item.staging_path).split(/[\\/]/).pop() : "") ||
        item.ingest_id;
      const extUpper = fileName.includes(".") ? fileName.split(".").pop().toUpperCase() : "";
      const hasC2pa = Boolean(
        item.c2pa_present ||
          (item.c2pa_status && item.c2pa_status !== "none") ||
          (item.c2pa_summary && String(item.c2pa_summary).toLowerCase().includes("c2pa"))
      );

      const name = document.createElement("span");
      name.className = "ia-mono ia-inbox-filename ia-truncate";
      name.textContent = fileName;
      name.title = fileName;

      const genIcon = makeGeneratorIcon(item.detected_generator || item.source || "manual");

      const fmtSep = document.createElement("span");
      fmtSep.className = "ia-inbox-sep";
      fmtSep.textContent = "·";
      fmtSep.setAttribute("aria-hidden", "true");

      const fmtText = document.createElement("span");
      fmtText.className = "ia-mono-muted";
      fmtText.textContent = item.format || extUpper || "IMG";

      meta.append(dot, draftLabel, name, genIcon, fmtSep, fmtText);
      if (hasC2pa) {
        meta.appendChild(makeC2paIcon());
      }

      const actions = document.createElement("div");
      actions.className = "ia-btn-row";

      const bindBtn = document.createElement("button");
      bindBtn.type = "button";
      bindBtn.className = "ia-btn ia-btn-primary ia-btn-xs";
      bindBtn.textContent = "Bind to Prompt";
      bindBtn.addEventListener("click", () => handleIngestAction("bind_to_prompt", item.ingest_id));

      const acceptBtn = document.createElement("button");
      acceptBtn.type = "button";
      acceptBtn.className = "ia-btn ia-btn-secondary ia-btn-xs";
      acceptBtn.textContent = "Accept";
      acceptBtn.addEventListener("click", () => handleIngestAction("accept", item.ingest_id));

      const dismissBtn = document.createElement("button");
      dismissBtn.type = "button";
      dismissBtn.className = "ia-btn ia-btn-ghost ia-btn-xs ia-inbox-dismiss";
      dismissBtn.title = "Dismiss draft";
      dismissBtn.setAttribute("aria-label", "Dismiss draft");
      dismissBtn.textContent = "×";
      dismissBtn.addEventListener("click", () => handleIngestAction("dismiss", item.ingest_id));

      actions.append(bindBtn, acceptBtn, dismissBtn);
      row.append(meta, actions);
      return row;
    });

    listEl.replaceChildren(...rows);
  }

  async function toggleWatcher() {
    try {
      const op = state.watcherRunning ? "stop_watcher" : "start_watcher";
      await invokeTool("image_ingest", { op });
      await loadWatcherAndInbox();
      showToast(state.watcherRunning ? "Auto-Ingest Watcher started." : "Auto-Ingest Watcher paused.");
    } catch (err) {
      showToast("Watcher toggle failed: " + String(err.message || err), true);
    }
  }

  async function handleIngestAction(op, ingestId) {
    try {
      const args = { op, ingest_id: ingestId };
      if (op === "bind_to_prompt" && state.activePromptId) {
        args.prompt_id = state.activePromptId;
      }
      await invokeTool("image_ingest", args);
      showToast("Ingest item updated (" + op + ").");
      await Promise.all([loadWatcherAndInbox(), loadAssets()]);
    } catch (err) {
      showToast("Ingest action failed: " + String(err.message || err), true);
    }
  }

  async function loadAssets() {
    const q = (byId("library-search")?.value || "").trim();
    const fmt = byId("filter-format")?.value || "";
    const gen = byId("filter-generator")?.value || "";
    const isSearch = Boolean(q || fmt || gen);

    try {
      if (isSearch) {
        const args = { op: "search", limit: 100 };
        if (q) args.query = q;
        if (fmt) args.format = fmt;
        if (gen) args.generator_tag = gen;
        const res = await invokeTool("image_library", args);
        state.assets = Array.isArray(res.assets) ? res.assets : Array.isArray(res.items) ? res.items : [];
      } else {
        const allAssets = [];
        let offset = 0;
        const pageLimit = 100;
        for (let guard = 0; guard < 10; guard += 1) {
          const res = await invokeTool("image_library", {
            op: "list",
            limit: pageLimit,
            offset,
            compact: true,
          });
          const batch = Array.isArray(res.assets) ? res.assets : Array.isArray(res.items) ? res.items : [];
          allAssets.push(...batch);
          if (!res || !res.has_more || batch.length === 0) break;
          offset = typeof res.next_offset === "number" ? res.next_offset : offset + batch.length;
        }
        state.assets = allAssets;
      }
    } catch (err) {
      state.assets = [];
      showToast("Failed to load library: " + String(err && err.message ? err.message : err), true);
    }
    renderAssetGrid();
    if (state.selectedAssetId) {
      const stillExists = state.assets.some((a) => a.asset_id === state.selectedAssetId);
      if (stillExists) {
        await loadInspector(state.selectedAssetId);
      } else {
        state.selectedAssetId = "";
        renderInspectorEmpty();
      }
    }
  }

  const MAX_THUMB_CACHE = 150;
  const GRID_PAGE_SIZE = 60;
  const MAX_THUMB_CONCURRENCY = 3;
  const inFlightThumbs = new Map();
  const inFlightDiskThumbs = new Map();
  const thumbQueue = [];
  let activeThumbJobs = 0;

  function enqueueThumbTask(taskFn) {
    return new Promise((resolve, reject) => {
      thumbQueue.push({ taskFn, resolve, reject });
      drainThumbQueue();
    });
  }

  function drainThumbQueue() {
    while (activeThumbJobs < MAX_THUMB_CONCURRENCY && thumbQueue.length > 0) {
      const next = thumbQueue.shift();
      activeThumbJobs += 1;
      Promise.resolve()
        .then(() => next.taskFn())
        .then(next.resolve, next.reject)
        .finally(() => {
          activeThumbJobs -= 1;
          drainThumbQueue();
        });
    }
  }

  function getPackMediaBaseUrl() {
    if (!state.workspaceId) return "";
    const proto = window.location.protocol;
    const host = window.location.hostname;
    if (proto !== "airlock-pack:" && host !== "airlock-pack.localhost") {
      return "";
    }
    const segs = window.location.pathname.split("/").filter(Boolean);
    if (host === "airlock-pack.localhost") {
      if (segs.length === 0) return "";
      return (
        window.location.origin +
        "/" +
        encodeURIComponent(segs[0]) +
        "/_media/" +
        encodeURIComponent(state.workspaceId)
      );
    }
    if (host === "localhost") {
      if (segs.length === 0) return "";
      return (
        "airlock-pack://localhost/" +
        encodeURIComponent(segs[0]) +
        "/_media/" +
        encodeURIComponent(state.workspaceId)
      );
    }
    return "airlock-pack://" + encodeURIComponent(host) + "/_media/" + encodeURIComponent(state.workspaceId);
  }

  function buildPackMediaThumbUrl(asset) {
    const base = getPackMediaBaseUrl();
    if (!base || !asset || !asset.sha256) return "";
    if (String(asset.format || "").toUpperCase() === "SVG") return "";
    return base + "/thumb/" + encodeURIComponent(String(asset.sha256) + "_256.webp");
  }

  function buildPackMediaFileUrl(asset) {
    const base = getPackMediaBaseUrl();
    if (!base || !asset || !asset.rel_path) return "";
    const encodedPath = String(asset.rel_path)
      .split("/")
      .filter(Boolean)
      .map((seg) => encodeURIComponent(seg))
      .join("/");
    if (!encodedPath) return "";
    return base + "/file/" + encodedPath;
  }

  function ensureThumbOnDisk(assetId) {
    if (inFlightDiskThumbs.has(assetId)) return inFlightDiskThumbs.get(assetId);
    const promise = enqueueThumbTask(async () => {
      try {
        await invokeTool("image_library", {
          op: "preview",
          asset_id: assetId,
          max_px: 256,
          tier: "fast",
          include_base64: false,
        });
        return true;
      } catch (_err) {
        return false;
      }
    }).finally(() => {
      inFlightDiskThumbs.delete(assetId);
    });
    inFlightDiskThumbs.set(assetId, promise);
    return promise;
  }

  function getCachedThumb(assetId) {
    if (!state.thumbs.has(assetId)) return undefined;
    const val = state.thumbs.get(assetId);
    state.thumbs.delete(assetId);
    state.thumbs.set(assetId, val);
    return val;
  }

  function setCachedThumb(assetId, dataUrl) {
    if (state.thumbs.has(assetId)) {
      state.thumbs.delete(assetId);
    }
    state.thumbs.set(assetId, dataUrl);
    while (state.thumbs.size > MAX_THUMB_CACHE) {
      const oldestKey = state.thumbs.keys().next().value;
      if (oldestKey === undefined) break;
      state.thumbs.delete(oldestKey);
    }
  }

  async function fetchThumbDataUrl(assetId) {
    const cached = getCachedThumb(assetId);
    if (cached !== undefined) return cached;
    if (inFlightThumbs.has(assetId)) return inFlightThumbs.get(assetId);
    const promise = enqueueThumbTask(async () => {
      try {
        const res = await invokeTool("image_library", {
          op: "preview",
          asset_id: assetId,
          max_px: 256,
          include_base64: true,
        });
        const thumb = (res && res.thumbnail) || res;
        if (thumb && thumb.data_url) {
          setCachedThumb(assetId, thumb.data_url);
          return thumb.data_url;
        }
        if (thumb && thumb.base64_webp) {
          const uri = "data:image/webp;base64," + thumb.base64_webp;
          setCachedThumb(assetId, uri);
          return uri;
        }
        if (thumb && thumb.base64) {
          const fmt = String(thumb.format || "WEBP").toUpperCase();
          const mime =
            fmt === "SVG"
              ? "image/svg+xml"
              : fmt === "JPG" || fmt === "JPEG"
              ? "image/jpeg"
              : fmt === "PNG"
              ? "image/png"
              : "image/webp";
          const uri = "data:" + mime + ";base64," + thumb.base64;
          setCachedThumb(assetId, uri);
          return uri;
        }
      } catch (_err) {
        // ignore preview errors for non-raster or missing files
      }
      return "";
    }).finally(() => {
      inFlightThumbs.delete(assetId);
    });
    inFlightThumbs.set(assetId, promise);
    return promise;
  }

  function attachCardThumbnail(card, img, fallback, asset) {
    const mediaUrl = buildPackMediaThumbUrl(asset);
    if (mediaUrl) {
      let retried = false;
      img.addEventListener("load", () => {
        img.hidden = false;
        fallback.hidden = true;
      });
      img.addEventListener("error", () => {
        if (retried) return;
        retried = true;
        ensureThumbOnDisk(asset.asset_id).then((ok) => {
          if (!img.isConnected) return;
          if (ok) {
            img.src = mediaUrl + "?r=" + String(Date.now());
          }
        });
      });
      img.src = mediaUrl;
      return;
    }

    const loadViaMcp = () => {
      fetchThumbDataUrl(asset.asset_id).then((uri) => {
        if (uri && img.isConnected) {
          img.src = uri;
          img.hidden = false;
          fallback.hidden = true;
        }
      });
    };

    if (typeof IntersectionObserver === "function") {
      if (!gridThumbObserver) {
        gridThumbObserver = new IntersectionObserver(
          (entries) => {
            entries.forEach((entry) => {
              if (!entry.isIntersecting) return;
              const el = entry.target;
              gridThumbObserver.unobserve(el);
              if (typeof el._loadThumb === "function") {
                const fn = el._loadThumb;
                el._loadThumb = null;
                fn();
              }
            });
          },
          { rootMargin: "240px" }
        );
      }
      card._loadThumb = loadViaMcp;
      gridThumbObserver.observe(card);
    } else {
      loadViaMcp();
    }
  }

  function selectAsset(assetId) {
    if (!assetId) return;
    const prevId = state.selectedAssetId;
    state.selectedAssetId = assetId;
    const grid = byId("asset-grid");
    if (grid) {
      const esc = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape : (s) => s;
      if (prevId && prevId !== assetId) {
        const prevCard = grid.querySelector('.ia-asset-card[data-asset-id="' + esc(prevId) + '"]');
        if (prevCard) prevCard.classList.remove("is-selected");
      }
      const nextCard = grid.querySelector('.ia-asset-card[data-asset-id="' + esc(assetId) + '"]');
      if (nextCard) nextCard.classList.add("is-selected");
    }
    loadInspector(assetId);
  }

  function renderAssetGrid(resetLimit) {
    const grid = byId("asset-grid");
    if (!grid) return;

    if (resetLimit !== false) {
      state.gridRenderLimit = GRID_PAGE_SIZE;
    }
    if (gridThumbObserver) {
      gridThumbObserver.disconnect();
    }

    if (state.assets.length === 0) {
      const empty = document.createElement("div");
      empty.className = "ia-empty-state";
      empty.textContent = "No visual assets indexed yet. Bind a studio folder and click Scan Folder, or ingest images via Watcher.";
      grid.replaceChildren(empty);
      return;
    }

    const visibleAssets = state.assets.slice(0, state.gridRenderLimit);
    const cards = visibleAssets.map((asset) => {
      const card = document.createElement("article");
      card.className = "ia-asset-card" + (asset.asset_id === state.selectedAssetId ? " is-selected" : "");
      card.dataset.assetId = asset.asset_id;
      card.tabIndex = 0;

      const thumbWrap = document.createElement("div");
      const hasAlpha = asset.format === "PNG" || asset.format === "TGA" || asset.has_alpha;
      thumbWrap.className = "ia-card-thumb-wrap" + (hasAlpha ? " ia-checkerboard" : "");

      const img = document.createElement("img");
      img.className = "ia-card-thumb-img";
      img.loading = "lazy";
      img.decoding = "async";
      img.alt = asset.title || asset.asset_id;
      img.hidden = true;

      const fallback = document.createElement("span");
      fallback.className = "ia-thumb-fallback";
      fallback.textContent = asset.format || "IMG";
      thumbWrap.append(img, fallback);

      attachCardThumbnail(card, img, fallback, asset);

      const body = document.createElement("div");
      body.className = "ia-card-body";

      const title = document.createElement("div");
      title.className = "ia-card-title";
      title.textContent = asset.title || asset.asset_id;

      const metaLine = document.createElement("div");
      metaLine.className = "ia-card-meta";

      const parts = ["v" + String(asset.version_count || 1)];
      if (asset.format) parts.push(asset.format);
      const cardHasC2pa = Boolean(asset.c2pa_present || (asset.c2pa_status && asset.c2pa_status !== "none"));
      if (cardHasC2pa) parts.push("C2PA");

      const metaText = document.createElement("span");
      metaText.className = "ia-mono-muted";
      metaText.textContent = parts.join(" · ");
      metaLine.appendChild(metaText);

      if (asset.generator_tag) {
        metaLine.appendChild(makeGeneratorIcon(asset.generator_tag));
      }

      body.append(title, metaLine);
      card.append(thumbWrap, body);

      card.addEventListener("click", () => selectAsset(asset.asset_id));
      card.addEventListener("dblclick", (e) => {
        e.preventDefault();
        openLightbox(asset.asset_id);
      });
      card.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          if (state.selectedAssetId === asset.asset_id) {
            openLightbox(asset.asset_id);
          } else {
            selectAsset(asset.asset_id);
          }
        } else if (e.key === " ") {
          e.preventDefault();
          selectAsset(asset.asset_id);
        }
      });
      return card;
    });

    const remaining = state.assets.length - visibleAssets.length;
    if (remaining > 0) {
      const moreWrap = document.createElement("div");
      moreWrap.className = "ia-grid-more-wrap";
      const moreBtn = document.createElement("button");
      moreBtn.type = "button";
      moreBtn.className = "ia-btn ia-btn-secondary ia-btn-sm";
      moreBtn.textContent = "Load more (" + String(remaining) + " remaining)";
      moreBtn.addEventListener("click", () => {
        state.gridRenderLimit += GRID_PAGE_SIZE;
        renderAssetGrid(false);
      });
      moreWrap.appendChild(moreBtn);
      cards.push(moreWrap);
    }

    grid.replaceChildren(...cards);
  }

  async function openLightbox(assetId) {
    const dlg = byId("lightbox-dialog");
    const img = byId("lightbox-img");
    const fallback = byId("lightbox-fallback");
    const titleEl = byId("lightbox-title");
    const metaEl = byId("lightbox-meta");
    const stage = byId("lightbox-stage");
    if (!dlg || !img || !fallback) return;

    const idx = state.assets.findIndex((a) => a.asset_id === assetId);
    const asset = idx >= 0 ? state.assets[idx] : null;
    if (!asset) return;

    state.lightboxAssetId = assetId;
    if (titleEl) titleEl.textContent = asset.title || asset.asset_id;
    const metaParts = [];
    if (asset.width && asset.height) metaParts.push(String(asset.width) + " × " + String(asset.height) + " px");
    if (asset.format) metaParts.push(asset.format);
    if (idx >= 0) metaParts.push(String(idx + 1) + " / " + String(state.assets.length));
    if (metaEl) metaEl.textContent = metaParts.join(" · ");

    const hasAlpha = asset.format === "PNG" || asset.format === "TGA" || asset.has_alpha;
    if (stage) stage.classList.toggle("ia-checkerboard", Boolean(hasAlpha));

    const prevBtn = byId("btn-lightbox-prev");
    const nextBtn = byId("btn-lightbox-next");
    if (prevBtn) prevBtn.disabled = state.assets.length <= 1;
    if (nextBtn) nextBtn.disabled = state.assets.length <= 1;

    img.hidden = true;
    fallback.hidden = false;
    fallback.textContent = "Loading preview…";

    if (!dlg.open) dlg.showModal();

    const fileUrl = buildPackMediaFileUrl(asset);
    if (fileUrl) {
      img.onload = () => {
        if (state.lightboxAssetId !== assetId) return;
        img.hidden = false;
        fallback.hidden = true;
      };
      img.onerror = () => {
        if (state.lightboxAssetId !== assetId) return;
        fetchThumbDataUrl(assetId).then((uri) => {
          if (state.lightboxAssetId !== assetId) return;
          if (uri) {
            img.src = uri;
            img.hidden = false;
            fallback.hidden = true;
          } else {
            fallback.textContent = "Preview unavailable";
          }
        });
      };
      img.src = fileUrl;
      return;
    }

    const uri = await fetchThumbDataUrl(assetId);
    if (state.lightboxAssetId !== assetId) return;
    if (uri) {
      img.src = uri;
      img.hidden = false;
      fallback.hidden = true;
    } else {
      fallback.textContent = "Preview unavailable";
    }
  }

  function navigateLightbox(delta) {
    if (!state.lightboxAssetId || state.assets.length <= 1) return;
    const idx = state.assets.findIndex((a) => a.asset_id === state.lightboxAssetId);
    if (idx < 0) return;
    const nextIdx = (idx + delta + state.assets.length) % state.assets.length;
    const nextAsset = state.assets[nextIdx];
    if (nextAsset) {
      selectAsset(nextAsset.asset_id);
      openLightbox(nextAsset.asset_id);
    }
  }

  function renderInspectorEmpty() {
    byId("inspector-empty")?.removeAttribute("hidden");
    byId("inspector-body")?.setAttribute("hidden", "");
    const badge = byId("inspector-version-badge");
    if (badge) badge.textContent = "—";
  }

  async function loadInspector(assetId) {
    const seq = ++inspectorSeq;
    try {
      const [detail, verRes] = await Promise.all([
        invokeTool("image_library", { op: "inspect", asset_id: assetId }),
        invokeTool("image_versions", { op: "list", asset_id: assetId }),
      ]);
      if (seq !== inspectorSeq) return;
      const asset = detail.asset || detail;
      const versions = Array.isArray(verRes.versions) ? verRes.versions : [];
      state.selectedAssetVersions = versions;
      const currentVer = versions.find((v) => v.is_current) || versions[versions.length - 1] || null;
      state.selectedVersionId = currentVer ? currentVer.version_id : "";

      byId("inspector-empty")?.setAttribute("hidden", "");
      byId("inspector-body")?.removeAttribute("hidden");

      const previewBox = byId("inspector-preview-box");
      if (previewBox) {
        const alpha = asset.format === "PNG" || asset.format === "TGA" || asset.has_alpha;
        previewBox.classList.toggle("ia-checkerboard", Boolean(alpha));
      }

      const thumbImg = byId("inspector-thumb");
      const thumbFallback = byId("inspector-thumb-fallback");
      const sha =
        asset.sha256 ||
        (asset.current_version && asset.current_version.sha256) ||
        (currentVer && currentVer.sha256) ||
        "";
      const directUrl = buildPackMediaThumbUrl({ sha256: sha, format: asset.format });
      if (thumbImg && thumbFallback) {
        thumbImg.loading = "lazy";
        thumbImg.decoding = "async";
        if (directUrl) {
          thumbImg.onload = () => {
            if (seq !== inspectorSeq) return;
            thumbImg.hidden = false;
            thumbFallback.hidden = true;
          };
          thumbImg.onerror = () => {
            if (seq !== inspectorSeq) return;
            ensureThumbOnDisk(assetId).then((ok) => {
              if (seq !== inspectorSeq) return;
              if (ok) {
                thumbImg.src = directUrl + "?r=" + String(Date.now());
              } else {
                thumbImg.hidden = true;
                thumbFallback.hidden = false;
                thumbFallback.textContent = asset.format || "IMG";
              }
            });
          };
          thumbImg.src = directUrl;
        } else {
          const uri = await fetchThumbDataUrl(assetId);
          if (seq !== inspectorSeq) return;
          if (uri) {
            thumbImg.src = uri;
            thumbImg.hidden = false;
            thumbFallback.hidden = true;
          } else {
            thumbImg.hidden = true;
            thumbFallback.hidden = false;
            thumbFallback.textContent = asset.format || "IMG";
          }
        }
      }

      byId("inspector-title").textContent = asset.title || asset.asset_id;
      byId("inspector-version-badge").textContent =
        (currentVer && currentVer.label) || "v" + String(versions.length || 1);
      byId("meta-dims").textContent =
        asset.width && asset.height ? String(asset.width) + " × " + String(asset.height) + " px" : "—";
      byId("meta-format").textContent = asset.format || "—";
      const hasC2pa = Boolean(asset.c2pa_present || (asset.c2pa_status && asset.c2pa_status !== "none"));
      byId("meta-provenance").textContent = hasC2pa ? "C2PA Detected" : "Clean / Local";
      byId("meta-generator").textContent = asset.generator_tag || "manual";
      byId("meta-sha").textContent = sha ? sha.slice(0, 16) + "…" : "—";

      renderVersionTimeline(versions);
    } catch (err) {
      if (seq !== inspectorSeq) return;
      showToast("Inspect failed: " + String(err.message || err), true);
    }
  }

  function renderVersionTimeline(versions) {
    const ol = byId("version-timeline");
    if (!ol) return;
    if (versions.length === 0) {
      const li = document.createElement("li");
      li.className = "ia-empty-inline";
      li.textContent = "No version history recorded.";
      ol.replaceChildren(li);
      return;
    }

    const ordered = versions.slice().sort((a, b) => Number(b.version_num ?? 0) - Number(a.version_num ?? 0));
    const items = ordered.map((v, idx) => {
      const li = document.createElement("li");
      li.className = "ia-timeline-item" + (v.version_id === state.selectedVersionId ? " is-selected" : "");

      const left = document.createElement("div");
      const vLabel = document.createElement("span");
      vLabel.className = "ia-mono";
      const baseLabel = v.label || (Number(v.version_num) === 0 ? "Original" : "v" + String(v.version_num ?? ordered.length - idx));
      const isCur = Boolean(v.is_current ?? (idx === 0));
      vLabel.textContent = baseLabel + (isCur ? " · Current" : "");
      left.appendChild(vLabel);

      if (v.note) {
        const note = document.createElement("div");
        note.className = "ia-mono-muted";
        note.textContent = v.note;
        left.appendChild(note);
      }

      const tag = makePill(v.generator_tag || "local", "ia-pill-mono");
      li.append(left, tag);

      li.addEventListener("click", () => {
        state.selectedVersionId = v.version_id;
        renderVersionTimeline(versions);
      });
      return li;
    });
    ol.replaceChildren(...items);
  }

  function formatScanToastMessage(res) {
    const indexedCount = Number(res && (res.indexed_count ?? res.scanned ?? 0));
    const skippedCount = Number(res && res.skipped_count ? res.skipped_count : 0);
    const errCount = Number(res && res.error_count ? res.error_count : 0);
    const unsupObj = res && res.skipped_unsupported_ext && typeof res.skipped_unsupported_ext === "object"
      ? res.skipped_unsupported_ext
      : null;
    const unsupTotal = unsupObj
      ? Object.values(unsupObj).reduce((acc, v) => acc + Number(v || 0), 0)
      : 0;
    const parts = [String(indexedCount) + " indexed"];
    if (skippedCount > 0) parts.push(String(skippedCount) + " already indexed");
    if (errCount > 0) parts.push(String(errCount) + " failed hygiene");
    if (unsupTotal > 0) parts.push(String(unsupTotal) + " unsupported format");
    return "Library scanned: " + parts.join(", ") + ".";
  }

  async function pollBackgroundScan(jobId) {
    if (!jobId) return;
    state.activeScanJobId = jobId;
    try {
      const job = await invokeTool("image_library", { op: "scan_status", job_id: jobId });
      if (job && job.status === "working") {
        const pct = Math.round(Number(job.progress || 0) * 100);
        showToast(job.message ? job.message + " (" + String(pct) + "%)" : "Scanning library (" + String(pct) + "%)...");
        window.setTimeout(() => {
          pollBackgroundScan(jobId);
        }, 1400);
        return;
      }
      state.activeScanJobId = null;
      state.scanInFlight = false;
      const jobRes = job && job.result && typeof job.result === "object" ? job.result : null;
      if (job && job.status === "completed" && jobRes) {
        showToast(formatScanToastMessage(jobRes), Number(jobRes.error_count || 0) > 0);
      } else if (job && job.status === "failed") {
        showToast("Scan failed: " + String(job.error || "Unknown error"), true);
      } else {
        showToast("Scan finished (" + String((job && job.status) || "done") + ").");
      }
      await loadAssets();
    } catch (err) {
      state.activeScanJobId = null;
      state.scanInFlight = false;
      showToast("Scan poll failed: " + String(err.message || err), true);
    }
  }

  async function maybeAutoBootstrapWorkspaceScan() {
    if (!state.autoScanOnAdd || !state.workspace || state.scanInFlight) return;
    if (state.assets.length > 0) return;
    if (state.autoBootstrappedWorkspaces.has(state.workspace)) return;
    state.autoBootstrappedWorkspaces.add(state.workspace);
    await handleScanLibrary();
  }

  async function handleScanLibrary() {
    if (!state.workspace || state.scanInFlight) return;
    state.scanInFlight = true;
    state.autoBootstrappedWorkspaces.add(state.workspace);
    let handedOff = false;
    try {
      const res = await invokeTool("image_library", { op: "scan" });
      if (res && res.status === "working" && res.job_id) {
        handedOff = true;
        showToast("Scanning large library in background...");
        await pollBackgroundScan(res.job_id);
        return;
      }
      showToast(formatScanToastMessage(res), Number(res && res.error_count ? res.error_count : 0) > 0);
      await loadAssets();
    } catch (err) {
      showToast("Scan failed: " + String(err.message || err), true);
    } finally {
      if (!handedOff) {
        state.scanInFlight = false;
      }
    }
  }

  async function handleFindDuplicates() {
    const banner = byId("dup-banner");
    try {
      const res = await invokeTool("image_library", { op: "dedup", max_distance: 8 });
      const groups = Array.isArray(res.clusters) ? res.clusters : Array.isArray(res.groups) ? res.groups : [];
      if (banner) {
        banner.textContent =
          groups.length === 0
            ? "ImageHash Dedup: 0 near-duplicate clusters found."
            : "ImageHash Dedup: " + String(groups.length) + " near-duplicate cluster(s) detected.";
        banner.removeAttribute("hidden");
      }
    } catch (err) {
      showToast("Dedup failed: " + String(err.message || err), true);
    }
  }

  async function handleRollbackVersion() {
    if (!state.selectedAssetId || !state.selectedVersionId) {
      showToast("Select a target version in Iteration History first.", true);
      return;
    }
    try {
      await invokeTool("image_versions", {
        op: "rollback",
        asset_id: state.selectedAssetId,
        version_id: state.selectedVersionId,
      });
      showToast("Non-destructive rollback created as latest version.");
      await loadInspector(state.selectedAssetId);
    } catch (err) {
      showToast("Rollback failed: " + String(err.message || err), true);
    }
  }

  async function handleTrashAsset() {
    if (!state.selectedAssetId) return;
    try {
      await invokeTool("image_versions", { op: "trash", asset_id: state.selectedAssetId });
      showToast("Asset moved to reversible .imageair/trash/.");
      state.selectedAssetId = "";
      renderInspectorEmpty();
      await loadAssets();
    } catch (err) {
      showToast("Trash failed: " + String(err.message || err), true);
    }
  }

  async function openCompareModal() {
    const dialog = byId("compare-dialog");
    if (!dialog || !state.selectedAssetId) return;
    const leftImg = byId("compare-left-img");
    const rightImg = byId("compare-right-img");
    const leftLabel = byId("compare-left-label");
    const rightLabel = byId("compare-right-label");
    const status = byId("compare-status");

    const uri = await fetchThumbDataUrl(state.selectedAssetId);
    const vCount = state.selectedAssetVersions.length;
    if (leftLabel) leftLabel.textContent = vCount > 1 ? "v" + String(vCount - 1) + " Previous" : "Original";
    if (rightLabel) rightLabel.textContent = "v" + String(vCount || 1) + " Current";

    if (leftImg && uri) {
      leftImg.src = uri;
      leftImg.hidden = false;
    }
    if (rightImg && uri) {
      rightImg.src = uri;
      rightImg.hidden = false;
    }
    if (status) {
      status.textContent =
        vCount > 1
          ? "Comparing " + String(vCount) + " immutable versions for " + state.selectedAssetId
          : "Single version indexed; add another iteration to compare diffs.";
    }
    dialog.showModal();
  }

  /* ================= TAB 2: PROMPT & BIBLE ================= */

  async function loadBibles() {
    try {
      const res = await invokeTool("image_bible", { op: "list" });
      state.bibles = Array.isArray(res.bibles) ? res.bibles : [];
    } catch (_err) {
      state.bibles = [];
    }
    const select = byId("bible-select");
    if (select) {
      const opts = [];
      if (state.bibles.length === 0) {
        const opt = document.createElement("option");
        opt.value = "";
        opt.textContent = "No Bible yet";
        opts.push(opt);
        state.activeBibleId = "";
      } else {
        if (!state.activeBibleId || !state.bibles.some((b) => b.bible_id === state.activeBibleId)) {
          state.activeBibleId = state.bibles[0].bible_id;
        }
        state.bibles.forEach((b) => {
          const opt = document.createElement("option");
          opt.value = b.bible_id;
          opt.textContent = b.name + " (" + (b.kind || "character") + ")";
          opts.push(opt);
        });
      }
      select.replaceChildren(...opts);
      select.value = state.activeBibleId;
    }
    renderActiveBible();
  }

  function renderActiveBible() {
    const bible = state.bibles.find((b) => b.bible_id === state.activeBibleId) || null;
    const canonTitle = byId("canon-title");
    const canonMeta = byId("canon-meta");
    const canonThumb = byId("canon-thumb");
    const canonThumbEmpty = byId("canon-thumb-empty");
    const refBadge = byId("ref-count-badge");
    const refGrid = byId("ref-slots-grid");
    const slotLabels = ["Front", "3/4 L", "Side", "3/4 R", "Back", "+"];

    const resetCanonThumb = () => {
      if (canonThumb) {
        canonThumb.hidden = true;
        canonThumb.removeAttribute("src");
      }
      if (canonThumbEmpty) canonThumbEmpty.hidden = false;
    };

    const createEmptyRefSlot = (label, isPlusSlot) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = isPlusSlot
        ? "ia-ref-slot ia-ref-slot-add"
        : "ia-ref-slot ia-ref-slot-empty";
      btn.title = isPlusSlot
        ? "Add selected asset as reference angle"
        : "Add selected asset as " + label + " reference";
      btn.setAttribute("aria-label", btn.title);
      const span = document.createElement("span");
      span.className = isPlusSlot ? "ia-ref-slot-plus" : "ia-ref-slot-head";
      span.textContent = label;
      btn.append(span);
      btn.addEventListener("click", () => {
        handleAddRefFromSelected();
      });
      return btn;
    };

    if (!bible) {
      if (canonTitle) canonTitle.textContent = "No Canon Anchor set";
      if (canonMeta) canonMeta.textContent = "Create a Bible (+) to lock identity";
      resetCanonThumb();
      if (refBadge) refBadge.textContent = "0/6 refs";
      if (refGrid) {
        const emptyNodes = slotLabels.map((lbl, idx) =>
          createEmptyRefSlot(lbl, idx === slotLabels.length - 1),
        );
        refGrid.replaceChildren(...emptyNodes);
      }
      return;
    }

    const canonAsset = bible.canon_asset_id
      ? state.assets.find((a) => a.asset_id === bible.canon_asset_id) || null
      : null;

    if (canonTitle) {
      canonTitle.textContent = bible.canon_asset_id
        ? (canonAsset && canonAsset.title ? canonAsset.title : bible.canon_asset_id)
        : "No Canon Anchor set";
    }
    if (canonMeta) {
      if (canonAsset && canonAsset.width && canonAsset.height) {
        canonMeta.textContent =
          String(canonAsset.width) + "×" + String(canonAsset.height) + " · Canon";
      } else {
        canonMeta.textContent = bible.name + " · " + (bible.kind || "character");
      }
    }

    if (bible.canon_asset_id && canonThumb) {
      const targetId = bible.canon_asset_id;
      const cached = getCachedThumb(targetId);
      if (cached) {
        canonThumb.src = cached;
        canonThumb.hidden = false;
        if (canonThumbEmpty) canonThumbEmpty.hidden = true;
      } else {
        resetCanonThumb();
        fetchThumbDataUrl(targetId)
          .then((uri) => {
            if (!uri) return;
            const current = state.bibles.find((b) => b.bible_id === state.activeBibleId);
            if (!current || current.canon_asset_id !== targetId) return;
            canonThumb.src = uri;
            canonThumb.hidden = false;
            if (canonThumbEmpty) canonThumbEmpty.hidden = true;
          })
          .catch(() => {});
      }
    } else {
      resetCanonThumb();
    }

    const refs = Array.isArray(bible.ref_asset_ids) ? bible.ref_asset_ids : [];
    if (refBadge) {
      refBadge.textContent =
        String(refs.length) + "/6 " + (refs.length > 6 ? "over limit" : "refs");
    }

    const nodes = [];
    for (let i = 0; i < refs.length; i += 1) {
      const div = document.createElement("div");
      const refId = refs[i];
      const angleLabel = slotLabels[i] || "Ref " + String(i + 1);
      div.className = "ia-ref-slot is-filled";
      div.title = angleLabel + " · " + refId;

      const fallbackHead = document.createElement("span");
      fallbackHead.className = "ia-ref-slot-head";
      fallbackHead.textContent = angleLabel;
      const fallbackId = document.createElement("span");
      fallbackId.className = "ia-ref-slot-id";
      fallbackId.textContent = refId.slice(0, 10);
      const scrim = document.createElement("span");
      scrim.className = "ia-ref-slot-scrim";
      scrim.textContent = angleLabel;

      const attachThumb = (uri) => {
        if (!uri || !div.isConnected) return;
        const img = document.createElement("img");
        img.className = "ia-ref-slot-thumb";
        img.src = uri;
        img.alt = angleLabel + " reference";
        div.replaceChildren(img, scrim);
      };

      const cachedRef = getCachedThumb(refId);
      if (cachedRef) {
        const img = document.createElement("img");
        img.className = "ia-ref-slot-thumb";
        img.src = cachedRef;
        img.alt = angleLabel + " reference";
        div.append(img, scrim);
      } else {
        div.append(fallbackHead, fallbackId);
        fetchThumbDataUrl(refId).then(attachThumb).catch(() => {});
      }
      nodes.push(div);
    }
    for (let i = refs.length; i < 6; i += 1) {
      const isPlus = i === 5;
      const lbl = slotLabels[i] || "+";
      nodes.push(createEmptyRefSlot(lbl, isPlus));
    }
    if (refGrid) refGrid.replaceChildren(...nodes);

    const tokens = bible.locked_tokens || {};
    byId("tok-face").value = tokens.face || "";
    byId("tok-hair").value = tokens.hair || "";
    byId("tok-lighting").value = tokens.lighting || "";
    byId("tok-style").value = tokens.style || "";
    byId("tok-exclusions").value = tokens.exclusions || "";
  }

  async function handleCreateBible(name, kind) {
    try {
      const res = await invokeTool("image_bible", { op: "upsert", name, kind });
      if (res && res.bible && res.bible.bible_id) {
        state.activeBibleId = res.bible.bible_id;
      }
      showToast("Bible created: " + name);
      await loadBibles();
    } catch (err) {
      showToast("Create Bible failed: " + String(err.message || err), true);
    }
  }

  async function handleSetCanonFromSelected() {
    if (!state.activeBibleId || !state.selectedAssetId) {
      showToast("Select both a Bible and an asset in Library first.", true);
      return;
    }
    try {
      await invokeTool("image_bible", {
        op: "set_canon",
        bible_id: state.activeBibleId,
        canon_asset_id: state.selectedAssetId,
      });
      showToast("Canon Anchor locked to " + state.selectedAssetId);
      await loadBibles();
    } catch (err) {
      showToast("Set Canon failed: " + String(err.message || err), true);
    }
  }

  async function handleAddRefFromSelected() {
    const bible = state.bibles.find((b) => b.bible_id === state.activeBibleId);
    if (!bible || !state.selectedAssetId) {
      showToast("Select a Bible and a Library asset first.", true);
      return;
    }
    const existing = Array.isArray(bible.ref_asset_ids) ? bible.ref_asset_ids.slice() : [];
    if (!existing.includes(state.selectedAssetId)) existing.push(state.selectedAssetId);
    try {
      await invokeTool("image_bible", {
        op: "set_refs",
        bible_id: state.activeBibleId,
        ref_asset_ids: existing,
      });
      showToast("Reference angle added (" + String(existing.length) + "/6).");
      await loadBibles();
    } catch (err) {
      showToast("Add ref failed: " + String(err.message || err), true);
    }
  }

  async function handleClearRefs() {
    if (!state.activeBibleId) return;
    try {
      await invokeTool("image_bible", { op: "set_refs", bible_id: state.activeBibleId, ref_asset_ids: [] });
      await loadBibles();
    } catch (err) {
      showToast("Clear refs failed: " + String(err.message || err), true);
    }
  }

  async function handleSaveTokens() {
    if (!state.activeBibleId) {
      showToast("Create or select a Bible first.", true);
      return;
    }
    const locked_tokens = {
      face: byId("tok-face").value.trim(),
      hair: byId("tok-hair").value.trim(),
      lighting: byId("tok-lighting").value.trim(),
      style: byId("tok-style").value.trim(),
      exclusions: byId("tok-exclusions").value.trim(),
    };
    try {
      await invokeTool("image_bible", {
        op: "set_tokens",
        bible_id: state.activeBibleId,
        locked_tokens,
        merge: false,
      });
      showToast("Locked Semantic Tokens saved.");
      await loadBibles();
    } catch (err) {
      showToast("Save tokens failed: " + String(err.message || err), true);
    }
  }

  async function compilePrompt(copyAfter) {
    const purposeVal = byId("prm-purpose").value.trim();
    const subjectVal = byId("prm-subject").value.trim();
    const changeVal = byId("prm-change").value.trim();
    const preserveVal = byId("prm-preserve").value.trim();
    const constraintsVal = byId("prm-constraints").value.trim();
    const blocks = {};
    if (purposeVal) blocks.purpose = purposeVal;
    if (subjectVal) blocks.subject_action = subjectVal;
    if (changeVal || preserveVal) {
      blocks.change_preserve = { change: changeVal, preserve: preserveVal };
    }
    if (constraintsVal) blocks.constraints = constraintsVal;

    const autoBind = Boolean(byId("chk-auto-bind")?.checked);
    const referenceRoles = byId("chk-sync-roles")?.checked
      ? state.sheetSlots.map((s) => s.role)
      : [];

    try {
      const res = await invokeTool("image_prompt", {
        op: "craft",
        target_generator: state.targetGenerator,
        job_mode: state.jobMode,
        bible_id: state.activeBibleId || undefined,
        reference_roles: referenceRoles.length ? referenceRoles : undefined,
        blocks,
        set_active: true,
        auto_bind_next: autoBind,
      });
      const prm = (res && res.prompt) || res;
      const compiled =
        (prm && (prm.compiled_text || prm.compiled_prompt || prm.prompt_text)) ||
        JSON.stringify(res, null, 2);
      state.activePromptId = (prm && prm.prompt_id) || "";
      byId("compiled-prompt-preview").textContent = compiled;
      const statusEl = byId("prompt-active-id");
      if (statusEl) {
        const approxTok = Math.max(1, Math.round(compiled.trim().length / 4));
        statusEl.textContent = "Ready · " + String(approxTok) + " tok";
        statusEl.classList.add("is-ready");
      }
      if (copyAfter && navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(compiled);
        showToast("Prompt compiled and copied to clipboard.");
      } else {
        showToast("Prompt compiled and set as Active Prompt.");
      }
    } catch (err) {
      showToast("Prompt compile failed: " + String(err.message || err), true);
    }
  }

  /* ================= TAB 3: CONTACT SHEET & VISUAL MARKUP ================= */

  function maxTilesForGrid(grid) {
    if (grid === "3x3") return 9;
    if (grid === "3x2") return 6;
    return 4;
  }

  function addAssetToSheet(assetId) {
    const maxTiles = maxTilesForGrid(state.sheetGrid);
    if (state.sheetSlots.length >= maxTiles) {
      showToast("Contact sheet is full (" + String(maxTiles) + " tiles). Switch grid size or remove a tile.", true);
      return;
    }
    const role = DEFAULT_ROLES[state.sheetSlots.length % DEFAULT_ROLES.length];
    state.sheetSlots.push({ assetId, role });
    renderContactSheet();
    showToast("Added to Contact Sheet as [" + String(state.sheetSlots.length) + ": " + role + "].");
  }

  function renderContactSheet() {
    const gridEl = byId("sheet-grid-preview");
    const listEl = byId("sheet-slot-list");
    const maxTiles = maxTilesForGrid(state.sheetGrid);

    if (gridEl) {
      gridEl.className = "ia-sheet-grid ia-grid-" + state.sheetGrid;
      const tiles = [];
      for (let i = 0; i < maxTiles; i += 1) {
        const slot = state.sheetSlots[i];
        const tile = document.createElement("div");
        tile.className = "ia-sheet-tile";

        const badge = document.createElement("span");
        badge.className = "ia-role-badge";
        badge.textContent = String(i + 1).padStart(2, "0") + " · " + (slot ? slot.role : DEFAULT_ROLES[i] || "SLOT");
        tile.appendChild(badge);

        if (slot) {
          const cached = getCachedThumb(slot.assetId);
          if (cached) {
            const img = document.createElement("img");
            img.className = "ia-card-thumb-img";
            img.loading = "lazy";
            img.decoding = "async";
            img.src = cached;
            img.alt = slot.role;
            tile.appendChild(img);
          } else {
            const label = document.createElement("span");
            label.className = "ia-thumb-fallback";
            label.textContent = slot.assetId.slice(0, 12);
            tile.appendChild(label);
            fetchThumbDataUrl(slot.assetId)
              .then((uri) => {
                if (!uri || !tile.isConnected) return;
                const img = document.createElement("img");
                img.className = "ia-card-thumb-img";
                img.src = uri;
                img.alt = slot.role;
                label.replaceWith(img);
              })
              .catch(() => {});
          }
        } else {
          const empty = document.createElement("span");
          empty.className = "ia-thumb-fallback";
          empty.textContent = "EMPTY TILE";
          tile.appendChild(empty);
        }
        tiles.push(tile);
      }
      gridEl.replaceChildren(...tiles);
    }

    if (listEl) {
      if (state.sheetSlots.length === 0) {
        const li = document.createElement("li");
        li.className = "ia-empty-inline";
        li.textContent = "Click Fill from Library or + Sheet in Inspector.";
        listEl.replaceChildren(li);
      } else {
        const rows = state.sheetSlots.map((slot, idx) => {
          const li = document.createElement("li");
          li.className = "ia-slot-item";

          const indexEl = document.createElement("span");
          indexEl.className = "ia-slot-index";
          indexEl.textContent = String(idx + 1).padStart(2, "0");

          const thumbWrap = document.createElement("span");
          thumbWrap.className = "ia-slot-thumb";
          const cached = getCachedThumb(slot.assetId);
          if (cached) {
            const img = document.createElement("img");
            img.src = cached;
            img.alt = slot.role;
            thumbWrap.appendChild(img);
          } else {
            thumbWrap.textContent = "—";
            fetchThumbDataUrl(slot.assetId)
              .then((uri) => {
                if (!uri || !thumbWrap.isConnected) return;
                const img = document.createElement("img");
                img.src = uri;
                img.alt = slot.role;
                thumbWrap.replaceChildren(img);
              })
              .catch(() => {});
          }

          const assetObj = state.assets.find((a) => a.asset_id === slot.assetId) || null;
          const nameEl = document.createElement("span");
          nameEl.className = "ia-slot-name";
          nameEl.textContent = assetObj && assetObj.title ? assetObj.title : slot.assetId.slice(0, 14);
          nameEl.title = assetObj && assetObj.title ? assetObj.title : slot.assetId;

          const roleEl = document.createElement("span");
          roleEl.className = "ia-slot-role";
          roleEl.textContent = slot.role;

          const rm = document.createElement("button");
          rm.type = "button";
          rm.className = "ia-btn ia-btn-ghost ia-btn-xs ia-slot-remove";
          rm.setAttribute("aria-label", "Remove tile " + String(idx + 1));
          rm.textContent = "×";
          rm.addEventListener("click", () => {
            state.sheetSlots.splice(idx, 1);
            renderContactSheet();
          });

          li.append(indexEl, thumbWrap, nameEl, roleEl, rm);
          return li;
        });
        listEl.replaceChildren(...rows);
      }
    }
    updateContextualStatusPill();
  }

  function resizeMarkupCanvas() {
    const canvas = byId("markup-canvas");
    const stage = byId("sheet-stage");
    if (!canvas || !stage) return;
    const rect = stage.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      canvas.width = Math.round(rect.width);
      canvas.height = Math.round(rect.height);
    }
  }

  function redrawMarkupCanvas() {
    const canvas = byId("markup-canvas");
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.clearRect(0, 0, canvas.width, canvas.height);

    const w = canvas.width;
    const h = canvas.height;
    const drawShape = (m) => {
      ctx.save();
      ctx.strokeStyle = "#F4F4F5";
      ctx.fillStyle = "#F4F4F5";
      ctx.lineWidth = 2;

      if (m.kind === "circle") {
        ctx.setLineDash([6, 4]);
        const cx = ((m.x1 + m.x2) / 2) * w;
        const cy = ((m.y1 + m.y2) / 2) * h;
        const rx = Math.max(8, (Math.abs(m.x2 - m.x1) / 2) * w);
        const ry = Math.max(8, (Math.abs(m.y2 - m.y1) / 2) * h);
        ctx.beginPath();
        ctx.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
        ctx.stroke();
      } else if (m.kind === "box") {
        ctx.setLineDash([]);
        ctx.strokeRect(
          Math.min(m.x1, m.x2) * w,
          Math.min(m.y1, m.y2) * h,
          Math.abs(m.x2 - m.x1) * w,
          Math.abs(m.y2 - m.y1) * h
        );
      } else if (m.kind === "arrow") {
        ctx.setLineDash([]);
        const x1 = m.x1 * w;
        const y1 = m.y1 * h;
        const x2 = m.x2 * w;
        const y2 = m.y2 * h;
        ctx.beginPath();
        ctx.moveTo(x1, y1);
        ctx.lineTo(x2, y2);
        ctx.stroke();
        const angle = Math.atan2(y2 - y1, x2 - x1);
        const head = 10;
        ctx.beginPath();
        ctx.moveTo(x2, y2);
        ctx.lineTo(x2 - head * Math.cos(angle - Math.PI / 6), y2 - head * Math.sin(angle - Math.PI / 6));
        ctx.lineTo(x2 - head * Math.cos(angle + Math.PI / 6), y2 - head * Math.sin(angle + Math.PI / 6));
        ctx.closePath();
        ctx.fill();
      } else if (m.kind === "callout") {
        const px = m.x1 * w;
        const py = m.y1 * h;
        ctx.font = "600 11px monospace";
        const label = m.label || "Note";
        const tw = ctx.measureText(label).width + 12;
        ctx.fillStyle = "#0B0C0D";
        ctx.fillRect(px, py - 18, tw, 20);
        ctx.strokeRect(px, py - 18, tw, 20);
        ctx.fillStyle = "#F4F4F5";
        ctx.fillText(label, px + 6, py - 4);
      }
      ctx.restore();
    };

    state.sheetMarkups.forEach(drawShape);
    if (state.drawing) drawShape(state.drawing);

    const pill = byId("sheet-markup-count");
    if (pill) pill.textContent = String(state.sheetMarkups.length) + " markups";
  }

  function bindMarkupCanvas() {
    const canvas = byId("markup-canvas");
    if (!canvas) return;

    const relPoint = (evt) => {
      const rect = canvas.getBoundingClientRect();
      return {
        x: Math.max(0, Math.min(1, (evt.clientX - rect.left) / (rect.width || 1))),
        y: Math.max(0, Math.min(1, (evt.clientY - rect.top) / (rect.height || 1))),
      };
    };

    canvas.addEventListener("pointerdown", (evt) => {
      const p = relPoint(evt);
      if (state.activeMarkupTool === "callout") {
        state.pendingCalloutPos = p;
        const dlg = byId("label-dialog");
        const inp = byId("callout-text-input");
        if (inp) inp.value = "";
        if (dlg) dlg.showModal();
        return;
      }
      canvas.setPointerCapture(evt.pointerId);
      state.drawing = { kind: state.activeMarkupTool, x1: p.x, y1: p.y, x2: p.x, y2: p.y };
      redrawMarkupCanvas();
    });

    canvas.addEventListener("pointermove", (evt) => {
      if (!state.drawing) return;
      const p = relPoint(evt);
      state.drawing.x2 = p.x;
      state.drawing.y2 = p.y;
      redrawMarkupCanvas();
    });

    canvas.addEventListener("pointerup", () => {
      if (!state.drawing) return;
      state.sheetMarkups.push(state.drawing);
      state.drawing = null;
      redrawMarkupCanvas();
    });

    window.addEventListener("resize", () => {
      if (state.activeTab === "tab-sheet") {
        resizeMarkupCanvas();
        redrawMarkupCanvas();
      }
    });
  }

  async function handleExportContactSheet() {
    if (state.sheetSlots.length === 0) {
      showToast("Add at least one tile to the Contact Sheet first.", true);
      return;
    }
    try {
      const gridRes = await invokeTool("image_contact_sheet", {
        op: "create_grid",
        asset_ids: state.sheetSlots.map((s) => s.assetId),
        roles: state.sheetSlots.map((s) => s.role),
        grid: state.sheetGrid,
        title: "Contact Sheet " + state.sheetGrid,
      });
      let finalPath = gridRes.sheet_path || gridRes.output_path || gridRes.path || "";
      const sheetAssetId = gridRes.asset_id || (gridRes.asset && gridRes.asset.asset_id) || "";
      if (state.sheetMarkups.length > 0 && sheetAssetId) {
        const annotations = state.sheetMarkups.map((m) => {
          const kind = m.kind || m.type || "circle";
          if (kind === "circle") {
            return {
              type: "circle",
              x: (m.x1 + m.x2) / 2,
              y: (m.y1 + m.y2) / 2,
              r: Math.max(0.03, Math.max(Math.abs(m.x2 - m.x1), Math.abs(m.y2 - m.y1)) / 2),
              label: m.label || "",
            };
          }
          if (kind === "callout") {
            return { type: "callout", x: m.x1, y: m.y1, label: m.label || "Note" };
          }
          return {
            type: kind,
            x1: m.x1,
            y1: m.y1,
            x2: m.x2,
            y2: m.y2,
            label: m.label || "",
          };
        });
        const mkRes = await invokeTool("image_contact_sheet", {
          op: "add_markup",
          asset_id: sheetAssetId,
          annotations,
        });
        finalPath = (mkRes && (mkRes.markup_path || mkRes.output_path || mkRes.path)) || finalPath;
      }
      if (finalPath && navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(finalPath);
      }
      showToast("Contact sheet exported to library" + (finalPath ? " (path copied)." : "."));
      await loadAssets();
    } catch (err) {
      showToast("Export sheet failed: " + String(err.message || err), true);
    }
  }

  /* ================= TAB 4: PROCESS & EXPORT ================= */

  function addAssetToQueue(assetId) {
    if (!state.batchQueueIds.includes(assetId)) {
      state.batchQueueIds.push(assetId);
      renderBatchQueue();
      showToast("Added to Process & Export queue.");
    }
  }

  function renderBatchQueue() {
    const ul = byId("batch-queue-list");
    if (!ul) return;
    if (state.batchQueueIds.length === 0) {
      const li = document.createElement("li");
      li.className = "ia-empty-inline";
      li.textContent = "Add assets from Library Inspector (+ Queue) or click Queue Visible.";
      ul.replaceChildren(li);
      updateContextualStatusPill();
      return;
    }

    const fmtOverride = byId("proc-format")?.value || "";
    const outExt =
      fmtOverride ||
      (state.exportPreset === "web-social-clean"
        ? "WEBP"
        : state.exportPreset === "xash3d-hd-tga"
        ? "TGA + .pk3"
        : "PNG");

    const rows = state.batchQueueIds.map((id, idx) => {
      const asset = state.assets.find((a) => a.asset_id === id);
      const li = document.createElement("li");
      li.className = "ia-queue-item";

      const indexEl = document.createElement("span");
      indexEl.className = "ia-slot-index";
      indexEl.textContent = String(idx + 1).padStart(2, "0");

      const thumbWrap = document.createElement("span");
      thumbWrap.className = "ia-slot-thumb";
      const cached = getCachedThumb(id);
      if (cached) {
        const img = document.createElement("img");
        img.src = cached;
        img.alt = asset ? asset.title : id;
        thumbWrap.appendChild(img);
      } else {
        thumbWrap.textContent = "—";
        fetchThumbDataUrl(id)
          .then((uri) => {
            if (!uri || !thumbWrap.isConnected) return;
            const img = document.createElement("img");
            img.src = uri;
            img.alt = asset ? asset.title : id;
            thumbWrap.replaceChildren(img);
          })
          .catch(() => {});
      }

      const nameEl = document.createElement("span");
      nameEl.className = "ia-slot-name";
      nameEl.textContent = asset && asset.title ? asset.title : id.slice(0, 14);
      nameEl.title = asset && asset.title ? asset.title : id;

      const specEl = document.createElement("span");
      specEl.className = "ia-queue-spec";
      specEl.textContent =
        asset && asset.width && asset.height
          ? String(asset.width) + "×" + String(asset.height) + " · " + outExt
          : outExt;

      const rm = document.createElement("button");
      rm.type = "button";
      rm.className = "ia-btn ia-btn-ghost ia-btn-xs ia-slot-remove";
      rm.setAttribute("aria-label", "Remove queued item " + String(idx + 1));
      rm.textContent = "×";
      rm.addEventListener("click", () => {
        state.batchQueueIds.splice(idx, 1);
        renderBatchQueue();
      });

      li.append(indexEl, thumbWrap, nameEl, specEl, rm);
      return li;
    });
    ul.replaceChildren(...rows);
    updateContextualStatusPill();
  }

  async function handleRunBatchExport() {
    if (state.batchQueueIds.length === 0) {
      showToast("Queue at least one asset before exporting.", true);
      return;
    }
    const widthVal = Number(byId("proc-width")?.value || 0) || undefined;
    const heightVal = Number(byId("proc-height")?.value || 0) || undefined;
    const fmtVal = byId("proc-format")?.value || undefined;
    const stripMeta = Boolean(byId("chk-strip-exif")?.checked);
    const modelName = (byId("mdl-name-input")?.value || "").trim() || undefined;

    try {
      const res = await invokeTool("image_process", {
        op: "export_preset",
        preset: state.exportPreset,
        asset_ids: state.batchQueueIds,
        width: widthVal,
        height: heightVal,
        target_format: fmtVal,
        strip_metadata: stripMeta,
        model_name: modelName,
      });
      const outBox = byId("process-result-box");
      if (outBox) {
        outBox.textContent =
          "Exported " +
          String((res.outputs && res.outputs.length) || state.batchQueueIds.length) +
          " file(s)" +
          (res.pk3_path ? " · PK3: " + res.pk3_path : "");
        outBox.removeAttribute("hidden");
      }
      showToast("Batch export completed (" + state.exportPreset + ").");
    } catch (err) {
      showToast("Batch export failed: " + String(err.message || err), true);
    }
  }

  async function handleInspectMdl() {
    const mdlPath = (byId("mdl-path-input")?.value || "").trim();
    const out = byId("mdl-textures-out");
    if (!mdlPath) {
      showToast("Enter a .mdl file path first.", true);
      return;
    }
    try {
      const res = await invokeTool("image_process", { op: "inspect_mdl", mdl_path: mdlPath });
      const mdl = (res && res.mdl) || res;
      const names = Array.isArray(mdl && mdl.textures) ? mdl.textures.map((t) => t.name || t) : [];
      if (out) {
        out.textContent =
          names.length > 0 ? "Internal textures: " + names.join(", ") : "No textures found in .mdl header.";
      }
    } catch (err) {
      showToast("MDL inspect failed: " + String(err.message || err), true);
    }
  }

  async function handlePrepareHandoff() {
    if (state.batchQueueIds.length === 0) {
      showToast("Queue assets to bundle for Cross-Pack Handoff.", true);
      return;
    }
    try {
      const res = await invokeTool("image_versions", {
        op: "prepare_handoff",
        asset_ids: state.batchQueueIds,
        target_pack: "code",
      });
      const bundledCount = res.count ?? res.bundled_count ?? state.batchQueueIds.length;
      showToast("Handoff bundle ready (" + String(bundledCount) + " assets).");
    } catch (err) {
      showToast("Handoff bundle failed: " + String(err.message || err), true);
    }
  }

  /* ================= TAB 5: TOOLS 7 ================= */

  function renderToolCards(containerId, items) {
    const el = byId(containerId);
    if (!el) return;
    const nodes = items.map((item) => {
      const card = document.createElement("div");
      card.className = "ia-tool-card";
      const top = document.createElement("div");
      top.className = "ia-tool-card-top";
      const name = document.createElement("span");
      name.className = "ia-tool-name";
      name.textContent = item.name;
      const meta = document.createElement("span");
      meta.className = "ia-tool-meta";
      const dot = document.createElement("span");
      dot.className = "ia-meta-dot";
      dot.setAttribute("aria-hidden", "true");
      const label = document.createElement("span");
      label.textContent = item.badge;
      meta.append(dot, label);
      top.append(name, meta);
      const desc = document.createElement("div");
      desc.className = "ia-tool-desc";
      desc.textContent = item.desc;
      card.append(top, desc);
      return card;
    });
    el.replaceChildren(...nodes);
  }

  /* ================= GLOBAL CUSTOM DROPDOWN (popover="auto") ================= */

  let iaSelectSeq = 1;
  const IA_CHEVRON_SVG =
    '<svg class="ia-cselect-chevron" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 6l4 4 4-4"/></svg>';
  const IA_CHECK_SVG =
    '<svg class="ia-cselect-check" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.5 8.5L6.5 11.5L12.5 4.5"/></svg>';

  function iaSupportsAnchorPositioning() {
    try {
      return (
        typeof CSS !== "undefined" &&
        typeof CSS.supports === "function" &&
        CSS.supports("position-area", "block-end") &&
        CSS.supports("anchor-name", "--ia-test")
      );
    } catch {
      return false;
    }
  }

  function iaPositionPopoverFallback(trigger, popover) {
    const rect = trigger.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const margin = 8;
    const gap = 4;
    const minW = Math.max(rect.width, 136);
    popover.style.minWidth = String(Math.round(minW)) + "px";
    popover.style.maxWidth = String(Math.max(200, vw - margin * 2)) + "px";

    const popRect = popover.getBoundingClientRect();
    const popH = Math.min(popRect.height || 220, 260);
    const popW = Math.max(popRect.width || minW, minW);
    const spaceBelow = vh - rect.bottom - margin;
    const spaceAbove = rect.top - margin;
    const openAbove = spaceBelow < popH + gap && spaceAbove > spaceBelow;
    const top = openAbove
      ? Math.max(margin, rect.top - popH - gap)
      : Math.min(vh - popH - margin, rect.bottom + gap);
    const left = Math.max(margin, Math.min(rect.left, vw - popW - margin));

    popover.style.position = "fixed";
    popover.style.inset = "auto";
    popover.style.top = String(Math.round(top)) + "px";
    popover.style.left = String(Math.round(left)) + "px";
  }

  function enhanceIaSelect(select) {
    if (
      !select ||
      select.getAttribute("data-ia-select-enhanced") === "1" ||
      select.multiple ||
      select.size > 1 ||
      !select.parentElement
    ) {
      return;
    }
    if (
      typeof HTMLElement === "undefined" ||
      !("showPopover" in HTMLElement.prototype) ||
      !("hidePopover" in HTMLElement.prototype)
    ) {
      return;
    }

    select.setAttribute("data-ia-select-enhanced", "1");
    const seq = iaSelectSeq++;
    const popoverId = "ia-cselect-pop-" + String(seq);
    const anchorName = "--ia-sel-" + String(seq);
    const useCssAnchor = iaSupportsAnchorPositioning();

    const wrap = document.createElement("div");
    wrap.className = "ia-cselect-wrap";
    if (select.classList.contains("ia-select-sm")) wrap.classList.add("ia-cselect-sm");
    if (select.classList.contains("ia-ws-select")) wrap.classList.add("ia-cselect-ws");

    const trigger = document.createElement("button");
    trigger.type = "button";
    trigger.className = "ia-cselect-trigger";
    trigger.setAttribute("role", "combobox");
    trigger.setAttribute("aria-haspopup", "listbox");
    trigger.setAttribute("aria-expanded", "false");
    trigger.setAttribute("aria-controls", popoverId);
    if (useCssAnchor) trigger.style.setProperty("anchor-name", anchorName);

    const valSpan = document.createElement("span");
    valSpan.className = "ia-cselect-value";
    trigger.appendChild(valSpan);
    trigger.insertAdjacentHTML("beforeend", IA_CHEVRON_SVG);

    const popover = document.createElement("div");
    popover.id = popoverId;
    popover.className = "ia-cselect-popover";
    popover.setAttribute("popover", "auto");
    popover.setAttribute("role", "listbox");
    popover.tabIndex = -1;
    if (useCssAnchor) {
      popover.classList.add("is-anchored");
      popover.style.setProperty("position-anchor", anchorName);
    }

    const parent = select.parentElement;
    parent.insertBefore(wrap, select);
    wrap.append(select, trigger, popover);

    select.classList.add("ia-cselect-native");
    select.tabIndex = -1;
    select.setAttribute("aria-hidden", "true");

    let activeIndex = -1;
    let optionButtons = [];
    let typeaheadBuf = "";
    let typeaheadTimer = null;

    function syncLabel() {
      const opt =
        (select.selectedOptions && select.selectedOptions[0]) ||
        (select.selectedIndex >= 0 ? select.options[select.selectedIndex] : null) ||
        select.options[0];
      const text = opt ? (opt.textContent || opt.label || "").trim() : "";
      valSpan.textContent = text || "Select…";
      trigger.disabled = select.disabled;
      wrap.hidden = select.hidden;
      const ariaLabel = select.getAttribute("aria-label");
      if (ariaLabel) {
        trigger.setAttribute("aria-label", ariaLabel);
        popover.setAttribute("aria-label", ariaLabel);
      }
      optionButtons.forEach((btn) => {
        const isSel = btn.dataset.value === select.value;
        btn.setAttribute("aria-selected", isSel ? "true" : "false");
        btn.classList.toggle("is-selected", isSel);
      });
    }

    function setActive(idx, scroll) {
      if (optionButtons.length === 0) {
        activeIndex = -1;
        return;
      }
      const clamped = Math.max(0, Math.min(idx, optionButtons.length - 1));
      activeIndex = clamped;
      optionButtons.forEach((btn, i) => {
        const active = i === clamped;
        btn.classList.toggle("is-active", active);
        if (active) {
          popover.setAttribute("aria-activedescendant", btn.id);
          if (scroll !== false) btn.scrollIntoView({ block: "nearest" });
        }
      });
    }

    function moveActive(delta) {
      if (optionButtons.length === 0) return;
      let next = activeIndex;
      for (let i = 0; i < optionButtons.length; i += 1) {
        next = (next + delta + optionButtons.length) % optionButtons.length;
        if (!optionButtons[next].disabled) {
          setActive(next);
          return;
        }
      }
    }

    function commit(val) {
      const changed = select.value !== val;
      select.value = val;
      syncLabel();
      try {
        popover.hidePopover();
      } catch {
        // ignore
      }
      trigger.focus();
      if (changed) {
        select.dispatchEvent(new Event("input", { bubbles: true }));
        select.dispatchEvent(new Event("change", { bubbles: true }));
      }
    }

    function rebuild() {
      const frag = document.createDocumentFragment();
      optionButtons = [];
      Array.from(select.options).forEach((opt, idx) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.id = popoverId + "-opt-" + String(idx);
        btn.className = "ia-cselect-option";
        btn.setAttribute("role", "option");
        btn.dataset.value = opt.value;
        btn.disabled = opt.disabled;
        const isSel = opt.value === select.value && opt.selected;
        btn.setAttribute("aria-selected", isSel ? "true" : "false");
        btn.classList.toggle("is-selected", isSel);

        const lbl = document.createElement("span");
        lbl.className = "ia-cselect-option-label";
        lbl.textContent = (opt.textContent || opt.label || "").trim();
        btn.appendChild(lbl);
        btn.insertAdjacentHTML("beforeend", IA_CHECK_SVG);

        btn.addEventListener("pointerenter", () => {
          if (!btn.disabled) setActive(idx, false);
        });
        btn.addEventListener("click", (e) => {
          e.preventDefault();
          if (!btn.disabled) commit(opt.value);
        });
        optionButtons.push(btn);
        frag.appendChild(btn);
      });
      popover.replaceChildren(frag);
      syncLabel();
    }

    function open(initial) {
      if (select.disabled) return;
      rebuild();
      try {
        popover.showPopover();
      } catch {
        return;
      }
      if (!useCssAnchor) {
        iaPositionPopoverFallback(trigger, popover);
      } else {
        const rect = trigger.getBoundingClientRect();
        popover.style.minWidth = String(Math.max(Math.round(rect.width), 136)) + "px";
      }
      let idx = optionButtons.findIndex((b) => b.dataset.value === select.value && !b.disabled);
      if (initial === "first") idx = optionButtons.findIndex((b) => !b.disabled);
      else if (initial === "last") {
        for (let i = optionButtons.length - 1; i >= 0; i -= 1) {
          if (!optionButtons[i].disabled) {
            idx = i;
            break;
          }
        }
      } else if (idx < 0) {
        idx = optionButtons.findIndex((b) => !b.disabled);
      }
      setActive(idx);
      popover.focus({ preventScroll: true });
    }

    trigger.addEventListener("click", (e) => {
      e.preventDefault();
      if (popover.matches(":popover-open")) {
        try {
          popover.hidePopover();
        } catch {
          // ignore
        }
      } else {
        open();
      }
    });

    trigger.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        open();
      } else if (e.key === "Home") {
        e.preventDefault();
        open("first");
      } else if (e.key === "End") {
        e.preventDefault();
        open("last");
      }
    });

    popover.addEventListener("toggle", (e) => {
      const isOpen = e.newState === "open";
      trigger.setAttribute("aria-expanded", isOpen ? "true" : "false");
      wrap.classList.toggle("is-open", isOpen);
      if (isOpen && !useCssAnchor) iaPositionPopoverFallback(trigger, popover);
    });

    popover.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        moveActive(1);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        moveActive(-1);
      } else if (e.key === "Home") {
        e.preventDefault();
        const first = optionButtons.findIndex((b) => !b.disabled);
        if (first >= 0) setActive(first);
      } else if (e.key === "End") {
        e.preventDefault();
        for (let i = optionButtons.length - 1; i >= 0; i -= 1) {
          if (!optionButtons[i].disabled) {
            setActive(i);
            break;
          }
        }
      } else if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        const btn = optionButtons[activeIndex];
        if (btn && !btn.disabled) commit(btn.dataset.value || "");
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        try {
          popover.hidePopover();
        } catch {
          // ignore
        }
        trigger.focus();
      } else if (e.key === "Tab") {
        try {
          popover.hidePopover();
        } catch {
          // ignore
        }
      } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        typeaheadBuf += e.key.toLowerCase();
        if (typeaheadTimer) window.clearTimeout(typeaheadTimer);
        typeaheadTimer = window.setTimeout(() => {
          typeaheadBuf = "";
        }, 500);
        const matchIdx = optionButtons.findIndex(
          (b) => !b.disabled && (b.textContent || "").trim().toLowerCase().startsWith(typeaheadBuf)
        );
        if (matchIdx >= 0) setActive(matchIdx);
      }
    });

    select.addEventListener("change", syncLabel);

    const valDesc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value");
    if (valDesc && valDesc.get && valDesc.set) {
      Object.defineProperty(select, "value", {
        configurable: true,
        get() {
          return valDesc.get.call(this);
        },
        set(v) {
          valDesc.set.call(this, v);
          syncLabel();
        },
      });
    }

    const mo = new MutationObserver(() => rebuild());
    mo.observe(select, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ["disabled", "hidden", "aria-label"],
    });

    rebuild();
  }

  function initImageAirCustomSelects() {
    document.querySelectorAll("select").forEach(enhanceIaSelect);
  }

  /* ================= HOST BRIDGE & INIT ================= */

  async function loadAllData() {
    await Promise.all([loadWatcherAndInbox(), loadAssets(), loadBibles()]);
  }

  function handleHostMessage(event) {
    if (event.source !== window.parent) return;
    const data = event.data;
    if (!data || typeof data !== "object") return;

    if (data.type === "airlock:init") {
      if (!isAllowedHostOrigin(event.origin)) return;
      if (typeof data.nonce !== "string" || !data.nonce) return;
      const isSame = state.nonce === data.nonce;
      state.hostOrigin = event.origin;
      state.nonce = data.nonce;
      const meta = data.meta || {};
      if (Array.isArray(meta.namespaces) && meta.namespaces.length > 0) {
        state.namespace = meta.namespaces[0];
      }
      applyPackWorkspaces(meta.packWorkspaces);
      if (!isSame) {
        loadAllData().then(() => maybeAutoBootstrapWorkspaceScan());
      }
      return;
    }

    if (!state.nonce || data.nonce !== state.nonce) return;
    if (state.hostOrigin && event.origin !== state.hostOrigin) return;

    if (data.type === "airlock:pack_workspaces") {
      applyPackWorkspaces(data.packWorkspaces);
      loadAllData().then(() => maybeAutoBootstrapWorkspaceScan());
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
      if (data.ok) pending.resolve(data.result);
      else pending.reject(new Error(data.error || "Unknown host error"));
    }
  }

  function bindDialogs() {
    document.querySelectorAll("[data-close-dialog]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const dlg = byId(btn.getAttribute("data-close-dialog"));
        if (dlg && typeof dlg.close === "function") dlg.close();
      });
    });

    // Backdrop light-dismiss fallback when closedby="any" is unsupported
    document.querySelectorAll("dialog.ia-dialog").forEach((dlg) => {
      dlg.addEventListener("click", (evt) => {
        if (evt.target === dlg) dlg.close();
      });
    });

    byId("new-bible-form")?.addEventListener("submit", (evt) => {
      evt.preventDefault();
      const name = (byId("new-bible-name")?.value || "").trim();
      const kind = byId("new-bible-kind")?.value || "character";
      byId("new-bible-dialog")?.close();
      if (name) handleCreateBible(name, kind);
    });

    byId("label-form")?.addEventListener("submit", (evt) => {
      evt.preventDefault();
      const text = (byId("callout-text-input")?.value || "").trim();
      byId("label-dialog")?.close();
      if (text && state.pendingCalloutPos) {
        state.sheetMarkups.push({
          kind: "callout",
          x1: state.pendingCalloutPos.x,
          y1: state.pendingCalloutPos.y,
          label: text,
        });
        state.pendingCalloutPos = null;
        redrawMarkupCanvas();
      }
    });
  }

  function init() {
    bindTabs();
    bindDialogs();
    bindMarkupCanvas();
    initImageAirCustomSelects();
    activateTab("tab-library", false);

    renderToolCards("tools-active-grid", ACTIVE_TOOLS_META);
    renderToolCards("tools-skills-grid", BUNDLED_SKILLS_META);
    renderToolCards("tools-core-grid", CORE_TOOLS_META);
    renderContactSheet();

    // Workspace controls
    byId("ws-select")?.addEventListener("change", (e) => handleSelectWorkspace(e.target.value));
    byId("btn-add-ws")?.addEventListener("click", handleAddWorkspaceFolder);
    byId("btn-remove-ws")?.addEventListener("click", handleRemoveWorkspace);
    byId("contextual-status-pill")?.addEventListener("click", () => {
      if (state.activeTab === "tab-library" || state.activeTab === "tab-prompt") {
        toggleWatcher();
      }
    });

    // Tab 1 controls
    byId("ia-toast-close")?.addEventListener("click", hideToast);
    byId("inspector-preview-box")?.addEventListener("click", () => {
      if (state.selectedAssetId) openLightbox(state.selectedAssetId);
    });
    byId("btn-lightbox-prev")?.addEventListener("click", () => navigateLightbox(-1));
    byId("btn-lightbox-next")?.addEventListener("click", () => navigateLightbox(1));
    const lightboxDlg = byId("lightbox-dialog");
    if (lightboxDlg) {
      lightboxDlg.addEventListener("click", (e) => {
        if (e.target === lightboxDlg) lightboxDlg.close();
      });
      lightboxDlg.addEventListener("keydown", (e) => {
        if (e.key === "ArrowLeft") {
          e.preventDefault();
          navigateLightbox(-1);
        } else if (e.key === "ArrowRight") {
          e.preventDefault();
          navigateLightbox(1);
        }
      });
      lightboxDlg.addEventListener("close", () => {
        state.lightboxAssetId = "";
      });
    }
    byId("btn-toggle-watcher")?.addEventListener("click", toggleWatcher);
    byId("btn-scan-library")?.addEventListener("click", handleScanLibrary);
    byId("btn-refresh-all")?.addEventListener("click", loadAllData);
    byId("library-search")?.addEventListener("input", () => loadAssets());
    byId("filter-format")?.addEventListener("change", () => loadAssets());
    byId("filter-generator")?.addEventListener("change", () => loadAssets());
    byId("btn-find-dups")?.addEventListener("click", handleFindDuplicates);
    byId("btn-open-compare")?.addEventListener("click", openCompareModal);
    byId("btn-rollback")?.addEventListener("click", handleRollbackVersion);
    byId("btn-trash-asset")?.addEventListener("click", handleTrashAsset);
    byId("btn-add-to-sheet")?.addEventListener("click", () => {
      if (state.selectedAssetId) addAssetToSheet(state.selectedAssetId);
    });
    byId("btn-add-to-queue")?.addEventListener("click", () => {
      if (state.selectedAssetId) addAssetToQueue(state.selectedAssetId);
    });

    // Tab 2 controls
    byId("bible-select")?.addEventListener("change", (e) => {
      state.activeBibleId = e.target.value;
      renderActiveBible();
    });
    byId("btn-new-bible")?.addEventListener("click", () => {
      byId("new-bible-name").value = "";
      byId("new-bible-dialog")?.showModal();
    });
    byId("btn-set-canon")?.addEventListener("click", handleSetCanonFromSelected);
    byId("btn-add-ref-selected")?.addEventListener("click", handleAddRefFromSelected);
    byId("btn-clear-refs")?.addEventListener("click", handleClearRefs);
    byId("btn-save-tokens")?.addEventListener("click", handleSaveTokens);

    document.querySelectorAll("[data-gen]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.targetGenerator = btn.getAttribute("data-gen") || "nano-banana-3";
        document.querySelectorAll("[data-gen]").forEach((el) => {
          const active = el === btn;
          el.classList.toggle("is-active", active);
          el.setAttribute("aria-pressed", active ? "true" : "false");
        });
      });
    });

    document.querySelectorAll("[data-mode]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.jobMode = btn.getAttribute("data-mode") || "create";
        document.querySelectorAll("[data-mode]").forEach((el) => {
          const active = el === btn;
          el.classList.toggle("is-active", active);
          el.setAttribute("aria-pressed", active ? "true" : "false");
        });
      });
    });

    byId("btn-compile-prompt")?.addEventListener("click", () => compilePrompt(false));
    byId("btn-copy-prompt")?.addEventListener("click", () => compilePrompt(true));

    // Tab 3 controls
    document.querySelectorAll("[data-grid]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.sheetGrid = btn.getAttribute("data-grid") || "2x2";
        document.querySelectorAll("[data-grid]").forEach((el) => {
          const active = el === btn;
          el.classList.toggle("is-active", active);
          el.setAttribute("aria-pressed", active ? "true" : "false");
        });
        renderContactSheet();
      });
    });

    document.querySelectorAll("[data-markup-tool]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.activeMarkupTool = btn.getAttribute("data-markup-tool") || "circle";
        document.querySelectorAll("[data-markup-tool]").forEach((el) => {
          const active = el === btn;
          el.classList.toggle("is-active", active);
          el.setAttribute("aria-pressed", active ? "true" : "false");
        });
      });
    });

    byId("btn-markup-undo")?.addEventListener("click", () => {
      state.sheetMarkups.pop();
      redrawMarkupCanvas();
    });
    byId("btn-markup-clear")?.addEventListener("click", () => {
      state.sheetMarkups = [];
      redrawMarkupCanvas();
    });

    document.querySelectorAll("#role-chips [data-role]").forEach((chip) => {
      chip.addEventListener("click", () => {
        const role = chip.getAttribute("data-role");
        if (state.sheetSlots.length > 0 && role) {
          state.sheetSlots[state.sheetSlots.length - 1].role = role;
          renderContactSheet();
        }
      });
    });

    byId("btn-fill-sheet-recent")?.addEventListener("click", () => {
      const maxTiles = maxTilesForGrid(state.sheetGrid);
      state.sheetSlots = state.assets.slice(0, maxTiles).map((a, idx) => ({
        assetId: a.asset_id,
        role: DEFAULT_ROLES[idx % DEFAULT_ROLES.length],
      }));
      renderContactSheet();
    });
    byId("btn-export-sheet")?.addEventListener("click", handleExportContactSheet);

    // Tab 4 controls
    document.querySelectorAll('input[name="export-preset"]').forEach((radio) => {
      radio.addEventListener("change", () => {
        state.exportPreset = radio.value;
        document.querySelectorAll(".ia-radio-card").forEach((card) => {
          const input = card.querySelector("input[type=radio]");
          card.classList.toggle("is-selected", Boolean(input && input.checked));
        });
        const mdlBox = byId("mdl-inspect-box");
        if (mdlBox) {
          if (state.exportPreset === "xash3d-hd-tga") mdlBox.removeAttribute("hidden");
          else mdlBox.setAttribute("hidden", "");
        }
        renderBatchQueue();
      });
    });
    byId("proc-format")?.addEventListener("change", renderBatchQueue);
    byId("btn-queue-all")?.addEventListener("click", () => {
      state.assets.forEach((a) => {
        if (!state.batchQueueIds.includes(a.asset_id)) state.batchQueueIds.push(a.asset_id);
      });
      renderBatchQueue();
    });
    byId("btn-queue-clear")?.addEventListener("click", () => {
      state.batchQueueIds = [];
      renderBatchQueue();
    });
    byId("btn-inspect-mdl")?.addEventListener("click", handleInspectMdl);
    byId("btn-run-export")?.addEventListener("click", handleRunBatchExport);
    byId("btn-handoff-export")?.addEventListener("click", handlePrepareHandoff);

    window.addEventListener("message", handleHostMessage);
    postToHost({ type: "airlock:ready" });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
