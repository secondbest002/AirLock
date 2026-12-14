import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { $, closeTopLayer, setToast, setupDialogLightDismiss } from "../dom";
import { renderMarkdownInto } from "../markdown";
import {
  buildDoctorDrawerEl,
  buildSecurityBadgeEl,
  buildSecurityFindingsEl,
  buildSecurityScanResultsEl,
  buildSelectiveInstallEl,
  buildUpdatePreviewEl,
  isInstallBlockedBySecurityGate,
} from "./plugin-security";
import type {
  BundledPluginCandidate,
  DashboardSnapshot,
  PluginDiskUsage,
  PluginDoctorReport,
  PluginInstallPreview,
  PluginRuntimeExtra,
  PluginRuntimeSyncResult,
  PluginSummary,
  PluginUpdatePreview,
  ScanSeverity,
  SecurityScanReport,
  SkillDetail,
  SkillDraftRecord,
  SkillScope,
  SkillSummary,
} from "../types";

type SkillFilter = "all" | SkillScope;

let skillFilter: SkillFilter = "all";
let skillSearchQuery = "";
let sourceMode: "local" | "git" = "local";

function formatPluginSourceTag(source: string): string {
  const trimmed = source.trim().toLowerCase();
  if (!trimmed) return "";
  if (trimmed.startsWith("local:")) return "local";
  if (trimmed.startsWith("git:") || trimmed.startsWith("http://") || trimmed.startsWith("https://")) {
    return "git";
  }
  return trimmed.split(":")[0] || "local";
}
let activePreview: PluginInstallPreview | null = null;
let activeUpdateStagingId: string | null = null;
let cachedGetSnap: (() => DashboardSnapshot | null) | null = null;
let cachedOnSnapshot: ((snap: DashboardSnapshot) => void) | null = null;
let editingSecretsPluginId: string | null = null;
let editingExtrasPlugin: PluginSummary | null = null;
let armedUninstallId: string | null = null;
let armedUninstallTimer: number | null = null;
let armedPurgeId: string | null = null;
let armedPurgeTimer: number | null = null;
let cachedBundledPlugins: BundledPluginCandidate[] = [];
const diskUsageCache = new Map<string, PluginDiskUsage>();
const diskUsagePending = new Set<string>();

export function closeDiagnosticsDrawer(): void {
  const drawer = document.getElementById("plugin-diagnostics-drawer");
  if (drawer) {
    drawer.hidden = true;
    drawer.replaceChildren();
  }
  if (activeUpdateStagingId) {
    const stagingId = activeUpdateStagingId;
    activeUpdateStagingId = null;
    void invoke("cancel_plugin_staging", { stagingId }).catch(() => {});
  }
}

export async function runPluginDoctorUi(
  pluginId: string | null,
  getSnap?: () => DashboardSnapshot | null
): Promise<void> {
  try {
    const report = await invoke<PluginDoctorReport>("run_plugin_doctor", { pluginId });
    closeDiagnosticsDrawer();
    const drawer = document.getElementById("plugin-diagnostics-drawer");
    if (drawer) {
      drawer.replaceChildren(
        buildDoctorDrawerEl(report, {
          onRescan: () => {
            void runPluginDoctorUi(pluginId, getSnap ?? cachedGetSnap ?? undefined);
          },
          onClose: () => {
            closeDiagnosticsDrawer();
          },
          onConfigureSecrets: (pid) => {
            const snap = (getSnap ?? cachedGetSnap)?.();
            const found = snap?.plugins.find((p) => p.id === pid);
            if (found) {
              openPluginSecretsModal(found);
            } else {
              setToast(`Open Installed Plugins to configure secrets for '${pid}'.`);
            }
          },
        })
      );
      drawer.hidden = false;
    }
    setToast(
      `Plugin Doctor: ${report.checked_plugins} plugin(s) checked · ${report.issues.length} issue(s).`,
      report.issues.length > 0 ? "warn" : "info"
    );
  } catch (err) {
    setToast(`Plugin Doctor failed: ${String(err)}`, "warn");
  }
}

export async function runSecurityScanUi(target: string | null): Promise<void> {
  try {
    const reports = await invoke<SecurityScanReport[]>("scan_plugin_or_skills", { target });
    closeDiagnosticsDrawer();
    const drawer = document.getElementById("plugin-diagnostics-drawer");
    if (drawer) {
      drawer.replaceChildren(buildSecurityScanResultsEl(reports, closeDiagnosticsDrawer));
      drawer.hidden = false;
    }
    const findingsCount = reports.reduce((sum, r) => sum + r.findings.length, 0);
    setToast(
      `Security scan complete: ${reports.length} target(s), ${findingsCount} finding(s).`,
      findingsCount > 0 ? "warn" : "info"
    );
  } catch (err) {
    setToast(`Security scan failed: ${String(err)}`, "warn");
  }
}

export async function runPluginUpdatePreviewUi(pluginId: string): Promise<void> {
  try {
    const preview = await invoke<PluginUpdatePreview>("update_plugin_preview", { pluginId });
    closeDiagnosticsDrawer();
    activeUpdateStagingId = preview.staging_id ?? null;
    const drawer = document.getElementById("plugin-diagnostics-drawer");
    if (drawer) {
      drawer.replaceChildren(
        buildUpdatePreviewEl(preview, {
          onClose: () => {
            closeDiagnosticsDrawer();
          },
        })
      );
      drawer.hidden = false;
    }
    const changed =
      preview.added_files.length + preview.modified_files.length + preview.removed_files.length;
    setToast(
      changed === 0
        ? `Plugin '${pluginId}' is up to date (v${preview.next_version}).`
        : `Update preview ready: v${preview.current_version} → v${preview.next_version} (${changed} changed files).`
    );
  } catch (err) {
    setToast(`Update preview failed: ${String(err)}`, "warn");
  }
}

export async function startPluginRuntimeSetup(
  pluginId: string,
  pluginName: string,
  extras: string[] = [],
  onSnapshot?: (snap: DashboardSnapshot) => void
): Promise<void> {
  const res = await invoke<PluginRuntimeSyncResult>("sync_plugin_runtime", {
    pluginId,
    extras,
  });
  diskUsageCache.delete(pluginId);
  setToast(
    `Syncing isolated runtime for '${pluginName}' (${res.job.job_id}). Monitor progress in Live Monitor.`
  );
  try {
    const snap = await invoke<DashboardSnapshot>("get_dashboard_state");
    onSnapshot?.(snap);
  } catch {
    // dashboard-updated event will refresh asynchronously
  }
}

