import type {
  AutomationInput,
  AutomationSummary,
  ClientScopePolicy,
  CreateHandoffRequest,
  DashboardSnapshot,
  DiagnosticReport,
  DownstreamMcpConfigInput,
  GuardrailMode,
  HandoffEnvelope,
  HandoffPreview,
  JobLogsDelta,
  PackToolCallResult,
  PluginDoctorReport,
  PluginInstallPreview,
  PluginUpdatePreview,
  RestorePoint,
  RestorePointDiff,
  SecurityScanReport,
  SkillDetail,
  SkillSummary,
  WebMcpBenchmarkUiResponse,
} from "../types";
import type { PackWorkspaceState } from "../views/pack-host";
import {
  createPreviewState,
  PREVIEW_PDF_SVG,
  type PreviewPreset,
  type PreviewStore,
} from "./preview-fixtures";

export interface PackToolCallLog {
  pluginId: string;
  toolName: string;
  ok: boolean;
  at: number;
}

export interface PreviewDiagnostics {
  preset: PreviewPreset;
  packToolCalls: PackToolCallLog[];
  lastInvokeCommand: string | null;
}

let store: PreviewStore = createPreviewState("populated");
const eventListeners = new Map<string, Set<(event: { event: string; payload: unknown }) => void>>();
const packToolCalls: PackToolCallLog[] = [];
let lastInvokeCommand: string | null = null;
let isWindowMaximized = false;

function clone<T>(val: T): T {
  return structuredClone(val);
}

function emitEvent<T>(eventName: string, payload: T): void {
  const listeners = eventListeners.get(eventName);
  if (!listeners) return;
  for (const fn of listeners) {
    try {
      fn({ event: eventName, payload: clone(payload) });
    } catch {
      // ignore listener errors in preview shim
    }
  }
}

function syncAggregatedCount(): void {
  store.snapshot.aggregated_tools_count = store.snapshot.downstream_mcps
    .filter((d) => d.enabled)
    .reduce((sum, d) => sum + (d.tools_count ?? 0), 0);
  store.snapshot.automations_active_count = store.automations.filter((a) => a.enabled).length;
}

function resolveNotebookTool(toolName: string, args: Record<string, unknown>): unknown {
  const short = toolName.includes("__") ? toolName.split("__").slice(1).join("__") : toolName;
  const docs = store.notebookData.documents;
  const claims = store.notebookData.claims;

  if (short === "notebook_sync") {
    const mode = String(args.mode ?? "");
    if (mode === "list_docs") {
      return { documents: docs };
    }
    return {
      status: "completed",
      indexed: docs.length,
      remaining: 0,
      job_id: "nb_sync_preview",
    };
  }

  if (short === "notebook_job") {
    const action = String(args.action ?? "state");
    if (action === "state") {
      const verified = claims.filter((c) => c.status.toUpperCase() === "VERIFIED").length;
      const unverified = claims.length - verified;
      return {
        docs: docs.length,
        verified,
        unverified,
        matrix_fill_pct: store.notebookData.matrixGaps.fill_pct,
      };
    }
    if (action === "status") {
      return {
        status: "completed",
        progress: 1,
        message: "Indexed local corpus",
        result: { remaining: 0, indexed: docs.length },
      };
    }
    if (action === "cancel") {
      return { cancelled: true };
    }
    return { ok: true };
  }

  if (short === "notebook_ledger") {
    return { claims };
  }

  if (short === "notebook_matrix") {
    return store.notebookData.matrixGaps;
  }

  if (short === "notebook_read") {
    const pageNum = Number(args.page_num ?? 1) || 1;
    return {
      page_num: pageNum,
      width: 640,
      height: 820,
      image_data_url: PREVIEW_PDF_SVG,
    };
  }

  return { ok: true };
}

