import { invoke } from "@tauri-apps/api/core";
import { $, copyToClipboard, setToast } from "../dom";
import type {
  AgyStatusSummary,
  AutomationActionKind,
  AutomationInput,
  AutomationRunRecord,
  AutomationSummary,
  AutomationTriggerKind,
  DashboardSnapshot,
  GuardrailMode,
} from "../types";

export function validateCronExprClient(expr: string): string | null {
  const fields = expr.trim().split(/\s+/).filter(Boolean);
  if (fields.length !== 5) {
    return `Cron expression must have 5 fields (minute hour day month weekday), found ${fields.length}.`;
  }
  const limits: Array<[number, number, string]> = [
    [0, 59, "minute"],
    [0, 23, "hour"],
    [1, 31, "day"],
    [1, 12, "month"],
    [0, 7, "weekday"],
  ];
  for (let i = 0; i < 5; i += 1) {
    const field = fields[i];
    const [minV, maxV, label] = limits[i];
    const parts = field.split(",");
    for (const part of parts) {
      const p = part.trim();
      if (!p) return `Invalid ${label} field in '${field}'.`;
      const slash = p.split("/");
      if (slash.length > 2) return `Invalid step format in '${p}'.`;
      if (slash.length === 2) {
        const step = Number.parseInt(slash[1], 10);
        if (!Number.isInteger(step) || step <= 0 || String(step) !== slash[1].trim()) {
          return `Cron step must be an integer > 0 in '${p}'.`;
        }
      }
      const rangeStr = slash[0].trim();
      if (rangeStr === "*") continue;
      if (rangeStr.includes("-")) {
        const bounds = rangeStr.split("-");
        if (bounds.length !== 2) return `Invalid cron range in '${p}'.`;
        const a = Number.parseInt(bounds[0], 10);
        const b = Number.parseInt(bounds[1], 10);
        if (
          !Number.isInteger(a) ||
          !Number.isInteger(b) ||
          String(a) !== bounds[0].trim() ||
          String(b) !== bounds[1].trim() ||
          a < minV ||
          b > maxV ||
          a > b
        ) {
          return `Range for ${label} must be ${minV}..${maxV} in '${p}'.`;
        }
      } else {
        const val = Number.parseInt(rangeStr, 10);
        if (!Number.isInteger(val) || String(val) !== rangeStr || val < minV || val > maxV) {
          return `Value for ${label} must be ${minV}..${maxV} in '${p}'.`;
        }
      }
    }
  }
  return null;
}

export function formatTriggerSummary(
  auto: Pick<AutomationSummary, "trigger_kind" | "cron_expr" | "interval_mins">
): string {
  switch (auto.trigger_kind) {
    case "cron":
      return `cron (${auto.cron_expr})`;
    case "interval":
      return `every ${auto.interval_mins}m`;
    case "webhook":
      return "webhook";
    default:
      return "manual";
  }
}

export function formatActionLabel(kind: AutomationActionKind): string {
  switch (kind) {
    case "preflight_then_agent":
      return "Preflight -> agy -p";
    case "agent_agy":
      return "Antigravity (agy -p)";
    case "shell":
      return "Shell (0 token)";
    case "mcp_tool":
      return "MCP Tool (0 token)";
  }
}

export function buildAutomationWebhookUrl(baseUrl: string, id: string, secret: string): string {
  const cleanBase = baseUrl.replace(/\/+$/, "");
  const cleanId = encodeURIComponent(id.trim());
  const cleanSec = encodeURIComponent(secret.trim());
  return `${cleanBase}/api/automations/${cleanId}/trigger?secret=${cleanSec}`;
}

let cachedAutomations: AutomationSummary[] = [];
let cachedRuns: AutomationRunRecord[] = [];
let selectedRunId: string | null = null;
let selectedFilterKind = "all";
let getSnapRef: (() => DashboardSnapshot | null) | null = null;
let onSnapshotRef: ((snap: DashboardSnapshot) => void) | null = null;
let refreshInFlight = false;
let agyStatusLoaded = false;
let agyStatusInFlight = false;

