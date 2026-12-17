import { escapeHtml } from "../dom";
import type {
  PluginDoctorCategory,
  PluginDoctorIssue,
  PluginDoctorReport,
  PluginUpdatePreview,
  ScanSeverity,
  SecurityFinding,
  SecurityScanReport,
} from "../types";

const SEVERITY_RANK: Record<ScanSeverity, number> = {
  info: 0,
  low: 1,
  medium: 2,
  high: 3,
  critical: 4,
};

interface DoctorCheckDef {
  category: PluginDoctorCategory;
  label: string;
}

const DOCTOR_CHECKLIST: readonly DoctorCheckDef[] = [
  { category: "file_drift", label: "File Drift" },
  { category: "missing_binary", label: "PATH Binaries" },
  { category: "missing_secret", label: "Secrets" },
  { category: "name_collision", label: "Collisions" },
  { category: "security_rescan", label: "Security Re-Scan" },
];

function normalizeSeverity(severity?: ScanSeverity | string | null): ScanSeverity {
  if (!severity) return "info";
  const key = severity.toLowerCase();
  if (key === "low" || key === "medium" || key === "high" || key === "critical") {
    return key;
  }
  return "info";
}

function severityRank(severity?: ScanSeverity | string | null): number {
  return SEVERITY_RANK[normalizeSeverity(severity)];
}

function severityLabel(severity: ScanSeverity): string {
  switch (severity) {
    case "critical":
      return "Critical";
    case "high":
      return "High";
    case "medium":
      return "Medium";
    case "low":
      return "Low";
    case "info":
    default:
      return "Info";
  }
}

function severityBadgeClass(severity: ScanSeverity): string {
  if (severity === "critical") return "badge-danger";
  if (severity === "high" || severity === "medium") return "badge-warn";
  return "badge-ok";
}

function resolveEffectiveSeverity(report: SecurityScanReport): ScanSeverity {
  let max = normalizeSeverity(report.max_severity);
  for (const finding of report.findings) {
    const sev = normalizeSeverity(finding.severity);
    if (SEVERITY_RANK[sev] > SEVERITY_RANK[max]) {
      max = sev;
    }
  }
  return max;
}

export function renderSecurityBadge(severity?: ScanSeverity | null): string {
  const normalized = normalizeSeverity(severity);
  if (normalized === "critical") {
    return `<span class="badge badge-danger" data-security-severity="critical" aria-label="Security status: Critical">Critical</span>`;
  }
  if (normalized === "high" || normalized === "medium") {
    return `<span class="badge badge-warn" data-security-severity="${normalized}" aria-label="Security status: Warn">Warn</span>`;
  }
  return `<span class="badge badge-ok" data-security-severity="${normalized}" aria-label="Security status: Clean">Clean</span>`;
}

function formatFindingLocation(finding: SecurityFinding): string {
  const safePath = escapeHtml(finding.rel_path);
  return finding.line !== null && finding.line !== undefined
    ? `${safePath}:${escapeHtml(String(finding.line))}`
    : safePath;
}

