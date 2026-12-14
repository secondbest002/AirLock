// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BuiltinToolSummary, DashboardSnapshot } from "../types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue(null),
}));

import {
  computeActiveWebMcpCount,
  renderHubBuiltinTools,
  resetHubToolsCatalogStateForTest,
} from "../views/bridge/tools-catalog";
import {
  initCodeAirView,
  renderCodeAirView,
  resetCodeAirViewStateForTest,
} from "../views/codeair";
import {
  initPackHost,
  renderPackHostView,
  resetPackHostForTests,
} from "../views/pack-host";
import { switchTab } from "../dom";

const SAMPLE_TOOLS: BuiltinToolSummary[] = [
  {
    name: "list_workspaces",
    short_tag: "Mounted repos",
    description: "Lists all mounted workspaces.",
    owner_pack: "core",
    category: "workspace",
    in_compact: true,
    is_skill_tool: false,
    read_only: true,
    legacy_of: null,
  },
  {
    name: "core_handoff_propose",
    short_tag: "Cross-pack handoff",
    description: "Proposes a Core handoff.",
    owner_pack: "core",
    category: "handoff",
    in_compact: false,
    is_skill_tool: false,
    read_only: false,
    legacy_of: null,
  },
  {
    name: "list_skills",
    short_tag: "Discover SKILL.md",
    description: "Lists active skills.",
    owner_pack: "core",
    category: "skills",
    in_compact: true,
    is_skill_tool: true,
    read_only: true,
    legacy_of: null,
  },
  {
    name: "batch_inspect",
    short_tag: "Parallel inspect",
    description: "Compound read-only inspection.",
    owner_pack: "code",
    category: "inspect",
    in_compact: true,
    is_skill_tool: false,
    read_only: true,
    legacy_of: null,
  },
  {
    name: "lsp_query",
    short_tag: "Unified LSP & AST",
    description: "Unified IDE intelligence.",
    owner_pack: "code",
    category: "lsp",
    in_compact: true,
    is_skill_tool: false,
    read_only: true,
    legacy_of: null,
  },
  {
    name: "lsp_diagnostics",
    short_tag: "LSP errors & warnings",
    description: "Legacy diagnostics tool.",
    owner_pack: "code",
    category: "lsp",
    in_compact: false,
    is_skill_tool: false,
    read_only: true,
    legacy_of: "lsp_query",
  },
];

