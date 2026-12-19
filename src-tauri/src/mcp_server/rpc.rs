use super::auth::{AuthPrincipal, McpToolProfile, McpToolSurface, WebMcpExecutionMode};
use crate::state::AppState;
use crate::tools::mcp_tools_list_for_profile;
use crate::workspace::{build_workspace_summaries, clean_path_string, default_alias_for_path};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const TRACE_SPAN_QUEUE_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
struct TraceSpanPayload {
    session_id: String,
    workspace_id: String,
    tool_name: String,
    status: &'static str,
    duration_ms: i64,
    tokens_est: i64,
    input_summary: String,
    output_summary: String,
}

static TRACE_SPAN_TX: OnceLock<tokio::sync::mpsc::Sender<TraceSpanPayload>> = OnceLock::new();

fn trace_span_sender() -> &'static tokio::sync::mpsc::Sender<TraceSpanPayload> {
    TRACE_SPAN_TX.get_or_init(|| {
        let (tx, mut rx) =
            tokio::sync::mpsc::channel::<TraceSpanPayload>(TRACE_SPAN_QUEUE_CAPACITY);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                while let Some(payload) = rx.recv().await {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(store) = crate::memory_store::MemoryStore::shared_default() {
                            let record = crate::memory_store::TraceSpanRecord {
                                id: String::new(),
                                session_id: payload.session_id,
                                workspace_id: payload.workspace_id,
                                parent_span_id: None,
                                tool_name: payload.tool_name,
                                status: payload.status.to_string(),
                                duration_ms: payload.duration_ms,
                                tokens_est: payload.tokens_est,
                                input_summary: payload.input_summary,
                                output_summary: payload.output_summary,
                                created_at: String::new(),
                            };
                            let _ = store.record_trace_span(record);
                        }
                    })
                    .await;
                }
            });
        }
        tx
    })
}

fn emit_trace_span_nonblocking(
    session_id: Option<&str>,
    workspace_id: &str,
    tool_name: &str,
    is_error: bool,
    elapsed: Duration,
    output_text: &str,
) {
    if tool_name.trim().is_empty() {
        return;
    }
    let payload = TraceSpanPayload {
        session_id: session_id.unwrap_or("default").to_string(),
        workspace_id: workspace_id.to_string(),
        tool_name: tool_name.to_string(),
        status: if is_error { "error" } else { "ok" },
        duration_ms: elapsed.as_millis().min(i64::MAX as u128) as i64,
        tokens_est: output_text.len().div_ceil(4) as i64,
        input_summary: format!("tool={tool_name} ws={workspace_id}"),
        output_summary: output_text.chars().take(256).collect(),
    };
    let _ = trace_span_sender().try_send(payload);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RpcRequestContext<'a> {
    pub pinned_ws: Option<&'a str>,
    pub tool_profile: McpToolProfile,
    pub execution_mode: WebMcpExecutionMode,
    pub tool_surface: McpToolSurface,
    pub tool_pack: Option<&'a str>,
    pub source: &'a str,
    pub session_id: Option<&'a str>,
    pub principal: Option<&'a AuthPrincipal>,
    pub base_url: Option<&'a str>,
}

async fn is_mutating_tool_call(
    state: &AppState,
    cfgs: &[crate::config::DownstreamMcpConfig],
    tool_name: &str,
    args: Option<&Value>,
) -> bool {
    if tool_name.contains("__") {
        return !state.mcp_hub.is_tool_read_only(cfgs, tool_name).await;
    }
    match tool_name {
        "write_file_jailed"
        | "multi_surgical_edit"
        | "surgical_edit"
        | "patch_and_verify"
        | "file_ops"
        | "run_command"
        | "run_command_compressed"
        | "start_command_job"
        | "stop_command_job" => true,
        "git_ops" => args
            .and_then(|a| a.get("op"))
            .and_then(|v| v.as_str())
            .map(|op| matches!(op, "add" | "commit"))
            .unwrap_or(false),
        _ => false,
    }
}

fn is_builtin_tool_allowed_in_audit_surface_list(name: &str) -> bool {
    matches!(
        name,
        "git_ops" | "session_checkpoint" | "memory_ops"
    ) || crate::tools::is_tool_read_only(name, &Value::Null)
}

async fn build_effective_tools_list(
    state: &AppState,
    ctx: &RpcRequestContext<'_>,
) -> (Vec<Value>, usize) {
    let expose_skills = state.config.read().await.webmcp_expose_skills;
    let is_webmcp = ctx.source == "WebMCP";
    let mut merged_tools = mcp_tools_list_for_profile(
        ctx.tool_profile,
        false,
        expose_skills,
        is_webmcp,
    )
    .as_array()
    .cloned()
    .unwrap_or_default();

    let pack_policy = crate::plugins::resolve_pack_policy(state, ctx.tool_pack).await;
    if pack_policy.is_domain_scoped() {
        merged_tools.retain(|tool| {
            let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
            pack_policy.allows_builtin(name)
        });
    }

    if ctx.tool_surface == McpToolSurface::Audit {
        merged_tools.retain(|tool| {
            let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
            is_builtin_tool_allowed_in_audit_surface_list(name)
        });
    }

    let cfgs: Vec<_> = state
        .resolved_downstream_mcps()
        .await
        .into_iter()
        .filter(|c| pack_policy.allows_downstream(c))
        .collect();
    let downstream_count = cfgs.iter().filter(|c| c.enabled).count();

    match ctx.tool_surface {
        McpToolSurface::Implement => {
            let agg = state.mcp_hub.list_aggregated_tools(&cfgs).await;
            merged_tools.extend(agg);
        }
        McpToolSurface::Audit => {
            let agg = state.mcp_hub.list_aggregated_tools(&cfgs).await;
            for tool in agg {
                let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if state.mcp_hub.is_tool_read_only(&cfgs, name).await {
                    merged_tools.push(tool);
                }
            }
        }
        McpToolSurface::Core => {}
    }

    if let Some(AuthPrincipal::OAuthClient { policy, .. }) = ctx.principal {
        let mut filtered = Vec::with_capacity(merged_tools.len());
        for tool in merged_tools {
            let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let is_mut = is_mutating_tool_call(state, &cfgs, name, None).await;
            if policy.is_tool_allowed(name, is_mut).is_ok() {
                filtered.push(tool);
            }
        }
        merged_tools = filtered;
    }

    // Deterministic ordering across both `tools/list` and `server/discover`
    // preserves LLM prompt-cache hit rates across reconnects.
    merged_tools.sort_by(|a, b| {
        let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        an.cmp(bn)
    });

    (merged_tools, downstream_count)
}

