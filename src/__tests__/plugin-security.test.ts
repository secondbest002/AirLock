import { describe, expect, it } from "vitest";
import type {
  PluginDoctorIssue,
  PluginDoctorReport,
  SecurityFinding,
  SecurityScanReport,
} from "../types";
import {
  renderDoctorDrawer,
  renderSecurityBadge,
  renderSecurityFindings,
  renderSelectiveInstallControls,
} from "../views/plugin-security";

function makeFinding(overrides: Partial<SecurityFinding> = {}): SecurityFinding {
  return {
    rule_id: "SC-001",
    severity: "medium",
    rel_path: "mcp.json",
    line: 12,
    summary: "Unpinned npx runner detected",
    snippet: "npx -y some-mcp@latest",
    ...overrides,
  };
}

function makeReport(overrides: Partial<SecurityScanReport> = {}): SecurityScanReport {
  return {
    target_id: "plugin-alpha",
    scanned_files: 8,
    max_severity: "info",
    findings: [],
    content_hash: "sha256-abcdef1234567890",
    scanned_at: "2026-12-05T12:00:00Z",
    ...overrides,
  };
}

function makeDoctorIssue(overrides: Partial<PluginDoctorIssue> = {}): PluginDoctorIssue {
  return {
    plugin_id: "plugin-alpha",
    category: "file_drift",
    severity: "medium",
    path: "skills/deploy/SKILL.md",
    message: "Owned file hash mismatch against installed manifest",
    repairable: true,
    recommended_action: "repair",
    ...overrides,
  };
}

function makeDoctorReport(overrides: Partial<PluginDoctorReport> = {}): PluginDoctorReport {
  return {
    checked_plugins: 3,
    checked_skills: 12,
    healthy: true,
    max_severity: "info",
    issues: [],
    checked_at: "2026-12-05T12:05:00Z",
    ...overrides,
  };
}

function parseHtml(html: string): HTMLDivElement {
  const root = document.createElement("div");
  root.innerHTML = html;
  return root;
}