export function renderSecurityFindings(report: SecurityScanReport): string {
  const effectiveSeverity = resolveEffectiveSeverity(report);
  const sortedFindings = [...report.findings].sort(
    (a, b) => severityRank(b.severity) - severityRank(a.severity)
  );
  const safeTarget = escapeHtml(report.target_id);
  const safeScannedCount = escapeHtml(String(report.scanned_files));

  const headerHtml = [
    `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
    `<div style="display:flex;align-items:center;gap:8px;min-width:0;">`,
    renderSecurityBadge(effectiveSeverity),
    `<span style="font-size:12.5px;font-weight:600;color:var(--text-primary);word-break:break-word;">${safeTarget}</span>`,
    `</div>`,
    `<span style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);">${safeScannedCount} files · ${sortedFindings.length} findings</span>`,
    `</div>`,
  ].join("");

  const listHtml =
    sortedFindings.length === 0
      ? `<div style="font-size:12px;color:var(--text-secondary);padding:8px 10px;background:var(--bg-elevated);border:1px solid var(--border-subtle);border-radius:var(--radius-md);">No security issues detected across ${safeScannedCount} scanned file(s).</div>`
      : `<ul style="list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:8px;">${sortedFindings
          .map((finding) => {
            const sev = normalizeSeverity(finding.severity);
            const safeRule = escapeHtml(finding.rule_id);
            const safeSummary = escapeHtml(finding.summary);
            const safeSnippet = escapeHtml(finding.snippet);
            const location = formatFindingLocation(finding);

            return [
              `<li data-finding-rule="${safeRule}" data-finding-severity="${sev}" style="background:var(--bg-elevated);border:1px solid var(--border-default);border-radius:var(--radius-md);padding:10px;display:flex;flex-direction:column;gap:6px;">`,
              `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
              `<div style="display:flex;align-items:center;gap:6px;min-width:0;">`,
              `<span class="badge ${severityBadgeClass(sev)}">${severityLabel(sev)}</span>`,
              `<code style="font-family:var(--font-mono);font-size:11px;color:var(--text-primary);font-weight:600;">${safeRule}</code>`,
              `</div>`,
              `<span style="font-family:var(--font-mono);font-size:11px;color:var(--text-muted);word-break:break-all;">${location}</span>`,
              `</div>`,
              `<div style="font-size:12px;color:var(--text-secondary);line-height:1.4;">${safeSummary}</div>`,
              safeSnippet
                ? `<pre style="margin:0;padding:6px 8px;background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-sm);font-family:var(--font-mono);font-size:11px;color:var(--text-primary);overflow-x:auto;white-space:pre-wrap;word-break:break-word;"><code>${safeSnippet}</code></pre>`
                : "",
              `</li>`,
            ].join("");
          })
          .join("")}</ul>`;

  let gateHtml = "";
  if (effectiveSeverity === "critical") {
    gateHtml = [
      `<div data-security-gate="critical" style="padding:10px 12px;background:var(--bg-elevated);border:1px solid var(--status-danger, var(--border-default));border-radius:var(--radius-md);display:flex;flex-direction:column;gap:6px;">`,
      `<div style="font-size:12px;font-weight:600;color:var(--status-danger, var(--text-primary));">Install blocked by default due to Critical risk finding(s).</div>`,
      `<label style="display:flex;align-items:center;gap:8px;font-size:12px;color:var(--text-primary);cursor:pointer;">`,
      `<input type="checkbox" role="switch" data-security-override="critical" />`,
      `<span>Override Critical Risk (I audited this source)</span>`,
      `</label>`,
      `</div>`,
    ].join("");
  } else if (effectiveSeverity === "high" || effectiveSeverity === "medium") {
    gateHtml = [
      `<div data-security-gate="medium-high" style="padding:10px 12px;background:var(--bg-elevated);border:1px solid var(--status-warn, var(--border-default));border-radius:var(--radius-md);">`,
      `<label style="display:flex;align-items:center;gap:8px;font-size:12px;color:var(--text-primary);cursor:pointer;">`,
      `<input type="checkbox" data-security-confirm="medium-high" />`,
      `<span>I reviewed the ${severityLabel(effectiveSeverity)} security warning(s) and want to continue</span>`,
      `</label>`,
      `</div>`,
    ].join("");
  }

  return [
    `<section class="card plugin-security-findings" role="region" aria-label="Security Scan Findings" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);display:flex;flex-direction:column;gap:10px;">`,
    headerHtml,
    listHtml,
    gateHtml,
    `</section>`,
  ].join("");
}