function makeSnapshot(overrides: Partial<DashboardSnapshot> = {}): DashboardSnapshot {
  return {
    workspace_root: "D:\\tauri-mcp-hub",
    default_workspace_id: "ws_1",
    workspaces: [
      {
        id: "ws_1",
        alias: "tauri-mcp-hub",
        path: "D:\\tauri-mcp-hub",
        enabled: true,
        is_default: true,
        exists: true,
        guardrail_mode: "autonomous",
        override_guardrail_mode: null,
      },
    ],
    builtin_tools_count: SAMPLE_TOOLS.length,
    builtin_tools: SAMPLE_TOOLS,
    server_running: true,
    server_port: 9494,
    auth_token: "tok_test",
    tunnel_running: false,
    tunnel_url: null,
    tunnel_status: "idle",
    tunnel_provider: "cloudflare",
    idle_timeout_mins: 60,
    close_to_tray: false,
    allow_sensitive_reads: false,
    guardrail_mode: "autonomous",
    command_execution_policy: "allowlist",
    command_allowlist: [],
    recent_workspaces: [],
    pinned_workspaces: [],
    git_branch: "main",
    has_cloudflare_token: false,
    cloudflare_public_url: "",
    tunnel_logs: [],
    agent_running: false,
    agent_provider: "gemini",
    openai_base_url: "",
    openai_model: "",
    anthropic_model: "",
    auto_inject_project_rules: true,
    gemini_model: "gemini-2.5-flash",
    gemini_thinking_mode: "auto",
    agent_max_steps: 20,
    agent_turn_timeout_secs: 120,
    stream_idle_timeout_secs: 45,
    pending_checkpoint: null,
    has_api_key: false,
    has_gemini_api_key: false,
    has_openai_api_key: false,
    has_anthropic_api_key: false,
    metrics: {
      tokens_saved_total: 0,
      raw_tokens_avoided: 0,
      compressed_tokens_sent: 0,
      turns_saved_total: 0,
      tool_calls_total: 0,
      recent_calls: [],
    },
    audit_logs: [],
    pending_approvals: [],
    pending_elicitations: [],
    background_jobs: [],
    downstream_mcps: [
      {
        id: "ds_nb",
        name: "NotebookAir MCP",
        namespace: "airlock_notebook",
        transport: "stdio",
        url: "",
        has_bearer_token: false,
        command: "python",
        args: [],
        enabled: true,
        status: "running",
        tools_count: 14,
        last_error: null,
        plugin_id: "plg_notebook",
      },
    ],
    aggregated_tools_count: 14,
    skills: [],
    plugins: [
      {
        id: "plg_notebook",
        name: "NotebookAir",
        version: "0.3.0",
        description: "Academic research pack",
        enabled: true,
        trusted: true,
        pack_id: "notebook",
        pack_display_name: "NotebookAir",
        has_ui: true,
        ui_title: "NotebookAir",
        ui_icon: "book-open",
        ui_nav_group: "apps",
        mcp_count: 1,
        skills_count: 2,
        commands_count: 0,
        hooks_count: 0,
        agents_count: 0,
        source_url: "",
        installed_at: "2026-12-10T00:00:00Z",
        security_findings_count: 0,
        security_highest_severity: "none",
        runtime_ready: true,
      },
    ],
    airpacks: [
      {
        pack_id: "notebook",
        display_name: "NotebookAir",
        version: "0.3.0",
        runtime_kind: "plugin_process",
        ui_kind: "sandboxed_micro_ui",
        nav_group: "apps",
        enabled: true,
        plugin_id: "plg_notebook",
        webmcp_query: "?profile=compact&mode=task&pack=notebook",
        capabilities: ["domain_mcp", "handoff"],
        accepts_handoff_types: ["summary_note"],
        builtin_allowlist: ["list_workspaces", "core_handoff_propose"],
      },
    ],
    active_lsp_servers: [],
    webmcp_default_profile: "compact",
    webmcp_expose_skills: true,
    ...overrides,
  } as DashboardSnapshot;
}