export function formatBytesCompact(bytes: number): string {
  const safe = Math.max(0, Number.isFinite(bytes) ? bytes : 0);
  if (safe === 0) return "0 B";
  if (safe < 1024) return `${Math.round(safe)} B`;
  const kb = safe / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

export function estimateSelectedExtrasMb(
  extras: PluginRuntimeExtra[],
  selectedIds: string[]
): number {
  const selected = new Set(selectedIds);
  let total = 0;
  for (const ex of extras) {
    if (selected.has(ex.id)) {
      total += Math.max(0, Number(ex.est_mb) || 0);
    }
  }
  return total;
}

export function formatRuntimeStatusBadge(status?: string): {
  label: string;
  cls: string;
} {
  switch ((status ?? "").trim().toLowerCase()) {
    case "ready":
      return { label: "Runtime Ready", cls: "badge badge-ok" };
    case "syncing":
      return { label: "Syncing...", cls: "badge badge-info" };
    case "error":
      return { label: "Runtime Error", cls: "badge badge-danger" };
    default:
      return { label: "Not Provisioned", cls: "badge badge-muted" };
  }
}

function setInstallStep(step: 1 | 2): void {
  const step1 = $("plugin-step-1");
  const step2 = $("plugin-step-2");
  const backBtn = $("btn-plg-back");
  const inspectBtn = $("btn-plg-inspect");
  const confirmBtn = $("btn-plg-confirm");
  if (step === 1) {
    step1.hidden = false;
    step2.hidden = true;
    backBtn.hidden = true;
    inspectBtn.hidden = false;
    confirmBtn.hidden = true;
    (confirmBtn as HTMLButtonElement).disabled = false;
  } else {
    step1.hidden = true;
    step2.hidden = false;
    backBtn.hidden = false;
    inspectBtn.hidden = true;
    confirmBtn.hidden = false;
  }
}

function setSourceMode(mode: "local" | "git"): void {
  sourceMode = mode;
  const localBtn = $("btn-plg-src-local");
  const gitBtn = $("btn-plg-src-git");
  const localGroup = $("plugin-local-group");
  const gitGroup = $("plugin-git-group");

  localBtn.classList.toggle("active", mode === "local");
  localBtn.setAttribute("aria-pressed", mode === "local" ? "true" : "false");
  gitBtn.classList.toggle("active", mode === "git");
  gitBtn.setAttribute("aria-pressed", mode === "git" ? "true" : "false");

  localGroup.hidden = mode !== "local";
  gitGroup.hidden = mode !== "git";
}

async function releaseActiveStaging(): Promise<void> {
  if (!activePreview) return;
  const stagingId = activePreview.staging_id;
  activePreview = null;
  try {
    await invoke("cancel_plugin_staging", { stagingId });
  } catch {
    // ignore cleanup failures if already consumed
  }
}

export function openInstallPluginModal(): void {
  void releaseActiveStaging();
  setSourceMode("local");
  setInstallStep(1);
  ($("plugin-local-path") as HTMLInputElement).value = "";
  ($("plugin-git-url") as HTMLInputElement).value = "";
  ($("plugin-subdir") as HTMLInputElement).value = "";
  ($("plugin-enable-immediately") as HTMLInputElement).checked = true;
  const autoSyncWrap = document.getElementById("plugin-auto-sync-wrap");
  if (autoSyncWrap) autoSyncWrap.hidden = true;
  const autoSyncChk = document.getElementById("plugin-auto-sync-runtime") as HTMLInputElement | null;
  if (autoSyncChk) autoSyncChk.checked = true;
  void loadBundledPlugins();
  const dialog = $("install-plugin-dialog") as HTMLDialogElement;
  if (!dialog.open) {
    dialog.showModal();
  }
}

async function inspectAndOpenStep2(): Promise<void> {
  const location =
    sourceMode === "local"
      ? ($("plugin-local-path") as HTMLInputElement).value.trim()
      : ($("plugin-git-url") as HTMLInputElement).value.trim();
  const subdirVal = ($("plugin-subdir") as HTMLInputElement).value.trim();
  if (!location) {
    setToast("Enter the plugin folder path or Git URL first.", "warn");
    return;
  }
  const inspectBtn = $("btn-plg-inspect") as HTMLButtonElement;
  inspectBtn.disabled = true;
  inspectBtn.textContent = "Inspecting...";
  try {
    const preview = await invoke<PluginInstallPreview>("inspect_plugin_source", {
      sourceType: sourceMode,
      location,
      subdir: subdirVal || null,
    });
    activePreview = preview;
    renderPluginPreviewStep2(preview);
    setInstallStep(2);
  } catch (err) {
    setToast(`Failed to inspect plugin: ${String(err)}`, "warn");
  } finally {
    inspectBtn.disabled = false;
    inspectBtn.textContent = "Inspect Plugin";
  }
}

function quickInstallBundledPack(candidate: BundledPluginCandidate): void {
  const dialog = document.getElementById("install-plugin-dialog") as HTMLDialogElement | null;
  if (!dialog) return;
  void releaseActiveStaging();
  setSourceMode("local");
  setInstallStep(1);
  ($("plugin-local-path") as HTMLInputElement).value = candidate.path;
  ($("plugin-git-url") as HTMLInputElement).value = "";
  ($("plugin-subdir") as HTMLInputElement).value = "";
  ($("plugin-enable-immediately") as HTMLInputElement).checked = true;
  if (!dialog.open) {
    dialog.showModal();
  }
  void inspectAndOpenStep2();
}

function renderBundledPacksUi(installedPlugins?: PluginSummary[]): void {
  if (installedPlugins) {
    cachedBundledPlugins = cachedBundledPlugins.map((c) => {
      const installed = installedPlugins.some(
        (p) =>
          p.name.toLowerCase() === c.name.toLowerCase() ||
          (Boolean(c.pack_id) && p.pack_id === c.pack_id)
      );
      return { ...c, already_installed: installed };
    });
  }
  const available = cachedBundledPlugins.filter((c) => !c.already_installed);

  const stripEl = document.getElementById("bundled-packs-strip");
  if (stripEl) {
    stripEl.replaceChildren();
    if (available.length === 0) {
      stripEl.hidden = true;
    } else {
      stripEl.hidden = false;
      const hdr = document.createElement("div");
      hdr.className = "bundled-packs-hdr";
      const hdrTitle = document.createElement("span");
      hdrTitle.className = "bundled-packs-title";
      hdrTitle.textContent = "Ready-to-Install Packs Detected Locally";
      hdr.appendChild(hdrTitle);

      const grid = document.createElement("div");
      grid.className = "bundled-packs-grid";
      for (const cand of available) {
        const card = document.createElement("div");
        card.className = "bundled-pack-card";

        const info = document.createElement("div");
        info.className = "bundled-pack-info";

        const nameRow = document.createElement("div");
        nameRow.className = "bundled-pack-name-row";
        const nameTxt = document.createElement("span");
        nameTxt.textContent = `${cand.display_name} v${cand.version}`;
        nameRow.appendChild(nameTxt);
        if (cand.pack_id) {
          const packPill = document.createElement("span");
          packPill.className = "badge badge-muted";
          packPill.textContent = `pack=${cand.pack_id}`;
          nameRow.appendChild(packPill);
        }

        const desc = document.createElement("div");
        desc.className = "bundled-pack-desc cell-truncate";
        desc.title = cand.description || cand.path;
        desc.textContent = cand.description || cand.path;

        info.append(nameRow, desc);

        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "btn btn-primary btn-xs";
        btn.textContent = "1-Click Install";
        btn.setAttribute("aria-label", `1-Click Install ${cand.display_name}`);
        btn.addEventListener("click", () => {
          quickInstallBundledPack(cand);
        });

        card.append(info, btn);
        grid.appendChild(card);
      }

      stripEl.append(hdr, grid);
    }
  }

  const quickEl = document.getElementById("plugin-quick-picks");
  if (quickEl) {
    quickEl.replaceChildren();
    if (available.length === 0) {
      quickEl.hidden = true;
    } else {
      quickEl.hidden = false;
      const lbl = document.createElement("div");
      lbl.className = "bar-label";
      lbl.textContent = "Quick-Install Local Packs";
      const row = document.createElement("div");
      row.className = "plugin-quick-picks-row";
      for (const cand of available) {
        const pickBtn = document.createElement("button");
        pickBtn.type = "button";
        pickBtn.className = "btn btn-secondary btn-xs";
        pickBtn.textContent = cand.pack_id
          ? `${cand.display_name} (pack=${cand.pack_id})`
          : cand.display_name;
        pickBtn.addEventListener("click", () => {
          quickInstallBundledPack(cand);
        });
        row.appendChild(pickBtn);
      }
      quickEl.append(lbl, row);
    }
  }
}

async function loadBundledPlugins(): Promise<void> {
  try {
    const list = await invoke<BundledPluginCandidate[]>("list_bundled_plugins");
    if (Array.isArray(list)) {
      cachedBundledPlugins = list;
      renderBundledPacksUi();
    }
  } catch {
    // ignore if backend command unavailable in unit test or early startup
  }
}

export function openCreateSkillModal(): void {
  ($("new-skill-name") as HTMLInputElement).value = "";
  ($("new-skill-desc") as HTMLInputElement).value = "";
  ($("new-skill-body") as HTMLTextAreaElement).value = "";
  const dialog = $("create-skill-dialog") as HTMLDialogElement;
  if (!dialog.open) {
    dialog.showModal();
  }
}

function syncInstallConfirmGate(): void {
  const secHost = document.getElementById("plugin-prev-security-scan");
  const confirmBtn = document.getElementById("btn-plg-confirm") as HTMLButtonElement | null;
  if (!confirmBtn || !secHost) return;
  const { blocked } = isInstallBlockedBySecurityGate(activePreview?.security_scan, secHost);
  confirmBtn.disabled = blocked;
}

function renderPluginPreviewStep2(preview: PluginInstallPreview): void {
  const metaGrid = $("plugin-prev-meta");
  metaGrid.replaceChildren();

  const makeKv = (label: string, val: string): HTMLElement => {
    const item = document.createElement("div");
    item.className = "kv-item";
    const lbl = document.createElement("span");
    lbl.className = "kv-label";
    lbl.textContent = label;
    const code = document.createElement("code");
    code.className = "kv-value";
    code.textContent = val;
    item.append(lbl, code);
    return item;
  };

  metaGrid.append(
    makeKv("Plugin Name", `${preview.manifest.name} v${preview.manifest.version}`),
    makeKv("Manifest SHA-256", `${preview.manifest_sha256.slice(0, 16)}...`),
    makeKv("Source", `${preview.source_type}: ${preview.location}`)
  );

  const warnList = $("plugin-prev-warnings");
  warnList.replaceChildren();
  if (preview.warnings.length === 0) {
    const li = document.createElement("li");
    li.textContent = "No stdio commands or external HTTP endpoints detected (skill-only plugin).";
    warnList.appendChild(li);
  } else {
    for (const w of preview.warnings) {
      const li = document.createElement("li");
      li.textContent = w;
      warnList.appendChild(li);
    }
  }

  const assetsList = $("plugin-prev-assets");
  assetsList.replaceChildren();
  for (const srv of preview.mcp_servers) {
    const li = document.createElement("li");
    const targetDesc =
      srv.transport === "stdio"
        ? `${srv.command} ${srv.args.join(" ")}`.trim()
        : srv.url;
    li.textContent = `MCP [${srv.server_key}] (${srv.transport.toUpperCase()}): ${targetDesc}`;
    assetsList.appendChild(li);
  }
  for (const sk of preview.skills) {
    const li = document.createElement("li");
    li.textContent = `Skill [${sk.name}]: ${sk.description}`;
    assetsList.appendChild(li);
  }
  if (assetsList.children.length === 0) {
    const li = document.createElement("li");
    li.textContent = "No MCP servers or skills detected.";
    assetsList.appendChild(li);
  }

  const secWrap = $("plugin-prev-secrets-wrap");
  const secInputs = $("plugin-prev-secrets-inputs");
  secInputs.replaceChildren();
  if (preview.required_secrets.length === 0) {
    secWrap.hidden = true;
  } else {
    secWrap.hidden = false;
    for (const key of preview.required_secrets) {
      const grp = document.createElement("div");
      grp.className = "form-group";
      const inputId = `plg-install-sec-${key}`;
      const lbl = document.createElement("label");
      lbl.htmlFor = inputId;
      lbl.textContent = `Secret: ${key}`;
      const input = document.createElement("input");
      input.id = inputId;
      input.type = "password";
      input.className = "mono-input plugin-secret-input";
      input.dataset.secretKey = key;
      input.autocomplete = "off";
      input.placeholder = "Enter secret value (optional, can be set later)...";
      grp.append(lbl, input);
      secInputs.appendChild(grp);
    }
  }

  const autoSyncWrap = document.getElementById("plugin-auto-sync-wrap");
  const autoSyncChk = document.getElementById("plugin-auto-sync-runtime") as HTMLInputElement | null;
  const hasRuntime = Boolean(preview.manifest.runtime);
  if (autoSyncWrap) {
    autoSyncWrap.hidden = !hasRuntime;
  }
  if (autoSyncChk) {
    autoSyncChk.checked = hasRuntime;
  }

  const scanHost = document.getElementById("plugin-prev-security-scan");
  if (scanHost) {
    if (preview.security_scan) {
      scanHost.hidden = false;
      scanHost.replaceChildren(
        buildSecurityFindingsEl(preview.security_scan, syncInstallConfirmGate)
      );
    } else {
      scanHost.hidden = true;
      scanHost.replaceChildren();
    }
  }

  const selHost = document.getElementById("plugin-prev-selective");
  if (selHost) {
    if (preview.skills.length > 0 || preview.mcp_servers.length > 0) {
      selHost.hidden = false;
      selHost.replaceChildren(
        buildSelectiveInstallEl(
          preview.skills.map((s) => s.name),
          preview.mcp_servers.map((m) => m.server_key)
        )
      );
    } else {
      selHost.hidden = true;
      selHost.replaceChildren();
    }
  }

  syncInstallConfirmGate();
}

function openPluginSecretsModal(plugin: PluginSummary): void {
  editingSecretsPluginId = plugin.id;
  $("plugin-secrets-meta").textContent =
    `${plugin.name} v${plugin.version} — values are stored DPAPI-encrypted (secrets.dpapi) and never written to config.json.`;

  const fields = $("plugin-secrets-fields");
  fields.replaceChildren();

  const keys = Array.from(
    new Set([...plugin.required_secrets, ...plugin.configured_secrets])
  ).sort();

  if (keys.length === 0) {
    const note = document.createElement("p");
    note.className = "card-desc";
    note.textContent = "This plugin does not declare any ${SECRET:...} placeholders in mcp.json.";
    fields.appendChild(note);
  } else {
    for (const key of keys) {
      const grp = document.createElement("div");
      grp.className = "form-group";
      const inputId = `plg-edit-sec-${key}`;
      const isConfigured = plugin.configured_secrets.includes(key);
      const lbl = document.createElement("label");
      lbl.htmlFor = inputId;
      lbl.textContent = `${key} ${isConfigured ? "(Saved)" : "(Empty)"}`;
      const input = document.createElement("input");
      input.id = inputId;
      input.type = "password";
      input.className = "mono-input plugin-edit-secret-input";
      input.dataset.secretKey = key;
      input.autocomplete = "off";
      input.placeholder = isConfigured
        ? "Leave empty to keep existing value, or type __CLEAR__"
        : "Enter new secret...";
      grp.append(lbl, input);
      fields.appendChild(grp);
    }
  }

  const dialog = $("plugin-secrets-dialog") as HTMLDialogElement;
  if (!dialog.open) {
    dialog.showModal();
  }
}

function updateExtrasEstimateText(extras: PluginRuntimeExtra[]): void {
  const selected: string[] = [];
  document
    .querySelectorAll<HTMLInputElement>("#plugin-extras-list .plugin-extra-checkbox")
    .forEach((chk) => {
      if (chk.checked && chk.dataset.extraId) {
        selected.push(chk.dataset.extraId);
      }
    });
  const totalMb = estimateSelectedExtrasMb(extras, selected);
  $("plugin-extras-est").textContent =
    selected.length === 0
      ? "Core Lite runtime only (0 extra packages selected)."
      : `Selected ${selected.length} extra(s) (~${totalMb.toLocaleString("en-US")} MB est. download).`;
}

function formatDiskSummaryLine(usage: PluginDiskUsage): string {
  return `Disk Usage — Runtime: ${formatBytesCompact(usage.runtime_bytes)} · Cache: ${formatBytesCompact(usage.cache_bytes)} · Total: ${formatBytesCompact(usage.total_bytes)}`;
}

function openPluginExtrasModal(plugin: PluginSummary): void {
  editingExtrasPlugin = plugin;
  $("plugin-extras-meta").textContent =
    `${plugin.name} v${plugin.version} — isolated under plugin-runtimes/${plugin.id}/ and plugin-caches/${plugin.id}/.`;

  const cached = diskUsageCache.get(plugin.id) ?? {
    runtime_bytes: plugin.runtime_bytes ?? 0,
    cache_bytes: plugin.cache_bytes ?? 0,
    total_bytes: plugin.total_disk_bytes ?? 0,
  };
  const diskSummaryEl = $("plugin-extras-disk-summary");
  diskSummaryEl.textContent = formatDiskSummaryLine(cached);

  void invoke<PluginDiskUsage>("get_plugin_disk_usage", { pluginId: plugin.id })
    .then((fresh) => {
      diskUsageCache.set(plugin.id, fresh);
      if (editingExtrasPlugin?.id === plugin.id) {
        diskSummaryEl.textContent = formatDiskSummaryLine(fresh);
      }
    })
    .catch(() => {
      // keep existing cached summary
    });

  const listEl = $("plugin-extras-list");
  listEl.replaceChildren();
  const extras = plugin.runtime_extras ?? [];
  const enabledSet = new Set(plugin.enabled_extras ?? []);

  if (extras.length === 0) {
    const emptyNote = document.createElement("p");
    emptyNote.className = "card-desc";
    emptyNote.textContent =
      "This plugin does not declare optional extras; Sync Runtime provisions its core isolated environment.";
    listEl.appendChild(emptyNote);
  } else {
    for (const ex of extras) {
      const row = document.createElement("label");
      const inputId = `plg-extra-${ex.id}`;
      row.className = "plugin-extra-row";
      row.htmlFor = inputId;

      const info = document.createElement("span");
      info.className = "plugin-extra-info";

      const chk = document.createElement("input");
      chk.id = inputId;
      chk.type = "checkbox";
      chk.className = "plugin-extra-checkbox";
      chk.dataset.extraId = ex.id;
      chk.checked = enabledSet.has(ex.id);
      chk.addEventListener("change", () => {
        updateExtrasEstimateText(extras);
      });

      const lblText = document.createElement("span");
      lblText.textContent = `${ex.label} (${ex.id})`;
      info.append(chk, lblText);

      const sizeSpan = document.createElement("span");
      sizeSpan.className = "plugin-extra-size";
      sizeSpan.textContent = `~${ex.est_mb.toLocaleString("en-US")} MB`;

      row.append(info, sizeSpan);
      listEl.appendChild(row);
    }
  }

  updateExtrasEstimateText(extras);

  const dialog = $("plugin-extras-dialog") as HTMLDialogElement;
  if (!dialog.open) {
    dialog.showModal();
  }
}

async function openSkillInspector(name: string): Promise<void> {
  try {
    const detail = await invoke<SkillDetail>("get_skill_detail", { name });
    const s = detail.summary;
    $("skill-detail-title").textContent = `Skill: ${s.name}`;
    $("skill-detail-meta").textContent =
      `${s.source_label} · ~${s.catalog_tokens_est} tok catalog / ~${s.body_tokens_est} tok full · ${s.dir_path}`;

    const resWrap = $("skill-detail-resources");
    resWrap.replaceChildren();

    const makePill = (txt: string, cls = "badge badge-muted"): HTMLElement => {
      const span = document.createElement("span");
      span.className = cls;
      span.textContent = txt;
      return span;
    };

    resWrap.appendChild(makePill(s.scope.toUpperCase(), "skill-scope-badge"));
    if (s.parse_error) {
      resWrap.appendChild(makePill(`Parse Error: ${s.parse_error}`, "badge badge-warn"));
    }
    if (s.allowed_tools.length > 0) {
      resWrap.appendChild(makePill(`Allowed: ${s.allowed_tools.join(", ")}`));
    }
    for (const rel of s.resource_files) {
      resWrap.appendChild(makePill(`res: ${rel}`));
    }

    const mdHost = $("skill-detail-md");
    const contentToRender = detail.body_md.trim() ? detail.body_md : detail.raw_md;
    renderMarkdownInto(mdHost, contentToRender || "(SKILL.md is empty)");

    const dialog = $("skill-detail-dialog") as HTMLDialogElement;
    if (!dialog.open) {
      dialog.showModal();
    }
  } catch (err) {
    setToast(`Failed to load skill details: ${String(err)}`, "warn");
  }
}

function renderPluginsTable(
  plugins: PluginSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  const tbody = $("plugins-body") as HTMLTableSectionElement;
  tbody.replaceChildren();

  if (plugins.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 5;
    td.className = "traffic-empty";
    td.textContent = "No Agent Plugins installed yet.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  for (const plg of plugins) {
    const tr = document.createElement("tr");

    const tdName = document.createElement("td");
    tdName.dataset.label = "Plugin";
    const titleRow = document.createElement("div");
    titleRow.className = "plugin-title-row";
    const title = document.createElement("span");
    title.className = "client-name cell-truncate";
    title.title = `${plg.name} v${plg.version}`;
    title.textContent = plg.name;
    const ver = document.createElement("span");
    ver.className = "plugin-version-tag";
    ver.textContent = `v${plg.version}`;
    titleRow.append(title, ver);

    const srcKind = formatPluginSourceTag(plg.source);
    if (srcKind) {
      const sep = document.createElement("span");
      sep.className = "plugin-title-sep";
      sep.setAttribute("aria-hidden", "true");
      sep.textContent = "·";
      const srcTag = document.createElement("span");
      srcTag.className = "plugin-source-tag";
      srcTag.title = plg.source;
      srcTag.textContent = srcKind;
      titleRow.append(sep, srcTag);
    }

    const desc = document.createElement("div");
    desc.className = "client-sub cell-truncate";
    desc.title = plg.description || plg.id;
    desc.textContent = plg.description || plg.id;
    tdName.append(titleRow, desc);

    const tdAssets = document.createElement("td");
    tdAssets.dataset.label = "Assets & Runtime";
    tdAssets.className = "mono-cell";
    const assetsText = document.createElement("div");
    assetsText.textContent = `${plg.mcp_servers_count} MCP · ${plg.skills_count} Skill`;
    tdAssets.appendChild(assetsText);

    if (plg.runtime_kind) {
      const rtMeta = document.createElement("div");
      rtMeta.className = "plugin-runtime-inline";

      const rtInfo = formatRuntimeStatusBadge(plg.runtime_status);
      const rtStatusKey = (plg.runtime_status ?? "").trim().toLowerCase();
      const rtState = document.createElement("span");
      rtState.className = `plugin-runtime-state is-${rtStatusKey || "idle"}`;
      rtState.textContent = rtInfo.label === "Runtime Ready" ? "Ready" : rtInfo.label;

      const initialUsage: PluginDiskUsage =
        (plg.total_disk_bytes ?? 0) > 0
          ? {
              runtime_bytes: plg.runtime_bytes ?? 0,
              cache_bytes: plg.cache_bytes ?? 0,
              total_bytes: plg.total_disk_bytes ?? 0,
            }
          : diskUsageCache.get(plg.id) ?? {
              runtime_bytes: plg.runtime_bytes ?? 0,
              cache_bytes: plg.cache_bytes ?? 0,
              total_bytes: plg.total_disk_bytes ?? 0,
            };
      if ((plg.total_disk_bytes ?? 0) > 0) {
        diskUsageCache.set(plg.id, initialUsage);
      }
      const rtSep = document.createElement("span");
      rtSep.className = "plugin-runtime-sep";
      rtSep.setAttribute("aria-hidden", "true");
      rtSep.textContent = "·";

      const diskLabel = document.createElement("span");
      diskLabel.className = "plugin-disk-inline";
      diskLabel.textContent = formatBytesCompact(initialUsage.total_bytes);
      diskLabel.title = `Runtime: ${formatBytesCompact(initialUsage.runtime_bytes)} · Cache: ${formatBytesCompact(initialUsage.cache_bytes)}`;

      if (!diskUsageCache.has(plg.id) && !diskUsagePending.has(plg.id)) {
        diskUsagePending.add(plg.id);
        void invoke<PluginDiskUsage>("get_plugin_disk_usage", { pluginId: plg.id })
          .then((usage) => {
            diskUsageCache.set(plg.id, usage);
            diskLabel.textContent = formatBytesCompact(usage.total_bytes);
            diskLabel.title = `Runtime: ${formatBytesCompact(usage.runtime_bytes)} · Cache: ${formatBytesCompact(usage.cache_bytes)}`;
          })
          .catch(() => {
            // keep initial disk summary if backend probe fails
          })
          .finally(() => {
            diskUsagePending.delete(plg.id);
          });
      }

      rtMeta.append(rtState, rtSep, diskLabel);
      tdAssets.appendChild(rtMeta);
    }

    const tdSecrets = document.createElement("td");
    tdSecrets.dataset.label = "Secrets";
    if (plg.missing_secrets.length > 0) {
      const secBtnInline = document.createElement("button");
      secBtnInline.type = "button";
      secBtnInline.className = "hub-secret-pill is-missing";
      secBtnInline.textContent = `Missing ${plg.missing_secrets.length}`;
      secBtnInline.title = `Missing: ${plg.missing_secrets.join(", ")} — click to configure`;
      secBtnInline.addEventListener("click", () => {
        openPluginSecretsModal(plg);
      });
      tdSecrets.appendChild(secBtnInline);
    } else if (plg.required_secrets.length > 0) {
      const secBadge = document.createElement("span");
      secBadge.className = "hub-secret-pill is-ok";
      secBadge.textContent = `${plg.configured_secrets.length} DPAPI OK`;
      tdSecrets.appendChild(secBadge);
    } else {
      const secBadge = document.createElement("span");
      secBadge.className = "hub-secret-pill is-none";
      secBadge.textContent = "None";
      tdSecrets.appendChild(secBadge);
    }

    const tdStatus = document.createElement("td");
    tdStatus.dataset.label = "Status";
    const statusWrap = document.createElement("div");
    statusWrap.className = "plugin-status-stack";
    const stDot = document.createElement("span");
    stDot.className = `hub-status-pill ${plg.enabled ? "is-online" : "is-idle"}`;
    stDot.textContent = plg.enabled ? "Enabled" : "Disabled";
    statusWrap.appendChild(stDot);
    if (
      plg.last_scan_severity &&
      (plg.last_scan_severity === "medium" ||
        plg.last_scan_severity === "high" ||
        plg.last_scan_severity === "critical")
    ) {
      statusWrap.appendChild(buildSecurityBadgeEl(plg.last_scan_severity));
    }
    tdStatus.appendChild(statusWrap);

    const tdAct = document.createElement("td");
    tdAct.dataset.label = "Action";
    const actWrap = document.createElement("div");
    actWrap.className = "hub-actions-wrap plugin-actions-row";

    const needsSetup =
      Boolean(plg.runtime_kind) &&
      (plg.runtime_status === "not_provisioned" || plg.runtime_status === "error");

    if (needsSetup) {
      const setupBtn = document.createElement("button");
      setupBtn.type = "button";
      setupBtn.className = "btn btn-primary btn-xs";
      setupBtn.textContent = plg.runtime_status === "error" ? "Retry Setup" : "Setup Runtime";
      setupBtn.setAttribute("aria-label", `Setup runtime for plugin ${plg.name}`);
      setupBtn.addEventListener("click", async () => {
        setupBtn.disabled = true;
        setupBtn.textContent = "Starting...";
        try {
          await startPluginRuntimeSetup(
            plg.id,
            plg.name,
            plg.enabled_extras ?? [],
            onSnapshot
          );
        } catch (err) {
          setToast(`Failed to sync plugin runtime: ${String(err)}`, "warn");
          setupBtn.disabled = false;
          setupBtn.textContent = plg.runtime_status === "error" ? "Retry Setup" : "Setup Runtime";
        }
      });
      actWrap.appendChild(setupBtn);
    } else if (plg.has_ui && plg.enabled) {
      const openAppBtn = document.createElement("button");
      openAppBtn.type = "button";
      openAppBtn.className = "btn btn-primary btn-xs";
      openAppBtn.textContent = "Open App";
      const appTitle = plg.ui_title ?? plg.pack_display_name ?? plg.name;
      openAppBtn.setAttribute("aria-label", `Open ${appTitle} app`);
      openAppBtn.addEventListener("click", () => {
        const evt = new CustomEvent("airlock:open-pack-app", {
          detail: {
            pluginId: plg.id,
            packId: plg.pack_id ?? null,
            title: appTitle,
          },
          cancelable: true,
        });
        const unhandled = window.dispatchEvent(evt);
        if (unhandled) {
          setToast(`App '${appTitle}' will open inside AirLock once Phase 3 Micro-UI Host is active.`);
        }
      });
      actWrap.appendChild(openAppBtn);
    }

    const enableSwitch = document.createElement("input");
    enableSwitch.type = "checkbox";
    enableSwitch.className = "tactile-switch";
    enableSwitch.checked = plg.enabled;
    enableSwitch.title = plg.enabled ? `Disable ${plg.name}` : `Enable ${plg.name}`;
    enableSwitch.setAttribute(
      "aria-label",
      `${plg.enabled ? "Disable" : "Enable"} plugin ${plg.name}`
    );
    enableSwitch.addEventListener("change", async () => {
      const nextEnabled = enableSwitch.checked;
      try {
        const next = await invoke<DashboardSnapshot>("toggle_plugin", {
          pluginId: plg.id,
          enabled: nextEnabled,
        });
        onSnapshot(next);
        setToast(`Plugin '${plg.name}' ${nextEnabled ? "enabled" : "disabled"}.`);
      } catch (err) {
        enableSwitch.checked = !nextEnabled;
        setToast(`Failed to toggle plugin: ${String(err)}`, "warn");
      }
    });
    actWrap.appendChild(enableSwitch);

    const overflowDetails = document.createElement("details");
    overflowDetails.className = "plugin-overflow-menu";
    const overflowSummary = document.createElement("summary");
    overflowSummary.className = "btn btn-secondary btn-xs plugin-overflow-trigger";
    overflowSummary.textContent = "⋯";
    overflowSummary.title = `More actions for ${plg.name}`;
    overflowSummary.setAttribute("aria-label", `More actions for plugin ${plg.name}`);
    overflowDetails.appendChild(overflowSummary);

    const overflowPopover = document.createElement("div");
    overflowPopover.className = "plugin-overflow-popover";
    overflowPopover.setAttribute("role", "menu");

    if (plg.has_ui && plg.enabled && needsSetup) {
      const openAppBtn = document.createElement("button");
      openAppBtn.type = "button";
      openAppBtn.className = "plugin-overflow-item";
      openAppBtn.textContent = "Open App";
      const appTitle = plg.ui_title ?? plg.pack_display_name ?? plg.name;
      openAppBtn.setAttribute("aria-label", `Open ${appTitle} app`);
      openAppBtn.addEventListener("click", () => {
        overflowDetails.open = false;
        const evt = new CustomEvent("airlock:open-pack-app", {
          detail: {
            pluginId: plg.id,
            packId: plg.pack_id ?? null,
            title: appTitle,
          },
          cancelable: true,
        });
        const unhandled = window.dispatchEvent(evt);
        if (unhandled) {
          setToast(`App '${appTitle}' will open inside AirLock once Phase 3 Micro-UI Host is active.`);
        }
      });
      overflowPopover.appendChild(openAppBtn);
    }

    if (plg.required_secrets.length > 0 || plg.configured_secrets.length > 0) {
      const secBtn = document.createElement("button");
      secBtn.type = "button";
      secBtn.className = "plugin-overflow-item";
      secBtn.textContent = "Secrets";
      secBtn.setAttribute("aria-label", `Configure secrets for plugin ${plg.name}`);
      secBtn.addEventListener("click", () => {
        overflowDetails.open = false;
        openPluginSecretsModal(plg);
      });
      overflowPopover.appendChild(secBtn);
    }

    if (plg.runtime_kind) {
      const extrasBtn = document.createElement("button");
      extrasBtn.type = "button";
      extrasBtn.className = "plugin-overflow-item";
      extrasBtn.textContent = "Extras";
      extrasBtn.setAttribute("aria-label", `Configure runtime extras for plugin ${plg.name}`);
      extrasBtn.addEventListener("click", () => {
        overflowDetails.open = false;
        openPluginExtrasModal(plg);
      });
      overflowPopover.appendChild(extrasBtn);

      const purgeBtn = document.createElement("button");
      purgeBtn.type = "button";
      purgeBtn.className = "plugin-overflow-item";
      const isPurgeArmed = armedPurgeId === plg.id;
      purgeBtn.textContent = isPurgeArmed ? "Confirm Purge?" : "Purge Runtime";
      purgeBtn.setAttribute(
        "aria-label",
        isPurgeArmed
          ? `Confirm purge runtime for plugin ${plg.name}`
          : `Purge runtime for plugin ${plg.name}`
      );
      purgeBtn.addEventListener("click", async () => {
        if (armedPurgeId !== plg.id) {
          armedPurgeId = plg.id;
          purgeBtn.textContent = "Confirm Purge?";
          purgeBtn.setAttribute("aria-label", `Confirm purge runtime for plugin ${plg.name}`);
          if (armedPurgeTimer !== null) {
            window.clearTimeout(armedPurgeTimer);
          }
          armedPurgeTimer = window.setTimeout(() => {
            armedPurgeId = null;
            purgeBtn.textContent = "Purge Runtime";
            purgeBtn.setAttribute("aria-label", `Purge runtime for plugin ${plg.name}`);
          }, 4000);
          return;
        }
        armedPurgeId = null;
        if (armedPurgeTimer !== null) {
          window.clearTimeout(armedPurgeTimer);
          armedPurgeTimer = null;
        }
        overflowDetails.open = false;
        try {
          const next = await invoke<DashboardSnapshot>("purge_plugin_runtime", {
            pluginId: plg.id,
            includeCaches: true,
          });
          diskUsageCache.set(plg.id, { runtime_bytes: 0, cache_bytes: 0, total_bytes: 0 });
          onSnapshot(next);
          setToast(`Purged isolated runtime & caches for '${plg.name}'.`);
        } catch (err) {
          setToast(`Runtime purge failed: ${String(err)}`, "warn");
        }
      });
      overflowPopover.appendChild(purgeBtn);
    }

    const docBtn = document.createElement("button");
    docBtn.type = "button";
    docBtn.className = "plugin-overflow-item";
    docBtn.textContent = "Run Doctor";
    docBtn.setAttribute("aria-label", `Run doctor diagnostics for plugin ${plg.name}`);
    docBtn.addEventListener("click", () => {
      overflowDetails.open = false;
      void runPluginDoctorUi(plg.id, cachedGetSnap ?? undefined);
    });
    overflowPopover.appendChild(docBtn);

    const secScanBtn = document.createElement("button");
    secScanBtn.type = "button";
    secScanBtn.className = "plugin-overflow-item";
    secScanBtn.textContent = "Security Scan";
    secScanBtn.setAttribute("aria-label", `Run security scan for plugin ${plg.name}`);
    secScanBtn.addEventListener("click", () => {
      overflowDetails.open = false;
      void runSecurityScanUi(plg.id);
    });
    overflowPopover.appendChild(secScanBtn);

    if (formatPluginSourceTag(plg.source) === "git") {
      const updBtn = document.createElement("button");
      updBtn.type = "button";
      updBtn.className = "plugin-overflow-item";
      updBtn.textContent = "Check Updates";
      updBtn.setAttribute("aria-label", `Check upstream updates for plugin ${plg.name}`);
      updBtn.addEventListener("click", () => {
        overflowDetails.open = false;
        void runPluginUpdatePreviewUi(plg.id);
      });
      overflowPopover.appendChild(updBtn);
    }

    const uninstBtn = document.createElement("button");
    uninstBtn.type = "button";
    uninstBtn.className = "plugin-overflow-item is-danger";
    const isArmed = armedUninstallId === plg.id;
    uninstBtn.textContent = isArmed ? "Confirm?" : "Uninstall";
    uninstBtn.setAttribute(
      "aria-label",
      isArmed ? `Confirm uninstall plugin ${plg.name}` : `Uninstall plugin ${plg.name}`
    );
    uninstBtn.addEventListener("click", async () => {
      if (armedUninstallId !== plg.id) {
        armedUninstallId = plg.id;
        uninstBtn.textContent = "Confirm?";
        uninstBtn.setAttribute("aria-label", `Confirm uninstall plugin ${plg.name}`);
        if (armedUninstallTimer !== null) {
          window.clearTimeout(armedUninstallTimer);
        }
        armedUninstallTimer = window.setTimeout(() => {
          armedUninstallId = null;
          uninstBtn.textContent = "Uninstall";
          uninstBtn.setAttribute("aria-label", `Uninstall plugin ${plg.name}`);
        }, 4000);
        return;
      }
      armedUninstallId = null;
      if (armedUninstallTimer !== null) {
        window.clearTimeout(armedUninstallTimer);
        armedUninstallTimer = null;
      }
      overflowDetails.open = false;
      try {
        const next = await invoke<DashboardSnapshot>("uninstall_plugin", {
          pluginId: plg.id,
          purgeRuntime: true,
        });
        diskUsageCache.delete(plg.id);
        onSnapshot(next);
        void loadBundledPlugins();
        setToast(`Plugin '${plg.name}' cleanly removed.`);
      } catch (err) {
        setToast(`Plugin uninstall failed: ${String(err)}`, "warn");
      }
    });
    overflowPopover.appendChild(uninstBtn);

    overflowDetails.appendChild(overflowPopover);
    actWrap.appendChild(overflowDetails);

    tdAct.appendChild(actWrap);
    tr.append(tdName, tdAssets, tdSecrets, tdStatus, tdAct);
    tbody.appendChild(tr);
  }
}

function renderSkillsTable(
  skills: SkillSummary[],
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  const query = skillSearchQuery.trim().toLowerCase();
  const scopeFiltered =
    skillFilter === "all" ? skills : skills.filter((s) => s.scope === skillFilter);
  const filtered = query
    ? scopeFiltered.filter(
        (s) =>
          s.name.toLowerCase().includes(query) ||
          s.description.toLowerCase().includes(query) ||
          s.source_label.toLowerCase().includes(query)
      )
    : scopeFiltered;

  const matchCountEl = document.getElementById("skills-match-count");
  if (matchCountEl) {
    matchCountEl.textContent =
      query || skillFilter !== "all"
        ? `${filtered.length} of ${skills.length} skills`
        : `${skills.length} skills`;
  }

  const grid = document.getElementById("skills-grid");
  if (grid) {
    grid.replaceChildren();
    if (filtered.length === 0) {
      const empty = document.createElement("div");
      empty.className = "skills-empty-state";
      empty.textContent =
        skills.length === 0
          ? "No Agent Skills (SKILL.md) discovered yet."
          : query
          ? `No skills match "${skillSearchQuery.trim()}".`
          : `No skills found in scope '${skillFilter}'.`;
      grid.appendChild(empty);
      return;
    }

    for (const sk of filtered) {
      const card = document.createElement("article");
      card.className = `skill-card${sk.enabled ? "" : " is-disabled"}${sk.parse_error ? " has-error" : ""}`;
      card.setAttribute("role", "listitem");

      const topRow = document.createElement("div");
      topRow.className = "skill-card-top";

      const titleWrap = document.createElement("div");
      titleWrap.className = "skill-card-title-wrap";

      const nameEl = document.createElement("div");
      nameEl.className = "skill-card-name cell-truncate";
      nameEl.title = sk.name;
      nameEl.textContent = sk.name;
      titleWrap.appendChild(nameEl);

      const badgeRow = document.createElement("div");
      badgeRow.className = "skill-card-badges";
      const scopeBadge = document.createElement("span");
      scopeBadge.className = `skill-scope-badge skill-scope-${sk.scope}`;
      scopeBadge.textContent = sk.source_label;
      badgeRow.appendChild(scopeBadge);
      if (sk.disable_model_invocation) {
        const manualBadge = document.createElement("span");
        manualBadge.className = "skill-scope-badge";
        manualBadge.title = "disable-model-invocation: true (load manually)";
        manualBadge.textContent = "manual";
        badgeRow.appendChild(manualBadge);
      }
      titleWrap.appendChild(badgeRow);

      const toggle = document.createElement("input");
      toggle.type = "checkbox";
      toggle.className = "tactile-switch";
      toggle.checked = sk.enabled;
      toggle.disabled = Boolean(sk.parse_error);
      toggle.setAttribute("aria-label", `Toggle skill ${sk.name}`);
      toggle.addEventListener("change", async () => {
        try {
          const next = await invoke<DashboardSnapshot>("toggle_skill_enabled", {
            name: sk.name,
            enabled: toggle.checked,
          });
          onSnapshot(next);
          setToast(`Skill '${sk.name}' ${toggle.checked ? "enabled" : "disabled"}.`);
        } catch (err) {
          toggle.checked = !toggle.checked;
          setToast(`Failed to update skill status: ${String(err)}`, "warn");
        }
      });

      topRow.append(titleWrap, toggle);

      const descEl = document.createElement("p");
      descEl.className = `skill-card-desc${sk.parse_error ? " is-error" : ""}`;
      const descText = sk.parse_error ? `Parse error: ${sk.parse_error}` : sk.description;
      descEl.title = descText;
      descEl.textContent = descText;

      const footer = document.createElement("div");
      footer.className = "skill-card-footer";

      const tokEl = document.createElement("span");
      tokEl.className = "mono-cell skill-token-meta";
      tokEl.textContent = `~${sk.catalog_tokens_est} / ~${sk.body_tokens_est} tok`;

      const inspectBtn = document.createElement("button");
      inspectBtn.type = "button";
      inspectBtn.className = "btn btn-secondary btn-xs";
      inspectBtn.textContent = "Inspect SKILL.md";
      inspectBtn.setAttribute("aria-label", `Inspect skill ${sk.name}`);
      inspectBtn.addEventListener("click", () => {
        void openSkillInspector(sk.name);
      });

      footer.append(tokEl, inspectBtn);
      card.append(topRow, descEl, footer);
      grid.appendChild(card);
    }
  }
}

export async function refreshSkillDrafts(
  onSnapshot?: (snap: DashboardSnapshot) => void
): Promise<void> {
  const section = document.getElementById("skill-drafts-section");
  const list = document.getElementById("skill-drafts-list");
  const countEl = document.getElementById("skill-drafts-count");
  if (!section || !list || !countEl) return;

  try {
    const drafts = await invoke<SkillDraftRecord[]>("list_skill_drafts", {
      workspaceId: null,
      status: null,
    });
    const pending = drafts.filter((d) => d.status !== "approved" && d.status !== "rejected");
    countEl.textContent = String(pending.length);
    list.replaceChildren();
    if (pending.length === 0) {
      section.hidden = true;
      return;
    }
    section.hidden = false;

    const applySnapshot = onSnapshot ?? cachedOnSnapshot;
    const handleApprove = async (
      draft: SkillDraftRecord,
      targetScope: "workspace" | "global",
      btn: HTMLButtonElement
    ): Promise<void> => {
      btn.disabled = true;
      try {
        const path = await invoke<string>("approve_skill_draft", {
          id: draft.id,
          targetScope,
        });
        setToast(`Skill draft '${draft.slug}' approved (${path}).`);
        const snap = await invoke<DashboardSnapshot>("get_dashboard_state").catch(() => null);
        if (snap && applySnapshot) applySnapshot(snap);
        await refreshSkillDrafts(applySnapshot ?? undefined);
      } catch (err) {
        btn.disabled = false;
        setToast(`Failed to approve skill draft: ${String(err)}`, "warn");
      }
    };

    for (const draft of pending) {
      const card = document.createElement("article");
      card.className = "skill-draft-card";
      card.setAttribute("role", "listitem");
      card.dataset.draftId = draft.id;

      const top = document.createElement("div");
      top.className = "skill-draft-top";
      const titleGroup = document.createElement("div");
      titleGroup.className = "plugin-diag-title-group";
      const title = document.createElement("strong");
      title.textContent = draft.title || draft.slug;
      const slugCode = document.createElement("code");
      slugCode.className = "mono-inline";
      slugCode.textContent = draft.slug;
      const statusBadge = document.createElement("span");
      statusBadge.className = "badge badge-muted";
      statusBadge.textContent = draft.status;
      titleGroup.append(
        title,
        slugCode,
        buildSecurityBadgeEl((draft.scan_severity || "info") as ScanSeverity),
        statusBadge
      );
      top.appendChild(titleGroup);

      const meta = document.createElement("div");
      meta.className = "skill-draft-meta mono-muted";
      meta.textContent = `${draft.source_memory_ids.length} memories · ${draft.verification_ids.length} checks · ${draft.created_at}`;

      const actions = document.createElement("div");
      actions.className = "skill-draft-actions btn-row";
      const isBlocked =
        draft.status.toLowerCase() === "quarantined" ||
        draft.scan_severity.toLowerCase() === "critical";

      const approveWsBtn = document.createElement("button");
      approveWsBtn.type = "button";
      approveWsBtn.className = "btn btn-primary btn-xs";
      approveWsBtn.textContent = "Approve (Workspace)";
      approveWsBtn.disabled = isBlocked;
      approveWsBtn.addEventListener("click", () => {
        void handleApprove(draft, "workspace", approveWsBtn);
      });

      const approveGlobalBtn = document.createElement("button");
      approveGlobalBtn.type = "button";
      approveGlobalBtn.className = "btn btn-secondary btn-xs";
      approveGlobalBtn.textContent = "Approve (Global)";
      approveGlobalBtn.disabled = isBlocked;
      approveGlobalBtn.addEventListener("click", () => {
        void handleApprove(draft, "global", approveGlobalBtn);
      });

      const rejectBtn = document.createElement("button");
      rejectBtn.type = "button";
      rejectBtn.className = "btn btn-secondary btn-xs";
      rejectBtn.textContent = "Reject";
      rejectBtn.addEventListener("click", async () => {
        rejectBtn.disabled = true;
        try {
          await invoke<SkillDraftRecord>("reject_skill_draft", { id: draft.id });
          setToast(`Skill draft '${draft.slug}' rejected.`);
          await refreshSkillDrafts(applySnapshot ?? undefined);
        } catch (err) {
          rejectBtn.disabled = false;
          setToast(`Failed to reject skill draft: ${String(err)}`, "warn");
        }
      });

      actions.append(approveWsBtn, approveGlobalBtn, rejectBtn);
      card.append(top, meta, actions);
      list.appendChild(card);
    }
  } catch {
    // non-fatal if skill drafts DB is unavailable in partial environments
  }
}

export function renderPluginsView(
  snap: DashboardSnapshot,
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  cachedOnSnapshot = onSnapshot;
  const pluginsCount = document.getElementById("hub-plugins-count");
  if (pluginsCount) pluginsCount.textContent = String((snap.plugins ?? []).length);
  const skillsCount = document.getElementById("hub-skills-count");
  if (skillsCount) skillsCount.textContent = String((snap.skills ?? []).length);

  renderPluginsTable(snap.plugins ?? [], onSnapshot);
  renderBundledPacksUi(snap.plugins ?? []);
  renderSkillsTable(snap.skills ?? [], onSnapshot);

  const extDirsEl = document.getElementById("skills-external-dirs") as HTMLTextAreaElement | null;
  if (extDirsEl && document.activeElement !== extDirsEl) {
    extDirsEl.value = (snap.external_skill_dirs ?? []).join("\n");
  }
  const trustChk = document.getElementById("chk-require-ws-skill-trust") as HTMLInputElement | null;
  if (trustChk) {
    trustChk.checked = Boolean(snap.require_workspace_skill_trust);
  }
}

export function initPluginsView(
  getSnap: () => DashboardSnapshot | null,
  onSnapshot: (snap: DashboardSnapshot) => void
): void {
  cachedGetSnap = getSnap;
  cachedOnSnapshot = onSnapshot;
  const installDialog = $("install-plugin-dialog") as HTMLDialogElement;
  const secretsDialog = $("plugin-secrets-dialog") as HTMLDialogElement;
  const extrasDialog = $("plugin-extras-dialog") as HTMLDialogElement;
  const detailDialog = $("skill-detail-dialog") as HTMLDialogElement;
  const createDialog = $("create-skill-dialog") as HTMLDialogElement;

  setupDialogLightDismiss(detailDialog);

  installDialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    void releaseActiveStaging();
    void closeTopLayer(installDialog);
  });

  secretsDialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    editingSecretsPluginId = null;
    void closeTopLayer(secretsDialog);
  });

  extrasDialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    editingExtrasPlugin = null;
    void closeTopLayer(extrasDialog);
  });

  createDialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    void closeTopLayer(createDialog);
  });

  $("btn-install-plugin").addEventListener("click", () => openInstallPluginModal());
  $("btn-plg-src-local").addEventListener("click", () => setSourceMode("local"));
  $("btn-plg-src-git").addEventListener("click", () => setSourceMode("git"));

  $("btn-browse-plugin-dir").addEventListener("click", async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "Select Agent Plugin Folder (plugin.json / mcp.json / skills)",
    });
    if (typeof selected === "string" && selected) {
      ($("plugin-local-path") as HTMLInputElement).value = selected;
    }
  });

  $("btn-plg-back").addEventListener("click", () => {
    void releaseActiveStaging();
    setInstallStep(1);
  });

  $("btn-plg-cancel").addEventListener("click", async () => {
    await releaseActiveStaging();
    await closeTopLayer(installDialog);
  });

  $("btn-plg-inspect").addEventListener("click", () => {
    void inspectAndOpenStep2();
  });

  $("btn-plg-confirm").addEventListener("click", async () => {
    if (!activePreview) return;
    const previewSnapshot = activePreview;
    const secHost = $("plugin-prev-security-scan");
    const gateState = isInstallBlockedBySecurityGate(previewSnapshot.security_scan, secHost);
    if (gateState.blocked) {
      setToast("Review and confirm the security findings gate before installing.", "warn");
      return;
    }

    const stagingId = previewSnapshot.staging_id;
    const enableImmediately = ($("plugin-enable-immediately") as HTMLInputElement).checked;
    const autoSyncChk = document.getElementById("plugin-auto-sync-runtime") as HTMLInputElement | null;
    const autoSyncRuntime = autoSyncChk ? autoSyncChk.checked : true;
    const secrets: Record<string, string> = {};
    document
      .querySelectorAll<HTMLInputElement>("#plugin-prev-secrets-inputs .plugin-secret-input")
      .forEach((input) => {
        const key = input.dataset.secretKey;
        if (key && input.value.trim()) {
          secrets[key] = input.value.trim();
        }
      });

    const selectedSkills =
      previewSnapshot.skills.length > 0
        ? Array.from(
            document.querySelectorAll<HTMLInputElement>(
              '#plugin-prev-selective input[type="checkbox"][data-select-skill]'
            )
          )
            .filter((chk) => chk.checked)
            .map((chk) => chk.dataset.selectSkill!)
        : null;
    const selectedMcpServers =
      previewSnapshot.mcp_servers.length > 0
        ? Array.from(
            document.querySelectorAll<HTMLInputElement>(
              '#plugin-prev-selective input[type="checkbox"][data-select-mcp]'
            )
          )
            .filter((chk) => chk.checked)
            .map((chk) => chk.dataset.selectMcp!)
        : null;

    const confirmBtn = $("btn-plg-confirm") as HTMLButtonElement;
    confirmBtn.disabled = true;
    confirmBtn.textContent = "Installing...";
    try {
      const next = await invoke<DashboardSnapshot>("confirm_install_plugin", {
        stagingId,
        enableImmediately,
        secrets,
        selectedSkills,
        selectedMcpServers,
        allowCriticalOverride: gateState.allowCriticalOverride,
        autoSyncRuntime,
      });
      activePreview = null;
      await closeTopLayer(installDialog);
      onSnapshot(next);
      void loadBundledPlugins();
      if (autoSyncRuntime && Boolean(previewSnapshot.manifest.runtime) && enableImmediately) {
        setToast("Plugin installed! Auto-setting up isolated runtime in background...");
      } else {
        setToast("Agent Plugin installed & verified.");
      }
    } catch (err) {
      setToast(`Plugin installation failed: ${String(err)}`, "warn");
    } finally {
      confirmBtn.disabled = false;
      confirmBtn.textContent = "Trust & Install";
    }
  });

  $("btn-cancel-plugin-secrets").addEventListener("click", async () => {
    editingSecretsPluginId = null;
    await closeTopLayer(secretsDialog);
  });

  $("btn-cancel-plugin-extras").addEventListener("click", async () => {
    editingExtrasPlugin = null;
    await closeTopLayer(extrasDialog);
  });

  $("plugin-extras-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const targetPlugin = editingExtrasPlugin;
    if (!targetPlugin) return;
    const extras: string[] = [];
    document
      .querySelectorAll<HTMLInputElement>("#plugin-extras-list .plugin-extra-checkbox")
      .forEach((chk) => {
        if (chk.checked && chk.dataset.extraId) {
          extras.push(chk.dataset.extraId);
        }
      });
    const applyBtn = $("btn-apply-plugin-extras") as HTMLButtonElement;
    applyBtn.disabled = true;
    applyBtn.textContent = "Starting...";
    try {
      editingExtrasPlugin = null;
      await closeTopLayer(extrasDialog);
      await startPluginRuntimeSetup(targetPlugin.id, targetPlugin.name, extras, onSnapshot);
    } catch (err) {
      setToast(`Failed to sync plugin runtime: ${String(err)}`, "warn");
    } finally {
      applyBtn.disabled = false;
      applyBtn.textContent = "Sync Runtime";
    }
  });

  $("plugin-secrets-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if (!editingSecretsPluginId) return;
    const secrets: Record<string, string> = {};
    document
      .querySelectorAll<HTMLInputElement>("#plugin-secrets-fields .plugin-edit-secret-input")
      .forEach((input) => {
        const key = input.dataset.secretKey;
        if (key && input.value.trim()) {
          secrets[key] = input.value.trim();
        }
      });
    try {
      const next = await invoke<DashboardSnapshot>("update_plugin_secrets", {
        pluginId: editingSecretsPluginId,
        secrets,
      });
      editingSecretsPluginId = null;
      await closeTopLayer(secretsDialog);
      onSnapshot(next);
      setToast("Plugin secrets saved in DPAPI Vault.");
    } catch (err) {
      setToast(`Failed to save secrets: ${String(err)}`, "warn");
    }
  });

  $("btn-close-skill-detail").addEventListener("click", () => {
    void closeTopLayer(detailDialog);
  });

  document.querySelectorAll<HTMLButtonElement>(".skill-filter-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      const targetFilter = (btn.dataset.skillFilter as SkillFilter | undefined) ?? "all";
      skillFilter = targetFilter;
      document.querySelectorAll<HTMLButtonElement>(".skill-filter-btn").forEach((b) => {
        const active = b === btn;
        b.classList.toggle("active", active);
        b.setAttribute("aria-pressed", active ? "true" : "false");
      });
      const snap = getSnap();
      if (snap) {
        renderSkillsTable(snap.skills ?? [], onSnapshot);
      }
    });
  });

  const skillSearchEl = document.getElementById("skills-search-input") as HTMLInputElement | null;
  if (skillSearchEl) {
    skillSearchEl.addEventListener("input", () => {
      skillSearchQuery = skillSearchEl.value;
      const snap = getSnap();
      if (snap) {
        renderSkillsTable(snap.skills ?? [], onSnapshot);
      }
    });
  }

  document.addEventListener("click", (event) => {
    const target = event.target as Node | null;
    document.querySelectorAll<HTMLDetailsElement>(".plugin-overflow-menu[open]").forEach((menu) => {
      if (!target || !menu.contains(target)) {
        menu.open = false;
      }
    });
  });

  document.getElementById("btn-run-plugin-doctor")?.addEventListener("click", () => {
    void runPluginDoctorUi(null, getSnap);
  });

  document.getElementById("btn-scan-plugins-security")?.addEventListener("click", () => {
    void runSecurityScanUi(null);
  });

  document.getElementById("btn-refresh-skill-drafts")?.addEventListener("click", () => {
    void refreshSkillDrafts(onSnapshot);
  });

  $("btn-rescan-skills").addEventListener("click", async () => {
    try {
      const next = await invoke<DashboardSnapshot>("rescan_skills");
      onSnapshot(next);
      void refreshSkillDrafts(onSnapshot);
      setToast(`Skills rescanned (${next.skills.length} skills detected).`);
    } catch (err) {
      setToast(`Skill rescan failed: ${String(err)}`, "warn");
    }
  });

  $("btn-save-skill-settings").addEventListener("click", async () => {
    const extDirsEl = $("skills-external-dirs") as HTMLTextAreaElement;
    const trustChk = $("chk-require-ws-skill-trust") as HTMLInputElement;
    const externalSkillDirs = extDirsEl.value
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean);
    try {
      const next = await invoke<DashboardSnapshot>("update_skill_discovery_settings", {
        externalSkillDirs,
        requireWorkspaceSkillTrust: trustChk.checked,
      });
      onSnapshot(next);
      setToast(`Skills settings saved (${next.skills.length} active skills).`);
    } catch (err) {
      setToast(`Failed to save Skills settings: ${String(err)}`, "warn");
    }
  });

  $("btn-trust-ws-skills").addEventListener("click", async () => {
    try {
      const next = await invoke<DashboardSnapshot>("trust_all_workspace_skills");
      onSnapshot(next);
      setToast(`Current workspace skills trusted (${next.skills.length} active skills).`);
    } catch (err) {
      setToast(`Failed to trust workspace skills: ${String(err)}`, "warn");
    }
  });

  $("btn-new-skill").addEventListener("click", () => openCreateSkillModal());

  $("btn-cancel-create-skill").addEventListener("click", () => {
    void closeTopLayer(createDialog);
  });

  $("create-skill-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = ($("new-skill-name") as HTMLInputElement).value.trim();
    const description = ($("new-skill-desc") as HTMLInputElement).value.trim();
    const bodyMd = ($("new-skill-body") as HTMLTextAreaElement).value;
    try {
      const next = await invoke<DashboardSnapshot>("create_global_skill", {
        name,
        description,
        bodyMd,
      });
      await closeTopLayer(createDialog);
      onSnapshot(next);
      setToast(`Global skill '${name}' created.`);
    } catch (err) {
      setToast(`Failed to create skill: ${String(err)}`, "warn");
    }
  });

  void loadBundledPlugins();
  void refreshSkillDrafts(onSnapshot);
}