function renderCheckboxGroup(
  legend: string,
  items: string[],
  attrName: "data-select-skill" | "data-select-mcp",
  emptyText: string
): string {
  const safeLegend = escapeHtml(legend);
  const bodyHtml =
    items.length === 0
      ? `<div style="font-size:12px;color:var(--text-muted);">${escapeHtml(emptyText)}</div>`
      : `<div style="display:flex;flex-direction:column;gap:6px;">${items
          .map((item) => {
            const safeItem = escapeHtml(item);
            return [
              `<label style="display:flex;align-items:center;gap:8px;padding:6px 8px;background:var(--bg-elevated);border:1px solid var(--border-subtle);border-radius:var(--radius-sm);font-size:12px;color:var(--text-primary);cursor:pointer;">`,
              `<input type="checkbox" checked ${attrName}="${safeItem}" value="${safeItem}" />`,
              `<span style="font-family:var(--font-mono);word-break:break-word;">${safeItem}</span>`,
              `</label>`,
            ].join("");
          })
          .join("")}</div>`;

  return [
    `<fieldset style="margin:0;padding:10px 12px;border:1px solid var(--border-default);border-radius:var(--radius-md);display:flex;flex-direction:column;gap:8px;">`,
    `<legend style="padding:0 6px;font-size:11.5px;font-weight:600;color:var(--text-secondary);">${safeLegend} (${items.length})</legend>`,
    bodyHtml,
    `</fieldset>`,
  ].join("");
}

export function renderSelectiveInstallControls(
  skills: string[],
  mcpServers: string[]
): string {
  return [
    `<section class="card plugin-selective-install" role="region" aria-label="Selective Component Install" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);display:flex;flex-direction:column;gap:10px;">`,
    renderCheckboxGroup("Skills", skills, "data-select-skill", "No skills detected in this package."),
    renderCheckboxGroup("MCP Servers", mcpServers, "data-select-mcp", "No MCP servers detected in this package."),
    `</section>`,
  ].join("");
}

function normalizeDoctorCategory(category: PluginDoctorCategory): PluginDoctorCategory {
  return category === "security_scan" ? "security_rescan" : category;
}

function categoryDisplayName(category: PluginDoctorCategory): string {
  const normalized = normalizeDoctorCategory(category);
  const match = DOCTOR_CHECKLIST.find((item) => item.category === normalized);
  return match ? match.label : category;
}