export function renderAgyStatusStrip(status: AgyStatusSummary): void {
  const statusPill = document.getElementById("agy-cli-status-pill");
  const versionText = document.getElementById("agy-cli-version-text");
  const mcpPill = document.getElementById("agy-cli-mcp-pill");
  const registerBtn = document.getElementById("btn-register-agy-mcp") as HTMLButtonElement | null;

  if (statusPill) {
    statusPill.className = `badge ${status.installed ? "badge-ok" : "badge-warn"}`;
    statusPill.textContent = status.installed ? "CLI Ready" : "CLI Not Found";
  }
  if (versionText) {
    versionText.textContent = status.version
      ? `agy ${status.version}`
      : (status.binary_path ?? status.error ?? "agy not found on PATH");
    versionText.title = [status.binary_path, status.error].filter(Boolean).join(" — ");
  }
  if (mcpPill) {
    mcpPill.className = `badge ${status.airlock_mcp_registered ? "badge-ok" : "badge-muted"}`;
    mcpPill.textContent = status.airlock_mcp_registered
      ? "Airlock MCP Registered"
      : "MCP Not Registered";
  }
  if (registerBtn) {
    registerBtn.disabled = !status.installed;
  }
}

export async function refreshAgyStatus(
  includeUsage = false
): Promise<AgyStatusSummary | null> {
  if (agyStatusInFlight) return null;
  agyStatusInFlight = true;
  try {
    const status = await invoke<AgyStatusSummary>("get_agy_status", { includeUsage });
    agyStatusLoaded = true;
    renderAgyStatusStrip(status);
    return status;
  } catch (err) {
    const statusPill = document.getElementById("agy-cli-status-pill");
    const versionText = document.getElementById("agy-cli-version-text");
    if (statusPill) {
      statusPill.className = "badge badge-warn";
      statusPill.textContent = "CLI Check Failed";
    }
    if (versionText) {
      versionText.textContent = String(err);
    }
    return null;
  } finally {
    agyStatusInFlight = false;
  }
}

function formatEpochShort(epochSecs: number | null): string {
  if (!epochSecs) return "-";
  const d = new Date(epochSecs * 1000);
  return d.toLocaleString();
}

function statusBadgeClass(status: string | null): string {
  switch (status) {
    case "completed":
    case "skipped":
      return "badge-ok";
    case "running":
    case "quota_paused":
      return "badge-warn";
    case "failed":
    case "cancelled":
      return "badge-danger";
    default:
      return "badge-muted";
  }
}

