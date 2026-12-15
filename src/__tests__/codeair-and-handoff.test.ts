import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AuditEntry, DashboardSnapshot, HandoffTargetGroup } from "../types";

const invokeMock = vi.fn();
const writeTextMock = vi.fn().mockResolvedValue(undefined);
const openDialogMock = vi.fn().mockResolvedValue(null);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: (...args: unknown[]) => writeTextMock(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
}));

import {
  initCodeAirView,
  renderCodeAirView,
  resetCodeAirViewStateForTest,
} from "../views/codeair";
import {
  initHandoffModal,
  openCrossPackHandoffModal,
  resetHandoffModalStateForTest,
} from "../views/handoff-modal";
import { initAuditView, renderAuditList } from "../views/audit";

function makeSnapshot(auditLogs: AuditEntry[] = []): DashboardSnapshot {
  return {
    workspace_root: "D:/tauri-mcp-hub",
    default_workspace_id: "ws_1",
    workspaces: [
      {
        id: "ws_1",
        alias: "tauri-mcp-hub",
        path: "D:/tauri-mcp-hub",
        enabled: true,
        is_default: true,
        guardrail_override: null,
        effective_guardrail: "autonomous",
        exists: true,
        pack_id: "code",
      },
    ],
    git_branch: "feat/bp27",
    server_running: true,
    server_port: 9494,
    server_url: "http://127.0.0.1:9494/mcp",
    tunnel_running: false,
    tunnel_url: null,
    tunnel_provider: "cloudflare",
    tunnel_mode: "quick",
    tailscale_hostname: null,
    tailscale_available: false,
    tunnel_logs: [],
    auth_token: "tok_test",
    auth_token_preview: "tok_...",
    auth_token_required: false,
    oauth_clients_count: 0,
    oauth_clients: [],
    oauth_active_tokens: 0,
    pending_oauth_requests: [],
    pending_tool_approvals: [],
    pending_elicitations: [],
    guardrail_mode: "autonomous",
    tool_approval_policy: {
      require_approval_for_shell: false,
      require_approval_for_delete: false,
      require_approval_for_commit: false,
    },
    auto_start_server: false,
    auto_start_tunnel: false,
    minimize_to_tray: false,
    cloudflared_available: false,
    cloudflared_version: null,
    cloudflared_path: null,
    named_tunnel_configured: false,
    named_tunnel_hostname: null,
    metrics: {
      tokens_saved_total: 4200,
      turns_saved_total: 12,
      tool_calls_total: 35,
      surgical_edits_total: 8,
    },
    audit_logs: auditLogs,
    http_traffic: [],
    downstream_mcps: [],
    plugins: [],
    skills: [],
    builtin_tools_count: 28,
    aggregated_tools_count: 0,
    memory_entries: [],
    restore_points: [],
    background_jobs: [
      {
        id: "job_1",
        label: "npm test",
        command: "npm test",
        cwd: "D:/tauri-mcp-hub",
        status: "running",
        started_at: "2026-12-10T10:00:00Z",
        finished_at: null,
        exit_code: null,
        elapsed_secs: 4,
        line_count: 12,
      },
    ],
    active_lsp_servers: [
      {
        key: "rust:ws_1",
        lang_id: "rust",
        workspace_alias: "tauri-mcp-hub",
        workspace_path: "D:/tauri-mcp-hub",
        command: "rust-analyzer",
        status: "running",
        idle_secs: 10,
        open_docs_count: 3,
        diagnostics_count: 0,
      },
    ],
    webmcp_default_profile: "compact",
    webmcp_execution_mode: "direct",
  } as unknown as DashboardSnapshot;
}