function renderDoctorIssueItem(issue: PluginDoctorIssue): string {
  const sev = normalizeSeverity(issue.severity);
  const safePlugin = escapeHtml(issue.plugin_id ?? "global");
  const safeCategory = escapeHtml(categoryDisplayName(issue.category));
  const safeMessage = escapeHtml(issue.message);
  const safePath = issue.path ? escapeHtml(issue.path) : "";

  return [
    `<li data-doctor-issue="${safePlugin}" data-doctor-category="${escapeHtml(issue.category)}" style="background:var(--bg-elevated);border:1px solid var(--border-default);border-radius:var(--radius-md);padding:10px;display:flex;flex-direction:column;gap:6px;">`,
    `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
    `<div style="display:flex;align-items:center;gap:6px;min-width:0;">`,
    `<span class="badge ${severityBadgeClass(sev)}">${severityLabel(sev)}</span>`,
    `<strong style="font-size:12px;color:var(--text-primary);word-break:break-word;">${safePlugin}</strong>`,
    `<span class="badge badge-muted">${safeCategory}</span>`,
    `</div>`,
    safePath
      ? `<span style="font-family:var(--font-mono);font-size:11px;color:var(--text-muted);word-break:break-all;">${safePath}</span>`
      : "",
    `</div>`,
    `<div style="font-size:12px;color:var(--text-secondary);line-height:1.4;">${safeMessage}</div>`,
    `</li>`,
  ].join("");
}

export function renderDoctorDrawer(report: PluginDoctorReport): string {
  const isHealthy = (report.healthy ?? report.issues.length === 0) && report.issues.length === 0;
  const effectiveSeverity = isHealthy
    ? "info"
    : report.issues.reduce<ScanSeverity>(
        (acc, issue) =>
          severityRank(issue.severity) > severityRank(acc)
            ? normalizeSeverity(issue.severity)
            : acc,
        normalizeSeverity(report.max_severity)
      );

  const issueCounts = new Map<string, number>();
  for (const issue of report.issues) {
    const key = normalizeDoctorCategory(issue.category);
    issueCounts.set(key, (issueCounts.get(key) ?? 0) + 1);
  }

  const checklistHtml = DOCTOR_CHECKLIST.map((item) => {
    const count = issueCounts.get(item.category) ?? 0;
    const statusClass = count === 0 ? "badge-ok" : "badge-warn";
    const statusText = count === 0 ? "OK" : `${count} issue${count === 1 ? "" : "s"}`;
    return [
      `<div data-doctor-check="${escapeHtml(item.category)}" style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:6px 10px;background:var(--bg-elevated);border:1px solid var(--border-subtle);border-radius:var(--radius-sm);">`,
      `<span style="font-size:12px;color:var(--text-primary);">${escapeHtml(item.label)}</span>`,
      `<span class="badge ${statusClass}">${statusText}</span>`,
      `</div>`,
    ].join("");
  }).join("");

  const sortedIssues = [...report.issues].sort(
    (a, b) => severityRank(b.severity) - severityRank(a.severity)
  );

  const issuesHtml =
    sortedIssues.length === 0
      ? `<div style="font-size:12px;color:var(--text-secondary);padding:8px 10px;background:var(--bg-elevated);border:1px solid var(--border-subtle);border-radius:var(--radius-md);">All installed plugins and skills passed doctor checks.</div>`
      : `<ul style="list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:8px;">${sortedIssues
          .map(renderDoctorIssueItem)
          .join("")}</ul>`;

  const safePluginsCount = escapeHtml(String(report.checked_plugins));
  const metaTail =
    report.checked_skills !== undefined
      ? `${safePluginsCount} plugins · ${escapeHtml(String(report.checked_skills))} skills`
      : `${safePluginsCount} plugins`;

  return [
    `<aside class="card plugin-doctor-drawer" role="region" aria-label="Plugin Doctor Diagnostics" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);display:flex;flex-direction:column;gap:12px;">`,
    `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
    `<div style="display:flex;align-items:center;gap:8px;">`,
    `<strong style="font-size:13px;color:var(--text-primary);">Plugin Doctor</strong>`,
    renderSecurityBadge(effectiveSeverity),
    `</div>`,
    `<span style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);">${metaTail}</span>`,
    `</div>`,
    `<div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:6px;">${checklistHtml}</div>`,
    issuesHtml,
    `<div class="btn-row" style="display:flex;gap:8px;flex-wrap:wrap;justify-content:flex-end;">`,
    `<button type="button" class="btn btn-secondary btn-xs" data-doctor-action="repair">Repair</button>`,
    `<button type="button" class="btn btn-primary btn-xs" data-doctor-action="update">Update</button>`,
    `</div>`,
    `</aside>`,
  ].join("");
}

/* ==========================================================================
   Pure-DOM Security & Diagnostics Builders (Zero innerHTML)
   ========================================================================== */

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function buildSecurityBadgeEl(severity?: ScanSeverity | null): HTMLSpanElement {
  const normalized = normalizeSeverity(severity);
  const label =
    normalized === "critical"
      ? "Critical"
      : normalized === "high" || normalized === "medium"
        ? "Warn"
        : "Clean";
  const badge = el("span", `badge ${severityBadgeClass(normalized)}`, label);
  badge.dataset.securitySeverity = normalized;
  badge.setAttribute("aria-label", `Security status: ${label}`);
  return badge;
}

export function isInstallBlockedBySecurityGate(
  report: SecurityScanReport | null | undefined,
  container: ParentNode
): { blocked: boolean; allowCriticalOverride: boolean } {
  if (!report) return { blocked: false, allowCriticalOverride: false };
  const effective = resolveEffectiveSeverity(report);
  if (effective === "critical") {
    const chk = container.querySelector<HTMLInputElement>(
      'input[type="checkbox"][data-security-override="critical"]'
    );
    const checked = Boolean(chk?.checked);
    return { blocked: !checked, allowCriticalOverride: checked };
  }
  if (effective === "high" || effective === "medium") {
    const chk = container.querySelector<HTMLInputElement>(
      'input[type="checkbox"][data-security-confirm="medium-high"]'
    );
    return { blocked: !chk?.checked, allowCriticalOverride: false };
  }
  return { blocked: false, allowCriticalOverride: false };
}

