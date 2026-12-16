import type {
  AgyStatusSummary,
  AuditEntry,
  AutomationRunRecord,
  AutomationSummary,
  BuiltinToolSummary,
  BundledPluginCandidate,
  DashboardSnapshot,
  DownstreamMcpSummary,
  HandoffEnvelope,
  HandoffTargetGroup,
  HttpTrafficEntry,
  JobSummary,
  LspServerSummary,
  MemoryRecord,
  OAuthClientSummary,
  PluginSummary,
  RestorePoint,
  SkillDraftRecord,
  SkillSummary,
  VerificationEntry,
  WorkspaceSummary,
} from "../types";
import type { PackWorkspaceState } from "../views/pack-host";

export type PreviewPreset = "populated" | "empty" | "alert";

export interface NotebookDocFixture {
  id: string;
  filename: string;
  title: string;
  author: string;
  year: number;
  citekey: string;
  page_count: number;
  parser_tier: string;
  retraction_status: string;
  retraction_note: string;
  rel_path: string;
}

export interface NotebookClaimFixture {
  claim_id: string;
  statement: string;
  verbatim_quote: string;
  citekey: string;
  page_no: number;
  status: string;
  similarity: number;
  doc_id: string;
}

export interface ImageInboxItemFixture {
  ingest_id: string;
  source: string;
  staging_path: string;
  detected_generator: string;
  c2pa_summary: string;
  width: number;
  height: number;
  status: string;
  bound_prompt_id: string | null;
}

export interface ImageAssetFixture {
  asset_id: string;
  title: string;
  format: string;
  has_alpha: boolean;
  version_count: number;
  c2pa_status: "verified" | "present" | "none";
  width: number;
  height: number;
  generator_tag: string;
  current_version: {
    version_id: string;
    version_num: number;
    sha256: string;
  };
}

export interface ImageVersionFixture {
  version_id: string;
  version_num: number;
  label: string;
  is_current: boolean;
  note: string;
  generator_tag: string;
  sha256: string;
}

export interface ImageBibleFixture {
  bible_id: string;
  name: string;
  kind: string;
  canon_asset_id: string;
  ref_asset_ids: string[];
}

export interface PreviewStore {
  preset: PreviewPreset;
  snapshot: DashboardSnapshot;
  restorePoints: RestorePoint[];
  automations: AutomationSummary[];
  automationRuns: AutomationRunRecord[];
  agyStatus: AgyStatusSummary;
  verificationEntries: VerificationEntry[];
  memories: MemoryRecord[];
  skillDrafts: SkillDraftRecord[];
  bundledPlugins: BundledPluginCandidate[];
  handoffs: HandoffEnvelope[];
  handoffTargets: HandoffTargetGroup[];
  packWorkspaces: Record<string, PackWorkspaceState>;
  notebookData: {
    documents: NotebookDocFixture[];
    claims: NotebookClaimFixture[];
    matrixGaps: {
      exists: boolean;
      rows_count: number;
      fill_pct: number;
      total_gaps: number;
      column_gaps: Record<string, number>;
    };
  };
  imageData: {
    watcherRunning: boolean;
    inbox: ImageInboxItemFixture[];
    assets: ImageAssetFixture[];
    versionsByAsset: Record<string, ImageVersionFixture[]>;
    bibles: ImageBibleFixture[];
    thumbsByAsset: Record<string, string>;
  };
}