function renderAutomationsList(): void {
  const listEl = document.getElementById("automations-list");
  const badgeEl = document.getElementById("auto-summary-badge");
  if (!listEl) return;

  const activeCount = cachedAutomations.filter((a) => a.enabled && !a.paused_reason).length;
  if (badgeEl) {
    badgeEl.textContent = `${activeCount} active`;
    badgeEl.className = `badge ${activeCount > 0 ? "badge-ok" : "badge-muted"}`;
  }

  const filtered = cachedAutomations.filter((a) =>
    selectedFilterKind === "all" ? true : a.trigger_kind === selectedFilterKind
  );

  if (filtered.length === 0) {
    const empty = document.createElement("div");
    empty.className = "chat-empty";
    empty.textContent =
      cachedAutomations.length === 0
        ? 'No task automations yet. Click "+ New Automation" to create a schedule or webhook.'
        : "No automations match this trigger filter.";
    listEl.replaceChildren(empty);
    return;
  }

  const nodes: HTMLElement[] = [];
  for (const auto of filtered) {
    const card = document.createElement("article");
    card.className = `auto-card ${auto.enabled ? "" : "is-disabled"}`.trim();

    const header = document.createElement("div");
    header.className = "auto-card-header";

    const titleWrap = document.createElement("div");
    titleWrap.className = "auto-card-title-wrap";
    const title = document.createElement("strong");
    title.className = "auto-card-title";
    title.textContent = auto.name;
    const trigBadge = document.createElement("span");
    trigBadge.className = "badge badge-muted";
    trigBadge.textContent = formatTriggerSummary(auto);
    const actBadge = document.createElement("span");
    actBadge.className = "badge badge-muted";
    actBadge.textContent = formatActionLabel(auto.action_kind);
    titleWrap.append(title, trigBadge, actBadge);

    if (auto.is_running) {
      const runBadge = document.createElement("span");
      runBadge.className = "badge badge-warn";
      runBadge.textContent = "RUNNING";
      titleWrap.appendChild(runBadge);
    } else if (auto.paused_reason) {
      const pauseBadge = document.createElement("span");
      pauseBadge.className = "badge badge-warn";
      pauseBadge.textContent = "PAUSED";
      pauseBadge.title = auto.paused_reason;
      titleWrap.appendChild(pauseBadge);
    }

    const toggleLabel = document.createElement("label");
    toggleLabel.className = "inline-check";
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.className = "tactile-switch";
    toggle.checked = auto.enabled;
    toggle.setAttribute("aria-label", `Enable ${auto.name}`);
    toggle.addEventListener("change", async () => {
      toggle.disabled = true;
      try {
        await invoke("toggle_automation", { id: auto.id, enabled: toggle.checked });
        await refreshAutomationsData();
      } catch (err) {
        toggle.checked = !toggle.checked;
        setToast(`Failed to toggle automation status: ${String(err)}`, "warn");
      } finally {
        toggle.disabled = false;
      }
    });
    toggleLabel.appendChild(toggle);
    header.append(titleWrap, toggleLabel);
    card.appendChild(header);

    if (auto.description) {
      const desc = document.createElement("p");
      desc.className = "card-desc";
      desc.textContent = auto.description;
      card.appendChild(desc);
    }

    const meta = document.createElement("div");
    meta.className = "auto-card-meta mono-muted";
    const wsText = auto.workspace_alias ? `@${auto.workspace_alias}` : "default workspace";
    const nextText = auto.next_run_epoch ? `next: ${formatEpochShort(auto.next_run_epoch)}` : "on-demand";
    const lastText = auto.last_status ? `last: ${auto.last_status}` : "never run";
    meta.textContent = `${wsText} · ${nextText} · ${lastText}${auto.use_worktree ? " · worktree" : ""}`;
    card.appendChild(meta);

    if (auto.paused_reason) {
      const warn = document.createElement("div");
      warn.className = "modal-warning";
      warn.style.marginTop = "6px";
      warn.textContent = auto.paused_reason;
      card.appendChild(warn);
    }

    const actions = document.createElement("div");
    actions.className = "btn-row";
    actions.style.marginTop = "8px";

    const runBtn = document.createElement("button");
    runBtn.type = "button";
    runBtn.className = "btn btn-primary btn-xs";
    runBtn.textContent = "Run Now";
    runBtn.disabled = auto.is_running && auto.overlap_policy === "skip_if_running";
    runBtn.addEventListener("click", async () => {
      runBtn.disabled = true;
      try {
        const rid = await invoke<string>("run_automation_now", { id: auto.id });
        selectedRunId = rid;
        setToast(`Automation '${auto.name}' started (${rid}).`);
        await refreshAutomationsData();
      } catch (err) {
        setToast(`Failed to run automation: ${String(err)}`, "warn");
      } finally {
        runBtn.disabled = false;
      }
    });
    actions.appendChild(runBtn);

    if (auto.paused_reason) {
      const resumeBtn = document.createElement("button");
      resumeBtn.type = "button";
      resumeBtn.className = "btn btn-secondary btn-xs";
      resumeBtn.textContent = "Resume Quota Pause";
      resumeBtn.addEventListener("click", async () => {
        try {
          await invoke("clear_automation_pause", { id: auto.id });
          setToast(`Quota pause cleared for '${auto.name}'.`);
          await refreshAutomationsData();
        } catch (err) {
          setToast(`Failed to resume: ${String(err)}`, "warn");
        }
      });
      actions.appendChild(resumeBtn);
    }

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "btn btn-secondary btn-xs";
    editBtn.textContent = "Edit";
    editBtn.addEventListener("click", () => openAutomationModal(auto));
    actions.appendChild(editBtn);

    if (auto.trigger_kind === "webhook") {
      const copyBtn = document.createElement("button");
      copyBtn.type = "button";
      copyBtn.className = "btn btn-secondary btn-xs";
      copyBtn.textContent = "Copy Webhook";
      copyBtn.addEventListener("click", async () => {
        const snap = getSnapRef?.();
        const base =
          snap?.tunnel_url || `http://127.0.0.1:${snap?.server_port ?? 9494}`;
        const url = buildAutomationWebhookUrl(base, auto.id, auto.webhook_secret);
        await copyToClipboard(url, "Webhook URL");
      });
      actions.appendChild(copyBtn);
    }

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "btn btn-danger btn-xs";
    delBtn.textContent = "Delete";
    delBtn.addEventListener("click", async () => {
      try {
        await invoke("delete_automation", { id: auto.id });
        setToast(`Automation '${auto.name}' deleted.`);
        await refreshAutomationsData();
      } catch (err) {
        setToast(`Failed to delete automation: ${String(err)}`, "warn");
      }
    });
    actions.appendChild(delBtn);

    card.appendChild(actions);
    nodes.push(card);
  }
  listEl.replaceChildren(...nodes);
}