function buildFindingListEl(findings: SecurityFinding[]): HTMLUListElement {
  const ul = el("ul", "plugin-sec-list");
  const sorted = [...findings].sort((a, b) => severityRank(b.severity) - severityRank(a.severity));
  for (const f of sorted) {
    const sev = normalizeSeverity(f.severity);
    const li = el("li", "plugin-sec-finding");
    li.dataset.findingRule = f.rule_id;
    li.dataset.findingSeverity = sev;

    const top = el("div", "plugin-diag-hdr");
    const left = el("div", "plugin-diag-title-group");
    left.append(
      el("span", `badge ${severityBadgeClass(sev)}`, severityLabel(sev)),
      el("code", "mono-inline", f.rule_id)
    );
    const loc =
      f.line !== null && f.line !== undefined ? `${f.rel_path}:${f.line}` : f.rel_path;
    top.append(left, el("span", "plugin-sec-loc mono-muted", loc));

    li.append(top, el("div", "plugin-sec-summary", f.summary));
    if (f.snippet) {
      const pre = el("pre", "plugin-sec-snippet");
      pre.appendChild(el("code", undefined, f.snippet));
      li.appendChild(pre);
    }
    ul.appendChild(li);
  }
  return ul;
}

export function buildSecurityFindingsEl(
  report: SecurityScanReport,
  onGateChange?: () => void
): HTMLElement {
  const section = el("section", "plugin-sec-panel");
  section.setAttribute("role", "region");
  section.setAttribute("aria-label", "Security Scan Findings");

  const effective = resolveEffectiveSeverity(report);
  const hdr = el("div", "plugin-diag-hdr");
  const left = el("div", "plugin-diag-title-group");
  left.append(buildSecurityBadgeEl(effective), el("strong", "plugin-diag-title", report.target_id));
  hdr.append(
    left,
    el("span", "mono-muted", `${report.scanned_files} files · ${report.findings.length} findings`)
  );
  section.appendChild(hdr);

  if (report.findings.length === 0) {
    section.appendChild(
      el(
        "div",
        "plugin-diag-empty",
        `No security issues detected across ${report.scanned_files} scanned file(s).`
      )
    );
  } else {
    section.appendChild(buildFindingListEl(report.findings));
  }

  if (effective === "critical" || effective === "high" || effective === "medium") {
    const isCritical = effective === "critical";
    const gate = el("div", `plugin-sec-gate ${isCritical ? "is-critical" : "is-warn"}`);
    gate.dataset.securityGate = isCritical ? "critical" : "medium-high";
    if (isCritical) {
      gate.appendChild(
        el(
          "div",
          "plugin-sec-gate-msg",
          "Install blocked by default due to Critical risk finding(s)."
        )
      );
    }
    const label = el("label", "inline-check");
    const chk = document.createElement("input");
    chk.type = "checkbox";
    if (isCritical) {
      chk.setAttribute("role", "switch");
      chk.setAttribute("data-security-override", "critical");
    } else {
      chk.setAttribute("data-security-confirm", "medium-high");
    }
    if (onGateChange) chk.addEventListener("change", onGateChange);
    label.append(
      chk,
      el(
        "span",
        undefined,
        isCritical
          ? "Override Critical Risk (I audited this source)"
          : `I reviewed the ${severityLabel(effective)} security warning(s) and want to continue`
      )
    );
    gate.appendChild(label);
    section.appendChild(gate);
  }

  return section;
}

function buildCheckboxFieldset(
  legendText: string,
  items: string[],
  attrName: "data-select-skill" | "data-select-mcp",
  emptyText: string
): HTMLFieldSetElement {
  const fs = el("fieldset", "plugin-selective-fieldset");
  fs.appendChild(el("legend", undefined, `${legendText} (${items.length})`));
  if (items.length === 0) {
    fs.appendChild(el("div", "mono-muted", emptyText));
    return fs;
  }
  const wrap = el("div", "plugin-selective-grid");
  for (const item of items) {
    const lbl = el("label", "plugin-selective-item");
    const chk = document.createElement("input");
    chk.type = "checkbox";
    chk.checked = true;
    chk.value = item;
    chk.setAttribute(attrName, item);
    lbl.append(chk, el("span", "mono-inline", item));
    wrap.appendChild(lbl);
  }
  fs.appendChild(wrap);
  return fs;
}