function setupBp27Dom(): void {
  document.body.innerHTML = `
    <div id="toast-region"></div>
    <div id="toast-stack"></div>

    <section id="panel-codeair" class="view-panel active">
      <h1 id="heading-codeair">CodeAir</h1>
      <p id="codeair-workspace-subtitle"></p>
      <button id="btn-codeair-tools" type="button" aria-expanded="false" aria-controls="codeair-tools-drawer">Tools <span id="codeair-tools-count">0</span></button>
      <button id="btn-codeair-copy-url" type="button">Copy ?pack=code</button>
      <button id="btn-codeair-refresh" type="button">Refresh</button>
      <button id="btn-codeair-handoff" type="button">Handoff</button>
      <div id="codeair-tools-drawer" hidden></div>
      <div id="codeair-subtabs" class="subtab-bar">
        <button type="button" class="subtab-btn active" data-codeair-subtab="overview" aria-selected="true">Overview</button>
        <button type="button" class="subtab-btn" data-codeair-subtab="workspaces" aria-selected="false">Workspaces</button>
        <button type="button" class="subtab-btn" data-codeair-subtab="lsp" aria-selected="false">LSP &amp; Symbols</button>
        <button type="button" class="subtab-btn" data-codeair-subtab="jobs" aria-selected="false">Jobs</button>
        <button type="button" class="subtab-btn" data-codeair-subtab="checkpoints" aria-selected="false">Checkpoints</button>
      </div>
      <div id="codeair-body"></div>
    </section>

    <section id="panel-audit" class="view-panel">
      <button id="btn-refresh-audit" type="button"></button>
      <button id="btn-revert-selected" type="button"></button>
      <button id="btn-revert-group" type="button"></button>
      <button id="btn-open-vscode" type="button"></button>
      <button id="btn-open-explorer" type="button"></button>
      <button id="btn-copy-diff" type="button"></button>
      <button id="btn-diff-unified" type="button"></button>
      <button id="btn-diff-split" type="button"></button>
      <button id="btn-create-rp" type="button"></button>
      <input id="rp-name-input" type="text" />
      <div id="rp-list"></div>
      <input id="audit-search-input" type="search" />
      <select id="audit-source-filter"><option value="ALL">All</option></select>
      <input id="audit-revertable-only" type="checkbox" />
      <div id="audit-pack-filters">
        <button type="button" class="audit-pack-chip active" data-pack-filter="ALL" aria-pressed="true">All</button>
        <button type="button" class="audit-pack-chip" data-pack-filter="core" aria-pressed="false">core</button>
        <button type="button" class="audit-pack-chip" data-pack-filter="code" aria-pressed="false">code</button>
        <button type="button" class="audit-pack-chip" data-pack-filter="notebook" aria-pressed="false">notebook</button>
        <button type="button" class="audit-pack-chip" data-pack-filter="handoff" aria-pressed="false">handoff</button>
      </div>
      <div id="audit-list"></div>
      <div id="diff-title"></div>
      <div id="diff-meta"></div>
      <div id="diff-stats"></div>
      <div id="diff-viewer"></div>
    </section>

    <dialog id="cross-pack-handoff-dialog">
      <form id="cross-pack-handoff-form">
        <button id="btn-close-handoff-modal" type="button">x</button>
        <strong id="handoff-source-pack-name"></strong>
        <span id="handoff-source-ws-alias"></span>
        <select id="handoff-target-pack"></select>
        <select id="handoff-target-ws"></select>
        <div id="handoff-payload-tabs">
          <button type="button" class="subtab-btn active" data-payload-type="artifact_file" aria-selected="true">File</button>
          <button type="button" class="subtab-btn" data-payload-type="summary_note" aria-selected="false">Summary</button>
          <button type="button" class="subtab-btn" data-payload-type="benchmark_data" aria-selected="false">Benchmark</button>
          <button type="button" class="subtab-btn" data-payload-type="spec_markdown" aria-selected="false">Spec</button>
        </div>
        <input id="handoff-title-input" type="text" />
        <div id="handoff-file-input-wrap">
          <input id="handoff-source-rel-path" type="text" />
          <button id="btn-handoff-preview" type="button">Preview</button>
        </div>
        <div id="handoff-inline-input-wrap" hidden>
          <textarea id="handoff-inline-content"></textarea>
        </div>
        <span id="handoff-preview-meta"></span>
        <pre id="handoff-preview-lines"></pre>
        <input id="handoff-intent-note" type="text" />
        <span id="handoff-note-counter">0 / 200</span>
        <button id="btn-cancel-handoff-modal" type="button">Cancel</button>
        <button id="btn-handoff-submit" type="submit">Approve &amp; Deliver</button>
      </form>
    </dialog>
  `;

  // jsdom does not implement HTMLDialogElement.prototype.showModal / close natively
  const dlg = document.getElementById("cross-pack-handoff-dialog") as HTMLDialogElement & {
    showModal?: () => void;
    close?: () => void;
  };
  dlg.showModal = () => {
    dlg.setAttribute("open", "");
  };
  dlg.close = () => {
    dlg.removeAttribute("open");
  };
}