function renderRunDetail(run: AutomationRunRecord | null): void {
  const box = document.getElementById("automation-run-detail");
  const titleEl = document.getElementById("auto-detail-title");
  const outEl = document.getElementById("auto-detail-output");
  const cancelBtn = document.getElementById("btn-cancel-auto-run") as HTMLButtonElement | null;
  if (!box || !titleEl || !outEl || !cancelBtn) return;

  if (!run) {
    box.hidden = true;
    return;
  }
  box.hidden = false;
  titleEl.textContent = `${run.automation_name} · ${run.id} (${run.status})`;
  cancelBtn.hidden = run.status !== "running";
  cancelBtn.onclick = async () => {
    cancelBtn.disabled = true;
    try {
      await invoke("cancel_automation_run", { runId: run.id });
      setToast(`Cancellation signal sent to ${run.id}.`);
      await refreshAutomationsData();
    } finally {
      cancelBtn.disabled = false;
    }
  };

  const lines = [
    `STATUS: ${run.status} (${run.trigger_source})`,
    `STARTED: ${run.started_at}${run.finished_at ? ` | FINISHED: ${run.finished_at}` : ""} | DURATION: ${run.duration_ms}ms`,
  ];
  if (run.worktree_branch) lines.push(`WORKTREE_BRANCH: ${run.worktree_branch}`);
  if (run.artifact_id) lines.push(`ARTIFACT_ID: ${run.artifact_id}`);
  if (run.error_text) lines.push(`ERROR: ${run.error_text}`);
  lines.push(`SUMMARY: ${run.summary}`);
  lines.push("");
  lines.push(run.output_text || "(no output)");
  outEl.textContent = lines.join("\n");
}

function renderRunsList(): void {
  const listEl = document.getElementById("automation-runs-list");
  if (!listEl) return;
  if (cachedRuns.length === 0) {
    const empty = document.createElement("div");
    empty.className = "chat-empty";
    empty.textContent = "No automation execution history yet.";
    listEl.replaceChildren(empty);
    renderRunDetail(null);
    return;
  }

  const nodes: HTMLElement[] = [];
  for (const run of cachedRuns) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `auto-run-item ${run.id === selectedRunId ? "active" : ""}`.trim();

    const top = document.createElement("div");
    top.className = "label-action-row";
    const name = document.createElement("strong");
    name.textContent = run.automation_name;
    const badge = document.createElement("span");
    badge.className = `badge ${statusBadgeClass(run.status)}`;
    badge.textContent = run.status;
    top.append(name, badge);

    const sub = document.createElement("div");
    sub.className = "mono-muted";
    sub.style.fontSize = "11px";
    sub.textContent = `${run.started_at} · ${run.trigger_source} · ${run.duration_ms}ms · ${run.summary}`;

    btn.append(top, sub);
    btn.addEventListener("click", () => {
      selectedRunId = run.id;
      renderRunsList();
      renderRunDetail(run);
    });
    nodes.push(btn);
  }
  listEl.replaceChildren(...nodes);

  const selected = cachedRuns.find((r) => r.id === selectedRunId) ?? cachedRuns[0] ?? null;
  if (selected) {
    selectedRunId = selected.id;
    renderRunDetail(selected);
  }
}

export async function refreshAutomationsData(): Promise<void> {
  if (refreshInFlight) return;
  refreshInFlight = true;
  try {
    const [autos, runs] = await Promise.all([
      invoke<AutomationSummary[]>("list_automations"),
      invoke<AutomationRunRecord[]>("list_automation_runs", { automationId: null, limit: 60 }),
    ]);
    cachedAutomations = autos;
    cachedRuns = runs;
    renderAutomationsList();
    renderRunsList();
    const countPill = document.getElementById("rail-automations-count");
    if (countPill) {
      const activeCount = autos.filter((a) => a.enabled && !a.paused_reason).length;
      countPill.textContent = String(activeCount);
    }
  } catch {
    // non-fatal outside Tauri runtime (e.g. unit tests)
  } finally {
    refreshInFlight = false;
  }
}

