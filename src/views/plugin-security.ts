import { escapeHtml } from "../dom";
import type {
  PluginDoctorCategory,
  PluginDoctorIssue,
  PluginDoctorReport,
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

function categoryDisplayName(category: PluginDoctorCategory): string {
  const match = DOCTOR_CHECKLIST.find((item) => item.category === category);
  return match ? match.label : category;
}

function renderDoctorIssueItem(issue: PluginDoctorIssue): string {
  const sev = normalizeSeverity(issue.severity);
  const safePlugin = escapeHtml(issue.plugin_id);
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
  const effectiveSeverity =
    report.healthy && report.issues.length === 0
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
    issueCounts.set(issue.category, (issueCounts.get(issue.category) ?? 0) + 1);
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
  const safeSkillsCount = escapeHtml(String(report.checked_skills));

  return [
    `<aside class="card plugin-doctor-drawer" role="region" aria-label="Plugin Doctor Diagnostics" style="background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:var(--radius-lg);padding:var(--space-4);display:flex;flex-direction:column;gap:12px;">`,
    `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">`,
    `<div style="display:flex;align-items:center;gap:8px;">`,
    `<strong style="font-size:13px;color:var(--text-primary);">Plugin Doctor</strong>`,
    renderSecurityBadge(effectiveSeverity),
    `</div>`,
    `<span style="font-size:11px;color:var(--text-muted);font-family:var(--font-mono);">${safePluginsCount} plugins · ${safeSkillsCount} skills</span>`,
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