async fn build_mcp_initialize_instructions(
    state: &AppState,
    profile: McpToolProfile,
    execution_mode: WebMcpExecutionMode,
    pinned_ws: Option<&str>,
    expose_skills: bool,
    pack_policy: &crate::plugins::PackPolicy,
) -> String {
    let (workspaces_raw, cfg_def_id, auto_promote_secs, poll_wait_secs) = {
        let cfg = state.config.read().await;
        (
            cfg.workspaces.clone(),
            cfg.default_workspace_id.clone(),
            cfg.effective_webmcp_auto_promote_secs(),
            cfg.effective_webmcp_poll_wait_secs(),
        )
    };
    let state_def_id = state.default_workspace_id.read().await.clone();
    let def_id = if !state_def_id.trim().is_empty() {
        state_def_id
    } else {
        cfg_def_id.unwrap_or_default()
    };
    let global_guard = state.guardrail_mode.read().await.clone();

    let ws_summary = if let Some(pin) = pinned_ws.map(str::trim).filter(|s| !s.is_empty()) {
        match crate::workspace::resolve_workspace(state, None, Some(pin)).await {
            Ok(w) => format!("@{} (pinned, guardrail: {})", w.alias, w.effective_guardrail),
            Err(_) => format!("@{pin} (pinned)"),
        }
    } else {
        let mut enabled: Vec<_> =
            build_workspace_summaries(&workspaces_raw, &def_id, &global_guard)
                .into_iter()
                .filter(|w| w.enabled)
                .collect();
        if enabled.is_empty() {
            let root = state.workspace_root.read().await.clone();
            let alias = default_alias_for_path(&root);
            let _clean = clean_path_string(&root);
            format!("@{alias} (guardrail: {global_guard})")
        } else {
            enabled.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.alias.cmp(&b.alias)));
            let total = enabled.len();
            let shown: Vec<String> = enabled
                .into_iter()
                .take(3)
                .map(|w| {
                    let def_tag = if w.is_default { "default, " } else { "" };
                    format!("@{} ({def_tag}guardrail: {})", w.alias, w.effective_guardrail)
                })
                .collect();
            if total > 3 {
                format!("{}, (+{} more)", shown.join(", "), total - 3)
            } else {
                shown.join(", ")
            }
        }
    };

    const MAX_INIT_INSTRUCTIONS_CHARS: usize = 820;

    let skills_first_line = if expose_skills {
        "1. SKILLS FIRST: Call `list_skills(compact=true)` -> `load_skill(name)` before UI/arch/debug/CI tasks."
    } else {
        "1. RULES: Read global & workspace rules via `airlock://instructions`."
    };

    let handoff_clause = match execution_mode {
        WebMcpExecutionMode::Chat => {
            "Skill 'airlock-blueprint-workflow' (1 blueprint/turn, 2-4 choices); output `WEBMCP_NEXT_SESSION_PROMPT` + `ANTIGRAVITY_HANDOFF_PROMPT` verbatim."
        }
        WebMcpExecutionMode::Task => {
            "Skill 'airlock-task-workflow' (autonomous milestones; verify before stopping); save `session_checkpoint(op='save', stage=...)`."
        }
        WebMcpExecutionMode::Efficiency => {
            "EFFICIENCY: 1 `batch_inspect` + tight `multi_surgical_edit`; escalate if >3 files or >=2 errors."
        }
        WebMcpExecutionMode::Accuracy => {
            "ACCURACY: Verify via `lsp_query` + `post_check_lsp: true` + targeted `verify_command`."
        }
        WebMcpExecutionMode::Hardcore => {
            "HARDCORE: `lsp_query` impact + `multi_surgical_edit` full verify + mandatory `session_checkpoint`."
        }
    };
    let mode_tag = match execution_mode {
        WebMcpExecutionMode::Chat => "",
        WebMcpExecutionMode::Task => ", Mode: task",
        WebMcpExecutionMode::Efficiency => ", Mode: efficiency",
        WebMcpExecutionMode::Accuracy => ", Mode: accuracy",
        WebMcpExecutionMode::Hardcore => ", Mode: hardcore",
    };
    let body = match &pack_policy.kind {
        crate::plugins::PackPolicyKind::Domain {
            pack_id,
            display_name,
            has_active_provider,
            ..
        } => {
            let domain_skills_line = if expose_skills && pack_policy.allows_builtin("list_skills")
            {
                "1. SKILLS FIRST: Call `list_skills(compact=true)` -> `load_skill(name)` and cite provenance."
            } else {
                "1. GROUNDED WORKFLOW: Follow domain playbooks and cite provenance."
            };
            let body_lines = if !*has_active_provider {
                format!(
                    "WARNING: No enabled plugin/MCP server is registered for pack '{pack_id}'. Enable it in AirLock -> Plugins, then reconnect.\n\
                    {domain_skills_line}\n\
                    2. WORKSPACE & STATE: `list_workspaces`, `session_checkpoint`, `memory_ops`."
                )
            } else {
                format!(
                    "{domain_skills_line}\n\
                    2. DOMAIN TOOLS: Use `{pack_id}` MCP tools + `list_workspaces`.\n\
                    3. STATE & HANDOFF: Save `session_checkpoint(op='save', stage=...)` & `memory_ops`."
                )
            };
            format!(
                "AIRLOCK WEBMCP PACK (Pack: {pack_id} [{display_name}]{mode_tag}):\n\
                Active workspace(s): {ws_summary}.\n\
                {body_lines}"
            )
        }
        _ => {
            let pack_tag = match &pack_policy.kind {
                crate::plugins::PackPolicyKind::Code => ", Pack: code",
                _ => "",
            };
            match profile {
                McpToolProfile::Compact => format!(
                    "AIRLOCK WEBMCP PROTOCOL (Profile: compact{mode_tag}{pack_tag}):\n\
                    Active workspace(s): {ws_summary}.\n\
                    {skills_first_line}\n\
                    2. INSPECT & EDIT: `batch_inspect` (parallel reads); `multi_surgical_edit` (`post_check_lsp: true`, `verify_command`).\n\
                    3. JOBS & HANDOFF: `run_command` (auto-promotes {auto_promote_secs}s; poll {poll_wait_secs}s; never `sleep`); `session_checkpoint`. {handoff_clause}"
                ),
                McpToolProfile::Full => format!(
                    "AIRLOCK MCP PROTOCOL (Profile: full{mode_tag}{pack_tag}):\n\
                    Active workspace(s): {ws_summary}.\n\
                    {skills_first_line}\n\
                    2. INSPECT & EDIT: `batch_inspect` (parallel reads); `multi_surgical_edit` (`post_check_lsp: true`, `verify_command`).\n\
                    3. JOBS & HANDOFF: `run_command` (auto-promotes {auto_promote_secs}s; poll {poll_wait_secs}s; never `sleep`); `session_checkpoint`. {handoff_clause}"
                ),
            }
        }
    };

    if body.chars().count() > MAX_INIT_INSTRUCTIONS_CHARS {
        let mut clipped: String = body
            .chars()
            .take(MAX_INIT_INSTRUCTIONS_CHARS.saturating_sub(3))
            .collect();
        if let Some(last_nl) = clipped.rfind('\n') {
            if last_nl > 240 {
                clipped.truncate(last_nl);
            }
        }
        format!("{clipped}...")
    } else {
        body
    }
}

async fn build_skills_rpc_list(
    state: &AppState,
    pinned_ws: Option<&str>,
    pack_policy: &crate::plugins::PackPolicy,
) -> Vec<Value> {
    let skills = state.skills_for_context(pinned_ws).await;
    skills
        .into_iter()
        .filter(|s| {
            s.summary.enabled
                && s.summary.parse_error.is_none()
                && pack_policy.allows_skill(s)
        })
        .map(|s| {
            let uri = format!("skill://{}", s.summary.name);
            let resources: Vec<String> = s
                .summary
                .resource_files
                .iter()
                .map(|p| format!("{uri}/{p}"))
                .collect();
            json!({
                "name": s.summary.name,
                "description": s.summary.description,
                "scope": s.summary.scope,
                "sourceLabel": s.summary.source_label,
                "disableModelInvocation": s.summary.disable_model_invocation,
                "uri": uri,
                "resources": resources
            })
        })
        .collect()
}

fn require_task_id<'a>(params: &'a Value, rpc_id: &Value) -> Result<&'a str, Value> {
    params
        .get("taskId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": { "code": -32602, "message": "Parameter 'taskId' wajib diisi." }
            })
        })
}