function syncEditorFieldVisibility(): void {
  const triggerKind = ($("auto-trigger-kind") as HTMLSelectElement).value as AutomationTriggerKind;
  $("auto-cron-group").hidden = triggerKind !== "cron";
  $("auto-interval-group").hidden = triggerKind !== "interval";
  $("auto-webhook-group").hidden = triggerKind !== "webhook";

  const actionKind = ($("auto-action-kind") as HTMLSelectElement).value as AutomationActionKind;
  $("auto-preflight-cond-group").hidden = actionKind !== "preflight_then_agent";
  $("auto-shell-group").hidden =
    actionKind !== "shell" && actionKind !== "preflight_then_agent";
  $("auto-mcp-group").hidden = actionKind !== "mcp_tool";
  $("auto-prompt-group").hidden =
    actionKind !== "agent_agy" &&
    actionKind !== "preflight_then_agent";
}

function populateWorkspaceDropdown(selectedAlias: string): void {
  const sel = $("auto-workspace") as HTMLSelectElement;
  const snap = getSnapRef?.();
  sel.innerHTML = "";
  const defOpt = document.createElement("option");
  defOpt.value = "";
  defOpt.textContent = "Default Active Workspace";
  sel.appendChild(defOpt);
  for (const ws of snap?.workspaces ?? []) {
    if (!ws.enabled) continue;
    const opt = document.createElement("option");
    opt.value = ws.alias;
    opt.textContent = `@${ws.alias} (${ws.effective_guardrail})`;
    sel.appendChild(opt);
  }
  sel.value = selectedAlias;
}

function setFormError(msg: string | null, invalidEl?: HTMLElement | null): void {
  const errBox = $("auto-form-error");
  if (!msg) {
    errBox.hidden = true;
    errBox.textContent = "";
    document
      .querySelectorAll("#automation-form [aria-invalid='true']")
      .forEach((el) => el.removeAttribute("aria-invalid"));
    return;
  }
  errBox.hidden = false;
  errBox.textContent = msg;
  if (invalidEl) {
    invalidEl.setAttribute("aria-invalid", "true");
    invalidEl.focus();
  }
}

export function openNewAutomationModal(): void {
  openAutomationModal(null);
}

function openAutomationModal(existing: AutomationSummary | null): void {
  const dialog = $("automation-editor-dialog") as HTMLDialogElement;
  setFormError(null);
  $("auto-dialog-title").textContent = existing
    ? `Edit Automation: ${existing.name}`
    : "New Task Automation";
  ($("auto-edit-id") as HTMLInputElement).value = existing?.id ?? "";
  ($("auto-name") as HTMLInputElement).value = existing?.name ?? "";
  ($("auto-description") as HTMLInputElement).value = existing?.description ?? "";
  populateWorkspaceDropdown(existing?.workspace_alias ?? "");
  ($("auto-trigger-kind") as HTMLSelectElement).value = existing?.trigger_kind ?? "cron";
  ($("auto-cron-expr") as HTMLInputElement).value = existing?.cron_expr || "0 9 * * 1-5";
  ($("auto-interval-mins") as HTMLInputElement).value = String(existing?.interval_mins ?? 60);
  ($("auto-webhook-secret") as HTMLInputElement).value = existing?.webhook_secret ?? "";
  ($("auto-action-kind") as HTMLSelectElement).value =
    existing?.action_kind ?? "preflight_then_agent";
  ($("auto-preflight-trigger") as HTMLSelectElement).value =
    existing?.preflight_trigger ?? "on_nonzero";
  ($("auto-shell-command") as HTMLInputElement).value = existing?.shell_command ?? "";
  ($("auto-mcp-tool") as HTMLInputElement).value = existing?.mcp_tool_name ?? "";
  ($("auto-mcp-args") as HTMLInputElement).value = existing?.mcp_tool_args_json ?? "{}";
  ($("auto-prompt") as HTMLTextAreaElement).value = existing?.prompt ?? "";
  ($("auto-guardrail") as HTMLSelectElement).value = existing?.guardrail_override ?? "";
  ($("auto-timeout") as HTMLInputElement).value = String(existing?.timeout_secs ?? 300);
  ($("auto-model") as HTMLInputElement).value = existing?.model_override ?? "";
  ($("auto-notify-url") as HTMLInputElement).value = existing?.notify_webhook_url ?? "";
  ($("auto-enabled") as HTMLInputElement).checked = existing?.enabled ?? true;
  ($("auto-worktree") as HTMLInputElement).checked = existing?.use_worktree ?? false;
  ($("auto-sandbox") as HTMLInputElement).checked = existing?.agy_sandbox ?? true;
  ($("auto-save-artifact") as HTMLInputElement).checked = existing?.save_artifact ?? true;

  syncEditorFieldVisibility();
  if (!dialog.open) {
    dialog.showModal();
  }
}