export function buildSelectiveInstallEl(skills: string[], mcpServers: string[]): HTMLElement {
  const section = el("section", "plugin-selective-panel");
  section.setAttribute("role", "region");
  section.setAttribute("aria-label", "Selective Component Install");
  section.append(
    buildCheckboxFieldset("Skills", skills, "data-select-skill", "No skills detected in this package."),
    buildCheckboxFieldset(
      "MCP Servers",
      mcpServers,
      "data-select-mcp",
      "No MCP servers detected in this package."
    )
  );
  return section;
}

function computeDoctorEffectiveSeverity(report: PluginDoctorReport): ScanSeverity {
  const isHealthy = (report.healthy ?? report.issues.length === 0) && report.issues.length === 0;
  if (isHealthy) return "info";
  return report.issues.reduce<ScanSeverity>(
    (acc, issue) =>
      severityRank(issue.severity) > severityRank(acc) ? normalizeSeverity(issue.severity) : acc,
    normalizeSeverity(report.max_severity)
  );
}

export function buildDoctorDrawerEl(
  report: PluginDoctorReport,
  handlers: {
    onRescan: () => void;
    onClose: () => void;
    onConfigureSecrets?: (pluginId: string) => void;
  }
): HTMLElement {
  const card = el("aside", "plugin-diag-card");
  card.setAttribute("role", "region");
  card.setAttribute("aria-label", "Plugin Doctor Diagnostics");

  const healthyCount =
    report.healthy_plugins ??
    Math.max(
      0,
      report.checked_plugins -
        new Set(report.issues.map((i) => i.plugin_id).filter(Boolean)).size
    );

  const hdr = el("div", "plugin-diag-hdr");
  const titleGroup = el("div", "plugin-diag-title-group");
  titleGroup.append(
    el("strong", "plugin-diag-title", "Plugin Doctor"),
    buildSecurityBadgeEl(computeDoctorEffectiveSeverity(report)),
    el(
      "span",
      "mono-muted",
      `${report.checked_plugins} plugins · ${healthyCount} healthy · ${report.issues.length} issues`
    )
  );

  const actions = el("div", "btn-row");
  const rescanBtn = el("button", "btn btn-secondary btn-xs", "Rescan");
  rescanBtn.type = "button";
  rescanBtn.dataset.doctorAction = "rescan";
  rescanBtn.addEventListener("click", handlers.onRescan);
  const closeBtn = el("button", "btn btn-secondary btn-xs", "Close");
  closeBtn.type = "button";
  closeBtn.dataset.doctorAction = "close";
  closeBtn.addEventListener("click", handlers.onClose);
  actions.append(rescanBtn, closeBtn);
  hdr.append(titleGroup, actions);
  card.appendChild(hdr);

  const counts = new Map<string, number>();
  for (const issue of report.issues) {
    const key = normalizeDoctorCategory(issue.category);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }

  const checklist = el("div", "plugin-diag-checklist");
  for (const item of DOCTOR_CHECKLIST) {
    const row = el("div", "plugin-diag-check-item");
    row.dataset.doctorCheck = item.category;
    const count = counts.get(item.category) ?? 0;
    row.append(
      el("span", undefined, item.label),
      el(
        "span",
        `badge ${count === 0 ? "badge-ok" : "badge-warn"}`,
        count === 0 ? "OK" : `${count} issue${count === 1 ? "" : "s"}`
      )
    );
    checklist.appendChild(row);
  }
  card.appendChild(checklist);

  const sorted = [...report.issues].sort((a, b) => severityRank(b.severity) - severityRank(a.severity));
  if (sorted.length === 0) {
    card.appendChild(el("div", "plugin-diag-empty", "All installed plugins passed doctor checks."));
  } else {
    const list = el("ul", "plugin-diag-issues");
    for (const issue of sorted) {
      const sev = normalizeSeverity(issue.severity);
      const li = el("li", "plugin-diag-issue-item");
      li.dataset.doctorIssue = issue.plugin_id ?? "global";
      li.dataset.doctorCategory = issue.category;

      const top = el("div", "plugin-diag-hdr");
      const meta = el("div", "plugin-diag-title-group");
      meta.append(
        el("span", `badge ${severityBadgeClass(sev)}`, severityLabel(sev)),
        el("strong", undefined, issue.plugin_id ?? "global"),
        el("span", "badge badge-muted", categoryDisplayName(issue.category))
      );
      top.appendChild(meta);
      if (issue.path) {
        top.appendChild(el("span", "plugin-sec-loc mono-muted", issue.path));
      }
      li.append(top, el("div", "plugin-sec-summary", issue.message));

      if (issue.category === "missing_secret" && issue.plugin_id && handlers.onConfigureSecrets) {
        const pid = issue.plugin_id;
        const fixBtn = el("button", "btn btn-secondary btn-xs", "Configure Secrets");
        fixBtn.type = "button";
        fixBtn.addEventListener("click", () => handlers.onConfigureSecrets?.(pid));
        li.appendChild(fixBtn);
      }
      list.appendChild(li);
    }
    card.appendChild(list);
  }

  const rescanned = report.rescanned_reports ?? report.security_reports ?? [];
  if (rescanned.length > 0) {
    card.appendChild(
      el(
        "div",
        "mono-muted",
        `Checked at ${report.checked_at} · ${rescanned.length} target security report(s) refreshed.`
      )
    );
  }

  return card;
}