async fn resolve_pack_server_info(
    state: &AppState,
    tool_pack: Option<&str>,
    base_url: Option<&str>,
) -> Value {
    let normalized_pack = tool_pack.and_then(crate::config::normalize_pack_id);
    let (name, title, version, icon_stem) = if let Some(ref pack_id) = normalized_pack {
        let packs = crate::packs::list_airpacks(state).await;
        if let Some(desc) = packs.into_iter().find(|p| p.pack_id == *pack_id) {
            let slug: String = desc
                .display_name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .map(|c| c.to_ascii_lowercase())
                .collect();
            let slug = if slug.is_empty() {
                format!("airlock-{pack_id}")
            } else {
                slug
            };
            let stem = match pack_id.as_str() {
                "code" => "code",
                "notebook" => "notebook",
                "image" => "image",
                _ => "airlock",
            };
            (slug, desc.display_name, desc.version, stem)
        } else {
            match pack_id.as_str() {
                "code" => (
                    "codeair".to_string(),
                    "CodeAir".to_string(),
                    env!("CARGO_PKG_VERSION").to_string(),
                    "code",
                ),
                "notebook" => (
                    "notebookair".to_string(),
                    "NotebookAir".to_string(),
                    env!("CARGO_PKG_VERSION").to_string(),
                    "notebook",
                ),
                "image" => (
                    "imageair".to_string(),
                    "ImageAir".to_string(),
                    env!("CARGO_PKG_VERSION").to_string(),
                    "image",
                ),
                other => (
                    format!("airlock-{other}"),
                    format!("AirLock ({other})"),
                    env!("CARGO_PKG_VERSION").to_string(),
                    "airlock",
                ),
            }
        }
    } else {
        (
            "airlock".to_string(),
            "AirLock".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "airlock",
        )
    };

    let resolved_base = match base_url {
        Some(b) if !b.trim().is_empty() => Some(b.trim_end_matches('/').to_string()),
        _ => state
            .tunnel_url
            .read()
            .await
            .as_ref()
            .map(|u| u.trim_end_matches('/').to_string()),
    };

    let mut icons = vec![
        json!({
            "src": super::icon_png_data_uri_for_pack(Some(icon_stem)),
            "mimeType": "image/png",
            "sizes": ["256x256"]
        }),
        json!({
            "src": super::icon_svg_data_uri_for_pack(Some(icon_stem)),
            "mimeType": "image/svg+xml",
            "sizes": ["any"]
        }),
    ];
    if let Some(base) = resolved_base {
        icons.push(json!({
            "src": format!("{base}/icons/{icon_stem}.png"),
            "mimeType": "image/png",
            "sizes": ["256x256"]
        }));
        icons.push(json!({
            "src": format!("{base}/icons/{icon_stem}.svg"),
            "mimeType": "image/svg+xml",
            "sizes": ["any"]
        }));
    }
    json!({
        "name": name,
        "title": title,
        "version": version,
        "icons": icons
    })
}

pub(crate) async fn handle_single_rpc(state: &Arc<AppState>, msg: &Value) -> Option<Value> {
    handle_single_rpc_with_request_context(
        state,
        msg,
        RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Full,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Implement,
            tool_pack: None,
            source: "Stdio",
            session_id: None,
            principal: None,
            base_url: None,
        },
    )
    .await
}

#[allow(dead_code)]
pub(crate) async fn handle_single_rpc_with_context(
    state: &Arc<AppState>,
    msg: &Value,
    pinned_ws: Option<&str>,
) -> Option<Value> {
    handle_single_rpc_with_request_context(
        state,
        msg,
        RpcRequestContext {
            pinned_ws,
            tool_profile: McpToolProfile::Full,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Implement,
            tool_pack: None,
            source: "WebMCP",
            session_id: None,
            principal: None,
            base_url: None,
        },
    )
    .await
}