export function initAutomationsView(
  getSnap: () => DashboardSnapshot | null,
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  getSnapRef = getSnap;
  onSnapshotRef = onSnapshot;

  document.getElementById("btn-new-automation")?.addEventListener("click", () => {
    openAutomationModal(null);
  });

  document.getElementById("btn-refresh-automations")?.addEventListener("click", () => {
    void refreshAutomationsData();
    void refreshAgyStatus(false);
  });

  document.getElementById("btn-check-agy-status")?.addEventListener("click", async () => {
    const btn = document.getElementById("btn-check-agy-status") as HTMLButtonElement | null;
    if (btn) btn.disabled = true;
    try {
      const status = await refreshAgyStatus(false);
      if (status) {
        setToast(
          status.installed
            ? `Antigravity CLI detected (${status.version ?? status.binary_path ?? "agy"}).`
            : "Antigravity CLI (agy) not found on PATH.",
          status.installed ? "info" : "warn"
        );
      }
    } finally {
      if (btn) btn.disabled = false;
    }
  });

  document.getElementById("btn-register-agy-mcp")?.addEventListener("click", async () => {
    const btn = document.getElementById("btn-register-agy-mcp") as HTMLButtonElement | null;
    if (btn) btn.disabled = true;
    try {
      const msg = await invoke<string>("register_airlock_mcp_in_agy");
      setToast(msg || "Registered Airlock MCP in Antigravity CLI.");
      await refreshAgyStatus(false);
    } catch (err) {
      setToast(`Failed to register Airlock MCP: ${String(err)}`, "warn");
      if (btn) btn.disabled = false;
    }
  });

  document.getElementById("auto-filter-kind")?.addEventListener("change", (e) => {
    selectedFilterKind = (e.target as HTMLSelectElement).value;
    renderAutomationsList();
  });

  document.getElementById("auto-trigger-kind")?.addEventListener("change", syncEditorFieldVisibility);
  document.getElementById("auto-action-kind")?.addEventListener("change", syncEditorFieldVisibility);

  const dialog = document.getElementById("automation-editor-dialog") as HTMLDialogElement | null;
  dialog?.addEventListener("close", () => {
    dialog.returnValue = "";
  });

  document.getElementById("btn-cancel-auto-modal")?.addEventListener("click", () => {
    dialog?.close("cancel");
  });

  const form = document.getElementById("automation-form") as HTMLFormElement | null;
  form?.addEventListener("input", (e) => {
    const target = e.target as HTMLElement | null;
    if (target?.hasAttribute("aria-invalid")) {
      target.removeAttribute("aria-invalid");
    }
    setFormError(null);
  });

  form?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const nameEl = $("auto-name") as HTMLInputElement;
    const name = nameEl.value.trim();
    if (!name) {
      setFormError("Automation name is required.", nameEl);
      return;
    }

    const triggerKind = ($("auto-trigger-kind") as HTMLSelectElement).value as AutomationTriggerKind;
    const cronEl = $("auto-cron-expr") as HTMLInputElement;
    if (triggerKind === "cron") {
      const cronErr = validateCronExprClient(cronEl.value);
      if (cronErr) {
        setFormError(cronErr, cronEl);
        return;
      }
    }

    const actionKind = ($("auto-action-kind") as HTMLSelectElement).value as AutomationActionKind;
    const shellEl = $("auto-shell-command") as HTMLInputElement;
    const mcpToolEl = $("auto-mcp-tool") as HTMLInputElement;
    const mcpArgsEl = $("auto-mcp-args") as HTMLInputElement;
    const promptEl = $("auto-prompt") as HTMLTextAreaElement;

    if ((actionKind === "shell" || actionKind === "preflight_then_agent") && !shellEl.value.trim()) {
      setFormError("Shell command is required.", shellEl);
      return;
    }
    if (actionKind === "mcp_tool") {
      if (!mcpToolEl.value.trim()) {
        setFormError("MCP tool name is required.", mcpToolEl);
        return;
      }
      try {
        const parsed = JSON.parse(mcpArgsEl.value.trim() || "{}");
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          setFormError("MCP tool arguments must be a JSON object.", mcpArgsEl);
          return;
        }
      } catch {
        setFormError("MCP tool arguments are not valid JSON.", mcpArgsEl);
        return;
      }
    }
    if (
      (actionKind === "agent_agy" || actionKind === "preflight_then_agent") &&
      !promptEl.value.trim()
    ) {
      setFormError("Agent prompt is required.", promptEl);
      return;
    }

    const saveBtn = $("btn-save-auto-modal") as HTMLButtonElement;
    saveBtn.disabled = true;
    try {
      const editId = ($("auto-edit-id") as HTMLInputElement).value.trim();
      const guardrailVal = ($("auto-guardrail") as HTMLSelectElement).value.trim();
      const timeoutVal = Number.parseInt(($("auto-timeout") as HTMLInputElement).value, 10);
      const intervalVal = Number.parseInt(($("auto-interval-mins") as HTMLInputElement).value, 10);

      const input: AutomationInput = {
        id: editId || null,
        name,
        description: ($("auto-description") as HTMLInputElement).value.trim(),
        enabled: ($("auto-enabled") as HTMLInputElement).checked,
        workspace_alias: ($("auto-workspace") as HTMLSelectElement).value.trim(),
        trigger_kind: triggerKind,
        interval_mins: Number.isFinite(intervalVal) && intervalVal >= 1 ? intervalVal : 60,
        cron_expr: cronEl.value.trim(),
        webhook_secret: ($("auto-webhook-secret") as HTMLInputElement).value.trim(),
        action_kind: actionKind,
        shell_command: shellEl.value.trim(),
        preflight_trigger: ($("auto-preflight-trigger") as HTMLSelectElement).value as
          | "on_nonzero"
          | "on_output"
          | "always",
        mcp_tool_name: mcpToolEl.value.trim(),
        mcp_tool_args_json: mcpArgsEl.value.trim() || "{}",
        prompt: promptEl.value.trim(),
        model_override: ($("auto-model") as HTMLInputElement).value.trim(),
        effort_override: "",
        guardrail_override: (guardrailVal || null) as GuardrailMode | null,
        use_worktree: ($("auto-worktree") as HTMLInputElement).checked,
        agy_sandbox: ($("auto-sandbox") as HTMLInputElement).checked,
        timeout_secs: Number.isFinite(timeoutVal) ? Math.min(1800, Math.max(10, timeoutVal)) : 300,
        overlap_policy: "skip_if_running",
        catch_up_policy: "skip_missed",
        notify_webhook_url: ($("auto-notify-url") as HTMLInputElement).value.trim(),
        save_artifact: ($("auto-save-artifact") as HTMLInputElement).checked,
      };

      await invoke("upsert_automation", { input });
      dialog?.close("saved");
      setToast(`Automation '${name}' saved.`);
      await refreshAutomationsData();
      const snap = await invoke<DashboardSnapshot>("get_dashboard_state").catch(() => null);
      if (snap && onSnapshotRef) {
        onSnapshotRef(snap);
      }
    } catch (err) {
      setFormError(String(err));
    } finally {
      saveBtn.disabled = false;
    }
  });
}

export function renderAutomationsView(snap: DashboardSnapshot): void {
  const countPill = document.getElementById("rail-automations-count");
  if (countPill && snap.automations_active_count !== undefined) {
    countPill.textContent = String(snap.automations_active_count);
  }
  void refreshAutomationsData();
  if (!agyStatusLoaded) {
    void refreshAgyStatus(false);
  }
}

export async function handleAutomationUpdatedEvent(): Promise<void> {
  await refreshAutomationsData();
}
