#![allow(unused_imports)]
use crate::config::{AppConfig, DownstreamMcpConfig};
use crate::local_agent::{
    fetch_gemini_models as agent_fetch_models, resume_agent_turn_for_session,
    run_agent_turn_with_options, AgentTurnResponse, GeminiModelInfo,
};
use crate::mcp_server::DiagnosticReport;
use crate::providers::AgentAttachment;
use crate::state::{AppState, DashboardSnapshot, OAuthDecision, ToolApprovalDecision};
use crate::workspace::{
    default_alias_for_path, ensure_unique_alias, normalize_clean_path, paths_equal,
    resolve_workspace, valid_guardrail_value, WorkspaceProfile,
};
use crate::{
    agent_manager, artifacts, chat_store, checkpoints, handoff, hooks, jobs, local_agent,
    mcp_hub, mcp_server, oauth, plugins, providers, secrets, skills, tools, tunnel, updater,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager, State};

#[tauri::command]
pub async fn start_mcp_server(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    mcp_server::start_server(state.inner().clone()).await?;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn stop_mcp_server(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    mcp_server::stop_server(state.inner()).await;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn start_tunnel(
    state: State<'_, Arc<AppState>>,
    provider: Option<String>,
) -> Result<DashboardSnapshot, String> {
    if !state.server_running.load(Ordering::SeqCst) {
        mcp_server::start_server(state.inner().clone()).await?;
    }
    let chosen = match provider {
        Some(p) if !p.trim().is_empty() => p,
        _ => state.tunnel_provider.read().await.clone(),
    };
    tunnel::start_tunnel(state.inner().clone(), chosen).await?;
    state.save_config_state().await;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn stop_tunnel(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    tunnel::stop_tunnel(state.inner()).await;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn rotate_auth_token(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    let next_tok = AppState::generate_token();
    *state.auth_token.write().await = next_tok.clone();
    {
        let mut secs = state.provider_secrets.write().await;
        secs.auth_token = next_tok;
        state.secrets_store.save(&secs)?;
    }
    state.save_auth_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn set_idle_timeout(
    state: State<'_, Arc<AppState>>,
    mins: u64,
) -> Result<DashboardSnapshot, String> {
    state.idle_timeout_mins.store(mins, Ordering::SeqCst);
    state.save_config_state().await;
    state.touch_activity().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaygroundRunResult {
    pub tool_name: String,
    pub workspace: Option<String>,
    pub schema_profile: String,
    pub is_error: bool,
    pub raw_bytes: usize,
    pub guarded_bytes: usize,
    pub tokens_saved_est: usize,
    pub duration_ms: u64,
    pub output: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WebMcpBenchmarkUiResponse {
    pub report: crate::webmcp_benchmark::WebMcpBenchmarkReport,
    pub markdown: String,
}

#[tauri::command]
pub async fn run_tool_direct(
    state: State<'_, Arc<AppState>>,
    tool_name: String,
    args: Value,
) -> Result<String, String> {
    let out = if tool_name.contains("__") {
        state
            .mcp_hub
            .call_downstream_tool(&state, "Simulator", &tool_name, args)
            .await
    } else {
        tools::execute_tool(&state, "Simulator", &tool_name, args).await
    };
    if out.is_error {
        Err(out.text)
    } else {
        Ok(out.text)
    }
}

#[tauri::command]
pub async fn run_webmcp_playground(
    state: State<'_, Arc<AppState>>,
    tool_name: String,
    args: Value,
    workspace: Option<String>,
    schema_profile: Option<String>,
) -> Result<PlaygroundRunResult, String> {
    let started = std::time::Instant::now();
    let pinned_ws = workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let profile_label = schema_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("compact")
        .to_string();
    let exec_mode = crate::config::WebMcpExecutionMode::parse(
        &state.config.read().await.webmcp_execution_mode,
    )
    .unwrap_or(crate::config::WebMcpExecutionMode::Chat);

    let raw = if tool_name.contains("__") {
        state
            .mcp_hub
            .call_downstream_tool_for_workspace(
                &state,
                "Simulator",
                &tool_name,
                args,
                pinned_ws.as_deref(),
            )
            .await
    } else {
        tools::execute_tool_with_webmcp_context(
            Arc::clone(&state),
            "Simulator",
            &tool_name,
            args,
            pinned_ws.as_deref(),
            None,
            None,
            exec_mode,
        )
        .await
    };

    let raw_bytes = raw.text.len();
    let guarded =
        tools::apply_webmcp_output_guard(&state, "WebMCP", &tool_name, exec_mode, raw).await;
    let guarded_bytes = guarded.text.len();
    let tokens_saved_est = raw_bytes.saturating_sub(guarded_bytes) / 4;

    Ok(PlaygroundRunResult {
        tool_name,
        workspace: pinned_ws,
        schema_profile: profile_label,
        is_error: guarded.is_error,
        raw_bytes,
        guarded_bytes,
        tokens_saved_est,
        duration_ms: started.elapsed().as_millis() as u64,
        output: guarded.text,
    })
}

#[tauri::command]
pub async fn run_webmcp_benchmark_ui() -> Result<WebMcpBenchmarkUiResponse, String> {
    let report = crate::webmcp_benchmark::run_webmcp_deterministic_benchmark().await;
    let markdown = report.format_markdown();
    Ok(WebMcpBenchmarkUiResponse { report, markdown })
}

#[tauri::command]
pub async fn revert_audit_entry(
    state: State<'_, Arc<AppState>>,
    audit_id: String,
    force: Option<bool>,
) -> Result<String, String> {
    tools::revert_audit_entry(&state, &audit_id, force.unwrap_or(false)).await
}

#[tauri::command]
pub async fn resolve_oauth_consent(
    state: State<'_, Arc<AppState>>,
    request_id: String,
    decision: String,
) -> Result<DashboardSnapshot, String> {
    let parsed = match decision.trim() {
        "approve_once" => OAuthDecision::ApproveOnce,
        "approve_and_trust" => OAuthDecision::ApproveAndTrust,
        "deny" => OAuthDecision::Deny,
        other => return Err(format!("Keputusan OAuth tidak valid: {other}")),
    };
    oauth::resolve_oauth_consent(&state, &request_id, parsed).await?;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn update_oauth_client_policy(
    state: State<'_, Arc<AppState>>,
    client_id: String,
    policy: crate::state::ClientScopePolicy,
) -> Result<DashboardSnapshot, String> {
    oauth::update_oauth_client_policy(&state, &client_id, policy).await?;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn revoke_oauth_client(
    state: State<'_, Arc<AppState>>,
    client_id: String,
) -> Result<DashboardSnapshot, String> {
    oauth::revoke_oauth_client(&state, &client_id).await?;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn revoke_all_oauth(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    oauth::revoke_all_oauth(&state).await;
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn update_app_settings(
    state: State<'_, Arc<AppState>>,
    close_to_tray: Option<bool>,
    allow_sensitive_reads: Option<bool>,
    command_execution_policy: Option<String>,
    command_allowlist: Option<Vec<String>>,
) -> Result<DashboardSnapshot, String> {
    if let Some(val) = close_to_tray {
        state.close_to_tray.store(val, Ordering::SeqCst);
    }
    if let Some(val) = allow_sensitive_reads {
        state.allow_sensitive_reads.store(val, Ordering::SeqCst);
    }
    if let Some(policy) = command_execution_policy {
        let norm = policy.trim().to_string();
        if !crate::security::is_valid_command_execution_policy(&norm) {
            return Err(format!("Command execution policy tidak valid: {norm}"));
        }
        {
            let mut cfg = state.config.write().await;
            cfg.command_execution_policy = norm;
        }
        state.session_approved_tools.write().await.clear();
    }
    if let Some(list) = command_allowlist {
        let cleaned: Vec<String> = list
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut cfg = state.config.write().await;
        cfg.command_allowlist = if cleaned.is_empty() {
            crate::security::default_command_allowlist()
        } else {
            cleaned
        };
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn update_webmcp_settings(
    state: State<'_, Arc<AppState>>,
    webmcp_default_profile: Option<String>,
    webmcp_execution_mode: Option<String>,
    webmcp_tool_surface: Option<String>,
    webmcp_auto_promote_secs: Option<u64>,
    webmcp_poll_wait_secs: Option<u64>,
    webmcp_rpc_timeout_secs: Option<u64>,
    webmcp_max_output_chars: Option<usize>,
    webmcp_sse_keepalive: Option<bool>,
    webmcp_allow_write_delegation: Option<bool>,
    webmcp_expose_skills: Option<bool>,
    webmcp_session_harness: Option<bool>,
    webmcp_auto_verify_on_edit: Option<bool>,
    webmcp_auto_handoff_dir: Option<bool>,
    webmcp_allow_image_content: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    {
        let mut cfg = state.config.write().await;
        if let Some(profile) = webmcp_default_profile {
            let parsed = crate::config::McpToolProfile::parse(&profile).ok_or_else(|| {
                format!("WebMCP profile tidak valid: '{profile}'. Pilih 'compact' atau 'full'.")
            })?;
            cfg.webmcp_default_profile = parsed.as_str().to_string();
        }
        if let Some(mode) = webmcp_execution_mode {
            let parsed = crate::config::WebMcpExecutionMode::parse(&mode).ok_or_else(|| {
                format!(
                    "WebMCP execution mode tidak valid: '{mode}'. Pilih 'chat', 'task', 'efficiency', 'accuracy', atau 'hardcore'."
                )
            })?;
            cfg.webmcp_execution_mode = parsed.as_str().to_string();
        }
        if let Some(surface) = webmcp_tool_surface {
            let parsed = crate::config::McpToolSurface::parse(&surface).ok_or_else(|| {
                format!(
                    "WebMCP tool surface tidak valid: '{surface}'. Pilih 'implement', 'audit', atau 'core'."
                )
            })?;
            cfg.webmcp_tool_surface = parsed.as_str().to_string();
        }
        if let Some(val) = webmcp_auto_promote_secs {
            cfg.webmcp_auto_promote_secs = val.clamp(10, 24);
        }
        if let Some(val) = webmcp_poll_wait_secs {
            cfg.webmcp_poll_wait_secs = val.clamp(5, 26);
        }
        if let Some(val) = webmcp_rpc_timeout_secs {
            let min_rpc = cfg.effective_webmcp_poll_wait_secs().saturating_add(6);
            cfg.webmcp_rpc_timeout_secs = val.clamp(min_rpc.max(20), 55);
        } else {
            let min_rpc = cfg.effective_webmcp_poll_wait_secs().saturating_add(6);
            if cfg.webmcp_rpc_timeout_secs < min_rpc {
                cfg.webmcp_rpc_timeout_secs = min_rpc;
            }
        }
        if let Some(val) = webmcp_max_output_chars {
            cfg.webmcp_max_output_chars = val.clamp(2500, 24000);
        }
        if let Some(val) = webmcp_sse_keepalive {
            cfg.webmcp_sse_keepalive = val;
        }
        if let Some(val) = webmcp_allow_write_delegation {
            cfg.webmcp_allow_write_delegation = val;
        }
        if let Some(val) = webmcp_expose_skills {
            cfg.webmcp_expose_skills = val;
        }
        if let Some(val) = webmcp_session_harness {
            cfg.webmcp_session_harness = val;
        }
        if let Some(val) = webmcp_auto_verify_on_edit {
            cfg.webmcp_auto_verify_on_edit = val;
        }
        if let Some(val) = webmcp_auto_handoff_dir {
            cfg.webmcp_auto_handoff_dir = val;
        }
        if let Some(val) = webmcp_allow_image_content {
            cfg.webmcp_allow_image_content = val;
        }
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn set_server_port(
    state: State<'_, Arc<AppState>>,
    port: u16,
) -> Result<DashboardSnapshot, String> {
    if port < 1024 {
        return Err("Port harus antara 1024 dan 65535.".to_string());
    }
    let old_port = state.server_port.load(Ordering::SeqCst);
    if port == old_port {
        return Ok(state.snapshot().await);
    }

    let probe_addr = format!("127.0.0.1:{port}");
    let probe = tokio::net::TcpListener::bind(&probe_addr)
        .await
        .map_err(|e| format!("Port {port} tidak dapat digunakan: {e}"))?;
    drop(probe);

    if state.tunnel_running.load(Ordering::SeqCst) {
        tunnel::stop_tunnel(state.inner()).await;
    }

    let was_running = state.server_running.load(Ordering::SeqCst);
    if was_running {
        mcp_server::stop_server(state.inner()).await;
        state.server_port.store(port, Ordering::SeqCst);
        if let Err(err) = mcp_server::start_server(state.inner().clone()).await {
            state.server_port.store(old_port, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(60)).await;
            let _ = mcp_server::start_server(state.inner().clone()).await;
            return Err(err);
        }
    } else {
        state.server_port.store(port, Ordering::SeqCst);
    }

    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn configure_cloudflare_named(
    state: State<'_, Arc<AppState>>,
    token: String,
    public_url: String,
) -> Result<DashboardSnapshot, String> {
    let tok_trim = token.trim();
    if tok_trim == "__CLEAR__" || !tok_trim.is_empty() {
        let mut secs = state.provider_secrets.write().await;
        if tok_trim == "__CLEAR__" {
            secs.cloudflare_tunnel_token.clear();
        } else {
            secs.cloudflare_tunnel_token = tok_trim.to_string();
        }
        state.secrets_store.save(&secs)?;
    }
    {
        let mut cfg = state.config.write().await;
        cfg.cloudflare_tunnel_token.clear();
        cfg.cloudflare_public_url = public_url.trim().trim_end_matches('/').to_string();
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn clear_tunnel_logs(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    state.tunnel_logs.write().await.clear();
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn clear_http_traffic(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    state.http_traffic.write().await.clear();
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn run_self_diagnostic(state: State<'_, Arc<AppState>>) -> Result<DiagnosticReport, String> {
    Ok(mcp_server::run_self_diagnostic(&state).await)
}

#[tauri::command]
pub async fn resolve_tool_approval(
    state: State<'_, Arc<AppState>>,
    request_id: String,
    decision: String,
) -> Result<DashboardSnapshot, String> {
    let parsed = match decision.trim() {
        "approve_once" => ToolApprovalDecision::ApproveOnce,
        "approve_for_session" => ToolApprovalDecision::ApproveForSession,
        "deny" => ToolApprovalDecision::Deny,
        other => return Err(format!("Keputusan tool approval tidak valid: {other}")),
    };
    tools::resolve_tool_approval(&state, &request_id, parsed).await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("tool-approval-resolved", &request_id);
    }
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn resolve_mcp_elicitation(
    state: State<'_, Arc<AppState>>,
    request_id: String,
    action: String,
    content: Option<Value>,
) -> Result<DashboardSnapshot, String> {
    let parsed_action = match action.trim() {
        "accept" => crate::state::ElicitationAction::Accept,
        "decline" => crate::state::ElicitationAction::Decline,
        "cancel" => crate::state::ElicitationAction::Cancel,
        other => return Err(format!("Keputusan elicitation tidak valid: {other}")),
    };
    mcp_hub::resolve_mcp_elicitation(&state, &request_id, parsed_action, content).await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("mcp-elicitation-resolved", &request_id);
    }
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn stop_lsp_server(
    state: State<'_, Arc<AppState>>,
    key: Option<String>,
) -> Result<DashboardSnapshot, String> {
    let _ = state.lsp_manager.stop_server(key.as_deref()).await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn revert_audit_group(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    force: Option<bool>,
) -> Result<String, String> {
    tools::revert_audit_group(&state, &group_id, force.unwrap_or(false)).await
}

#[tauri::command]
pub async fn create_restore_point(
    state: State<'_, Arc<AppState>>,
    name: String,
    workspace: Option<String>,
) -> Result<crate::snapshots::RestorePoint, String> {
    tools::create_restore_point(&state, &name, workspace.as_deref()).await
}

#[tauri::command]
pub async fn list_restore_points(
    state: State<'_, Arc<AppState>>,
    workspace: Option<String>,
) -> Result<Vec<crate::snapshots::RestorePoint>, String> {
    Ok(tools::list_restore_points(&state, workspace.as_deref()).await)
}

#[tauri::command]
pub async fn get_restore_point_diff(
    state: State<'_, Arc<AppState>>,
    point_id: String,
) -> Result<tools::RestorePointDiff, String> {
    tools::get_restore_point_diff(&state, &point_id).await
}

#[tauri::command]
pub async fn restore_workspace_to_point(
    state: State<'_, Arc<AppState>>,
    point_id: String,
    force: Option<bool>,
) -> Result<String, String> {
    tools::restore_workspace_to_point(&state, &point_id, force.unwrap_or(false)).await
}

#[tauri::command]
pub async fn list_background_jobs(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<jobs::JobSummary>, String> {
    Ok(jobs::list_jobs(&state).await)
}

#[tauri::command]
pub async fn get_background_job_logs(
    state: State<'_, Arc<AppState>>,
    job_id: String,
) -> Result<String, String> {
    jobs::get_job_logs(&state, &job_id).await
}

#[tauri::command]
pub async fn get_background_job_logs_delta(
    state: State<'_, Arc<AppState>>,
    job_id: String,
    from_line: usize,
) -> Result<jobs::JobLogsDelta, String> {
    jobs::get_job_logs_delta(&state, &job_id, from_line).await
}

#[tauri::command]
pub async fn stop_background_job(
    state: State<'_, Arc<AppState>>,
    job_id: String,
) -> Result<jobs::JobSummary, String> {
    jobs::stop_job(&state, &job_id).await
}

#[tauri::command]
pub async fn clear_finished_jobs(
    state: State<'_, Arc<AppState>>,
) -> Result<DashboardSnapshot, String> {
    jobs::clear_finished_jobs(&state).await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn upsert_downstream_mcp(
    state: State<'_, Arc<AppState>>,
    mut cfg: DownstreamMcpConfig,
) -> Result<DashboardSnapshot, String> {
    cfg.name = cfg.name.trim().to_string();
    if cfg.name.is_empty() {
        return Err("Nama downstream MCP server tidak boleh kosong.".to_string());
    }
    let ns_clean = mcp_hub::sanitize_namespace(&cfg.namespace);
    if ns_clean.is_empty() {
        return Err("Namespace downstream MCP tidak valid.".to_string());
    }
    cfg.namespace = ns_clean;

    if cfg.id.trim().is_empty() {
        cfg.id = format!("mcp-{}", &AppState::generate_token()[..8]);
    }
    let tok_trim = cfg.bearer_token.trim().to_string();

    let hydrated_cfg = {
        let mut secs = state.provider_secrets.write().await;
        if tok_trim == "__CLEAR__" {
            secs.downstream_bearer_tokens.remove(&cfg.id);
            cfg.bearer_token.clear();
        } else if tok_trim.is_empty() {
            cfg.bearer_token = secs
                .downstream_bearer_tokens
                .get(&cfg.id)
                .cloned()
                .unwrap_or_default();
        } else {
            secs.downstream_bearer_tokens
                .insert(cfg.id.clone(), tok_trim.clone());
            cfg.bearer_token = tok_trim;
        }

        if cfg.env.is_empty() {
            secs.downstream_envs.remove(&cfg.id);
        } else {
            secs.downstream_envs.insert(cfg.id.clone(), cfg.env.clone());
        }
        state.secrets_store.save(&secs)?;
        cfg.clone()
    };

    let mut sanitized_cfg = hydrated_cfg.clone();
    sanitized_cfg.bearer_token.clear();
    sanitized_cfg.env.clear();

    {
        let mut app_cfg = state.config.write().await;
        if let Some(existing) = app_cfg
            .downstream_mcps
            .iter_mut()
            .find(|c| c.id == sanitized_cfg.id)
        {
            *existing = sanitized_cfg;
        } else {
            app_cfg.downstream_mcps.push(sanitized_cfg);
        }
    }

    state.save_config_state().await;
    let _ = state
        .mcp_hub
        .refresh_server(&state.http_client, &hydrated_cfg)
        .await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn remove_downstream_mcp(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<DashboardSnapshot, String> {
    {
        let app_cfg = state.config.read().await;
        let managed_by_plugin = id.contains("::")
            || app_cfg
                .installed_plugins
                .iter()
                .any(|p| p.mcp_server_ids.iter().any(|sid| sid == &id));
        if managed_by_plugin {
            return Err(
                "Server MCP ini dikelola oleh plugin — nonaktifkan atau uninstall lewat panel Installed Plugins."
                    .to_string(),
            );
        }
    }
    {
        let mut app_cfg = state.config.write().await;
        app_cfg.downstream_mcps.retain(|c| c.id != id);
    }
    {
        let mut secs = state.provider_secrets.write().await;
        let removed_tok = secs.downstream_bearer_tokens.remove(&id).is_some();
        let removed_env = secs.downstream_envs.remove(&id).is_some();
        if removed_tok || removed_env {
            let _ = state.secrets_store.save(&secs);
        }
    }
    state.mcp_hub.remove_server(&id).await;
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn refresh_downstream_mcp(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<DashboardSnapshot, String> {
    let target_cfg = state
        .resolved_downstream_mcps()
        .await
        .into_iter()
        .find(|c| c.id == id);
    if let Some(cfg) = target_cfg {
        if !state.is_downstream_runtime_ready(&cfg).await {
            state
                .mcp_hub
                .mark_server_status(
                    &cfg.id,
                    "needs_runtime",
                    Some(
                        "Python runtime belum disiapkan. Klik 'Setup Runtime' untuk memasang dependensi."
                            .to_string(),
                    ),
                )
                .await;
        } else {
            let _ = state
                .mcp_hub
                .refresh_server(&state.http_client, &cfg)
                .await;
        }
    } else {
        return Err(format!("Downstream MCP server '{id}' tidak ditemukan."));
    }
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, Arc<AppState>>,
) -> Result<updater::UpdateCheckResult, String> {
    updater::check_for_updates(&state).await
}

#[tauri::command]
pub async fn download_and_verify_update(
    state: State<'_, Arc<AppState>>,
    asset_name: String,
    asset_url: String,
    checksums_url: String,
    portable_mode: bool,
) -> Result<updater::UpdateDownloadResult, String> {
    updater::download_and_verify_update(
        &state,
        &asset_name,
        &asset_url,
        &checksums_url,
        portable_mode,
    )
    .await
}

#[tauri::command]
pub async fn get_usage_summary(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
) -> Result<crate::usage_ledger::UsageLedgerSummary, String> {
    let alias = match workspace_alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) => a.to_string(),
        None => {
            let root = state.workspace_root.read().await.clone();
            crate::workspace::default_alias_for_path(&root)
        }
    };
    Ok(state.usage_ledger.summary_for_workspace(&alias))
}

#[tauri::command]
pub async fn update_usage_quota(
    state: State<'_, Arc<AppState>>,
    quota: crate::usage_ledger::QuotaConfig,
) -> Result<DashboardSnapshot, String> {
    state.usage_ledger.update_quota(quota);
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn launch_verified_update(
    saved_path: String,
    portable_mode: bool,
) -> Result<String, String> {
    updater::launch_verified_update(&saved_path, portable_mode)
}

#[tauri::command]
pub async fn export_encrypted_vault(
    state: State<'_, Arc<AppState>>,
    passphrase: String,
) -> Result<String, String> {
    let secrets = state.provider_secrets.read().await.clone();
    secrets::export_encrypted_vault(&secrets, &passphrase)
}

#[tauri::command]
pub async fn import_encrypted_vault(
    state: State<'_, Arc<AppState>>,
    payload: String,
    passphrase: String,
) -> Result<DashboardSnapshot, String> {
    let imported = secrets::import_encrypted_vault(&payload, &passphrase)?;
    {
        let mut guard = state.provider_secrets.write().await;
        *guard = imported.clone();
    }
    if !imported.auth_token.trim().is_empty() {
        *state.auth_token.write().await = imported.auth_token.clone();
    }
    {
        let mut clients = state.oauth_clients.write().await;
        for (cid, sec) in &imported.oauth_client_secrets {
            if let Some(client) = clients.get_mut(cid) {
                client.client_secret = sec.clone();
            }
        }
    }
    state.secrets_store.save(&imported)?;
    state.save_auth_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn export_settings_json(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    state.save_config_state().await;
    let sanitized = state.config.read().await.sanitized_for_disk();
    serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Gagal mengekspor pengaturan: {e}"))
}

#[tauri::command]
pub async fn import_settings_json(
    state: State<'_, Arc<AppState>>,
    payload: String,
) -> Result<DashboardSnapshot, String> {
    let mut incoming: AppConfig = serde_json::from_str(&payload)
        .map_err(|e| format!("JSON pengaturan tidak valid: {e}"))?;
    incoming.schema_version = crate::config::CURRENT_CONFIG_SCHEMA_VERSION;
    let sanitized = incoming.sanitized_for_disk();

    if (1024..=65535).contains(&sanitized.server_port) {
        state.server_port.store(sanitized.server_port, Ordering::SeqCst);
    }
    if !sanitized.tunnel_provider.trim().is_empty() {
        *state.tunnel_provider.write().await = sanitized.tunnel_provider.clone();
    }
    if !sanitized.gemini_model.trim().is_empty() {
        state.gemini_config.write().await.model = sanitized.gemini_model.clone();
    }
    if valid_guardrail_value(&sanitized.guardrail_mode) {
        *state.guardrail_mode.write().await = sanitized.guardrail_mode.clone();
    }
    state
        .idle_timeout_mins
        .store(sanitized.idle_timeout_mins, Ordering::SeqCst);
    state
        .close_to_tray
        .store(sanitized.close_to_tray, Ordering::SeqCst);
    state
        .allow_sensitive_reads
        .store(sanitized.allow_sensitive_reads, Ordering::SeqCst);

    {
        let mut cfg = state.config.write().await;
        *cfg = sanitized;
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}