pub(crate) async fn handle_single_rpc_with_request_context(
    state: &Arc<AppState>,
    msg: &Value,
    ctx: RpcRequestContext<'_>,
) -> Option<Value> {
    let pinned_ws = ctx.pinned_ws;
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "notifications/initialized" || (id.is_none() && method.starts_with("notifications/"))
    {
        return None;
    }

    let rpc_id = id.unwrap_or(Value::Null);
    let result_body = match method {
        "initialize" => {
            let requested_version = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            let expose_skills = state.config.read().await.webmcp_expose_skills;
            let pack_policy = crate::plugins::resolve_pack_policy(state, ctx.tool_pack).await;
            let instructions = build_mcp_initialize_instructions(
                state,
                ctx.tool_profile,
                ctx.execution_mode,
                pinned_ws,
                expose_skills,
                &pack_policy,
            )
            .await;
            let server_info = resolve_pack_server_info(state, ctx.tool_pack, ctx.base_url).await;
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "protocolVersion": requested_version,
                    "capabilities": {
                        "tools": { "listChanged": true },
                        "resources": { "subscribe": true, "listChanged": true },
                        "prompts": { "listChanged": true },
                        "tasks": {
                            "list": {},
                            "cancel": {},
                            "requests": {
                                "tools": {
                                    "call": {}
                                }
                            }
                        },
                        "experimental": {
                            "io.modelcontextprotocol/skills": { "listChanged": true }
                        }
                    },
                    "serverInfo": server_info,
                    "instructions": instructions
                }
            })
        }
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {}
        }),
        "server/discover" => {
            let (merged_tools, downstream_count) = build_effective_tools_list(state, &ctx).await;
            let workspaces_count = if pinned_ws.is_some() {
                1
            } else {
                state
                    .config
                    .read()
                    .await
                    .workspaces
                    .iter()
                    .filter(|w| w.enabled)
                    .count()
                    .max(1)
            };
            let guardrail_mode = state.guardrail_mode.read().await.clone();
            let pack_policy = crate::plugins::resolve_pack_policy(state, ctx.tool_pack).await;
            let skills_list = build_skills_rpc_list(state, pinned_ws, &pack_policy).await;
            let server_info = resolve_pack_server_info(state, ctx.tool_pack, ctx.base_url).await;
            let server_info_meta = server_info.clone();
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "resultType": "complete",
                    "supportedVersions": ["2026-07-28", "2025-11-25", "2025-03-26"],
                    "protocolVersions": ["2026-07-28", "2025-11-25", "2025-03-26", "2026-06-01"],
                    "serverInfo": server_info,
                    "ttlMs": 60000,
                    "cacheScope": "private",
                    "capabilities": {
                        "tools": { "listChanged": true },
                        "resources": { "subscribe": true, "listChanged": true },
                        "prompts": { "listChanged": true },
                        "tasks": {
                            "list": {},
                            "cancel": {},
                            "requests": {
                                "tools": {
                                    "call": {}
                                }
                            }
                        },
                        "experimental": {
                            "io.modelcontextprotocol/skills": { "listChanged": true }
                        }
                    },
                    "tools": merged_tools,
                    "resources": crate::mcp_resources::resources_list(),
                    "resourceTemplates": crate::mcp_resources::resource_templates_list(),
                    "prompts": crate::mcp_resources::prompts_list_for_context(state, pinned_ws).await,
                    "skills": skills_list,
                    "hub": {
                        "downstreamServersCount": downstream_count,
                        "guardrailMode": guardrail_mode,
                        "workspacesCount": workspaces_count,
                        "pinnedWorkspace": pinned_ws,
                        "toolPack": pack_policy.pack_id()
                    },
                    "_meta": {
                        "io.modelcontextprotocol/serverInfo": server_info_meta,
                        "cacheControl": { "type": "ephemeral" }
                    }
                }
            })
        }
        "tools/list" => {
            let (merged_tools, _) = build_effective_tools_list(state, &ctx).await;
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "tools": merged_tools,
                    "ttlMs": 60000,
                    "cacheScope": "private",
                    "_meta": { "cacheControl": { "type": "ephemeral" } }
                }
            })
        }
        "skills/list" => {
            let pack_policy = crate::plugins::resolve_pack_policy(state, ctx.tool_pack).await;
            let skills_list = build_skills_rpc_list(state, pinned_ws, &pack_policy).await;
            json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "skills": skills_list,
                    "_meta": { "cacheControl": { "type": "ephemeral" } }
                }
            })
        }
        "skills/get" => {
            let sname = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if sname.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": "Missing required param 'name'" }
                })
            } else {
                let skills = state.skills_for_context(pinned_ws).await;
                if let Some(s) = skills.into_iter().find(|item| {
                    item.summary.enabled
                        && item.summary.parse_error.is_none()
                        && item.summary.name.eq_ignore_ascii_case(sname)
                }) {
                    let uri = format!("skill://{}", s.summary.name);
                    let resources: Vec<Value> = s
                        .summary
                        .resource_files
                        .iter()
                        .map(|p| {
                            json!({
                                "path": p,
                                "uri": format!("{uri}/{p}")
                            })
                        })
                        .collect();
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "name": s.summary.name,
                            "description": s.summary.description,
                            "scope": s.summary.scope,
                            "sourceLabel": s.summary.source_label,
                            "uri": uri,
                            "content": s.raw_md,
                            "body": s.body_md,
                            "resources": resources
                        }
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": { "code": -32602, "message": format!("Skill '{sname}' tidak ditemukan atau nonaktif") }
                    })
                }
            }
        }
        "resources/list" => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "resources": crate::mcp_resources::resources_list(),
                "_meta": { "cacheControl": { "type": "ephemeral" } }
            }
        }),
        "resources/subscribe" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("").trim();
            if uri.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": "Missing resource 'uri' in resources/subscribe" }
                })
            } else {
                let sid = ctx.session_id.unwrap_or("default");
                let resolved_path = if uri.eq_ignore_ascii_case("airlock://handoff") {
                    let root = state.workspace_root.read().await.clone();
                    Some(root.join(".airlock").join("HANDOFF.md"))
                } else if let Some(raw_file) = uri.strip_prefix("file://") {
                    let root = state.workspace_root.read().await.clone();
                    let rel = raw_file.trim_start_matches('/');
                    crate::security::resolve_jailed_path(&root, rel).ok()
                } else {
                    None
                };
                let sensitive_patterns = state.config.read().await.sensitive_deny_patterns.clone();
                match state
                    .resource_subscriptions
                    .subscribe(sid, uri, resolved_path, &sensitive_patterns)
                    .await
                {
                    Ok(()) => json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {}
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": { "code": -32602, "message": err }
                    }),
                }
            }
        }
        "resources/unsubscribe" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("").trim();
            if uri.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": "Missing resource 'uri' in resources/unsubscribe" }
                })
            } else {
                let sid = ctx.session_id.unwrap_or("default");
                state.resource_subscriptions.unsubscribe(sid, uri).await;
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": {}
                })
            }
        }
        "resources/templates/list" => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "resourceTemplates": crate::mcp_resources::resource_templates_list(),
                "_meta": { "cacheControl": { "type": "ephemeral" } }
            }
        }),
        "resources/read" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            if uri.trim().is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": "Missing required param 'uri'" }
                })
            } else {
                match crate::mcp_resources::read_resource_with_context(state, uri, pinned_ws).await {
                    Ok(res) => json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": res
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": { "code": -32602, "message": err }
                    }),
                }
            }
        }
        "prompts/list" => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "prompts": crate::mcp_resources::prompts_list_for_context(state, pinned_ws).await,
                "_meta": { "cacheControl": { "type": "ephemeral" } }
            }
        }),
        "prompts/get" => {
            let pname = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let pargs = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match crate::mcp_resources::get_prompt_with_context(state, pname, &pargs, pinned_ws).await {
                Ok(res) => json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": res
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32602, "message": err }
                }),
            }
        }
        "logging/setLevel" => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {}
        }),
        "tools/call" => {
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if let Some(AuthPrincipal::OAuthClient { policy, .. }) = ctx.principal {
                let cfgs = state.resolved_downstream_mcps().await;
                let is_mut = is_mutating_tool_call(state, &cfgs, tool_name, Some(&args)).await;
                if let Err(reason) = policy.is_tool_allowed(tool_name, is_mut) {
                    let denied = crate::tools::ToolOutput::error(reason);
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": denied.to_mcp_result_json()
                    }));
                }
                if !policy.allowed_workspaces.is_empty() {
                    let requested_ws = args
                        .get("workspace")
                        .and_then(|v| v.as_str())
                        .or(pinned_ws);
                    let effective_alias = if let Some(req_ws) = requested_ws {
                        req_ws.to_string()
                    } else {
                        let root = state.workspace_root.read().await.clone();
                        default_alias_for_path(&root)
                    };
                    if !policy.is_workspace_allowed(&effective_alias) {
                        let denied = crate::tools::ToolOutput::error(format!(
                            "OAuth client policy membatasi akses workspace; workspace '@{}' tidak diizinkan.",
                            effective_alias.trim_start_matches('@')
                        ));
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": denied.to_mcp_result_json()
                        }));
                    }
                }
            }
            match ctx.tool_surface {
                McpToolSurface::Implement => {}
                McpToolSurface::Core => {
                    if tool_name.contains("__") {
                        let denied = crate::tools::ToolOutput::error(format!(
                            "Tool surface 'core' menonaktifkan downstream aggregator tools ('{tool_name}'). Gunakan surface 'implement' atau 'audit'."
                        ));
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": denied.to_mcp_result_json()
                        }));
                    }
                }
                McpToolSurface::Audit => {
                    let is_ro = if tool_name.contains("__") {
                        let cfgs = state.resolved_downstream_mcps().await;
                        state.mcp_hub.is_tool_read_only(&cfgs, tool_name).await
                    } else {
                        crate::tools::is_tool_read_only(tool_name, &args)
                    };
                    if !is_ro {
                        let denied = crate::tools::ToolOutput::error(format!(
                            "Tool surface 'audit' hanya mengizinkan operasi read-only; '{tool_name}' diblokir."
                        ));
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": denied.to_mcp_result_json()
                        }));
                    }
                }
            }
            let pack_policy = crate::plugins::resolve_pack_policy(state, ctx.tool_pack).await;
            if let Some(active_pack) = pack_policy.pack_id() {
                let allowed = if tool_name.contains("__") {
                    let all_cfgs = state.resolved_downstream_mcps().await;
                    pack_policy.allows_downstream_tool(&all_cfgs, tool_name)
                } else {
                    pack_policy.allows_builtin(tool_name)
                };
                if !allowed {
                    let denied = crate::tools::ToolOutput::error(format!(
                        "Tool '{tool_name}' tidak termasuk dalam scope pack aktif '{active_pack}'. \
                        Gunakan konektor MCP tanpa ?pack={active_pack} atau pilih pack yang sesuai."
                    ));
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": denied.to_mcp_result_json()
                    }));
                }
            }
            if let Some(task_cfg) = params.get("task").and_then(|v| v.as_object()) {
                if tool_name.trim().is_empty() {
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": {
                            "code": -32602,
                            "message": "Missing tool 'name' in tools/call"
                        }
                    })
                } else {
                    let ttl_ms = task_cfg.get("ttl").and_then(|v| v.as_u64());
                    let task_info = state
                        .mcp_tasks
                        .create_tool_task(
                            Arc::clone(state),
                            ctx.source.to_string(),
                            tool_name.to_string(),
                            args,
                            pinned_ws.map(str::to_string),
                            ttl_ms,
                        )
                        .await;
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "task": task_info
                        }
                    })
                }
            } else {
                let trace_started = Instant::now();
                let trace_ws = args
                    .get("workspace")
                    .and_then(|v| v.as_str())
                    .or(pinned_ws)
                    .unwrap_or("default")
                    .to_string();
                let rpc_timeout_secs = state
                    .config
                    .read()
                    .await
                    .effective_webmcp_rpc_timeout_secs();
                let fut = async {
                    if tool_name.contains("__") {
                        let raw = state
                            .mcp_hub
                            .call_downstream_tool_for_workspace(
                                state,
                                ctx.source,
                                tool_name,
                                args,
                                pinned_ws,
                            )
                            .await;
                        crate::tools::apply_webmcp_output_guard(
                            state,
                            ctx.source,
                            tool_name,
                            ctx.execution_mode,
                            raw,
                        )
                        .await
                    } else {
                        crate::tools::execute_tool_with_webmcp_pack_context(
                            Arc::clone(state),
                            ctx.source,
                            tool_name,
                            args,
                            pinned_ws,
                            None,
                            ctx.session_id,
                            ctx.execution_mode,
                            ctx.tool_pack,
                        )
                        .await
                    }
                };
                let timeout_err = || {
                    crate::tools::ToolOutput::error(format!(
                        "Anti-hang timeout ({rpc_timeout_secs}s): tool '{tool_name}' memakan waktu terlalu lama. \
                        Persempit parameter 'path' ke subfolder spesifik atau gunakan start_command_job + poll_command_job untuk build/test panjang."
                    ))
                };
                let output = match await_tool_call_with_hitl_extension(
                    state,
                    fut,
                    Duration::from_secs(rpc_timeout_secs),
                    Duration::from_secs(70),
                    2,
                )
                .await
                {
                    Ok(out) => out,
                    Err(()) => timeout_err(),
                };
                emit_trace_span_nonblocking(
                    ctx.session_id,
                    &trace_ws,
                    tool_name,
                    output.is_error,
                    trace_started.elapsed(),
                    &output.text,
                );
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": output.to_mcp_result_json()
                })
            }
        }
        "tasks/get" => {
            let task_id = match require_task_id(&params, &rpc_id) {
                Ok(id) => id,
                Err(resp) => return Some(resp),
            };
            let is_2026 = params
                .get("_meta")
                .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
                .and_then(|v| v.as_str())
                == Some("2026-07-28");
            match state.mcp_tasks.get_task(task_id, pinned_ws).await {
                Ok(info) => {
                    let payload = if is_2026 {
                        info.to_2026_json()
                    } else {
                        serde_json::to_value(info).unwrap_or(Value::Null)
                    };
                    json!({ "jsonrpc": "2.0", "id": rpc_id, "result": payload })
                }
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": message } }),
            }
        }
        "tasks/update" => {
            let task_id = match require_task_id(&params, &rpc_id) {
                Ok(id) => id,
                Err(resp) => return Some(resp),
            };
            let status_msg = params
                .get("statusMessage")
                .and_then(|v| v.as_str())
                .map(String::from);
            match state
                .mcp_tasks
                .update_task(task_id, pinned_ws, status_msg)
                .await
            {
                Ok(info) => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": info.to_2026_json() }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": message } }),
            }
        }
        "tasks/result" => {
            let task_id = match require_task_id(&params, &rpc_id) {
                Ok(id) => id,
                Err(resp) => return Some(resp),
            };
            let task_wait_secs = state
                .config
                .read()
                .await
                .effective_webmcp_rpc_timeout_secs()
                .saturating_sub(4)
                .clamp(15, 55);
            match state
                .mcp_tasks
                .get_task_result(task_id, pinned_ws, task_wait_secs)
                .await
            {
                Ok(res) => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": res }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": message } }),
            }
        }
        "tasks/list" => {
            let is_strict_2026 = params
                .get("_meta")
                .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
                .and_then(|v| v.as_str())
                == Some("2026-07-28");
            if is_strict_2026 {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": {
                        "code": -32601,
                        "message": "Method 'tasks/list' is removed in MCP 2026-07-28 to prevent cross-caller taskId disclosure."
                    }
                }));
            }
            let cursor = params.get("cursor").and_then(|v| v.as_str());
            match state.mcp_tasks.list_tasks(cursor, pinned_ws).await {
                Ok(res) => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": res }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": message } }),
            }
        }
        "tasks/cancel" => {
            let task_id = match require_task_id(&params, &rpc_id) {
                Ok(id) => id,
                Err(resp) => return Some(resp),
            };
            match state.mcp_tasks.cancel_task(state, task_id, pinned_ws).await {
                Ok(info) => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": info }),
                Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": code, "message": message } }),
            }
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {other}")
            }
        }),
    };
    Some(result_body)
}