export function buildSecurityScanResultsEl(
  reports: SecurityScanReport[],
  onClose: () => void
): HTMLElement {
  const card = el("aside", "plugin-diag-card");
  card.setAttribute("role", "region");
  card.setAttribute("aria-label", "Security Scan Results");

  const totalFindings = reports.reduce((sum, r) => sum + r.findings.length, 0);
  const hdr = el("div", "plugin-diag-hdr");
  const titleGroup = el("div", "plugin-diag-title-group");
  titleGroup.append(
    el("strong", "plugin-diag-title", "Security Scan Results"),
    el("span", "mono-muted", `${reports.length} targets · ${totalFindings} findings`)
  );
  const closeBtn = el("button", "btn btn-secondary btn-xs", "Close");
  closeBtn.type = "button";
  closeBtn.addEventListener("click", onClose);
  hdr.append(titleGroup, closeBtn);
  card.appendChild(hdr);

  if (reports.length === 0) {
    card.appendChild(el("div", "plugin-diag-empty", "No installed plugins or skills to scan."));
    return card;
  }

  const list = el("div", "plugin-diag-issues");
  for (const rep of reports) {
    const item = el("div", "plugin-diag-issue-item");
    const rowHdr = el("div", "plugin-diag-hdr");
    const left = el("div", "plugin-diag-title-group");
    left.append(
      buildSecurityBadgeEl(resolveEffectiveSeverity(rep)),
      el("strong", undefined, rep.target_id)
    );
    rowHdr.append(
      left,
      el("span", "mono-muted", `${rep.scanned_files} files · ${rep.findings.length} findings`)
    );
    item.appendChild(rowHdr);
    if (rep.findings.length > 0) {
      item.appendChild(buildFindingListEl(rep.findings));
    }
    list.appendChild(item);
  }
  card.appendChild(list);
  return card;
}