function makeSvgDataUrl(svgBody: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svgBody)}`;
}

const PREVIEW_PDF_SVG = makeSvgDataUrl(
  `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="820" viewBox="0 0 640 820">
    <rect width="640" height="820" fill="#181b22"/>
    <rect x="36" y="36" width="568" height="748" rx="8" fill="#ffffff"/>
    <rect x="68" y="72" width="180" height="12" rx="3" fill="#2964dc"/>
    <rect x="68" y="102" width="460" height="18" rx="3" fill="#111318"/>
    <rect x="68" y="132" width="380" height="14" rx="3" fill="#374151"/>
    <rect x="68" y="172" width="504" height="1" fill="#e5e7eb"/>
    <rect x="68" y="196" width="490" height="10" rx="2" fill="#4b5563"/>
    <rect x="68" y="218" width="470" height="10" rx="2" fill="#4b5563"/>
    <rect x="68" y="240" width="496" height="10" rx="2" fill="#4b5563"/>
    <rect x="68" y="276" width="504" height="92" rx="6" fill="#eff6ff" stroke="#93c5fd"/>
    <text x="86" y="308" font-family="monospace" font-size="14" fill="#1d4ed8">Claim Match [kaplan2020scaling · p.4]</text>
    <text x="86" y="334" font-family="sans-serif" font-size="13" fill="#1f2937">"Test loss scales as a power law with model size, dataset size, and compute."</text>
    <rect x="68" y="400" width="504" height="180" rx="6" fill="#f9fafb" stroke="#d1d5db"/>
    <polyline points="96,544 180,505 268,470 368,448 532,424" fill="none" stroke="#2964dc" stroke-width="4"/>
    <text x="96" y="432" font-family="monospace" font-size="12" fill="#6b7280">Figure 2 · Empirical Scaling Frontier</text>
  </svg>`
);

function makeImageThumbSvg(label: string, accent: string, bg: string): string {
  return makeSvgDataUrl(
    `<svg xmlns="http://www.w3.org/2000/svg" width="384" height="256" viewBox="0 0 384 256">
      <defs>
        <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stop-color="${bg}"/>
          <stop offset="100%" stop-color="#111318"/>
        </linearGradient>
      </defs>
      <rect width="384" height="256" fill="url(#g)"/>
      <circle cx="290" cy="76" r="46" fill="${accent}" fill-opacity="0.28"/>
      <rect x="34" y="44" width="120" height="168" rx="10" fill="none" stroke="${accent}" stroke-width="2.5"/>
      <path d="M56 176 L112 104 L164 148 L224 88 L328 184" fill="none" stroke="#f3f4f6" stroke-width="3" stroke-linecap="round"/>
      <text x="34" y="232" font-family="monospace" font-size="14" fill="#f3f4f6">${label}</text>
    </svg>`
  );
}

function buildBuiltinToolsFixture(): BuiltinToolSummary[] {
  return [
    {
      name: "list_workspaces",
      short_tag: "CORE · RO",
      description: "List all mounted AirLock workspaces, aliases, and guardrail states.",
      owner_pack: "core",
      category: "workspace",
      in_compact: true,
      is_skill_tool: false,
      read_only: true,
    },
    {
      name: "core_handoff_propose",
      short_tag: "HANDOFF",
      description: "Propose and stage a verified cross-pack handoff artifact.",
      owner_pack: "core",
      category: "handoff",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "core_handoff_list",
      short_tag: "HANDOFF · RO",
      description: "Inspect recent cross-pack handoffs across CodeAir, NotebookAir, and ImageAir.",
      owner_pack: "core",
      category: "handoff",
      in_compact: true,
      is_skill_tool: false,
      read_only: true,
    },
    {
      name: "list_skills",
      short_tag: "SKILLS · RO",
      description: "Discover available Agent Skills across workspace, plugin, and global scopes.",
      owner_pack: "core",
      category: "skills",
      in_compact: true,
      is_skill_tool: true,
      read_only: true,
    },
    {
      name: "load_skill",
      short_tag: "SKILLS · RO",
      description: "Load full SKILL.md instructions on demand.",
      owner_pack: "core",
      category: "skills",
      in_compact: true,
      is_skill_tool: true,
      read_only: true,
    },
    {
      name: "memory_ops",
      short_tag: "MEMORY",
      description: "Query, trust, or save procedural memories across sessions.",
      owner_pack: "core",
      category: "memory",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "session_checkpoint",
      short_tag: "CHECKPOINT",
      description: "Read or save .airlock/HANDOFF.md session checkpoints.",
      owner_pack: "core",
      category: "session",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "batch_inspect",
      short_tag: "CODE · RO",
      description: "Compound read-only inspection: overview, find, AST outlines, search, and slices in 1 turn.",
      owner_pack: "code",
      category: "inspect",
      in_compact: true,
      is_skill_tool: false,
      read_only: true,
    },
    {
      name: "multi_surgical_edit",
      short_tag: "CODE · EDIT",
      description: "Apply atomic search/replace blocks across multiple files with SHA-256 revert snapshots.",
      owner_pack: "code",
      category: "edit",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "patch_and_verify",
      short_tag: "CODE · VERIFY",
      description: "Apply edits and immediately run targeted verification commands in 1 round-trip.",
      owner_pack: "code",
      category: "edit",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "lsp_query",
      short_tag: "CODE · LSP",
      description: "On-demand diagnostics, definitions, references, and hover info via warm LSP servers.",
      owner_pack: "code",
      category: "lsp",
      in_compact: true,
      is_skill_tool: false,
      read_only: true,
    },
    {
      name: "run_command",
      short_tag: "CODE · EXEC",
      description: "Run guarded shell commands or background command jobs with compact output.",
      owner_pack: "code",
      category: "exec",
      in_compact: true,
      is_skill_tool: false,
      read_only: false,
    },
    {
      name: "smart_search",
      short_tag: "LEGACY · RO",
      description: "Single ripgrep-style text/regex search.",
      owner_pack: "code",
      category: "inspect",
      in_compact: false,
      is_skill_tool: false,
      read_only: true,
      legacy_of: "batch_inspect",
    },
    {
      name: "read_file_range",
      short_tag: "LEGACY · RO",
      description: "Read line ranges from one or more workspace files.",
      owner_pack: "code",
      category: "inspect",
      in_compact: false,
      is_skill_tool: false,
      read_only: true,
      legacy_of: "batch_inspect",
    },
    {
      name: "surgical_edit",
      short_tag: "LEGACY · EDIT",
      description: "Single-file surgical search/replace edit.",
      owner_pack: "code",
      category: "edit",
      in_compact: false,
      is_skill_tool: false,
      read_only: false,
      legacy_of: "multi_surgical_edit",
    },
  ];
}

function buildWorkspacesFixture(): WorkspaceSummary[] {
  return [
    {
      id: "ws_main_hub",
      alias: "tauri-mcp-hub",
      path: "D:\\tauri-mcp-hub",
      enabled: true,
      is_default: true,
      guardrail_override: null,
      effective_guardrail: "autonomous",
      allow_sensitive_override: null,
      pinned: true,
      exists: true,
    },
    {
      id: "ws_docs",
      alias: "airlock-docs",
      path: "D:\\projects\\airlock-docs",
      enabled: true,
      is_default: false,
      guardrail_override: "safe_edit",
      effective_guardrail: "safe_edit",
      allow_sensitive_override: false,
      pinned: false,
      exists: true,
    },
  ];
}

function buildPluginsFixture(isAlert: boolean): PluginSummary[] {
  return [
    {
      id: "plg_notebook_preview",
      name: "airlock-notebook",
      version: "0.2.0",
      description: "Academic corpus, grounded retrieval, and claim evidence ledger.",
      source: "local:plugins/airlock-notebook",
      install_dir: "D:\\tauri-mcp-hub\\plugins\\airlock-notebook",
      enabled: true,
      trusted: true,
      manifest_sha256: "8f3c91a4b210e8d771c3a10d92a4c6e1",
      mcp_servers_count: 1,
      skills_count: 7,
      required_secrets: [],
      missing_secrets: [],
      configured_secrets: [],
      installed_at: "2026-12-14 19:20:00",
      source_kind: "bundled",
      last_scan_severity: "info",
      owned_files_count: 32,
      pack_id: "notebook",
      pack_display_name: "NotebookAir",
      runtime_kind: "uv",
      runtime_status: "ready",
      runtime_extras: [
        { id: "heavy-layout", label: "Deep PDF Layout (Docling)", est_mb: 1800 },
        { id: "heavy-semantic", label: "Multilingual SOTA Retrieval (BGE-M3)", est_mb: 2200 },
        { id: "zotero", label: "Zotero & BibTeX Sync", est_mb: 15 },
      ],
      enabled_extras: ["zotero"],
      runtime_bytes: 184 * 1024 * 1024,
      cache_bytes: 42 * 1024 * 1024,
      total_disk_bytes: 226 * 1024 * 1024,
      has_ui: true,
      ui_title: "NotebookAir",
      ui_icon: "book-open",
      ui_entry: "ui/index.html",
      ui_nav_group: "apps",
    },
    {
      id: "plg_image_preview",
      name: "airlock-image",
      version: "0.1.0",
      description: "Visual studio library, character bibles, contact sheets, and texture export.",
      source: "local:plugins/airlock-image",
      install_dir: "D:\\tauri-mcp-hub\\plugins\\airlock-image",
      enabled: true,
      trusted: true,
      manifest_sha256: "2b91d8c370fa41e660b914c5f981e0b2",
      mcp_servers_count: 1,
      skills_count: 4,
      required_secrets: [],
      missing_secrets: [],
      configured_secrets: [],
      installed_at: "2026-12-14 19:24:00",
      source_kind: "bundled",
      last_scan_severity: "info",
      owned_files_count: 24,
      pack_id: "image",
      pack_display_name: "ImageAir",
      runtime_kind: "uv",
      runtime_status: "ready",
      runtime_extras: [],
      enabled_extras: [],
      runtime_bytes: 128 * 1024 * 1024,
      cache_bytes: 19 * 1024 * 1024,
      total_disk_bytes: 147 * 1024 * 1024,
      has_ui: true,
      ui_title: "ImageAir",
      ui_icon: "image",
      ui_entry: "ui/index.html",
      ui_nav_group: "apps",
    },
    {
      id: "plg_agent_reach",
      name: "agent-reach",
      version: "1.1.0",
      description: "Read-only web platform extractor for GitHub, YouTube transcripts, Reddit, and X.",
      source: "local:plugins/agent-reach",
      install_dir: "D:\\tauri-mcp-hub\\plugins\\agent-reach",
      enabled: true,
      trusted: !isAlert,
      manifest_sha256: "5e72ab9100cf32e1",
      mcp_servers_count: 1,
      skills_count: 1,
      required_secrets: isAlert ? ["EXA_API_KEY"] : [],
      missing_secrets: isAlert ? ["EXA_API_KEY"] : [],
      configured_secrets: isAlert ? [] : ["EXA_API_KEY"],
      installed_at: "2026-12-12 10:15:00",
      source_kind: "local",
      last_scan_severity: isAlert ? "high" : "low",
      owned_files_count: 6,
    },
  ];
}

function buildDownstreamFixture(isAlert: boolean): DownstreamMcpSummary[] {
  return [
    {
      id: "plg_notebook_preview::notebook",
      name: "airlock-notebook (notebook)",
      namespace: "notebook",
      transport: "stdio",
      url: "",
      has_bearer_token: false,
      command: "uv",
      args: ["run", "--no-sync", "--project", "plugins/airlock-notebook", "python", "server/notebook_mcp.py"],
      enabled: true,
      status: isAlert ? "error" : "ready",
      tools_count: 8,
      last_error: isAlert ? "Simulated cold-start timeout after 20s waiting for uv lock." : null,
      plugin_id: "plg_notebook_preview",
    },
    {
      id: "plg_image_preview::image",
      name: "airlock-image (image)",
      namespace: "image",
      transport: "stdio",
      url: "",
      has_bearer_token: false,
      command: "uv",
      args: ["run", "--no-sync", "--project", "plugins/airlock-image", "python", "server/image_mcp.py"],
      enabled: true,
      status: "lazy",
      tools_count: 7,
      last_error: null,
      plugin_id: "plg_image_preview",
    },
    {
      id: "plg_agent_reach::agent_reach",
      name: "agent-reach",
      namespace: "agent_reach",
      transport: "stdio",
      url: "",
      has_bearer_token: false,
      command: "python",
      args: ["plugins/agent-reach/server/agent_reach_mcp.py"],
      enabled: true,
      status: "ready",
      tools_count: 4,
      last_error: null,
      plugin_id: "plg_agent_reach",
    },
  ];
}

function buildSkillsFixture(): SkillSummary[] {
  return [
    {
      name: "claim-evidence-ledger",
      description: "Verify thesis claims against indexed PDF quotes and citekeys before drafting.",
      scope: "plugin",
      source_label: "airlock-notebook",
      plugin_id: "plg_notebook_preview",
      enabled: true,
      dir_path: "plugins/airlock-notebook/skills/claim-evidence-ledger",
      resource_files: ["SKILL.md"],
      allowed_tools: ["notebook__notebook_ledger", "notebook__notebook_read"],
      catalog_tokens_est: 28,
      body_tokens_est: 410,
      parse_error: null,
    },
    {
      name: "pdf-visual-inspector",
      description: "Inspect rendered PDF pages and figures visually before citing numbers.",
      scope: "plugin",
      source_label: "airlock-notebook",
      plugin_id: "plg_notebook_preview",
      enabled: true,
      dir_path: "plugins/airlock-notebook/skills/pdf-visual-inspector",
      resource_files: ["SKILL.md", "references/visual-triage-checklist.md"],
      allowed_tools: ["notebook__notebook_read"],
      catalog_tokens_est: 31,
      body_tokens_est: 520,
      parse_error: null,
    },
    {
      name: "character-style-consistency",
      description: "Lock canon anchors and reference slots across multi-angle character iterations.",
      scope: "plugin",
      source_label: "airlock-image",
      plugin_id: "plg_image_preview",
      enabled: true,
      dir_path: "plugins/airlock-image/skills/character-style-consistency",
      resource_files: ["SKILL.md", "references/multi-angle-sheet.md"],
      allowed_tools: ["image__image_bible", "image__image_prompt"],
      catalog_tokens_est: 29,
      body_tokens_est: 460,
      parse_error: null,
    },
    {
      name: "airlock-preview-workflow",
      description: "Verify UI changes in Vite browser preview mode and run Edge CDP screenshot audit.",
      scope: "workspace",
      source_label: "@tauri-mcp-hub",
      plugin_id: null,
      enabled: true,
      dir_path: ".airlock/skills/airlock-preview-workflow",
      resource_files: ["SKILL.md"],
      allowed_tools: ["batch_inspect", "run_command"],
      catalog_tokens_est: 26,
      body_tokens_est: 340,
      parse_error: null,
    },
    {
      name: "modern-web-guidance",
      description: "Prefer native HTML/CSS/Web APIs like popover, dialog, container queries, and @layer.",
      scope: "global",
      source_label: "~/.agents/skills",
      plugin_id: null,
      enabled: true,
      dir_path: "C:\\Users\\EmptyX\\.agents\\skills\\modern-web-guidance",
      resource_files: ["SKILL.md"],
      allowed_tools: [],
      catalog_tokens_est: 24,
      body_tokens_est: 290,
      parse_error: null,
    },
  ];
}

function buildAuditFixture(): AuditEntry[] {
  return [
    {
      id: "aud_101",
      timestamp: "2026-12-14 21:58:12",
      source: "WebMCP",
      tool_name: "multi_surgical_edit",
      target_path: "src/views/pack-host.ts",
      summary: "Wire Vite preview URL resolver in buildPackUiUrl",
      diff_text: [
        "--- a/src/views/pack-host.ts",
        "+++ b/src/views/pack-host.ts",
        "@@ -198,6 +198,10 @@ export function buildPackUiUrl(",
        "   loc: Pick<Location, \"protocol\" | \"hostname\"> = window.location,",
        "-  userAgent: string = navigator.userAgent",
        "+  userAgent: string = navigator.userAgent,",
        "+  previewMode = import.meta.env.MODE === \"preview\"",
        " ): string {",
        "+  if (previewMode) {",
        "+    return `/__airlock-pack/${encodeURIComponent(plugin.id)}/${encodeURIComponent(entryFile)}`;",
        "+  }",
      ].join("\n"),
      can_revert: true,
      reverted: false,
      tokens_saved: 1840,
      original_blob_hash: "a1b2c3d4e5f6",
      post_edit_hash: "f6e5d4c3b2a1",
      group_id: "turn_20261214_1",
      workspace_id: "ws_main_hub",
      workspace_alias: "tauri-mcp-hub",
      pack_id: "code",
    },
    {
      id: "aud_102",
      timestamp: "2026-12-14 21:54:03",
      source: "LocalAgent",
      tool_name: "patch_and_verify",
      target_path: "src/main.ts",
      summary: "Boot browser preview controller outside Tauri shell",
      diff_text: [
        "--- a/src/main.ts",
        "+++ b/src/main.ts",
        "@@ -820,4 +820,5 @@ async function init(): Promise<void> {",
        "-  if (isTauri) {",
        "+  const isPreview = import.meta.env.MODE === \"preview\";",
        "+  if (isTauri || isPreview) {",
      ].join("\n"),
      can_revert: true,
      reverted: false,
      tokens_saved: 1290,
      original_blob_hash: "11aa22bb33cc",
      post_edit_hash: "44dd55ee66ff",
      group_id: "turn_20261214_1",
      workspace_id: "ws_main_hub",
      workspace_alias: "tauri-mcp-hub",
      pack_id: "code",
    },
    {
      id: "aud_103",
      timestamp: "2026-12-14 21:41:28",
      source: "WebMCP",
      tool_name: "notebook__notebook_ledger",
      target_path: ".notebookair/ledger.sqlite",
      summary: "Verified claim C-014 against kaplan2020scaling p.4 (96% similarity)",
      diff_text: null,
      can_revert: false,
      reverted: false,
      tokens_saved: 620,
      workspace_id: "ws_nb_1",
      workspace_alias: "skripsi-bab2",
      pack_id: "notebook",
    },
    {
      id: "aud_104",
      timestamp: "2026-12-14 21:32:09",
      source: "Simulator",
      tool_name: "core_handoff_propose",
      target_path: ".airlock/handoffs/hnd_001.md",
      summary: "Handoff benchmark_data from @tauri-mcp-hub to NotebookAir",
      diff_text: null,
      can_revert: false,
      reverted: false,
      tokens_saved: 410,
      workspace_id: "ws_main_hub",
      workspace_alias: "tauri-mcp-hub",
      pack_id: "handoff",
    },
  ];
}

function buildTrafficFixture(isAlert: boolean): HttpTrafficEntry[] {
  return [
    {
      timestamp: "21:58:14",
      method: "POST",
      path: "/mcp?profile=compact",
      rpc_method: "tools/call:batch_inspect",
      status: 200,
      duration_ms: 42,
      note: "mode: task | pack: code · 6 files · 2,840 chars",
      request_preview: '{"method":"tools/call","params":{"name":"batch_inspect"}}',
      response_preview:
        '[HARNESS_HINT: Active checkpoint (@airlock-studio) ready.]\n=== WORKSPACE RULES (@airlock-studio) ===\n{"result":{"content":[{"type":"text","text":"..."}]}}',
    },
    {
      timestamp: "21:57:50",
      method: "POST",
      path: "/mcp?pack=notebook",
      rpc_method: "tools/call:notebook__notebook_sync",
      status: isAlert ? 504 : 200,
      duration_ms: isAlert ? 20014 : 318,
      note: isAlert ? "Timeout 20s waiting for stdio MCP" : "12 docs indexed (FTS5)",
    },
    {
      timestamp: "21:57:12",
      method: "POST",
      path: "/mcp?profile=compact",
      rpc_method: "tools/call:lsp_query",
      status: 200,
      duration_ms: 28,
      note: "rust-analyzer · 0 diagnostics",
    },
    {
      timestamp: "21:56:39",
      method: "POST",
      path: "/mcp?profile=compact",
      rpc_method: "tools/call:multi_surgical_edit",
      status: 200,
      duration_ms: 61,
      note: "2 files edited · snapshot aud_101",
      response_preview: "AUTO_PROMOTED_TO_BACKGROUND_JOB job-preview-01",
    },
    {
      timestamp: "21:55:11",
      method: "POST",
      path: "/mcp",
      rpc_method: "tools/list",
      status: 200,
      duration_ms: 4,
      note: "Compact profile (13 tools)",
    },
    {
      timestamp: "21:54:02",
      method: "GET",
      path: "/health",
      rpc_method: null,
      status: 200,
      duration_ms: 2,
      note: "Self-test OK",
    },
  ];
}

function buildJobsFixture(isAlert: boolean): JobSummary[] {
  return [
    {
      job_id: "job_audit_01",
      command: "node scripts/ui-audit.mjs --themes=dark,light",
      label: "UI Visual Audit (Headless Edge)",
      workspace_alias: "tauri-mcp-hub",
      source: "WebMCP",
      status: "running",
      exit_code: null,
      started_at: "21:57:40",
      elapsed_secs: 14,
      timeout_secs: 120,
      line_count: 19,
      idle_secs: 1,
      last_line: "[audit] 15-codeair-overview (dark) PASS 1280x820",
    },
    {
      job_id: "job_vitest_02",
      command: "npm run typecheck && npm test",
      label: "Frontend Typecheck & Vitest",
      workspace_alias: "tauri-mcp-hub",
      source: "CodeAir",
      status: isAlert ? "failed" : "completed",
      exit_code: isAlert ? 1 : 0,
      started_at: "21:53:10",
      elapsed_secs: 6,
      timeout_secs: 60,
      line_count: 42,
      idle_secs: 0,
      last_line: isAlert
        ? "FAIL src/__tests__/pack-host.test.ts > expected 200 got 404"
        : "Test Files  16 passed (16)",
      stall_hint: isAlert ? "Check failing assertion in pack-host.test.ts" : null,
    },
  ];
}

function buildLspFixture(): LspServerSummary[] {
  return [
    {
      key: "rust::ws_main_hub",
      lang_id: "rust",
      workspace_alias: "tauri-mcp-hub",
      workspace_path: "D:\\tauri-mcp-hub",
      command: "rust-analyzer",
      status: "running",
      idle_secs: 24,
      open_docs_count: 4,
      diagnostics_count: 0,
    },
    {
      key: "typescript::ws_main_hub",
      lang_id: "typescript",
      workspace_alias: "tauri-mcp-hub",
      workspace_path: "D:\\tauri-mcp-hub",
      command: "typescript-language-server --stdio",
      status: "warm",
      idle_secs: 48,
      open_docs_count: 7,
      diagnostics_count: 1,
    },
  ];
}

function buildOAuthFixture(): OAuthClientSummary[] {
  return [
    {
      client_id: "oauth_gemini_web_01",
      client_name: "Gemini Web (OAuth 2.1)",
      trusted: true,
      redirect_uris: ["https://gemini.google.com/oauth/callback"],
      active_access_tokens: 1,
      active_refresh_tokens: 1,
      created_at_epoch: 1797200000,
      last_used_epoch: 1797257000,
      policy: {
        allowed_workspaces: ["tauri-mcp-hub"],
        force_read_only: false,
        tool_allowlist: [],
        tool_denylist: [],
      },
    },
    {
      client_id: "oauth_cursor_ro_02",
      client_name: "Cursor Read-Only Reviewer",
      trusted: false,
      redirect_uris: ["http://127.0.0.1:49211/callback"],
      active_access_tokens: 0,
      active_refresh_tokens: 1,
      created_at_epoch: 1797150000,
      last_used_epoch: 1797210000,
      policy: {
        allowed_workspaces: [],
        force_read_only: true,
        tool_allowlist: ["batch_inspect", "lsp_query"],
        tool_denylist: ["run_command"],
      },
    },
  ];
}

function buildAutomationsFixture(isAlert: boolean): {
  rules: AutomationSummary[];
  runs: AutomationRunRecord[];
} {
  const rules: AutomationSummary[] = [
    {
      id: "auto_ui_audit",
      name: "Nightly UI Visual & Wiring Audit",
      description: "Runs Vite preview + headless Edge screenshot matrix across all views.",
      enabled: true,
      workspace_alias: "tauri-mcp-hub",
      trigger_kind: "cron",
      interval_mins: 60,
      cron_expr: "0 */6 * * *",
      webhook_secret: "",
      action_kind: "shell",
      shell_command: "npm run typecheck && npm run ui:audit",
      preflight_trigger: "on_nonzero",
      mcp_tool_name: "",
      mcp_tool_args_json: "{}",
      prompt: "",
      model_override: "",
      effort_override: "",
      guardrail_override: "read_only",
      use_worktree: false,
      agy_sandbox: false,
      timeout_secs: 180,
      overlap_policy: "skip_if_running",
      catch_up_policy: "skip_missed",
      notify_webhook_url: "",
      save_artifact: true,
      paused_reason: null,
      next_run_epoch: 1797264000,
      last_run_at: "2026-12-14 21:30:00",
      last_status: isAlert ? "failed" : "success",
      is_running: false,
      created_at: "2026-12-12 09:00:00",
      updated_at: "2026-12-14 21:30:00",
    },
    {
      id: "auto_nb_sync",
      name: "Sync Research Corpus & Check Claims",
      description: "Refreshes NotebookAir FTS5 index when new PDFs land in Skripsi folder.",
      enabled: true,
      workspace_alias: "tauri-mcp-hub",
      trigger_kind: "interval",
      interval_mins: 30,
      cron_expr: "",
      webhook_secret: "",
      action_kind: "mcp_tool",
      shell_command: "",
      preflight_trigger: "on_nonzero",
      mcp_tool_name: "notebook__notebook_sync",
      mcp_tool_args_json: '{"mode":"incremental"}',
      prompt: "",
      model_override: "",
      effort_override: "",
      guardrail_override: "safe_edit",
      use_worktree: false,
      agy_sandbox: false,
      timeout_secs: 120,
      overlap_policy: "skip_if_running",
      catch_up_policy: "run_once_on_wake",
      notify_webhook_url: "",
      save_artifact: false,
      paused_reason: isAlert ? "Auto-paused after 3 consecutive cold-start timeouts" : null,
      next_run_epoch: isAlert ? null : 1797260400,
      last_run_at: "2026-12-14 21:15:00",
      last_status: isAlert ? "failed" : "success",
      is_running: false,
      created_at: "2026-12-13 11:00:00",
      updated_at: "2026-12-14 21:15:00",
    },
  ];

  const runs: AutomationRunRecord[] = [
    {
      id: "run_901",
      automation_id: "auto_ui_audit",
      automation_name: "Nightly UI Visual & Wiring Audit",
      trigger_source: "manual",
      status: isAlert ? "failed" : "success",
      started_at: "2026-12-14 21:30:00",
      finished_at: "2026-12-14 21:30:09",
      duration_ms: 8940,
      exit_code: isAlert ? 1 : 0,
      summary: isAlert ? "1 view failed horizontal overflow check" : "21/21 views passed CDP visual & wiring checks",
      output_text: isAlert
        ? "ERROR: 12-monitor-lsp exceeded panel width by 24px"
        : "PASS: 21/21 views rendered cleanly with 0 console errors.",
      worktree_branch: null,
      artifact_id: null,
      error_text: isAlert ? "Horizontal overflow detected" : null,
    },
    {
      id: "run_900",
      automation_id: "auto_nb_sync",
      automation_name: "Sync Research Corpus & Check Claims",
      trigger_source: "interval",
      status: "success",
      started_at: "2026-12-14 21:00:00",
      finished_at: "2026-12-14 21:00:03",
      duration_ms: 3120,
      exit_code: 0,
      summary: "12 documents verified, 0 new retractions",
      output_text: '{"status":"completed","indexed":12,"new_chunks":184}',
      worktree_branch: null,
      artifact_id: null,
      error_text: null,
    },
  ];

  return { rules, runs };
}

function buildVerificationAndMemoryFixture(isAlert: boolean): {
  entries: VerificationEntry[];
  memories: MemoryRecord[];
} {
  const entries: VerificationEntry[] = [
    {
      id: "ver_1",
      workspace_id: "ws_main_hub",
      claim: "Frontend strict TypeScript check passes cleanly",
      command: "npm run typecheck",
      covered_paths: ["src/main.ts", "src/views/pack-host.ts"],
      covered_hashes: { "src/main.ts": "44dd55ee" },
      last_exit_code: 0,
      last_output_excerpt: "tsc --noEmit exited with 0",
      status: "Pass",
      waiver_reason: null,
      verified_at: "2026-12-14 21:55:00",
      git_head: "4ef65e2",
    },
    {
      id: "ver_2",
      workspace_id: "ws_main_hub",
      claim: "Pack micro-UI sandbox handshake works in Vite preview",
      command: "npm run ui:audit --views=20-notebookair,21-imageair",
      covered_paths: ["src/views/pack-host.ts"],
      covered_hashes: { "src/views/pack-host.ts": "f6e5d4c3" },
      last_exit_code: isAlert ? 1 : 0,
      last_output_excerpt: isAlert ? "Timeout waiting for notebook__notebook_sync" : "PASS (2/2 pack apps)",
      status: isAlert ? "Fail" : "Pass",
      waiver_reason: null,
      verified_at: "2026-12-14 21:56:00",
      git_head: "4ef65e2",
    },
    {
      id: "ver_3",
      workspace_id: "ws_main_hub",
      claim: "Cargo clippy clean on Windows target",
      command: "cargo clippy --all-targets -- -D warnings",
      covered_paths: ["src-tauri/src/lib.rs"],
      covered_hashes: {},
      last_exit_code: 0,
      last_output_excerpt: "Deferred to GitHub Actions CI",
      status: "Stale",
      waiver_reason: null,
      verified_at: "2026-12-14 14:11:00",
      git_head: "673fe7f",
    },
  ];

  const memories: MemoryRecord[] = [
    {
      id: "mem_1",
      workspace_id: "ws_main_hub",
      tier: "recipe",
      trigger_pattern: "Preview AirLock UI without compiling Rust on Celeron N4000",
      steps: "Run npm run dev:preview -> open localhost:1420/?mode=full -> toggle presets in HUD",
      outcome: "Instant live HMR for shell, CodeAir, NotebookAir, and ImageAir",
      lesson: "Send Access-Control-Allow-Origin: * on /__airlock-pack/ so sandboxed iframe fonts load.",
      covered_paths: ["vite.config.ts", "src/views/pack-host.ts"],
      code_hash: "a1b2c3",
      strength: 4.6,
      reuse_count: 9,
      provenance: "verified_run",
      trust_level: "trusted",
      valid_from: "2026-12-14 20:00:00",
      valid_until: null,
      supersedes_id: null,
      last_used_at: "2026-12-14 21:58:00",
      created_at: "2026-12-14 20:00:00",
    },
    {
      id: "mem_2",
      workspace_id: "ws_main_hub",
      tier: "playbook",
      trigger_pattern: "Avoid heavy local cargo builds on 2-core Celeron",
      steps: "Verify frontend locally (tsc + vitest + ui:audit), push branch, monitor gh run watch",
      outcome: "Zero thermal throttling locally while maintaining full Rust test coverage",
      lesson: "CI windows-latest completes Rust test + clippy + release builds reliably.",
      covered_paths: [".github/workflows/ci.yml"],
      code_hash: "b2c3d4",
      strength: 4.9,
      reuse_count: 14,
      provenance: "user_rule",
      trust_level: "trusted",
      valid_from: "2026-12-10 08:00:00",
      valid_until: null,
      supersedes_id: null,
      last_used_at: "2026-12-14 21:50:00",
      created_at: "2026-12-10 08:00:00",
    },
    {
      id: "mem_3",
      workspace_id: "ws_main_hub",
      tier: "profile",
      trigger_pattern: "Sandboxed micro-UI postMessage nonce handshake",
      steps: "Wait for airlock:ready -> emit airlock:init with mountNonce -> pin event.source",
      outcome: "Secure opaque-origin isolation without allow-same-origin",
      lesson: "Candidate memory awaiting repeated verification across Windows Tauri WebView2.",
      covered_paths: ["src/views/pack-host.ts"],
      code_hash: null,
      strength: isAlert ? 0.35 : 2.8,
      reuse_count: 2,
      provenance: "agent_inferred",
      trust_level: isAlert ? "quarantined" : "candidate",
      valid_from: "2026-12-14 18:00:00",
      valid_until: null,
      supersedes_id: null,
      last_used_at: "2026-12-14 18:00:00",
      created_at: "2026-12-14 18:00:00",
    },
  ];

  return { entries, memories };
}

function buildHandoffsFixture(): {
  handoffs: HandoffEnvelope[];
  targets: HandoffTargetGroup[];
} {
  const handoffs: HandoffEnvelope[] = [
    {
      id: "hnd_001",
      created_at: "2026-12-14 21:32:09",
      delivered_at: "2026-12-14 21:32:10",
      source_pack_id: "code",
      source_workspace_id: "ws_main_hub",
      source_workspace_alias: "tauri-mcp-hub",
      target_pack_id: "notebook",
      target_workspace_id: "ws_nb_1",
      target_workspace_alias: "skripsi-bab2",
      payload_type: "benchmark_data",
      title: "webmcp-latency-report.md",
      intent_note: "Grounded benchmark tables for Chapter 4 evaluation section.",
      source_rel_path: "walkthrough.md",
      staged_rel_path: ".airlock/handoffs/hnd_001.md",
      sha256: "9b1f84d10a2c",
      size_bytes: 4820,
      initiated_by: "user_ui",
      status: "delivered",
      audit_entry_id: "aud_104",
    },
  ];

  const targets: HandoffTargetGroup[] = [
    {
      pack_id: "notebook",
      display_name: "NotebookAir",
      workspaces: [
        {
          id: "ws_nb_1",
          alias: "skripsi-bab2",
          display_name: "Skripsi Bab 2 (LLM Evaluation)",
          root_path: "D:\\Research\\skripsi-bab2",
          pack_id: "notebook",
          guardrail_mode: "safe_edit",
          is_default_for_pack: true,
          enabled: true,
          exists: true,
        },
      ],
    },
    {
      pack_id: "image",
      display_name: "ImageAir",
      workspaces: [
        {
          id: "ws_img_1",
          alias: "studio-assets",
          display_name: "Studio Visual Assets",
          root_path: "D:\\Assets\\studio-assets",
          pack_id: "image",
          guardrail_mode: "safe_edit",
          is_default_for_pack: true,
          enabled: true,
          exists: true,
        },
      ],
    },
  ];

  return { handoffs, targets };
}

function buildNotebookDocsFixture(): NotebookDocFixture[] {
  return [
    {
      id: "doc_kaplan2020",
      filename: "kaplan_2020_scaling_laws.pdf",
      title: "Scaling Laws for Neural Language Models",
      author: "Kaplan et al.",
      year: 2020,
      citekey: "kaplan2020scaling",
      page_count: 30,
      parser_tier: "lite+fts5",
      retraction_status: "clear",
      retraction_note: "Verified DOI · No retraction flags",
      rel_path: "papers/kaplan_2020_scaling_laws.pdf",
    },
    {
      id: "doc_lewis2020",
      filename: "lewis_2020_rag.pdf",
      title: "Retrieval-Augmented Generation for Knowledge-Intensive NLP Tasks",
      author: "Lewis et al.",
      year: 2020,
      citekey: "lewis2020rag",
      page_count: 19,
      parser_tier: "lite+fts5",
      retraction_status: "clear",
      retraction_note: "Verified DOI",
      rel_path: "papers/lewis_2020_rag.pdf",
    },
    {
      id: "doc_legacy2021",
      filename: "smith_2021_prompt_draft.pdf",
      title: "Unverified Synthetic Corpus Benchmarks (Preprint)",
      author: "Smith & Doe",
      year: 2021,
      citekey: "smith2021unverified",
      page_count: 12,
      parser_tier: "lite",
      retraction_status: "warning",
      retraction_note: "Missing DOI metadata; check dataset provenance before citing",
      rel_path: "papers/smith_2021_prompt_draft.pdf",
    },
  ];
}

function buildNotebookClaimsFixture(): NotebookClaimFixture[] {
  return [
    {
      claim_id: "C-014",
      statement: "Cross-entropy test loss follows a smooth power-law trend across orders of magnitude of compute.",
      verbatim_quote: "Performance depends strongly on scale, weakly on model shape.",
      citekey: "kaplan2020scaling",
      page_no: 4,
      status: "VERIFIED",
      similarity: 0.96,
      doc_id: "doc_kaplan2020",
    },
    {
      claim_id: "C-015",
      statement: "Non-parametric dense retrieval improves factual accuracy on open-domain QA without retraining.",
      verbatim_quote: "RAG models generate more specific, diverse and factual language than parametric baselines.",
      citekey: "lewis2020rag",
      page_no: 2,
      status: "VERIFIED",
      similarity: 0.93,
      doc_id: "doc_lewis2020",
    },
    {
      claim_id: "C-016",
      statement: "Synthetic benchmarks alone guarantee zero hallucination in citation generation.",
      verbatim_quote: "Claim quote not located verbatim in source PDF.",
      citekey: "smith2021unverified",
      page_no: 7,
      status: "UNVERIFIED",
      similarity: 0.42,
      doc_id: "doc_legacy2021",
    },
  ];
}

function buildImageFixtures() {
  const assets: ImageAssetFixture[] = [
    {
      asset_id: "img_hero_01",
      title: "aria_tactical_front_v3.png",
      format: "PNG",
      has_alpha: true,
      version_count: 3,
      c2pa_status: "present",
      width: 1024,
      height: 1024,
      generator_tag: "nano-banana-3",
      current_version: {
        version_id: "v3",
        version_num: 2,
        sha256: "e8a1b4f290c3d7128890ab12cd34ef56",
      },
    },
    {
      asset_id: "img_sheet_02",
      title: "aria_turnaround_45deg.webp",
      format: "WEBP",
      has_alpha: false,
      version_count: 2,
      c2pa_status: "none",
      width: 1536,
      height: 1024,
      generator_tag: "gpt-image-2.6",
      current_version: {
        version_id: "v2",
        version_num: 1,
        sha256: "7f4d19a0e328bc901122334455667788",
      },
    },
    {
      asset_id: "img_tex_03",
      title: "steel_bulkhead_diffuse.tga",
      format: "TGA",
      has_alpha: true,
      version_count: 1,
      c2pa_status: "none",
      width: 512,
      height: 512,
      generator_tag: "manual",
      current_version: {
        version_id: "v1",
        version_num: 0,
        sha256: "44bb99cc00112233445566778899aabb",
      },
    },
  ];

  const thumbsByAsset: Record<string, string> = {
    img_hero_01: makeImageThumbSvg("ARIA FRONT v3 (PNG)", "#2964dc", "#1b2436"),
    img_sheet_02: makeImageThumbSvg("TURNAROUND 45° (WEBP)", "#34d399", "#172b27"),
    img_tex_03: makeImageThumbSvg("BULKHEAD DIFFUSE (TGA)", "#f59e0b", "#2c2216"),
  };

  return {
    watcherRunning: true,
    inbox: [
      {
        ingest_id: "ing_01",
        source: "clipboard",
        staging_path: ".imageair/ingest_staging/ing_01_gemini_aria_profile_draft.png",
        detected_generator: "nano-banana-3",
        c2pa_summary: "C2PA/JUMBF metadata present (generator: nano-banana-3)",
        width: 1024,
        height: 1024,
        status: "bound",
        bound_prompt_id: "prm_preview_01",
      },
    ],
    assets,
    versionsByAsset: {
      img_hero_01: [
        {
          version_id: "v1",
          version_num: 0,
          label: "Original",
          is_current: false,
          note: "Initial canon seed",
          generator_tag: "nano-banana-3",
          sha256: "a100b200c300d400e500f60011223344",
        },
        {
          version_id: "v2",
          version_num: 1,
          label: "v1",
          is_current: false,
          note: "Adjusted jacket silhouette",
          generator_tag: "nano-banana-3",
          sha256: "b200c300d400e500f600112233445566",
        },
        {
          version_id: "v3",
          version_num: 2,
          label: "v2",
          is_current: true,
          note: "Corrected visor rim highlight",
          generator_tag: "nano-banana-3",
          sha256: "e8a1b4f290c3d7128890ab12cd34ef56",
        },
      ],
      img_sheet_02: [
        {
          version_id: "v1",
          version_num: 0,
          label: "Original",
          is_current: false,
          note: "Base 45-deg pose",
          generator_tag: "gpt-image-2.6",
          sha256: "c300d400e500f6001122334455667788",
        },
        {
          version_id: "v2",
          version_num: 1,
          label: "v1",
          is_current: true,
          note: "Matched studio key light",
          generator_tag: "gpt-image-2.6",
          sha256: "7f4d19a0e328bc901122334455667788",
        },
      ],
      img_tex_03: [
        {
          version_id: "v1",
          version_num: 0,
          label: "Original",
          is_current: true,
          note: "Imported 24-bit TGA",
          generator_tag: "manual",
          sha256: "44bb99cc00112233445566778899aabb",
        },
      ],
    },
    bibles: [
      {
        bible_id: "bible_aria",
        name: "Aria — Precision Cyberpunk Scout",
        kind: "character",
        canon_asset_id: "img_hero_01",
        ref_asset_ids: ["img_hero_01", "img_sheet_02"],
      },
    ],
    thumbsByAsset,
  };
}

export function createPreviewState(preset: PreviewPreset = "populated"): PreviewStore {
  const builtinTools = buildBuiltinToolsFixture();
  const isEmpty = preset === "empty";
  const isAlert = preset === "alert";

  const workspaces = isEmpty
    ? [buildWorkspacesFixture()[0]]
    : buildWorkspacesFixture();

  const plugins = isEmpty ? [] : buildPluginsFixture(isAlert);
  const downstream = isEmpty ? [] : buildDownstreamFixture(isAlert);
  const skills = isEmpty ? [] : buildSkillsFixture();
  const auditLogs = isEmpty ? [] : buildAuditFixture();
  const httpTraffic = isEmpty ? [] : buildTrafficFixture(isAlert);
  const backgroundJobs = isEmpty ? [] : buildJobsFixture(isAlert);
  const activeLspServers = isEmpty ? [] : buildLspFixture();
  const oauthClients = isEmpty ? [] : buildOAuthFixture();
  const automations = isEmpty ? { rules: [], runs: [] } : buildAutomationsFixture(isAlert);
  const ledger = isEmpty ? { entries: [], memories: [] } : buildVerificationAndMemoryFixture(isAlert);
  const handoffs = isEmpty ? { handoffs: [], targets: [] } : buildHandoffsFixture();

  const snapshot: DashboardSnapshot = {
    workspace_root: workspaces[0].path,
    default_workspace_id: workspaces[0].id,
    workspaces,
    builtin_tools_count: builtinTools.length,
    builtin_tools: builtinTools,
    server_running: !isEmpty,
    server_port: 9494,
    auth_token: "al_preview_7f8a9c0e1d2b3a4f5e6d7c8b9a0f1e2d",
    tunnel_running: !isEmpty && !isAlert,
    tunnel_url: !isEmpty && !isAlert ? "https://airlock-studio-preview.trycloudflare.com" : null,
    tunnel_status: !isEmpty && !isAlert ? "Connected (HTTP/2)" : isAlert ? "Tunnel disconnected" : "Inactive",
    tunnel_provider: "cloudflare",
    idle_timeout_mins: 0,
    close_to_tray: true,
    allow_sensitive_reads: isAlert,
    guardrail_mode: isAlert ? "safe_edit" : "autonomous",
    command_execution_policy: isAlert ? "hitl" : "guarded",
    command_allowlist: ["cargo", "npm", "npx", "tsc", "pytest", "git status", "git diff"],
    recent_workspaces: workspaces.map((w) => w.path),
    pinned_workspaces: [workspaces[0].path],
    git_branch: "feat/consolidation-stabilization",
    has_cloudflare_token: false,
    cloudflare_public_url: "",
    tunnel_logs: isEmpty
      ? []
      : [
          "[21:54:01] INF Registered tunnel connection connIndex=0",
          "[21:54:02] INF Your quick Tunnel has been created! https://airlock-studio-preview.trycloudflare.com",
          "[21:58:14] RPC POST /mcp?profile=compact tools/call:batch_inspect -> 200 (42ms)",
        ],
    agent_running: false,
    agent_provider: "antigravity",
    openai_base_url: "https://api.openai.com/v1",
    openai_model: "gpt-4.1",
    anthropic_model: "claude-sonnet-4",
    auto_inject_project_rules: true,
    gemini_model: "gemini-2.5-pro",
    gemini_thinking_mode: "auto",
    agent_max_steps: 20,
    agent_turn_timeout_secs: 180,
    stream_idle_timeout_secs: 45,
    pending_checkpoint: null,
    has_api_key: true,
    has_gemini_api_key: true,
    has_openai_api_key: false,
    has_anthropic_api_key: false,
    metrics: {
      tokens_saved_total: isEmpty ? 0 : 184_920,
      turns_saved_total: isEmpty ? 0 : 142,
      tool_calls_total: isEmpty ? 0 : 418,
    },
    audit_logs: auditLogs,
    http_traffic: httpTraffic,
    oauth_clients: oauthClients,
    pending_oauth_requests: [],
    pending_tool_approvals: [],
    pending_elicitations: [],
    background_jobs: backgroundJobs,
    downstream_mcps: downstream,
    aggregated_tools_count: downstream.reduce((sum, d) => sum + d.tools_count, 0),
    skills,
    external_skill_dirs: isEmpty ? [] : ["~/.agents/skills"],
    require_workspace_skill_trust: isAlert,
    plugins,
    airpacks: [
      {
        pack_id: "code",
        display_name: "CodeAir",
        version: "1.0.0",
        runtime_kind: "first_party_native",
        ui_kind: "native_shell_view",
        nav_group: "apps",
        enabled: true,
        plugin_id: null,
        webmcp_query: "?pack=code",
        capabilities: ["inspect", "edit", "lsp", "jobs", "checkpoints"],
        accepts_handoff_types: ["spec_markdown", "summary_note", "artifact_file"],
      },
      ...(!isEmpty
        ? [
            {
              pack_id: "notebook",
              display_name: "NotebookAir",
              version: "0.2.0",
              runtime_kind: "plugin_process" as const,
              ui_kind: "sandboxed_micro_ui" as const,
              nav_group: "apps",
              enabled: true,
              plugin_id: "plg_notebook_preview",
              webmcp_query: "?pack=notebook",
              capabilities: ["fts5", "claims", "matrix", "pdf_render"],
              accepts_handoff_types: ["benchmark_data", "summary_note", "artifact_file"],
            },
            {
              pack_id: "image",
              display_name: "ImageAir",
              version: "0.1.0",
              runtime_kind: "plugin_process" as const,
              ui_kind: "sandboxed_micro_ui" as const,
              nav_group: "apps",
              enabled: true,
              plugin_id: "plg_image_preview",
              webmcp_query: "?pack=image",
              capabilities: ["library", "bible", "contact_sheet", "export"],
              accepts_handoff_types: ["spec_markdown", "artifact_file"],
            },
          ]
        : []),
    ],
    active_runs: [],
    hooks_status: isAlert
      ? {
          workspace_alias: "tauri-mcp-hub",
          workspace_path: "D:\\tauri-mcp-hub",
          hooks_file_exists: true,
          current_sha256: "e91a44bf0019",
          trusted: false,
          hash_changed: true,
          hooks: [
            {
              id: "pre_commit_lint",
              event: "post_edit",
              file_glob: "src/**/*.ts",
              command: "npm run typecheck",
              timeout_secs: 30,
              max_output_lines: 40,
              on_failure: "warn",
              enabled: true,
            },
          ],
          parse_error: null,
        }
      : null,
    active_lsp_servers: activeLspServers,
    webmcp_default_profile: "compact",
    webmcp_execution_mode: "task",
    webmcp_tool_surface: "implement",
    webmcp_rpc_timeout_secs: 32,
    webmcp_auto_promote_secs: 18,
    webmcp_poll_wait_secs: 22,
    webmcp_max_output_chars: 6000,
    webmcp_sse_keepalive: true,
    webmcp_allow_write_delegation: false,
    webmcp_expose_skills: true,
    webmcp_session_harness: true,
    webmcp_auto_verify_on_edit: true,
    webmcp_auto_handoff_dir: true,
    webmcp_allow_image_content: true,
    agy_binary_path: "C:\\Users\\EmptyX\\AppData\\Local\\Programs\\Antigravity\\bin\\agy.cmd",
    agy_model: "gemini-3.1-pro",
    agy_effort: "high",
    agy_sandbox: true,
    agy_installed: true,
    automations_active_count: automations.rules.filter((r) => r.enabled).length,
  };

  return {
    preset,
    snapshot,
    restorePoints: isEmpty
      ? []
      : [
          {
            id: "rp_01",
            name: "before-preview-mode",
            workspace_id: "ws_main_hub",
            workspace_alias: "tauri-mcp-hub",
            workspace_root: "D:\\tauri-mcp-hub",
            created_at: "2026-12-14 21:10:00",
            audit_watermark_id: "aud_101",
          },
        ],
    automations: automations.rules,
    automationRuns: automations.runs,
    agyStatus: {
      installed: true,
      binary_path: "C:\\Users\\EmptyX\\AppData\\Local\\Programs\\Antigravity\\bin\\agy.cmd",
      version: "agy 1.5.8",
      usage_text: "Quota healthy · 88% remaining",
      airlock_mcp_registered: !isAlert,
      error: isAlert ? "Airlock MCP endpoint not registered in ~/.gemini/config/mcp_config.json" : null,
    },
    verificationEntries: ledger.entries,
    memories: ledger.memories,
    skillDrafts: isEmpty
      ? []
      : [
          {
            id: "draft_01",
            workspace_id: "ws_main_hub",
            slug: "vite-preview-ui-check",
            title: "Vite Browser Preview Verification",
            source_memory_ids: ["mem_1"],
            verification_ids: ["ver_1", "ver_2"],
            content_hash: "c90a11f4",
            scan_severity: isAlert ? "medium" : "info",
            scan_report_json: null,
            status: "pending_review",
            created_at: "2026-12-14 21:45:00",
            updated_at: "2026-12-14 21:45:00",
          },
        ],
    bundledPlugins: [
      {
        name: "airlock-notebook",
        display_name: "NotebookAir",
        version: "0.2.0",
        description: "Academic corpus, grounded retrieval, and claim evidence ledger.",
        path: "D:\\tauri-mcp-hub\\plugins\\airlock-notebook",
        pack_id: "notebook",
        has_runtime: true,
        has_ui: true,
        already_installed: !isEmpty,
      },
      {
        name: "airlock-image",
        display_name: "ImageAir",
        version: "0.1.0",
        description: "Visual studio library, character bibles, contact sheets, and texture export.",
        path: "D:\\tauri-mcp-hub\\plugins\\airlock-image",
        pack_id: "image",
        has_runtime: true,
        has_ui: true,
        already_installed: !isEmpty,
      },
      {
        name: "greenci",
        display_name: "GreenCI",
        version: "0.1.0",
        description: "Offload heavy CI builds and stream logs safely.",
        path: "D:\\tauri-mcp-hub\\plugins\\greenci",
        pack_id: null,
        has_runtime: false,
        has_ui: false,
        already_installed: false,
      },
    ],
    handoffs: handoffs.handoffs,
    handoffTargets: handoffs.targets,
    packWorkspaces: isEmpty
      ? {
          notebook: { pack_id: "notebook", active_id: null, workspaces: [] },
          image: { pack_id: "image", active_id: null, workspaces: [] },
        }
      : {
          notebook: {
            pack_id: "notebook",
            active_id: "ws_nb_1",
            workspaces: [
              { id: "ws_nb_1", name: "skripsi-bab2", path: "D:\\Research\\skripsi-bab2", exists: true },
              { id: "ws_nb_2", name: "journal-references", path: "D:\\Research\\journal-references", exists: true },
            ],
          },
          image: {
            pack_id: "image",
            active_id: "ws_img_1",
            workspaces: [
              { id: "ws_img_1", name: "studio-assets", path: "D:\\Assets\\studio-assets", exists: true },
            ],
          },
        },
    notebookData: {
      documents: isEmpty ? [] : buildNotebookDocsFixture(),
      claims: isEmpty ? [] : buildNotebookClaimsFixture(),
      matrixGaps: isEmpty
        ? { exists: false, rows_count: 0, fill_pct: 0, total_gaps: 0, column_gaps: {} }
        : {
            exists: true,
            rows_count: 12,
            fill_pct: 78,
            total_gaps: 5,
            column_gaps: {
              Dataset: 1,
              Baseline: 1,
              Ablation: 2,
              Limitations: 1,
            },
          },
    },
    imageData: isEmpty
      ? {
          watcherRunning: false,
          inbox: [],
          assets: [],
          versionsByAsset: {},
          bibles: [],
          thumbsByAsset: {},
        }
      : buildImageFixtures(),
  };
}

export { PREVIEW_PDF_SVG };