async fn has_active_hitl(state: &AppState) -> bool {
    !state.pending_tool_approvals.read().await.is_empty()
        || !state.pending_elicitations.read().await.is_empty()
}

async fn await_tool_call_with_hitl_extension<F>(
    state: &AppState,
    fut: F,
    base_timeout: Duration,
    extension_window: Duration,
    max_extensions: usize,
) -> Result<crate::tools::ToolOutput, ()>
where
    F: std::future::Future<Output = crate::tools::ToolOutput>,
{
    tokio::pin!(fut);
    if let Ok(out) = tokio::time::timeout(base_timeout, &mut fut).await {
        return Ok(out);
    }
    for _ in 0..max_extensions {
        if !has_active_hitl(state).await {
            return Err(());
        }
        if let Ok(out) = tokio::time::timeout(extension_window, &mut fut).await {
            return Ok(out);
        }
    }
    Err(())
}

#[cfg(test)]
mod init_instructions_tests {
    use super::*;

    #[tokio::test]
    async fn test_initialize_instructions_places_active_workspaces_near_top() {
        let base_dir = std::env::temp_dir().join("smart_mcp_init_instr_order_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = AppState::new(base_dir.clone());
        let unscoped = crate::plugins::PackPolicy::unscoped();
        let instr = build_mcp_initialize_instructions(
            &state,
            McpToolProfile::Compact,
            WebMcpExecutionMode::Chat,
            None,
            true,
            &unscoped,
        )
        .await;

        let lines: Vec<&str> = instr.lines().collect();
        assert!(lines.len() >= 2);
        assert!(
            lines[1].starts_with("Active workspace(s):"),
            "Expected Active workspace(s) on line 2, got:\n{instr}"
        );
        assert!(instr.chars().count() <= 1200);

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_initialize_instructions_differentiates_chat_and_task_modes() {
        let base_dir = std::env::temp_dir().join("smart_mcp_init_instr_dual_mode_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = AppState::new(base_dir.clone());
        let unscoped = crate::plugins::PackPolicy::unscoped();
        let chat_instr = build_mcp_initialize_instructions(
            &state,
            McpToolProfile::Compact,
            WebMcpExecutionMode::Chat,
            None,
            true,
            &unscoped,
        )
        .await;
        let task_instr = build_mcp_initialize_instructions(
            &state,
            McpToolProfile::Compact,
            WebMcpExecutionMode::Task,
            None,
            true,
            &unscoped,
        )
        .await;

        assert!(chat_instr.contains("airlock-blueprint-workflow"));
        assert!(chat_instr.contains("1 blueprint/turn"));
        assert!(chat_instr.chars().count() <= 1200);

        assert!(task_instr.contains("Mode: task"));
        assert!(task_instr.contains("airlock-task-workflow"));
        assert!(!task_instr.contains("1 blueprint/turn"));
        assert!(
            task_instr.chars().count() <= 1200,
            "Task instructions exceeded 1200 chars ({}):\n{task_instr}",
            task_instr.chars().count()
        );

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_tool_call_timeout_extends_when_elicitation_is_pending() {
        let base_dir = std::env::temp_dir().join("smart_mcp_rpc_elicitation_ext_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = AppState::new(base_dir.clone());

        // 1. Without pending approvals or elicitations, exceeding base_timeout returns Err(())
        let no_hitl = await_tool_call_with_hitl_extension(
            &state,
            async {
                tokio::time::sleep(Duration::from_millis(90)).await;
                crate::tools::ToolOutput::text("too late")
            },
            Duration::from_millis(30),
            Duration::from_millis(150),
            2,
        )
        .await;
        assert!(no_hitl.is_err(), "must time out when no HITL is active");

        // 2. With an active pending_elicitation, base_timeout extends and resolves cleanly
        let (tx, _rx) = tokio::sync::oneshot::channel();
        state.pending_elicitations.write().await.insert(
            "elic-1".to_string(),
            (
                crate::state::PendingElicitation {
                    request_id: "elic-1".to_string(),
                    server_id: "srv-1".to_string(),
                    server_name: "Demo MCP".to_string(),
                    message: "Provide confirmation".to_string(),
                    requested_schema: None,
                    created_at: "12:00:00".to_string(),
                },
                tx,
            ),
        );

        let with_elic = await_tool_call_with_hitl_extension(
            &state,
            async {
                tokio::time::sleep(Duration::from_millis(90)).await;
                crate::tools::ToolOutput::text("elicitation resolved")
            },
            Duration::from_millis(30),
            Duration::from_millis(200),
            2,
        )
        .await;
        let out = with_elic.expect("must extend timeout while elicitation is pending");
        assert!(!out.is_error);
        assert_eq!(out.text, "elicitation resolved");

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_oauth_client_scope_policy_enforces_workspace_readonly_and_tool_lists() {
        let base_dir = std::env::temp_dir().join("smart_mcp_oauth_scope_policy_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = Arc::new(AppState::new(base_dir.clone()));
        let policy = crate::state::ClientScopePolicy {
            allowed_workspaces: vec!["@docs".to_string()],
            force_read_only: true,
            tool_allowlist: vec!["batch_inspect".to_string(), "write_file_jailed".to_string()],
            tool_denylist: vec!["run_command".to_string()],
        };
        let principal = AuthPrincipal::OAuthClient {
            client_id: "cid_scoped".to_string(),
            policy,
        };
        let ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Implement,
            tool_pack: None,
            source: "WebMCP",
            session_id: None,
            principal: Some(&principal),
            base_url: None,
        };

        // 1. tools/list hides mutating write_file_jailed and keeps batch_inspect
        let list_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            ctx,
        )
        .await
        .unwrap();
        let names: Vec<String> = list_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(names.contains(&"batch_inspect".to_string()));
        assert!(!names.contains(&"write_file_jailed".to_string()));
        assert!(!names.contains(&"run_command".to_string()));

        // 2. tools/call rejects mutating write_file_jailed due to force_read_only
        let write_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "write_file_jailed",
                    "arguments": { "workspace": "@docs", "path": "a.txt", "content": "x" }
                }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(write_resp["result"]["isError"], Value::Bool(true));

        // 3. tools/call rejects disallowed workspace @prod
        let ws_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "batch_inspect",
                    "arguments": { "workspace": "@prod", "include_overview": true }
                }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(ws_resp["result"]["isError"], Value::Bool(true));

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_resources_subscribe_and_unsubscribe_rpc() {
        let base_dir = std::env::temp_dir().join("smart_mcp_rpc_subscribe_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = Arc::new(AppState::new(base_dir.clone()));
        let ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Implement,
            tool_pack: None,
            source: "WebMCP",
            session_id: Some("sess-sub-1"),
            principal: None,
            base_url: None,
        };

        let sub_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "resources/subscribe",
                "params": { "uri": "airlock://handoff" }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert!(sub_resp.get("result").is_some());
        assert!(
            state
                .resource_subscriptions
                .is_session_subscribed("sess-sub-1", "airlock://handoff")
                .await
        );

        let unsub_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "resources/unsubscribe",
                "params": { "uri": "airlock://handoff" }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert!(unsub_resp.get("result").is_some());
        assert!(
            !state
                .resource_subscriptions
                .is_session_subscribed("sess-sub-1", "airlock://handoff")
                .await
        );

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_tool_surface_filtering_and_discover_policy() {
        let base_dir = std::env::temp_dir().join("smart_mcp_rpc_surface_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();

        let state = Arc::new(AppState::new(base_dir.clone()));

        // 1. Audit surface in tools/list and server/discover
        let audit_ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Audit,
            tool_pack: None,
            source: "WebMCP",
            session_id: None,
            principal: None,
            base_url: None,
        };
        let audit_list = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            audit_ctx,
        )
        .await
        .unwrap();
        let audit_names: Vec<String> = audit_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(audit_names.contains(&"batch_inspect".to_string()));
        assert!(audit_names.contains(&"git_ops".to_string()));
        assert!(audit_names.contains(&"session_checkpoint".to_string()));
        assert!(!audit_names.contains(&"write_file_jailed".to_string()));
        assert!(!audit_names.contains(&"multi_surgical_edit".to_string()));
        assert!(!audit_names.contains(&"file_ops".to_string()));
        assert!(!audit_names.contains(&"run_command".to_string()));

        let audit_discover = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "server/discover", "params": {}}),
            audit_ctx,
        )
        .await
        .unwrap();
        let discover_names: Vec<String> = audit_discover["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert_eq!(audit_names, discover_names);

        // 2. Runtime gate in tools/call for Audit surface
        let write_denied = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "write_file_jailed", "arguments": { "path": "a.txt", "content": "x" } }
            }),
            audit_ctx,
        )
        .await
        .unwrap();
        assert_eq!(write_denied["result"]["isError"], Value::Bool(true));

        let git_commit_denied = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "git_ops", "arguments": { "op": "commit", "message": "x" } }
            }),
            audit_ctx,
        )
        .await
        .unwrap();
        assert_eq!(git_commit_denied["result"]["isError"], Value::Bool(true));

        let delegate_exec_denied = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "delegate_local_agent", "arguments": { "mode": "execute", "goal": "x" } }
            }),
            audit_ctx,
        )
        .await
        .unwrap();
        assert_eq!(delegate_exec_denied["result"]["isError"], Value::Bool(true));

        // 3. Core surface blocks downstream namespace__tool in tools/call
        let core_ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Core,
            tool_pack: None,
            source: "WebMCP",
            session_id: None,
            principal: None,
            base_url: None,
        };
        let downstream_denied = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "github__list_issues", "arguments": {} }
            }),
            core_ctx,
        )
        .await
        .unwrap();
        assert_eq!(downstream_denied["result"]["isError"], Value::Bool(true));

        // 4. server/discover enforces ClientScopePolicy
        let policy = crate::state::ClientScopePolicy {
            allowed_workspaces: vec![],
            force_read_only: true,
            tool_allowlist: vec!["batch_inspect".to_string(), "write_file_jailed".to_string()],
            tool_denylist: vec![],
        };
        let principal = AuthPrincipal::OAuthClient {
            client_id: "cid_discover".to_string(),
            policy,
        };
        let scoped_ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Chat,
            tool_surface: McpToolSurface::Implement,
            tool_pack: None,
            source: "WebMCP",
            session_id: None,
            principal: Some(&principal),
            base_url: None,
        };
        let scoped_discover = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 7, "method": "server/discover", "params": {}}),
            scoped_ctx,
        )
        .await
        .unwrap();
        let scoped_names: Vec<String> = scoped_discover["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert_eq!(scoped_names, vec!["batch_inspect".to_string()]);

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_tool_pack_filtering_isolation_and_backward_compat() {
        let base_dir = std::env::temp_dir().join("smart_mcp_rpc_pack_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        let ws_dir = base_dir.join("ws");
        let nb_plg_dir = base_dir.join("plugins").join("airlock-notebook");
        let code_plg_dir = base_dir.join("plugins").join("code-helper");
        std::fs::create_dir_all(ws_dir.join(".airlock/skills/ws-thesis")).unwrap();
        std::fs::create_dir_all(nb_plg_dir.join("skills/research-qa")).unwrap();
        std::fs::create_dir_all(code_plg_dir.join("skills/rust-lint")).unwrap();

        std::fs::write(
            ws_dir.join(".airlock/skills/ws-thesis/SKILL.md"),
            "---\nname: ws-thesis\ndescription: Workspace thesis rules\n---\nBody",
        )
        .unwrap();
        std::fs::write(
            nb_plg_dir.join("skills/research-qa/SKILL.md"),
            "---\nname: research-qa\ndescription: Grounded PDF QA\n---\nBody",
        )
        .unwrap();
        std::fs::write(
            code_plg_dir.join("skills/rust-lint/SKILL.md"),
            "---\nname: rust-lint\ndescription: Rust lint helper\n---\nBody",
        )
        .unwrap();
        std::fs::write(
            nb_plg_dir.join("plugin.json"),
            r#"{
              "name": "airlock-notebook",
              "version": "0.1.0",
              "pack": {
                "id": "notebook",
                "display_name": "NotebookAir",
                "builtin_allowlist": [
                  "list_workspaces",
                  "list_skills",
                  "load_skill",
                  "read_skill_resource",
                  "session_checkpoint",
                  "memory_ops"
                ]
              }
            }"#,
        )
        .unwrap();
        std::fs::write(
            nb_plg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "notebook": {
                  "transport": "stdio",
                  "command": "uv",
                  "args": ["run", "python", "server.py"],
                  "lazy": true
                }
              }
            }"#,
        )
        .unwrap();

        let state = Arc::new(AppState::new(ws_dir.clone()));
        {
            let mut cfg = state.config.write().await;
            cfg.webmcp_expose_skills = true;
            cfg.installed_plugins.push(crate::plugins::InstalledPluginRecord {
                id: "plg_notebook_1".to_string(),
                name: "airlock-notebook".to_string(),
                version: "0.1.0".to_string(),
                description: "NotebookAir".to_string(),
                source: "local".to_string(),
                install_dir: clean_path_string(&nb_plg_dir),
                enabled: true,
                trusted: true,
                manifest_sha256: "h_nb".to_string(),
                pack_id: Some("notebook".to_string()),
                pack_display_name: Some("NotebookAir".to_string()),
                pack_builtin_allowlist: vec![
                    "list_workspaces".to_string(),
                    "list_skills".to_string(),
                    "load_skill".to_string(),
                    "read_skill_resource".to_string(),
                    "session_checkpoint".to_string(),
                    "memory_ops".to_string(),
                ],
                ..Default::default()
            });
            cfg.installed_plugins.push(crate::plugins::InstalledPluginRecord {
                id: "plg_code_1".to_string(),
                name: "code-helper".to_string(),
                version: "0.1.0".to_string(),
                description: "Code helper".to_string(),
                source: "local".to_string(),
                install_dir: clean_path_string(&code_plg_dir),
                enabled: true,
                trusted: true,
                manifest_sha256: "h_code".to_string(),
                pack_id: Some("code".to_string()),
                ..Default::default()
            });
            cfg.downstream_mcps.push(crate::config::DownstreamMcpConfig {
                id: "srv-github".to_string(),
                name: "GitHub".to_string(),
                namespace: "github".to_string(),
                transport: "http".to_string(),
                url: "http://127.0.0.1:9".to_string(),
                bearer_token: String::new(),
                command: String::new(),
                args: Vec::new(),
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                plugin_id: None,
                pack_id: None,
                enabled: true,
                tools_include: Vec::new(),
                tools_exclude: Vec::new(),
                eager_tools: Vec::new(),
                idle_timeout_secs: 0,
                lazy: false,
            });
        }
        {
            let mut rt_map = state.mcp_hub.runtimes.write().await;
            let nb_rt = rt_map.entry("plg_notebook_1::notebook".to_string()).or_default();
            nb_rt.status = "connected".to_string();
            nb_rt.tools = vec![json!({ "name": "notebook_search", "description": "Search papers" })];

            let gh_rt = rt_map.entry("srv-github".to_string()).or_default();
            gh_rt.status = "connected".to_string();
            gh_rt.tools = vec![json!({ "name": "list_issues", "description": "List issues" })];
        }

        // 1. Notebook pack (Compact & Full): hides coding built-ins, exposes notebook tools & skills
        let nb_ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Task,
            tool_surface: McpToolSurface::Implement,
            tool_pack: Some("notebook"),
            source: "WebMCP",
            session_id: None,
            principal: None,
            base_url: None,
        };
        let nb_list = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            nb_ctx,
        )
        .await
        .unwrap();
        let nb_names: Vec<String> = nb_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(nb_names.contains(&"list_workspaces".to_string()));
        assert!(nb_names.contains(&"list_skills".to_string()));
        assert!(nb_names.contains(&"load_skill".to_string()));
        assert!(nb_names.contains(&"read_skill_resource".to_string()));
        assert!(nb_names.contains(&"session_checkpoint".to_string()));
        assert!(nb_names.contains(&"notebook__notebook_search".to_string()));
        assert!(!nb_names.contains(&"multi_surgical_edit".to_string()));
        assert!(!nb_names.contains(&"lsp_query".to_string()));
        assert!(!nb_names.contains(&"git_ops".to_string()));
        assert!(!nb_names.contains(&"run_command".to_string()));
        assert!(!nb_names.contains(&"write_file_jailed".to_string()));
        assert!(!nb_names.contains(&"github__list_issues".to_string()));

        let nb_full_ctx = RpcRequestContext {
            tool_profile: McpToolProfile::Full,
            ..nb_ctx
        };
        let nb_discover = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "server/discover", "params": {}}),
            nb_full_ctx,
        )
        .await
        .unwrap();
        let nb_full_names: Vec<String> = nb_discover["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(nb_full_names.contains(&"memory_ops".to_string()));
        assert!(!nb_full_names.contains(&"multi_surgical_edit".to_string()));
        assert_eq!(nb_discover["result"]["hub"]["toolPack"], json!("notebook"));

        let nb_skill_names: Vec<String> = nb_discover["result"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(nb_skill_names.contains(&"research-qa".to_string()));
        assert!(nb_skill_names.contains(&"ws-thesis".to_string()));
        assert!(!nb_skill_names.contains(&"rust-lint".to_string()));
        assert!(!nb_skill_names.contains(&"airlock-task-workflow".to_string()));

        // 2. Runtime tools/call enforcement under ?pack=notebook
        for denied_tool in [
            "multi_surgical_edit",
            "lsp_query",
            "git_ops",
            "run_command",
            "github__list_issues",
        ] {
            let denied = handle_single_rpc_with_request_context(
                &state,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": { "name": denied_tool, "arguments": {} }
                }),
                nb_ctx,
            )
            .await
            .unwrap();
            assert_eq!(
                denied["result"]["isError"],
                Value::Bool(true),
                "expected pack denial for {denied_tool}: {denied}"
            );
        }

        let ws_ok = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "list_workspaces", "arguments": {} }
            }),
            nb_ctx,
        )
        .await
        .unwrap();
        assert_eq!(ws_ok["result"]["isError"], Value::Bool(false));

        let skills_ok = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "list_skills", "arguments": {} }
            }),
            nb_ctx,
        )
        .await
        .unwrap();
        assert_eq!(skills_ok["result"]["isError"], Value::Bool(false));
        let skills_text = skills_ok["result"]["content"][0]["text"].as_str().unwrap();
        assert!(skills_text.contains("`research-qa`"));
        assert!(!skills_text.contains("`rust-lint`"));

        // 3. initialize instructions branch cleanly for active and missing domain packs
        let init_nb = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 6, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            nb_ctx,
        )
        .await
        .unwrap();
        let instr_nb = init_nb["result"]["instructions"].as_str().unwrap();
        assert!(instr_nb.contains("Pack: notebook [NotebookAir]"));
        assert!(!instr_nb.contains("multi_surgical_edit"));
        assert!(!instr_nb.contains("WARNING:"));

        let missing_ctx = RpcRequestContext {
            tool_pack: Some("missingpack"),
            ..nb_ctx
        };
        let init_missing = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 7, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            missing_ctx,
        )
        .await
        .unwrap();
        let instr_missing = init_missing["result"]["instructions"].as_str().unwrap();
        assert!(instr_missing.contains("WARNING: No enabled plugin/MCP server is registered for pack 'missingpack'"));

        // 4. ?pack=code excludes notebook downstream & skills while keeping code tools
        let code_ctx = RpcRequestContext {
            tool_pack: Some("code"),
            ..nb_ctx
        };
        let code_list = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 8, "method": "tools/list", "params": {}}),
            code_ctx,
        )
        .await
        .unwrap();
        let code_names: Vec<String> = code_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(code_names.contains(&"multi_surgical_edit".to_string()));
        assert!(code_names.contains(&"github__list_issues".to_string()));
        assert!(!code_names.contains(&"notebook__notebook_search".to_string()));

        let code_skills = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "skills/list", "params": {}}),
            code_ctx,
        )
        .await
        .unwrap();
        let code_skill_names: Vec<String> = code_skills["result"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(code_skill_names.contains(&"rust-lint".to_string()));
        assert!(!code_skill_names.contains(&"research-qa".to_string()));

        // 5. Omitting pack preserves 100% backward compatibility
        let unscoped_ctx = RpcRequestContext {
            tool_pack: None,
            ..nb_ctx
        };
        let unscoped_list = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {}}),
            unscoped_ctx,
        )
        .await
        .unwrap();
        let unscoped_names: Vec<String> = unscoped_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert!(unscoped_names.contains(&"multi_surgical_edit".to_string()));
        assert!(unscoped_names.contains(&"github__list_issues".to_string()));
        assert!(unscoped_names.contains(&"notebook__notebook_search".to_string()));

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_initialize_instructions_budget_and_skills_priority() {
        let base_dir = std::env::temp_dir().join("smart_mcp_init_budget_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();
        let state = Arc::new(AppState::new(base_dir.clone()));
        {
            let mut cfg = state.config.write().await;
            cfg.webmcp_expose_skills = true;
        }
        for mode in [
            WebMcpExecutionMode::Chat,
            WebMcpExecutionMode::Task,
            WebMcpExecutionMode::Efficiency,
            WebMcpExecutionMode::Accuracy,
            WebMcpExecutionMode::Hardcore,
        ] {
            for profile in [McpToolProfile::Compact, McpToolProfile::Full] {
                let ctx = RpcRequestContext {
                    pinned_ws: None,
                    tool_profile: profile,
                    execution_mode: mode,
                    tool_surface: McpToolSurface::Implement,
                    tool_pack: Some("code"),
                    source: "WebMCP",
                    session_id: Some("sess-budget"),
                    principal: None,
                    base_url: None,
                };
                let resp = handle_single_rpc_with_request_context(
                    &state,
                    &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
                    ctx,
                )
                .await
                .unwrap();
                let instr = resp["result"]["instructions"].as_str().unwrap();
                assert!(
                    instr.chars().count() <= 820,
                    "Instructions exceeded 820 chars ({}) for {:?}/{:?}:\n{instr}",
                    instr.chars().count(),
                    profile,
                    mode
                );
                let skills_pos = instr.find("list_skills").expect("missing list_skills");
                let inspect_pos = instr.find("batch_inspect").expect("missing batch_inspect");
                assert!(
                    skills_pos < inspect_pos,
                    "SKILLS FIRST must precede batch_inspect:\n{instr}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_mcp_structured_output_schema_and_content() {
        let base_dir = std::env::temp_dir().join("smart_mcp_structured_output_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();
        let state = Arc::new(AppState::new(base_dir.clone()));

        let ctx = RpcRequestContext {
            pinned_ws: None,
            tool_profile: McpToolProfile::Compact,
            execution_mode: WebMcpExecutionMode::Task,
            tool_surface: McpToolSurface::Implement,
            tool_pack: Some("code"),
            source: "WebMCP",
            session_id: Some("sess-structured"),
            principal: None,
            base_url: None,
        };

        // 1. tools/list exposes outputSchema on core CodeAir tools & keeps compact budget <= 11
        let list_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            ctx,
        )
        .await
        .unwrap();
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        assert!(
            tools.len() <= 11,
            "Compact CodeAir tool budget exceeded 11: got {}",
            tools.len()
        );
        for core_name in [
            "batch_inspect",
            "multi_surgical_edit",
            "lsp_query",
            "run_command",
            "git_ops",
            "session_checkpoint",
        ] {
            let tool = tools
                .iter()
                .find(|t| t.get("name").and_then(|v| v.as_str()) == Some(core_name))
                .unwrap_or_else(|| panic!("missing core tool {core_name}"));
            assert_eq!(
                tool["outputSchema"]["type"].as_str(),
                Some("object"),
                "tool {core_name} missing JSON Schema object outputSchema"
            );
        }

        // 2. tools/call emits structuredContent on success
        let ok_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "batch_inspect",
                    "arguments": { "include_overview": true }
                }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(ok_resp["result"]["isError"], json!(false));
        assert!(ok_resp["result"]["content"].is_array());
        assert_eq!(ok_resp["result"]["structuredContent"]["ok"], json!(true));

        // 3. tools/call emits structured error payload on isError=true
        let err_resp = handle_single_rpc_with_request_context(
            &state,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "run_command",
                    "arguments": { "action": "invalid_action" }
                }
            }),
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(err_resp["result"]["isError"], json!(true));
        assert_eq!(err_resp["result"]["structuredContent"]["ok"], json!(false));
        assert_eq!(
            err_resp["result"]["structuredContent"]["error"]["code"].as_str(),
            Some("INVALID_PARAMS")
        );

        let _ = std::fs::remove_dir_all(&base_dir);
    }
}
