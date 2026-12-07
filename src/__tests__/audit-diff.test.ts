import { beforeEach, describe, expect, it } from "vitest";
import type { AuditEntry } from "../types";
import { buildNonDiffSummaryElement, renderDiffInspector } from "../views/audit";

function makeAuditEntry(overrides: Partial<AuditEntry> = {}): AuditEntry {
  return {
    id: "audit-1",
    timestamp: "14:21:56",
    source: "WebMCP",
    tool_name: "batch_inspect",
    target_path: null,
    summary:
      "Batch inspect on @penelitian: instructions=false, overview=false, 0 find(s), 0 outline(s), 0 search(es), 1 slice(s), 0 symbol(s)",
    tokens_saved: 488,
    can_revert: false,
    reverted: false,
    diff_text: null,
    workspace_alias: "penelitian",
    ...overrides,
  };
}

function mountInspectorDom(): void {
  document.body.innerHTML = `
    <h2 id="diff-title"></h2>
    <p id="diff-meta"></p>
    <div id="diff-stats"></div>
    <div id="diff-viewer"></div>
    <button id="btn-revert-selected"></button>
    <button id="btn-revert-group"></button>
    <button id="btn-open-vscode"></button>
    <button id="btn-open-explorer"></button>
  `;
}

describe("audit diff inspector layout regression", () => {
  beforeEach(() => {
    mountInspectorDom();
  });

  it("renders non-diff audit summary in full-width .diff-summary-block instead of 44px .diff-line grid", () => {
    const entry = makeAuditEntry();
    renderDiffInspector(entry);

    const viewer = document.getElementById("diff-viewer")!;
    expect(viewer.querySelector(".diff-line")).toBeNull();

    const block = viewer.querySelector(".diff-summary-block");
    expect(block).not.toBeNull();
    const pre = block!.querySelector(".diff-summary-pre");
    expect(pre?.textContent).toBe(entry.summary);

    const badges = Array.from(block!.querySelectorAll(".diff-summary-meta .badge")).map(
      (b) => b.textContent
    );
    expect(badges).toContain("Tool: batch_inspect");
    expect(badges).toContain("Source: WebMCP");
    expect(badges).toContain("Workspace: @penelitian");
    expect(badges).toContain("Saved: 488 tok");
  });

  it("renders unified diff rows cleanly when diff_text is present", () => {
    const entry = makeAuditEntry({
      tool_name: "surgical_edit",
      target_path: "src/main.ts",
      diff_text: "--- a/src/main.ts\n+++ b/src/main.ts\n@@ -1,2 +1,2 @@\n-const a = 1;\n+const a = 2;\n",
      can_revert: true,
    });
    renderDiffInspector(entry);

    const viewer = document.getElementById("diff-viewer")!;
    expect(viewer.querySelector(".diff-summary-block")).toBeNull();
    expect(viewer.querySelectorAll(".diff-line").length).toBeGreaterThan(0);
    expect(document.getElementById("diff-stats")?.textContent).toContain("+1");
    expect(document.getElementById("diff-stats")?.textContent).toContain("-1");
  });

  it("builds non-diff summary element safely escaping text content", () => {
    const xss = `<script>alert("xss")</script>`;
    const el = buildNonDiffSummaryElement(makeAuditEntry({ summary: xss }));
    expect(el.querySelector("script")).toBeNull();
    expect(el.querySelector(".diff-summary-pre")?.textContent).toBe(xss);
  });
});