export function buildUpdatePreviewEl(
  preview: PluginUpdatePreview,
  handlers: {
    onClose: () => void;
    onApply?: (allowCriticalOverride: boolean) => Promise<void> | void;
  }
): HTMLElement {
  const card = el("aside", "plugin-diag-card");
  card.setAttribute("role", "region");
  card.setAttribute("aria-label", "Plugin Update Preview");

  const hdr = el("div", "plugin-diag-hdr");
  const titleGroup = el("div", "plugin-diag-title-group");
  const curRef = preview.current_ref ? ` (${preview.current_ref.slice(0, 7)})` : "";
  const nextRef = preview.next_ref ? ` (${preview.next_ref.slice(0, 7)})` : "";
  titleGroup.append(
    el("strong", "plugin-diag-title", `Update Preview: ${preview.plugin_id}`),
    el(
      "span",
      "badge badge-muted",
      `v${preview.current_version}${curRef} → v${preview.next_version}${nextRef}`
    )
  );
  if (preview.security_scan) {
    titleGroup.appendChild(buildSecurityBadgeEl(resolveEffectiveSeverity(preview.security_scan)));
  }

  const hdrActions = el("div", "btn-row");
  const hasChanges =
    preview.added_files.length + preview.modified_files.length + preview.removed_files.length > 0 ||
    preview.current_version !== preview.next_version ||
    (Boolean(preview.next_ref) && preview.current_ref !== preview.next_ref);
  const hasCritical = preview.security_scan
    ? resolveEffectiveSeverity(preview.security_scan) === "critical"
    : false;
  let overrideCheckbox: HTMLInputElement | null = null;

  if (handlers.onApply && preview.staging_id && hasChanges) {
    const applyBtn = el("button", "btn btn-primary btn-xs", "Apply Atomic Update");
    applyBtn.type = "button";
    applyBtn.disabled = hasCritical;
    applyBtn.addEventListener("click", async () => {
      applyBtn.disabled = true;
      applyBtn.textContent = "Applying...";
      try {
        await handlers.onApply?.(Boolean(overrideCheckbox?.checked));
      } catch {
        applyBtn.disabled = hasCritical && !overrideCheckbox?.checked;
        applyBtn.textContent = "Apply Atomic Update";
      }
    });
    hdrActions.appendChild(applyBtn);

    if (hasCritical) {
      const overrideLbl = el("label", "plugin-sec-override");
      overrideCheckbox = document.createElement("input");
      overrideCheckbox.type = "checkbox";
      overrideCheckbox.addEventListener("change", () => {
        applyBtn.disabled = !overrideCheckbox?.checked;
      });
      overrideLbl.append(
        overrideCheckbox,
        document.createTextNode(" Override critical scan findings")
      );
      card.appendChild(overrideLbl);
    }
  }

  const closeBtn = el("button", "btn btn-secondary btn-xs", "Close");
  closeBtn.type = "button";
  closeBtn.addEventListener("click", handlers.onClose);
  hdrActions.appendChild(closeBtn);
  hdr.append(titleGroup, hdrActions);
  card.prepend(hdr);

  const summaryRow = el("div", "plugin-diag-title-group");
  summaryRow.append(
    el("span", "badge badge-ok", `+${preview.added_files.length} added`),
    el("span", "badge badge-warn", `~${preview.modified_files.length} modified`),
    el("span", "badge badge-danger", `-${preview.removed_files.length} removed`)
  );
  card.appendChild(summaryRow);

  const diffEntries = [
    ...preview.added_files.map((p) => `+ ${p}`),
    ...preview.modified_files.map((p) => `~ ${p}`),
    ...preview.removed_files.map((p) => `- ${p}`),
  ];
  if (diffEntries.length === 0) {
    card.appendChild(el("div", "plugin-diag-empty", "Plugin files are already up to date with upstream."));
  } else {
    const pre = el("pre", "plugin-sec-snippet");
    const shown = diffEntries.slice(0, 15);
    const suffix = diffEntries.length > 15 ? `\n... +${diffEntries.length - 15} more file(s)` : "";
    pre.textContent = `${shown.join("\n")}${suffix}`;
    card.appendChild(pre);
  }

  if (preview.warnings && preview.warnings.length > 0) {
    for (const w of preview.warnings) {
      card.appendChild(el("div", "plugin-sec-summary", w));
    }
  }
  if (preview.security_scan && preview.security_scan.findings.length > 0) {
    card.appendChild(buildFindingListEl(preview.security_scan.findings));
  }

  return card;
}