function toBase64Utf8(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

function toPreviewThumbnail(assetId: string, rawDataUrl: string): Record<string, unknown> {
  const utf8Prefix = "data:image/svg+xml;charset=utf-8,";
  if (rawDataUrl.startsWith(utf8Prefix)) {
    const svgText = decodeURIComponent(rawDataUrl.slice(utf8Prefix.length));
    return {
      asset_id: assetId,
      format: "SVG",
      bytes: svgText.length,
      cached: true,
      base64: toBase64Utf8(svgText),
    };
  }
  return {
    asset_id: assetId,
    format: "SVG",
    cached: true,
    data_url: rawDataUrl,
  };
}

function resolveImageTool(toolName: string, args: Record<string, unknown>): unknown {
  const short = toolName.includes("__") ? toolName.split("__").slice(1).join("__") : toolName;
  const op = String(args.op ?? "");

  if (short === "image_ingest") {
    if (op === "status") {
      return {
        op,
        running: store.imageData.watcherRunning,
        watching_downloads: store.imageData.watcherRunning,
        watching_clipboard: false,
      };
    }
    if (op === "inbox_list") {
      const statusFilter = typeof args.status_filter === "string" ? args.status_filter : "";
      const items = statusFilter
        ? store.imageData.inbox.filter((item) => item.status === statusFilter)
        : store.imageData.inbox;
      return { op, count: items.length, items };
    }
    if (op === "start_watcher") {
      store.imageData.watcherRunning = true;
      return { op, running: true, watching_downloads: true, watching_clipboard: false };
    }
    if (op === "stop_watcher") {
      store.imageData.watcherRunning = false;
      return { op, running: false, watching_downloads: false, watching_clipboard: false };
    }
    const ingestId = String(args.ingest_id ?? "");
    if (ingestId) {
      store.imageData.inbox = store.imageData.inbox.filter((item) => item.ingest_id !== ingestId);
    }
    return { op, status: "updated" };
  }

  if (short === "image_library") {
    if (op === "list" || op === "search") {
      const q = String(args.query ?? "").trim().toLowerCase();
      const fmt = String(args.format ?? "").trim().toUpperCase();
      const gen = String(args.generator_tag ?? "").trim().toLowerCase();
      const filtered = store.imageData.assets.filter((a) => {
        if (fmt && a.format.toUpperCase() !== fmt) return false;
        if (gen && a.generator_tag.toLowerCase() !== gen) return false;
        if (q && !`${a.title} ${a.generator_tag} ${a.format}`.toLowerCase().includes(q)) return false;
        return true;
      });
      return { op, count: filtered.length, assets: filtered };
    }
    if (op === "inspect") {
      const assetId = String(args.asset_id ?? "");
      const asset = store.imageData.assets.find((a) => a.asset_id === assetId) ?? store.imageData.assets[0];
      return { op, asset: asset ?? null };
    }
    if (op === "preview") {
      const assetId = String(args.asset_id ?? "");
      const dataUrl =
        store.imageData.thumbsByAsset[assetId] ??
        Object.values(store.imageData.thumbsByAsset)[0] ??
        "";
      return { op, thumbnail: toPreviewThumbnail(assetId, dataUrl) };
    }
    if (op === "scan") {
      return { op, indexed_count: store.imageData.assets.length, skipped_count: 0, error_count: 0 };
    }
    if (op === "dedup") {
      return { op, cluster_count: 0, clusters: [] };
    }
    return { op, ok: true };
  }

  if (short === "image_versions") {
    const assetId = String(args.asset_id ?? "");
    if (op === "list") {
      const versions = store.imageData.versionsByAsset[assetId] ?? [];
      return { op, count: versions.length, versions };
    }
    if (op === "trash" && assetId) {
      store.imageData.assets = store.imageData.assets.filter((a) => a.asset_id !== assetId);
      return { op, asset_id: assetId, reversible: true };
    }
    if (op === "prepare_handoff") {
      const assetIds = Array.isArray(args.asset_ids) ? args.asset_ids : [];
      return { op, count: assetIds.length, items: [] };
    }
    return { op, ok: true };
  }

  if (short === "image_bible") {
    if (op === "list") {
      return { op, count: store.imageData.bibles.length, bibles: store.imageData.bibles };
    }
    if (op === "upsert") {
      const name = String(args.name ?? "Untitled Bible");
      const kind = String(args.kind ?? "character");
      const nextBible = {
        bible_id: `bible_${Date.now()}`,
        name,
        kind,
        canon_asset_id: store.imageData.assets[0]?.asset_id ?? "",
        ref_asset_ids: [],
      };
      store.imageData.bibles.push(nextBible);
      return { op, bible: nextBible };
    }
    return { op, ok: true };
  }

  if (short === "image_prompt") {
    return {
      op,
      prompt: {
        prompt_id: "prm_preview_01",
        target_generator: String(args.target_generator ?? "nano-banana-3"),
        job_mode: String(args.job_mode ?? "create"),
        compiled_text:
          "JOB: Create\n1. Purpose: Precision Cyberpunk Scout\n2. Subject & Action: [LOCKED IDENTITY — Face: sharp] waist-up studio turnaround, crisp rim lighting\n6. Exact Constraints: Avoid artifacts",
        is_active: true,
        auto_bind_next: true,
      },
    };
  }

  if (short === "image_contact_sheet") {
    if (op === "add_markup") {
      return {
        op,
        markup_path: "_contact_sheets/markup_preview_01.png",
        asset: { asset_id: store.imageData.assets[0]?.asset_id ?? "img_sheet_markup" },
      };
    }
    return {
      op,
      sheet_path: "_contact_sheets/sheet_2x2_preview.png",
      asset: { asset_id: store.imageData.assets[0]?.asset_id ?? "img_sheet_out" },
    };
  }

  if (short === "image_process") {
    if (op === "inspect_mdl") {
      return {
        op,
        mdl: {
          textures: [{ name: "steel_bulkhead_diffuse.tga" }, { name: "visor_glass.tga" }],
        },
      };
    }
    return {
      op,
      outputs: [{ output_path: "D:\\Assets\\studio-assets\\exports\\out_01.webp" }],
      pk3_path: args.preset === "xash3d-hd-tga" ? "D:\\Assets\\studio-assets\\exports\\hd_pack.pk3" : null,
    };
  }

  return { ok: true };
}

function makePackWorkspaceState(packId: string): PackWorkspaceState {
  return (
    store.packWorkspaces[packId] ?? {
      pack_id: packId,
      active_id: null,
      workspaces: [],
    }
  );
}

function handleCommand(cmd: string, args: Record<string, unknown>): unknown {
  lastInvokeCommand = cmd;

  switch (cmd) {
    case "get_dashboard_state":
      return clone(store.snapshot);

    case "start_mcp_server":
      store.snapshot.server_running = true;
      emitEvent("dashboard-updated", store.snapshot);
      return clone(store.snapshot);

    case "stop_mcp_server":
      store.snapshot.server_running = false;
      emitEvent("dashboard-updated", store.snapshot);
      return clone(store.snapshot);

    case "set_server_port": {
      const port = Number(args.port ?? 9494);
      store.snapshot.server_port = port;
      return clone(store.snapshot);
    }

    case "rotate_auth_token":
      store.snapshot.auth_token = `al_preview_${Math.random().toString(16).slice(2, 18)}`;
      return clone(store.snapshot);

    case "set_idle_timeout":
      store.snapshot.idle_timeout_mins = Number(args.mins ?? 0);
      return clone(store.snapshot);

    case "start_tunnel": {
      const provider = String(args.provider ?? store.snapshot.tunnel_provider ?? "cloudflare");
      store.snapshot.tunnel_provider = provider;
      store.snapshot.tunnel_running = true;
      store.snapshot.tunnel_url =
        provider === "tailscale"
          ? "https://airlock-box.tailnet.ts.net"
          : "https://airlock-studio-preview.trycloudflare.com";
      store.snapshot.tunnel_status = `Connected (${provider})`;
      store.snapshot.tunnel_logs.push(`[preview] Tunnel started (${provider}): ${store.snapshot.tunnel_url}`);
      return clone(store.snapshot);
    }

    case "stop_tunnel":
      store.snapshot.tunnel_running = false;
      store.snapshot.tunnel_url = null;
      store.snapshot.tunnel_status = "Inactive";
      store.snapshot.tunnel_logs.push("[preview] Tunnel stopped.");
      return clone(store.snapshot);

    case "configure_cloudflare_named": {
      const token = String(args.token ?? "");
      const publicUrl = String(args.publicUrl ?? "");
      if (token === "__CLEAR__") {
        store.snapshot.has_cloudflare_token = false;
        store.snapshot.cloudflare_public_url = "";
      } else {
        store.snapshot.has_cloudflare_token = token.length > 0;
        store.snapshot.cloudflare_public_url = publicUrl;
      }
      return clone(store.snapshot);
    }

    case "clear_tunnel_logs":
      store.snapshot.tunnel_logs = [];
      return clone(store.snapshot);

    case "set_guardrail_mode": {
      const mode = String(args.mode ?? "autonomous") as GuardrailMode;
      store.snapshot.guardrail_mode = mode;
      store.snapshot.workspaces = store.snapshot.workspaces.map((ws) => ({
        ...ws,
        effective_guardrail: ws.guardrail_override ?? mode,
      }));
      return clone(store.snapshot);
    }

    case "update_app_settings": {
      if (typeof args.closeToTray === "boolean") store.snapshot.close_to_tray = args.closeToTray;
      if (typeof args.allowSensitiveReads === "boolean") {
        store.snapshot.allow_sensitive_reads = args.allowSensitiveReads;
      }
      if (typeof args.commandExecutionPolicy === "string") {
        store.snapshot.command_execution_policy = args.commandExecutionPolicy as
          | "guarded"
          | "allowlist"
          | "hitl";
      }
      if (Array.isArray(args.commandAllowlist)) {
        store.snapshot.command_allowlist = args.commandAllowlist.map(String);
      }
      return clone(store.snapshot);
    }

    case "update_webmcp_settings": {
      if (args.webmcpDefaultProfile === "compact" || args.webmcpDefaultProfile === "full") {
        store.snapshot.webmcp_default_profile = args.webmcpDefaultProfile;
      }
      if (typeof args.webmcpExecutionMode === "string") {
        store.snapshot.webmcp_execution_mode = args.webmcpExecutionMode as DashboardSnapshot["webmcp_execution_mode"];
      }
      if (typeof args.webmcpToolSurface === "string") {
        store.snapshot.webmcp_tool_surface = args.webmcpToolSurface as DashboardSnapshot["webmcp_tool_surface"];
      }
      if (typeof args.webmcpAutoPromoteSecs === "number") {
        store.snapshot.webmcp_auto_promote_secs = args.webmcpAutoPromoteSecs;
      }
      if (typeof args.webmcpPollWaitSecs === "number") {
        store.snapshot.webmcp_poll_wait_secs = args.webmcpPollWaitSecs;
      }
      if (typeof args.webmcpRpcTimeoutSecs === "number") {
        store.snapshot.webmcp_rpc_timeout_secs = args.webmcpRpcTimeoutSecs;
      }
      if (typeof args.webmcpMaxOutputChars === "number") {
        store.snapshot.webmcp_max_output_chars = args.webmcpMaxOutputChars;
      }
      if (typeof args.webmcpSseKeepalive === "boolean") {
        store.snapshot.webmcp_sse_keepalive = args.webmcpSseKeepalive;
      }
      if (typeof args.webmcpExposeSkills === "boolean") {
        store.snapshot.webmcp_expose_skills = args.webmcpExposeSkills;
      }
      if (typeof args.webmcpSessionHarness === "boolean") {
        store.snapshot.webmcp_session_harness = args.webmcpSessionHarness;
      }
      if (typeof args.webmcpAutoVerifyOnEdit === "boolean") {
        store.snapshot.webmcp_auto_verify_on_edit = args.webmcpAutoVerifyOnEdit;
      }
      if (typeof args.webmcpAutoHandoffDir === "boolean") {
        store.snapshot.webmcp_auto_handoff_dir = args.webmcpAutoHandoffDir;
      }
      if (typeof args.webmcpAllowImageContent === "boolean") {
        store.snapshot.webmcp_allow_image_content = args.webmcpAllowImageContent;
      }
      return clone(store.snapshot);
    }

    case "get_antigravity_handoff_prompt":
      return `Use AirLock MCP at http://127.0.0.1:${store.snapshot.server_port}/mcp?profile=${store.snapshot.webmcp_default_profile} with workspace @${store.snapshot.workspaces[0]?.alias ?? "workspace"}.`;

    case "run_self_diagnostic": {
      const report: DiagnosticReport = {
        server_running: store.snapshot.server_running,
        port: store.snapshot.server_port,
        health_ok: store.snapshot.server_running,
        mcp_initialize_ok: store.snapshot.server_running,
        tools_count: store.snapshot.builtin_tools_count + store.snapshot.aggregated_tools_count,
        latency_ms: 4,
        tunnel_active: store.snapshot.tunnel_running,
        tunnel_url: store.snapshot.tunnel_url,
        oauth_clients_count: store.snapshot.oauth_clients.length,
        notes: [
          "Running inside Vite Browser Preview Mode (Tauri IPC mocked).",
          `Active preset: ${store.preset}`,
        ],
      };
      return report;
    }

    case "check_for_updates":
      return {
        current_version: "1.0.0",
        latest_version: "1.0.0",
        update_available: false,
        release_url: "",
        asset_name: null,
        asset_download_url: null,
        checksums_download_url: null,
        portable_mode: true,
      };

    case "open_in_editor":
      return `Preview mode: would open ${String(args.path ?? "workspace")} in ${String(args.target ?? "editor")}.`;

    case "clear_http_traffic":
      store.snapshot.http_traffic = [];
      return clone(store.snapshot);

    case "clear_finished_jobs":
      store.snapshot.background_jobs = store.snapshot.background_jobs.filter((j) => j.status === "running");
      return clone(store.snapshot);

    case "stop_background_job": {
      const jobId = String(args.jobId ?? "");
      store.snapshot.background_jobs = store.snapshot.background_jobs.map((j) =>
        j.job_id === jobId ? { ...j, status: "killed", exit_code: -1 } : j
      );
      return null;
    }

    case "get_background_job_logs_delta": {
      const jobId = String(args.jobId ?? "");
      const summary =
        store.snapshot.background_jobs.find((j) => j.job_id === jobId) ??
        store.snapshot.background_jobs[0];
      const delta: JobLogsDelta = {
        summary,
        lines: [
          `[preview] Executing: ${summary?.command ?? "cmd"}`,
          `[preview] ${summary?.last_line ?? "OK"}`,
        ],
        from_line: 0,
        next_from_line: 2,
        truncated_earlier: false,
      };
      return delta;
    }

    case "stop_lsp_server": {
      const key = args.key ? String(args.key) : null;
      store.snapshot.active_lsp_servers = key
        ? (store.snapshot.active_lsp_servers ?? []).filter((s) => s.key !== key)
        : [];
      return clone(store.snapshot);
    }

    case "revoke_oauth_client": {
      const clientId = String(args.clientId ?? "");
      store.snapshot.oauth_clients = store.snapshot.oauth_clients.filter((c) => c.client_id !== clientId);
      return clone(store.snapshot);
    }

    case "revoke_all_oauth":
      store.snapshot.oauth_clients = [];
      return clone(store.snapshot);

    case "update_oauth_client_policy": {
      const clientId = String(args.clientId ?? "");
      const policy = args.policy as ClientScopePolicy | undefined;
      if (policy) {
        store.snapshot.oauth_clients = store.snapshot.oauth_clients.map((c) =>
          c.client_id === clientId ? { ...c, policy } : c
        );
      }
      return clone(store.snapshot);
    }

    case "resolve_oauth_consent":
    case "resolve_tool_approval":
    case "resolve_mcp_elicitation":
      return clone(store.snapshot);

    case "export_encrypted_vault":
      return JSON.stringify({ format: "airlock-preview-vault-v1", encrypted: "PREVIEW_ONLY" });

    case "import_encrypted_vault":
    case "import_settings_json":
      return clone(store.snapshot);

    case "export_settings_json":
      return JSON.stringify({ server_port: store.snapshot.server_port, guardrail_mode: store.snapshot.guardrail_mode }, null, 2);

    case "set_workspace_root": {
      const nextPath = String(args.path ?? store.snapshot.workspace_root);
      store.snapshot.workspace_root = nextPath;
      if (store.snapshot.workspaces[0]) {
        store.snapshot.workspaces[0].path = nextPath;
      }
      return clone(store.snapshot);
    }

    case "add_workspace": {
      const wsPath = String(args.path ?? "D:\\preview-workspace");
      const alias =
        typeof args.alias === "string" && args.alias.trim()
          ? args.alias.trim()
          : wsPath.split(/[\\/]/).filter(Boolean).pop() || "workspace";
      const id = `ws_${Date.now()}`;
      store.snapshot.workspaces.push({
        id,
        alias,
        path: wsPath,
        enabled: true,
        is_default: Boolean(args.setDefault),
        guardrail_override: (args.guardrailOverride as GuardrailMode | null) ?? null,
        effective_guardrail: (args.guardrailOverride as GuardrailMode | null) ?? store.snapshot.guardrail_mode,
        allow_sensitive_override: null,
        pinned: false,
        exists: true,
      });
      return clone(store.snapshot);
    }

    case "update_workspace": {
      const id = String(args.id ?? "");
      store.snapshot.workspaces = store.snapshot.workspaces.map((ws) => {
        if (ws.id !== id) return ws;
        const nextOverride =
          args.guardrailOverride === "inherit"
            ? null
            : args.guardrailOverride
              ? (args.guardrailOverride as GuardrailMode)
              : ws.guardrail_override;
        const nextEnabled = typeof args.enabled === "boolean" ? args.enabled : ws.enabled;
        const nextAlias = typeof args.alias === "string" && args.alias.trim() ? args.alias.trim() : ws.alias;
        const nextPinned = typeof args.pinned === "boolean" ? args.pinned : ws.pinned;
        return {
          ...ws,
          alias: nextAlias,
          enabled: nextEnabled,
          pinned: nextPinned,
          guardrail_override: nextOverride,
          effective_guardrail: nextOverride ?? store.snapshot.guardrail_mode,
        };
      });
      return clone(store.snapshot);
    }

    case "remove_workspace": {
      const id = String(args.id ?? "");
      store.snapshot.workspaces = store.snapshot.workspaces.filter((ws) => ws.id !== id);
      return clone(store.snapshot);
    }

    case "set_default_workspace": {
      const id = String(args.id ?? "");
      store.snapshot.default_workspace_id = id;
      store.snapshot.workspaces = store.snapshot.workspaces.map((ws) => ({
        ...ws,
        is_default: ws.id === id,
      }));
      const def = store.snapshot.workspaces.find((ws) => ws.id === id);
      if (def) store.snapshot.workspace_root = def.path;
      return clone(store.snapshot);
    }

    case "toggle_pin_workspace": {
      const wsPath = String(args.path ?? "");
      const pinned = new Set(store.snapshot.pinned_workspaces);
      if (pinned.has(wsPath)) pinned.delete(wsPath);
      else pinned.add(wsPath);
      store.snapshot.pinned_workspaces = Array.from(pinned);
      return clone(store.snapshot);
    }

    case "get_workspace_hooks_status":
      return clone(
        store.snapshot.hooks_status ?? {
          workspace_alias: store.snapshot.workspaces[0]?.alias ?? "workspace",
          workspace_path: store.snapshot.workspace_root,
          hooks_file_exists: false,
          current_sha256: null,
          trusted: true,
          hash_changed: false,
          hooks: [],
          parse_error: null,
        }
      );

    case "trust_workspace_hooks":
      if (store.snapshot.hooks_status) {
        store.snapshot.hooks_status.trusted = true;
        store.snapshot.hooks_status.hash_changed = false;
      }
      return clone(store.snapshot.hooks_status);

    case "upsert_downstream_mcp": {
      const cfg = args.cfg as DownstreamMcpConfigInput | undefined;
      if (cfg) {
        const existingIdx = store.snapshot.downstream_mcps.findIndex((d) => d.id === cfg.id);
        const item = {
          id: cfg.id || `mcp_${Date.now()}`,
          name: cfg.name,
          namespace: cfg.namespace,
          transport: cfg.transport,
          url: cfg.url,
          has_bearer_token: Boolean(cfg.bearer_token),
          command: cfg.command,
          args: cfg.args ?? [],
          enabled: cfg.enabled,
          status: cfg.enabled ? "ready" : "disabled",
          tools_count: 5,
          last_error: null,
        };
        if (existingIdx >= 0) store.snapshot.downstream_mcps[existingIdx] = item;
        else store.snapshot.downstream_mcps.push(item);
        syncAggregatedCount();
      }
      return clone(store.snapshot);
    }

    case "refresh_downstream_mcp":
      return clone(store.snapshot);

    case "remove_downstream_mcp": {
      const id = String(args.id ?? "");
      store.snapshot.downstream_mcps = store.snapshot.downstream_mcps.filter((d) => d.id !== id);
      syncAggregatedCount();
      return clone(store.snapshot);
    }

    case "run_webmcp_playground": {
      const toolName = String(args.toolName ?? "batch_inspect");
      const profile = String(args.schemaProfile ?? "compact");
      return {
        tool_name: toolName,
        workspace: (args.workspace as string | null) ?? store.snapshot.workspaces[0]?.alias ?? null,
        schema_profile: profile,
        is_error: false,
        raw_bytes: 18420,
        guarded_bytes: 2940,
        tokens_saved_est: 3870,
        duration_ms: 19,
        output: JSON.stringify(
          {
            preview: true,
            tool: toolName,
            summary: `Simulated execution of ${toolName} under ${profile} schema`,
          },
          null,
          2
        ),
      };
    }

    case "run_webmcp_benchmark_ui": {
      const resp: WebMcpBenchmarkUiResponse = {
        report: {
          total_passed: 4,
          total_failed: 0,
          schema_tools_count: 10,
          schema_bytes: 4812,
          total_round_trips: 7,
          harness_nudges_observed: 1,
          elapsed_ms: 112,
          scenarios: [
            { id: "S1", name: "Compact inspect -> edit -> verify", passed: true, round_trips: 2, duration_ms: 31, notes: "OK" },
            { id: "S2", name: "Auto-promote long shell job", passed: true, round_trips: 2, duration_ms: 28, notes: "OK" },
            { id: "S3", name: "Harness steering on loop", passed: true, round_trips: 2, duration_ms: 29, notes: "1 nudge" },
            { id: "S4", name: "Sensitive file guardrail", passed: true, round_trips: 1, duration_ms: 24, notes: "Blocked .env" },
          ],
        },
        markdown: "# WebMCP Deterministic Benchmark Report\n\n- **Status:** PASS (4 passed, 0 failed)",
      };
      return resp;
    }

    case "list_bundled_plugins":
      return clone(store.bundledPlugins);

    case "inspect_plugin_source": {
      const preview: PluginInstallPreview = {
        staging_id: "stg_preview_01",
        source_type: String(args.sourceType ?? "local"),
        location: String(args.location ?? "plugins/greenci"),
        subdir: (args.subdir as string | null) ?? null,
        manifest: {
          name: "greenci",
          version: "0.1.0",
          description: "Preview staged plugin package",
          tags: ["ci", "preview"],
        },
        manifest_sha256: "e1f2a3b4c5d6",
        mcp_servers: [],
        skills: [],
        required_secrets: [],
        warnings: [],
        security_scan: {
          target_id: "stg_preview_01",
          scanned_files: 6,
          max_severity: "info",
          findings: [],
          content_hash: "e1f2a3b4",
          scanned_at: "2026-12-14 22:00:00",
        },
      };
      return preview;
    }

    case "confirm_install_plugin":
    case "cancel_plugin_staging":
      return clone(store.snapshot);

    case "toggle_plugin": {
      const pluginId = String(args.pluginId ?? "");
      const enabled = Boolean(args.enabled);
      store.snapshot.plugins = store.snapshot.plugins.map((p) =>
        p.id === pluginId ? { ...p, enabled } : p
      );
      return clone(store.snapshot);
    }

    case "uninstall_plugin": {
      const pluginId = String(args.pluginId ?? "");
      store.snapshot.plugins = store.snapshot.plugins.filter((p) => p.id !== pluginId);
      return clone(store.snapshot);
    }

    case "update_plugin_secrets":
      return clone(store.snapshot);

    case "sync_plugin_runtime": {
      const pluginId = String(args.pluginId ?? "");
      const extras = Array.isArray(args.extras) ? args.extras.map(String) : [];
      store.snapshot.plugins = store.snapshot.plugins.map((p) =>
        p.id === pluginId ? { ...p, runtime_status: "ready", enabled_extras: extras } : p
      );
      return {
        plugin_id: pluginId,
        job: store.snapshot.background_jobs[0] ?? {
          job_id: "job_uv_sync",
          command: "uv sync",
          label: "Sync plugin runtime",
          status: "completed",
          exit_code: 0,
          started_at: "22:00:00",
          elapsed_secs: 2,
          line_count: 5,
        },
        extras,
        venv_path: `plugin-runtimes/${pluginId}/.venv`,
        cache_dir: `plugin-caches/${pluginId}`,
      };
    }

    case "purge_plugin_runtime": {
      const pluginId = String(args.pluginId ?? "");
      store.snapshot.plugins = store.snapshot.plugins.map((p) =>
        p.id === pluginId ? { ...p, runtime_status: "not_synced", runtime_bytes: 0, total_disk_bytes: 0 } : p
      );
      return clone(store.snapshot);
    }

    case "get_plugin_disk_usage": {
      const pluginId = String(args.pluginId ?? "");
      const plg = store.snapshot.plugins.find((p) => p.id === pluginId);
      return {
        runtime_bytes: plg?.runtime_bytes ?? 0,
        cache_bytes: plg?.cache_bytes ?? 0,
        total_bytes: plg?.total_disk_bytes ?? 0,
      };
    }

    case "run_plugin_doctor": {
      const report: PluginDoctorReport = {
        checked_plugins: store.snapshot.plugins.length,
        healthy_plugins: store.snapshot.plugins.filter((p) => p.missing_secrets.length === 0).length,
        healthy: store.preset !== "alert",
        max_severity: store.preset === "alert" ? "high" : "info",
        issues:
          store.preset === "alert"
            ? [
                {
                  plugin_id: "plg_agent_reach",
                  category: "missing_secret",
                  severity: "high",
                  message: "Missing required secret EXA_API_KEY",
                  recommended_action: "configure_secret",
                },
              ]
            : [],
        checked_at: "2026-12-14 22:00:00",
      };
      return report;
    }

    case "scan_plugin_or_skills": {
      const reports: SecurityScanReport[] = store.snapshot.plugins.map((p) => ({
        target_id: p.id,
        scanned_files: p.owned_files_count ?? 10,
        max_severity: p.last_scan_severity ?? "info",
        findings: [],
        content_hash: p.manifest_sha256,
        scanned_at: "2026-12-14 22:00:00",
      }));
      return reports;
    }

    case "update_plugin_preview": {
      const pluginId = String(args.pluginId ?? "");
      const plg = store.snapshot.plugins.find((p) => p.id === pluginId);
      const preview: PluginUpdatePreview = {
        plugin_id: pluginId,
        staging_id: `stg_upd_${pluginId}`,
        current_version: plg?.version ?? "0.1.0",
        next_version: "1.3.0",
        current_ref: "7f8a16a",
        next_ref: "9f3c21a",
        added_files: ["skills/deep-audit/SKILL.md"],
        modified_files: ["plugin.json"],
        removed_files: [],
        security_scan: null,
        has_updates: true,
      };
      return preview;
    }

    case "apply_plugin_update": {
      const pluginId = String(args.pluginId ?? "");
      const plg = store.snapshot.plugins.find((p) => p.id === pluginId);
      const prev = plg?.version ?? "1.2.0";
      if (plg) plg.version = "1.3.0";
      return {
        plugin_id: pluginId,
        previous_version: prev,
        next_version: "1.3.0",
        runtime_synced: false,
        skill_collisions: [],
      };
    }

    case "list_vault_catalog":
    case "refresh_vaults": {
      return {
        sources: [
          {
            id: "airlock-official",
            display_name: "Airlock Official Vault",
            registry_url: "https://raw.githubusercontent.com/secondbest002/airlock-vault/main/registry.json",
            enabled: true,
            last_etag: "\"a94f2c8e10b7\"",
            last_checked_at: "2026-12-17T14:00:00Z",
          },
        ],
        entries: [
          {
            vault_id: "airlock-official",
            entry: {
              id: "airlock-notebook",
              kind: "pack",
              maintainer_tier: "first-party",
              name: "NotebookAir",
              description: "Multi-format markdown notebook execution and research workspace pack.",
              tags: ["pack", "research"],
              source: {
                type: "git",
                repo_url: "https://github.com/secondbest002/airlock-notebook",
                git_tag: "v1.3.0",
                commit_sha: "9f3c21a8e4b09f3c21a8e4b09f3c21a8e4b09f3c",
              },
              update_policy_default: "notify",
              est_disk_mb: 42,
            },
            compatibility_status: { compatible: true, reasons: [] },
            installed_plugin_id: store.snapshot.plugins[0]?.id ?? null,
            installed_version: store.snapshot.plugins[0]?.version ?? null,
            installed_ref: "7f8a16a",
            update_available: Boolean(store.snapshot.plugins[0]),
          },
          {
            vault_id: "airlock-official",
            entry: {
              id: "skills-modern-web",
              kind: "skill-pack",
              maintainer_tier: "first-party",
              name: "Modern Web Guidance",
              description: "Zero-MCP curated skill pack for native HTML/CSS APIs.",
              tags: ["skills", "web"],
              source: {
                type: "git",
                repo_url: "https://github.com/secondbest002/airlock-vault",
                subdir: "packs/skills-modern-web",
                git_tag: "v1.5.0",
                commit_sha: "7c3aef11223344556677889900aabbccddeeff00",
              },
              update_policy_default: "auto",
              est_disk_mb: 2,
            },
            compatibility_status: { compatible: true, reasons: [] },
            installed_plugin_id: null,
            installed_version: null,
            installed_ref: null,
            update_available: false,
          },
        ],
        offline: false,
        host_version: "1.4.2",
        host_pack_api_version: 1,
      };
    }

    case "check_vault_updates": {
      return {
        checked_at: new Date().toISOString(),
        vaults_checked: 1,
        items: [],
      };
    }

    case "set_plugin_update_policy": {
      const pluginId = String(args.pluginId ?? "");
      const policy = String(args.policy ?? "notify");
      store.snapshot.plugins = store.snapshot.plugins.map((p) =>
        p.id === pluginId ? { ...p, update_policy: policy } : p
      );
      return clone(store.snapshot);
    }

    case "set_plugin_dev_override": {
      const pluginId = String(args.pluginId ?? "");
      const localPath = args.localPath ? String(args.localPath) : null;
      store.snapshot.plugins = store.snapshot.plugins.map((p) =>
        p.id === pluginId
          ? {
              ...p,
              dev_override_path: localPath,
              update_policy: localPath ? "manual" : p.update_policy ?? "notify",
            }
          : p
      );
      return clone(store.snapshot);
    }

    case "upsert_vault_source":
    case "remove_vault_source": {
      return [];
    }

    case "rescan_skills":
      return clone(store.snapshot);

    case "get_skill_detail": {
      const name = String(args.name ?? "");
      const summary: SkillSummary =
        store.snapshot.skills.find((s) => s.name === name) ?? store.snapshot.skills[0];
      const detail: SkillDetail = {
        summary,
        body_md: `# ${summary.name}\n\n${summary.description}\n\n- Scope: \`${summary.scope}\`\n- Source: \`${summary.source_label}\``,
        raw_md: `---\nname: ${summary.name}\ndescription: ${summary.description}\n---\n`,
      };
      return detail;
    }

    case "toggle_skill_enabled": {
      const name = String(args.name ?? "");
      const enabled = Boolean(args.enabled);
      store.snapshot.skills = store.snapshot.skills.map((s) =>
        s.name === name ? { ...s, enabled } : s
      );
      return clone(store.snapshot);
    }

    case "update_skill_discovery_settings":
      if (Array.isArray(args.externalSkillDirs)) {
        store.snapshot.external_skill_dirs = args.externalSkillDirs.map(String);
      }
      if (typeof args.requireWorkspaceSkillTrust === "boolean") {
        store.snapshot.require_workspace_skill_trust = args.requireWorkspaceSkillTrust;
      }
      return clone(store.snapshot);

    case "trust_all_workspace_skills":
      return clone(store.snapshot);

    case "create_global_skill": {
      const name = String(args.name ?? "custom-skill");
      const description = String(args.description ?? "Custom preview skill");
      store.snapshot.skills.push({
        name,
        description,
        scope: "global",
        source_label: "~/.agents/skills",
        plugin_id: null,
        enabled: true,
        dir_path: `~/.agents/skills/${name}`,
        resource_files: ["SKILL.md"],
        allowed_tools: [],
        catalog_tokens_est: 25,
        body_tokens_est: 180,
        parse_error: null,
      });
      return clone(store.snapshot);
    }

    case "list_skill_drafts":
      return clone(store.skillDrafts);

    case "approve_skill_draft": {
      const id = String(args.id ?? "");
      store.skillDrafts = store.skillDrafts.map((d) =>
        d.id === id ? { ...d, status: "approved" } : d
      );
      return `.airlock/skills/${id}/SKILL.md`;
    }

    case "reject_skill_draft": {
      const id = String(args.id ?? "");
      store.skillDrafts = store.skillDrafts.map((d) =>
        d.id === id ? { ...d, status: "rejected" } : d
      );
      return clone(store.skillDrafts.find((d) => d.id === id) ?? store.skillDrafts[0]);
    }

    case "verification_ledger_list":
      return clone(store.verificationEntries);

    case "memory_list":
      return clone(store.memories);

    case "memory_set_trust": {
      const id = String(args.id ?? "");
      store.memories = store.memories.map((m) =>
        m.id === id ? { ...m, trust_level: "trusted" } : m
      );
      return clone(store.memories.find((m) => m.id === id));
    }

    case "memory_promote_to_skill":
      return { promoted: true };

    case "memory_deprecate": {
      const id = String(args.id ?? "");
      store.memories = store.memories.map((m) =>
        m.id === id ? { ...m, valid_until: "2026-12-14 22:00:00" } : m
      );
      return clone(store.memories.find((m) => m.id === id));
    }

    case "memory_delete": {
      const id = String(args.id ?? "");
      store.memories = store.memories.filter((m) => m.id !== id);
      return true;
    }

    case "revert_audit_entry": {
      const id = String(args.id ?? "");
      store.snapshot.audit_logs = store.snapshot.audit_logs.map((a) =>
        a.id === id ? { ...a, reverted: true } : a
      );
      return `Preview: reverted audit entry ${id}.`;
    }

    case "revert_audit_group": {
      const groupId = String(args.groupId ?? "");
      store.snapshot.audit_logs = store.snapshot.audit_logs.map((a) =>
        a.group_id === groupId ? { ...a, reverted: true } : a
      );
      return `Preview: reverted turn group ${groupId}.`;
    }

    case "list_restore_points":
      return clone(store.restorePoints);

    case "create_restore_point": {
      const pt: RestorePoint = {
        id: `rp_${Date.now()}`,
        name: String(args.name ?? "snapshot"),
        workspace_id: store.snapshot.default_workspace_id,
        workspace_alias: store.snapshot.workspaces[0]?.alias ?? "workspace",
        workspace_root: store.snapshot.workspace_root,
        created_at: "2026-12-14 22:02:00",
        audit_watermark_id: store.snapshot.audit_logs[0]?.id ?? null,
      };
      store.restorePoints.unshift(pt);
      return clone(pt);
    }

    case "get_restore_point_diff": {
      const id = String(args.id ?? "");
      const rp = store.restorePoints.find((r) => r.id === id) ?? store.restorePoints[0];
      const diff: RestorePointDiff = {
        restore_point: rp,
        affected_files: ["src/views/pack-host.ts"],
        unified_diff: "--- a/src/views/pack-host.ts\n+++ b/src/views/pack-host.ts\n@@ -1 +1 @@\n+// preview diff",
      };
      return diff;
    }

    case "restore_workspace_to_point":
      return "Preview: workspace restored.";

    case "get_agy_status":
      return clone(store.agyStatus);

    case "register_airlock_mcp_in_agy":
      store.agyStatus.airlock_mcp_registered = true;
      store.agyStatus.error = null;
      return "Registered Airlock MCP in Antigravity config (preview).";

    case "list_automations":
      return clone(store.automations);

    case "list_automation_runs":
      return clone(store.automationRuns);

    case "upsert_automation": {
      const input = args.input as AutomationInput | undefined;
      if (input) {
        const next: AutomationSummary = {
          id: input.id ?? `auto_${Date.now()}`,
          name: input.name,
          description: input.description,
          enabled: input.enabled,
          workspace_alias: input.workspace_alias,
          trigger_kind: input.trigger_kind,
          interval_mins: input.interval_mins,
          cron_expr: input.cron_expr,
          webhook_secret: input.webhook_secret,
          action_kind: input.action_kind,
          shell_command: input.shell_command,
          preflight_trigger: input.preflight_trigger,
          mcp_tool_name: input.mcp_tool_name,
          mcp_tool_args_json: input.mcp_tool_args_json,
          prompt: input.prompt,
          model_override: input.model_override,
          effort_override: input.effort_override,
          guardrail_override: input.guardrail_override,
          use_worktree: input.use_worktree,
          agy_sandbox: input.agy_sandbox,
          timeout_secs: input.timeout_secs,
          overlap_policy: input.overlap_policy,
          catch_up_policy: input.catch_up_policy,
          notify_webhook_url: input.notify_webhook_url,
          save_artifact: input.save_artifact,
          paused_reason: null,
          next_run_epoch: 1797264000,
          last_run_at: null,
          last_status: null,
          is_running: false,
          created_at: "2026-12-14 22:00:00",
          updated_at: "2026-12-14 22:00:00",
        };
        const idx = store.automations.findIndex((a) => a.id === next.id);
        if (idx >= 0) store.automations[idx] = next;
        else store.automations.unshift(next);
        syncAggregatedCount();
      }
      return null;
    }

    case "toggle_automation": {
      const id = String(args.id ?? "");
      const enabled = Boolean(args.enabled);
      store.automations = store.automations.map((a) =>
        a.id === id ? { ...a, enabled } : a
      );
      syncAggregatedCount();
      return null;
    }

    case "run_automation_now": {
      const id = String(args.id ?? "");
      const rule = store.automations.find((a) => a.id === id);
      const runId = `run_${Date.now()}`;
      store.automationRuns.unshift({
        id: runId,
        automation_id: id,
        automation_name: rule?.name ?? id,
        trigger_source: "manual",
        status: "success",
        started_at: "2026-12-14 22:01:00",
        finished_at: "2026-12-14 22:01:02",
        duration_ms: 1420,
        exit_code: 0,
        summary: "Preview run succeeded",
        output_text: "OK (preview automation run)",
        worktree_branch: null,
        artifact_id: null,
        error_text: null,
      });
      return runId;
    }

    case "clear_automation_pause": {
      const id = String(args.id ?? "");
      store.automations = store.automations.map((a) =>
        a.id === id ? { ...a, paused_reason: null } : a
      );
      return null;
    }

    case "delete_automation": {
      const id = String(args.id ?? "");
      store.automations = store.automations.filter((a) => a.id !== id);
      syncAggregatedCount();
      return null;
    }

    case "cancel_automation_run":
      return null;

    case "list_pack_workspaces": {
      const packId = String(args.packId ?? "");
      return clone(makePackWorkspaceState(packId));
    }

    case "add_pack_workspace": {
      const packId = String(args.packId ?? "");
      const wsPath = String(args.path ?? "D:\\preview-workspace");
      const name = String(args.name ?? wsPath.split(/[\\/]/).filter(Boolean).pop() ?? "folder");
      const current = makePackWorkspaceState(packId);
      const newEntry = { id: `ws_${packId}_${Date.now()}`, name, path: wsPath, exists: true };
      const nextState: PackWorkspaceState = {
        pack_id: packId,
        active_id: newEntry.id,
        workspaces: [...current.workspaces, newEntry],
      };
      store.packWorkspaces[packId] = nextState;
      return clone(nextState);
    }

    case "set_active_pack_workspace": {
      const packId = String(args.packId ?? "");
      const workspaceId = String(args.workspaceId ?? "");
      const current = makePackWorkspaceState(packId);
      const nextState: PackWorkspaceState = {
        ...current,
        active_id: workspaceId,
      };
      store.packWorkspaces[packId] = nextState;
      return clone(nextState);
    }

    case "remove_pack_workspace": {
      const packId = String(args.packId ?? "");
      const workspaceId = String(args.workspaceId ?? "");
      const current = makePackWorkspaceState(packId);
      const remaining = current.workspaces.filter((w) => w.id !== workspaceId);
      const nextState: PackWorkspaceState = {
        pack_id: packId,
        active_id: remaining[0]?.id ?? null,
        workspaces: remaining,
      };
      store.packWorkspaces[packId] = nextState;
      return clone(nextState);
    }

    case "register_pack_workspace": {
      const packId = String(args.packId ?? "code");
      if (packId === "code") {
        return handleCommand("add_workspace", args);
      }
      return handleCommand("add_pack_workspace", args);
    }

    case "set_default_pack_workspace": {
      const packId = String(args.packId ?? "code");
      const workspaceId = String(args.workspaceId ?? "");
      if (packId === "code") {
        return handleCommand("set_default_workspace", { id: workspaceId });
      }
      return handleCommand("set_active_pack_workspace", { packId, workspaceId });
    }

    case "remove_pack_workspace_unified": {
      const packId = String(args.packId ?? "code");
      const workspaceId = String(args.workspaceId ?? "");
      if (packId === "code") {
        return handleCommand("remove_workspace", { id: workspaceId });
      }
      return handleCommand("remove_pack_workspace", { packId, workspaceId });
    }

    case "list_cross_pack_handoffs":
      return clone(store.handoffs);

    case "list_handoff_targets": {
      const sourcePackId = String(args.sourcePackId ?? "code");
      return clone(store.handoffTargets.filter((t) => t.pack_id !== sourcePackId));
    }

    case "preview_handoff_payload": {
      const preview: HandoffPreview = {
        file_name: String(args.sourceRelPath ?? "handoff_note.md").split(/[\\/]/).pop() || "handoff_note.md",
        size_bytes: 640,
        preview_lines: ["# Cross-Pack Handoff Preview", "Verified read-only snapshot from AirLock preview."],
        sensitive_ok: true,
        sensitive_reason: null,
        sanitized_invisible_unicode: false,
      };
      return preview;
    }

    case "execute_cross_pack_handoff": {
      const req = args.request as CreateHandoffRequest;
      const env: HandoffEnvelope = {
        id: `hnd_${Date.now()}`,
        created_at: "2026-12-14 22:02:00",
        delivered_at: "2026-12-14 22:02:01",
        source_pack_id: req.source_pack_id,
        source_workspace_id: req.source_workspace_id,
        source_workspace_alias: "tauri-mcp-hub",
        target_pack_id: req.target_pack_id,
        target_workspace_id: req.target_workspace_id,
        target_workspace_alias: req.target_pack_id,
        payload_type: req.payload_type,
        title: req.title,
        intent_note: req.intent_note,
        source_rel_path: req.source_rel_path ?? null,
        staged_rel_path: `.airlock/handoffs/hnd_preview.md`,
        sha256: "deadbeef1234",
        size_bytes: 640,
        initiated_by: req.initiated_by ?? "user_ui",
        status: "delivered",
        audit_entry_id: null,
      };
      store.handoffs.unshift(env);
      return clone(env);
    }

    case "revert_cross_pack_handoff": {
      const handoffId = String(args.handoffId ?? "");
      store.handoffs = store.handoffs.map((h) =>
        h.id === handoffId ? { ...h, status: "reverted" } : h
      );
      return clone(store.handoffs.find((h) => h.id === handoffId) ?? store.handoffs[0]);
    }

    case "invoke_pack_tool": {
      const pluginId = String(args.pluginId ?? "");
      const toolName = String(args.toolName ?? "");
      const toolArgs = (args.args && typeof args.args === "object" ? args.args : {}) as Record<string, unknown>;
      const isImageTool = pluginId.includes("image") || toolName.startsWith("image");
      const payload = isImageTool
        ? resolveImageTool(toolName, toolArgs)
        : resolveNotebookTool(toolName, toolArgs);
      const text = JSON.stringify(payload);
      packToolCalls.push({ pluginId, toolName, ok: true, at: Date.now() });
      const res: PackToolCallResult = {
        text,
        is_error: false,
        content: [{ type: "text", text }],
      };
      return res;
    }

    default:
      return null;
  }
}

export async function invoke<T = unknown>(
  cmd: string,
  args: Record<string, unknown> = {}
): Promise<T> {
  return handleCommand(cmd, args) as T;
}

export async function listen<T = unknown>(
  event: string,
  handler: (event: { event: string; payload: T }) => void
): Promise<() => void> {
  let set = eventListeners.get(event);
  if (!set) {
    set = new Set();
    eventListeners.set(event, set);
  }
  const wrapped = handler as (event: { event: string; payload: unknown }) => void;
  set.add(wrapped);
  return () => {
    set?.delete(wrapped);
  };
}

export function getCurrentWindow() {
  return {
    isMaximized: async () => isWindowMaximized,
    minimize: async () => undefined,
    toggleMaximize: async () => {
      isWindowMaximized = !isWindowMaximized;
    },
    close: async () => undefined,
    onResized: async (_cb: () => void) => () => undefined,
  };
}

export async function open(): Promise<string> {
  return "D:\\preview-workspace\\selected-folder";
}

export async function writeText(text: string): Promise<void> {
  try {
    await navigator.clipboard?.writeText(text);
  } catch {
    // ignore headless clipboard permission failures
  }
}

export function getPreviewPreset(): PreviewPreset {
  return store.preset;
}

export function resetPreviewState(preset: PreviewPreset = "populated"): DashboardSnapshot {
  store = createPreviewState(preset);
  packToolCalls.length = 0;
  lastInvokeCommand = null;
  return clone(store.snapshot);
}

export function setPreviewPreset(preset: PreviewPreset): DashboardSnapshot {
  store = createPreviewState(preset);
  packToolCalls.length = 0;
  emitEvent("dashboard-updated", store.snapshot);
  return clone(store.snapshot);
}

export function getPreviewDiagnostics(): PreviewDiagnostics {
  return {
    preset: store.preset,
    packToolCalls: [...packToolCalls],
    lastInvokeCommand,
  };
}