describe("Dynamic Core & Pack Tools Catalog", () => {
  beforeEach(() => {
    resetHubToolsCatalogStateForTest();
    resetCodeAirViewStateForTest();
    resetPackHostForTests();

    document.body.innerHTML = `
      <nav class="rail-nav">
        <button id="tab-btn-hub" class="rail-btn active" data-tab="hub"></button>
        <button id="tab-btn-codeair" class="rail-btn" data-tab="codeair"></button>
        <div id="rail-apps-section" hidden>
          <span id="rail-apps-count">0</span>
          <div id="rail-apps-list"></div>
        </div>
      </nav>
      <section id="panel-hub" class="view-panel active">
        <select id="sim-tool-select"></select>
        <h2 id="active-tools-heading"></h2>
        <p id="active-tools-desc"></p>
        <div id="hub-tools-filter-bar">
          <button type="button" data-hub-tool-filter="core">Core</button>
          <button type="button" data-hub-tool-filter="code">CodeAir</button>
          <button type="button" data-hub-tool-filter="all">All</button>
        </div>
        <label id="hub-tools-legacy-wrap" hidden>
          <input id="hub-tools-legacy-toggle" type="checkbox" />
        </label>
        <button id="btn-hub-open-codeair-tools" type="button" hidden></button>
        <ul id="hub-builtin-tools-grid" class="builtin-tools-grid"></ul>
      </section>
      <section id="panel-codeair" class="view-panel">
        <button id="btn-codeair-tools" type="button" aria-expanded="false" aria-controls="codeair-tools-drawer">
          Tools <span id="codeair-tools-count">0</span>
        </button>
        <div id="codeair-tools-drawer" hidden></div>
        <div id="codeair-subtabs">
          <button type="button" data-codeair-subtab="overview" class="active"></button>
        </div>
        <div id="codeair-body"></div>
      </section>
      <section id="panel-pack-host" class="view-panel">
        <div id="pack-host-icon-tile"></div>
        <h1 id="heading-pack-host"></h1>
        <span id="pack-host-version"></span>
        <span id="pack-host-badge"></span>
        <p id="pack-host-subtitle"></p>
        <button id="btn-pack-tools" hidden><span id="pack-tools-count-badge">0</span></button>
        <button id="btn-pack-copy-webmcp" hidden></button>
        <button id="btn-pack-reload"></button>
        <div id="pack-host-runtime-banner" hidden></div>
        <div id="pack-host-tools-drawer" hidden></div>
        <div id="pack-host-stage"><div id="pack-host-empty"></div></div>
      </section>
    `;
  });

  it("defaults Core Hub to Core Platform tools, filters CodeAir & legacy tools, and syncs simulator optgroups", () => {
    const snap = makeSnapshot();
    renderHubBuiltinTools(snap);

    const grid = document.getElementById("hub-builtin-tools-grid")!;
    expect(document.getElementById("active-tools-heading")!.textContent).toContain(
      "Core Platform Tools (3)"
    );
    expect(grid.querySelectorAll("li.tool-catalog-item").length).toBe(3);
    expect(grid.textContent).toContain("list_workspaces");
    expect(grid.textContent).not.toContain("batch_inspect");

    // Simulator select populated with optgroups
    const groups = document.querySelectorAll("#sim-tool-select optgroup");
    expect(groups.length).toBe(2);
    expect(groups[0].getAttribute("label")).toBe("Core Platform");
    expect(groups[1].getAttribute("label")).toBe("CodeAir Pack");

    // Switch filter to CodeAir -> hides legacy by default
    document
      .querySelector<HTMLButtonElement>('[data-hub-tool-filter="code"]')!
      .click();
    expect(grid.querySelectorAll("li.tool-catalog-item").length).toBe(2);
    expect(grid.textContent).toContain("batch_inspect");
    expect(grid.textContent).not.toContain("lsp_diagnostics");
    expect(document.getElementById("btn-hub-open-codeair-tools")!.hidden).toBe(false);

    // Enable Show Legacy -> reveals lsp_diagnostics
    const legacyToggle = document.getElementById("hub-tools-legacy-toggle") as HTMLInputElement;
    legacyToggle.checked = true;
    legacyToggle.dispatchEvent(new Event("change"));
    expect(grid.querySelectorAll("li.tool-catalog-item").length).toBe(3);
    expect(grid.textContent).toContain("lsp_diagnostics");

    // Compact WebMCP count respects expose_skills
    expect(computeActiveWebMcpCount(snap)).toBe(4);
    expect(computeActiveWebMcpCount(makeSnapshot({ webmcp_expose_skills: false }))).toBe(3);
  });

  it("renders CodeAir header Tools drawer with primary tools, collapsible legacy tools, and inherited Core tools", () => {
    const snap = makeSnapshot();
    initCodeAirView(
      () => snap,
      vi.fn(),
      vi.fn().mockResolvedValue(undefined)
    );
    renderCodeAirView(snap);

    expect(document.getElementById("codeair-tools-count")!.textContent).toBe("2");

    const drawer = document.getElementById("codeair-tools-drawer")!;
    expect(drawer.hidden).toBe(true);

    document.getElementById("btn-codeair-tools")!.click();

    expect(drawer.hidden).toBe(false);
    expect(drawer.textContent).toContain("CodeAir Active Tools (2)");
    expect(drawer.textContent).toContain("batch_inspect");
    expect(drawer.textContent).toContain("lsp_query");
    expect(drawer.textContent).toContain("Granular / Full-Profile Tools (1)");
    expect(drawer.textContent).toContain("Inherited Core Platform Tools (3)");
  });

  it("renders NotebookAir Pack Tools drawer with downstream MCP + Core allowlist", () => {
    const snap = makeSnapshot();
    initPackHost(() => snap);
    renderPackHostView(snap);
    switchTab("pack:plg_notebook");

    const toolsBtn = document.getElementById("btn-pack-tools") as HTMLButtonElement;
    const countBadge = document.getElementById("pack-tools-count-badge")!;
    const drawer = document.getElementById("pack-host-tools-drawer")!;

    expect(toolsBtn.hidden).toBe(false);
    expect(countBadge.textContent).toBe("16"); // 14 downstream + 2 allowlisted core
    expect(drawer.hidden).toBe(true);

    toolsBtn.click();
    expect(drawer.hidden).toBe(false);
    expect(drawer.textContent).toContain("NotebookAir Effective Tools (16)");
    expect(drawer.textContent).toContain("airlock_notebook__*");
    expect(drawer.textContent).toContain("list_workspaces");
    expect(drawer.textContent).toContain("core_handoff_propose");
  });
});