describe("BP-27 CodeAir Native Studio, Cross-Pack Handoff Modal & Audit Pack Filter", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    writeTextMock.mockReset();
    setupBp27Dom();
    resetCodeAirViewStateForTest();
    resetHandoffModalStateForTest();
  });

  afterEach(() => {
    resetCodeAirViewStateForTest();
    resetHandoffModalStateForTest();
  });

  it("renders CodeAir overview KPIs, switches sub-tabs, and triggers 1-click revert", async () => {
    const auditEntry: AuditEntry = {
      id: "aud_code_1",
      timestamp: "2026-12-10T10:01:00Z",
      tool_name: "multi_surgical_edit",
      source: "WebMCP",
      pack_id: "code",
      workspace_alias: "tauri-mcp-hub",
      target_path: "src/main.ts",
      summary: "Edited src/main.ts",
      diff_text: "+line",
      tokens_saved: 120,
      can_revert: true,
      reverted: false,
    };
    const snap = makeSnapshot([auditEntry]);
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    invokeMock.mockResolvedValue("Reverted aud_code_1");

    initCodeAirView(() => snap, vi.fn(), onRefresh);
    renderCodeAirView(snap);

    const body = document.getElementById("codeair-body")!;
    expect(document.getElementById("codeair-status-pill")).toBeNull();
    expect(body.textContent).toContain("@tauri-mcp-hub");
    expect(body.textContent).toContain("rust");
    expect(body.textContent).toContain("multi_surgical_edit");

    // Click Refresh button
    document.getElementById("btn-codeair-refresh")!.click();
    await vi.waitFor(() => {
      expect(onRefresh).toHaveBeenCalled();
    });

    // Click Revert button on the code audit entry
    const revertBtn = Array.from(body.querySelectorAll("button")).find(
      (b) => b.textContent === "Revert"
    );
    expect(revertBtn).toBeTruthy();
    revertBtn!.click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("revert_audit_entry", {
        auditId: "aud_code_1",
        force: false,
      });
    });

    // Switch to LSP sub-tab
    const lspTab = document.querySelector<HTMLButtonElement>('[data-codeair-subtab="lsp"]')!;
    lspTab.click();
    expect(body.textContent).toContain("rust-analyzer");

    // Copy /pack/code/mcp URL
    document.getElementById("btn-codeair-copy-url")!.click();
    await vi.waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith("http://127.0.0.1:9494/pack/code/mcp");
    });
  });

  it("loads handoff targets, tracks 200-char intent counter, and delivers inline handoff", async () => {
    const snap = makeSnapshot();
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const targets: HandoffTargetGroup[] = [
      {
        pack_id: "notebook",
        display_name: "NotebookAir",
        workspaces: [
          {
            id: "nb_1",
            alias: "penelitian",
            display_name: "Penelitian",
            root_path: "D:/penelitian",
            pack_id: "notebook",
            guardrail_mode: null,
            is_default_for_pack: true,
            enabled: true,
            exists: true,
          },
        ],
      },
    ];

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "list_handoff_targets") return targets;
      if (cmd === "execute_cross_pack_handoff") {
        return {
          handoff_id: "hof_123",
          audit_id: "aud_hof_123",
          source_pack_id: "code",
          target_pack_id: "notebook",
          target_workspace_id: "nb_1",
          delivered_path: "D:/penelitian/.airlock/handoffs/hof_123.md",
          delivered_rel_path: ".airlock/handoffs/hof_123.md",
          sha256: "deadbeef",
          byte_size: 42,
        };
      }
      return null;
    });

    initHandoffModal(() => snap, onRefresh);
    await openCrossPackHandoffModal({ sourcePackId: "code" });

    expect(invokeMock).toHaveBeenCalledWith("list_handoff_targets", {
      sourcePackId: "code",
    });

    const dialog = document.getElementById("cross-pack-handoff-dialog")!;
    expect(dialog.hasAttribute("open")).toBe(true);

    // Switch to Summary Note (inline content)
    const summaryTab = document.querySelector<HTMLButtonElement>(
      '[data-payload-type="summary_note"]'
    )!;
    summaryTab.click();
    expect(document.getElementById("handoff-file-input-wrap")!.hidden).toBe(true);
    expect(document.getElementById("handoff-inline-input-wrap")!.hidden).toBe(false);

    // Fill title, inline content, and intent note
    const titleInput = document.getElementById("handoff-title-input") as HTMLInputElement;
    titleInput.value = "LSP Benchmark";

    const inlineTextarea = document.getElementById("handoff-inline-content") as HTMLTextAreaElement;
    inlineTextarea.value = "| Metric | Value |\n| --- | --- |\n| Warm LSP | 12ms |";

    const intentInput = document.getElementById("handoff-intent-note") as HTMLInputElement;
    intentInput.value = "Data BAB IV";
    intentInput.dispatchEvent(new Event("input"));
    expect(document.getElementById("handoff-note-counter")!.textContent).toBe("11 / 200");

    // Submit form
    const form = document.getElementById("cross-pack-handoff-form") as HTMLFormElement;
    form.dispatchEvent(new Event("submit", { cancelable: true }));

    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("execute_cross_pack_handoff", {
        request: {
          source_pack_id: "code",
          source_workspace_id: "ws_1",
          target_pack_id: "notebook",
          target_workspace_id: "nb_1",
          payload_type: "summary_note",
          title: "LSP Benchmark",
          source_rel_path: null,
          inline_content: "| Metric | Value |\n| --- | --- |\n| Warm LSP | 12ms |",
          intent_note: "Data BAB IV",
          initiated_by: "user_ui",
        },
      });
    });

    expect(onRefresh).toHaveBeenCalled();
    expect(dialog.hasAttribute("open")).toBe(false);
  });

  it("filters Diff & Audit entries by pack_id chips (code, handoff, ALL)", () => {
    const entries: AuditEntry[] = [
      {
        id: "aud_1",
        timestamp: "2026-12-10T10:00:00Z",
        tool_name: "multi_surgical_edit",
        source: "WebMCP",
        pack_id: "code",
        workspace_alias: "tauri-mcp-hub",
        target_path: "src/main.ts",
        summary: "Code edit",
        diff_text: "+a",
        tokens_saved: 50,
        can_revert: true,
        reverted: false,
      },
      {
        id: "aud_2",
        timestamp: "2026-12-10T10:02:00Z",
        tool_name: "cross_pack_handoff",
        source: "LocalAgent",
        pack_id: "handoff",
        workspace_alias: "penelitian",
        target_path: ".airlock/handoffs/hof_1.md",
        summary: "Handoff code -> notebook",
        diff_text: "+b",
        tokens_saved: 0,
        can_revert: true,
        reverted: false,
      },
    ];
    const snap = makeSnapshot(entries);
    initAuditView(() => snap, vi.fn().mockResolvedValue(undefined));
    renderAuditList(entries, () => snap);

    const listEl = document.getElementById("audit-list")!;
    expect(listEl.querySelectorAll(".audit-item").length).toBe(2);

    // Filter to code only
    document
      .querySelector<HTMLButtonElement>('#audit-pack-filters [data-pack-filter="code"]')!
      .click();
    expect(listEl.querySelectorAll(".audit-item").length).toBe(1);
    expect(listEl.textContent).toContain("multi_surgical_edit");

    // Filter to handoff only
    document
      .querySelector<HTMLButtonElement>('#audit-pack-filters [data-pack-filter="handoff"]')!
      .click();
    expect(listEl.querySelectorAll(".audit-item").length).toBe(1);
    expect(listEl.textContent).toContain("cross_pack_handoff");

    // Reset to ALL
    document
      .querySelector<HTMLButtonElement>('#audit-pack-filters [data-pack-filter="ALL"]')!
      .click();
    expect(listEl.querySelectorAll(".audit-item").length).toBe(2);
  });

  it("updates CodeAir workspace guardrail via update_workspace and passes inherit on reset", async () => {
    const snap = makeSnapshot();
    const updatedSnap = {
      ...snap,
      workspaces: [{ ...snap.workspaces[0], guardrail_override: "safe_edit", effective_guardrail: "safe_edit" }],
    } as DashboardSnapshot;
    const onSnapshot = vi.fn();
    invokeMock.mockResolvedValue(updatedSnap);

    initCodeAirView(() => snap, onSnapshot, vi.fn().mockResolvedValue(undefined));
    renderCodeAirView(snap);

    document.querySelector<HTMLButtonElement>('[data-codeair-subtab="workspaces"]')!.click();
    const guardSel = document.querySelector<HTMLSelectElement>("select.codeair-guard-select")!;
    expect(guardSel).toBeTruthy();

    guardSel.value = "safe_edit";
    guardSel.dispatchEvent(new Event("change"));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_workspace", {
        id: "ws_1",
        alias: null,
        enabled: null,
        guardrailOverride: "safe_edit",
        allowSensitiveOverride: null,
        pinned: null,
      });
    });
    expect(onSnapshot).toHaveBeenCalledWith(updatedSnap);

    invokeMock.mockClear();
    guardSel.value = "";
    guardSel.dispatchEvent(new Event("change"));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_workspace", {
        id: "ws_1",
        alias: null,
        enabled: null,
        guardrailOverride: "inherit",
        allowSensitiveOverride: null,
        pinned: null,
      });
    });
  });
});