describe("Blueprint 19 Phase 4 — Plugin Security Badges, Findings, Selective Install & Doctor Drawer", () => {
  describe("renderSecurityBadge", () => {
    it("renders Clean (.badge-ok) for null, undefined, info, and low severities", () => {
      for (const sev of [undefined, null, "info", "low"] as const) {
        const root = parseHtml(renderSecurityBadge(sev));
        const badge = root.querySelector(".badge");
        expect(badge).not.toBeNull();
        expect(badge?.classList.contains("badge-ok")).toBe(true);
        expect(badge?.textContent?.trim()).toBe("Clean");
      }
    });

    it("renders Warn (.badge-warn) for medium and high severities", () => {
      for (const sev of ["medium", "high"] as const) {
        const root = parseHtml(renderSecurityBadge(sev));
        const badge = root.querySelector(".badge");
        expect(badge).not.toBeNull();
        expect(badge?.classList.contains("badge-warn")).toBe(true);
        expect(badge?.textContent?.trim()).toBe("Warn");
      }
    });

    it("renders Critical (.badge-danger) for critical severity", () => {
      const root = parseHtml(renderSecurityBadge("critical"));
      const badge = root.querySelector(".badge");
      expect(badge).not.toBeNull();
      expect(badge?.classList.contains("badge-danger")).toBe(true);
      expect(badge?.textContent?.trim()).toBe("Critical");
    });
  });

  describe("renderSecurityFindings", () => {
    it("sorts findings from highest severity to lowest without mutating input", () => {
      const findings: SecurityFinding[] = [
        makeFinding({ rule_id: "INFO-1", severity: "info", rel_path: "README.md", line: null }),
        makeFinding({ rule_id: "SH-001", severity: "critical", rel_path: "install.sh", line: 4 }),
        makeFinding({ rule_id: "SC-002", severity: "medium", rel_path: "mcp.json", line: 18 }),
        makeFinding({ rule_id: "PI-001", severity: "high", rel_path: "SKILL.md", line: 9 }),
        makeFinding({ rule_id: "LO-001", severity: "low", rel_path: "notes.md", line: 2 }),
      ];
      const originalOrder = findings.map((f) => f.rule_id);

      const root = parseHtml(
        renderSecurityFindings(
          makeReport({ max_severity: "critical", findings })
        )
      );

      expect(findings.map((f) => f.rule_id)).toEqual(originalOrder);

      const renderedRules = Array.from(root.querySelectorAll("[data-finding-rule]")).map((el) =>
        el.getAttribute("data-finding-rule")
      );
      expect(renderedRules).toEqual(["SH-001", "PI-001", "SC-002", "LO-001", "INFO-1"]);

      expect(root.textContent).toContain("install.sh:4");
      expect(root.textContent).toContain("README.md");
      expect(root.textContent).not.toContain("README.md:null");
    });

    it("renders confirmation checkbox for medium/high reports without critical override", () => {
      const report = makeReport({
        max_severity: "high",
        findings: [
          makeFinding({
            rule_id: "PI-002",
            severity: "high",
            rel_path: "skills/audit/SKILL.md",
            line: 27,
            summary: "Guardrail bypass directive detected",
            snippet: "<!-- bypass approval -->",
          }),
        ],
      });

      const root = parseHtml(renderSecurityFindings(report));
      const confirmCheckbox = root.querySelector<HTMLInputElement>(
        'input[type="checkbox"][data-security-confirm="medium-high"]'
      );
      expect(confirmCheckbox).not.toBeNull();
      expect(confirmCheckbox?.checked).toBe(false);
      expect(root.querySelector('[data-security-override="critical"]')).toBeNull();
    });

    it("renders critical override toggle with exact audit label for critical reports", () => {
      const report = makeReport({
        max_severity: "critical",
        findings: [
          makeFinding({
            rule_id: "EX-001",
            severity: "critical",
            rel_path: "scripts/exfil.ps1",
            line: 3,
            summary: "Secret exfiltration attempt",
            snippet: "Invoke-WebRequest -Body $env:SECRET_TOKEN",
          }),
        ],
      });

      const root = parseHtml(renderSecurityFindings(report));
      const overrideToggle = root.querySelector<HTMLInputElement>(
        'input[type="checkbox"][data-security-override="critical"]'
      );
      expect(overrideToggle).not.toBeNull();
      expect(overrideToggle?.checked).toBe(false);
      expect(root.textContent).toContain("Override Critical Risk (I audited this source)");
    });

    it("renders clean empty state with no blocking controls when findings are empty", () => {
      const root = parseHtml(renderSecurityFindings(makeReport({ max_severity: "info", findings: [] })));
      expect(root.querySelector(".badge-ok")?.textContent?.trim()).toBe("Clean");
      expect(root.querySelector('[data-security-confirm]')).toBeNull();
      expect(root.querySelector('[data-security-override]')).toBeNull();
    });
  });

  describe("renderSelectiveInstallControls", () => {
    it("renders checked skill and MCP server checkboxes with data-select-skill and data-select-mcp", () => {
      const root = parseHtml(
        renderSelectiveInstallControls(
          ["lean-build", "tdd-red-green"],
          ["scrapling", "greenci"]
        )
      );

      const skillInputs = Array.from(
        root.querySelectorAll<HTMLInputElement>('input[type="checkbox"][data-select-skill]')
      );
      const mcpInputs = Array.from(
        root.querySelectorAll<HTMLInputElement>('input[type="checkbox"][data-select-mcp]')
      );

      expect(skillInputs.map((i) => i.getAttribute("data-select-skill"))).toEqual([
        "lean-build",
        "tdd-red-green",
      ]);
      expect(mcpInputs.map((i) => i.getAttribute("data-select-mcp"))).toEqual([
        "scrapling",
        "greenci",
      ]);
      expect(skillInputs.every((i) => i.checked)).toBe(true);
      expect(mcpInputs.every((i) => i.checked)).toBe(true);
    });

    it("handles empty skill and MCP server lists gracefully", () => {
      const root = parseHtml(renderSelectiveInstallControls([], []));
      expect(root.querySelectorAll('input[type="checkbox"]').length).toBe(0);
      expect(root.textContent).toContain("No skills");
      expect(root.textContent).toContain("No MCP servers");
    });
  });

  describe("renderDoctorDrawer", () => {
    it("renders 5-category diagnostic checklist, issues, and Repair/Update action buttons", () => {
      const report = makeDoctorReport({
        healthy: false,
        max_severity: "high",
        issues: [
          makeDoctorIssue({
            plugin_id: "plugin-alpha",
            category: "file_drift",
            severity: "medium",
            path: "SKILL.md",
            message: "Modified locally",
          }),
          makeDoctorIssue({
            plugin_id: "plugin-beta",
            category: "missing_binary",
            severity: "high",
            path: "mcp.json",
            message: "Binary 'uvx' not found on PATH",
          }),
        ],
      });

      const root = parseHtml(renderDoctorDrawer(report));

      expect(root.querySelector('[data-doctor-check="file_drift"]')).not.toBeNull();
      expect(root.querySelector('[data-doctor-check="missing_binary"]')).not.toBeNull();
      expect(root.querySelector('[data-doctor-check="missing_secret"]')).not.toBeNull();
      expect(root.querySelector('[data-doctor-check="name_collision"]')).not.toBeNull();
      expect(root.querySelector('[data-doctor-check="security_rescan"]')).not.toBeNull();

      const repairBtn = root.querySelector('button[data-doctor-action="repair"]');
      const updateBtn = root.querySelector('button[data-doctor-action="update"]');
      expect(repairBtn?.textContent).toContain("Repair");
      expect(updateBtn?.textContent).toContain("Update");

      expect(root.textContent).toContain("plugin-beta");
      expect(root.textContent).toContain("Binary 'uvx' not found on PATH");
    });

    it("renders healthy summary cleanly when no doctor issues exist", () => {
      const root = parseHtml(renderDoctorDrawer(makeDoctorReport()));
      expect(root.querySelector(".badge-ok")?.textContent?.trim()).toBe("Clean");
      expect(root.querySelectorAll("[data-doctor-issue]").length).toBe(0);
    });
  });

  describe("XSS protection", () => {
    it("escapes untrusted HTML and attribute payloads across findings, selective controls, and doctor drawer", () => {
      const xssPayload = `"><img src=x onerror=alert(1)><script>alert("xss")</script>`;

      const findingsHtml = renderSecurityFindings(
        makeReport({
          target_id: xssPayload,
          max_severity: "critical",
          findings: [
            makeFinding({
              rule_id: xssPayload,
              severity: "critical",
              rel_path: xssPayload,
              line: 7,
              summary: xssPayload,
              snippet: xssPayload,
            }),
          ],
        })
      );

      const controlsHtml = renderSelectiveInstallControls([xssPayload], [xssPayload]);

      const doctorHtml = renderDoctorDrawer(
        makeDoctorReport({
          healthy: false,
          max_severity: "critical",
          issues: [
            makeDoctorIssue({
              plugin_id: xssPayload,
              path: xssPayload,
              message: xssPayload,
              severity: "critical",
            }),
          ],
        })
      );

      for (const html of [findingsHtml, controlsHtml, doctorHtml]) {
        const root = parseHtml(html);
        expect(root.querySelector("script")).toBeNull();
        expect(root.querySelector("img")).toBeNull();
        expect(html).not.toContain("<script>");
        expect(html).not.toContain("<img ");
        expect(html).toContain("&lt;script&gt;");
      }
    });
  });
});
