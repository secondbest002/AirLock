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

async fn clean_workspace_string(state: &AppState) -> String {
    let raw = state.workspace_root.read().await.display().to_string();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

#[derive(serde::Serialize)]
pub struct ArtifactFeedbackResult {
    pub artifact: artifacts::ArtifactDocument,
    pub feedback_prompt: String,
}

#[tauri::command]
pub async fn configure_gemini(
    state: State<'_, Arc<AppState>>,
    api_key: String,
    model: String,
) -> Result<DashboardSnapshot, String> {
    let trimmed = api_key.trim();
    {
        let mut secs = state.provider_secrets.write().await;
        let mut cfg = state.gemini_config.write().await;
        if trimmed == "__CLEAR__" {
            secs.gemini_api_key.clear();
        } else if !trimmed.is_empty() {
            secs.gemini_api_key = trimmed.to_string();
        }
        if !model.trim().is_empty() {
            cfg.model = model.trim().to_string();
        }
        state.secrets_store.save(&secs)?;
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn clear_agent_history(
    state: State<'_, Arc<AppState>>,
    session_id: Option<String>,
) -> Result<(), String> {
    let clean_sid = session_id
        .as_deref()
        .map(artifacts::ArtifactStore::sanitize_session_id);
    state
        .agent_manager
        .clear_history(clean_sid.as_deref())
        .await;
    state
        .agy_acp
        .reset_session(clean_sid.as_deref())
        .await;
    if clean_sid.is_none() || clean_sid.as_deref() == Some("default") {
        state.gemini_config.write().await.history.clear();
        state.openai_history.write().await.clear();
        state.anthropic_history.write().await.clear();
        *state.pending_checkpoint.write().await = None;
    }
    Ok(())
}

#[tauri::command]
pub async fn run_local_agent_turn(
    state: State<'_, Arc<AppState>>,
    prompt: String,
    attachments: Option<Vec<AgentAttachment>>,
    session_id: Option<String>,
    execution_mode: Option<String>,
    workspace_alias: Option<String>,
) -> Result<AgentTurnResponse, String> {
    run_agent_turn_with_options(
        state.inner().clone(),
        prompt,
        attachments.unwrap_or_default(),
        session_id,
        execution_mode,
        workspace_alias,
    )
    .await
}

#[tauri::command]
pub async fn resume_local_agent_turn(
    state: State<'_, Arc<AppState>>,
    session_id: Option<String>,
) -> Result<AgentTurnResponse, String> {
    resume_agent_turn_for_session(state.inner().clone(), session_id).await
}

#[tauri::command]
pub async fn discard_agent_checkpoint(
    state: State<'_, Arc<AppState>>,
    session_id: Option<String>,
) -> Result<DashboardSnapshot, String> {
    let clean_sid = session_id
        .as_deref()
        .map(artifacts::ArtifactStore::sanitize_session_id)
        .unwrap_or_else(|| "default".to_string());
    state.agent_manager.set_checkpoint(&clean_sid, None).await;
    if clean_sid == "default" {
        *state.pending_checkpoint.write().await = None;
    }
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn cancel_local_agent(
    state: State<'_, Arc<AppState>>,
    run_id: Option<String>,
) -> Result<(), String> {
    state.agent_manager.cancel_run(run_id.as_deref()).await;
    if run_id.is_none() {
        state.cancel_agent();
    }
    let app_handle = state.app_handle.read().await.clone();
    local_agent::emit_runs_updated(&app_handle, &state).await;
    Ok(())
}

#[tauri::command]
pub async fn cancel_agent_run(
    state: State<'_, Arc<AppState>>,
    run_id: Option<String>,
) -> Result<Vec<agent_manager::AgentRunSummary>, String> {
    state.agent_manager.cancel_run(run_id.as_deref()).await;
    if run_id.is_none() {
        state.cancel_agent();
    }
    let app_handle = state.app_handle.read().await.clone();
    local_agent::emit_runs_updated(&app_handle, &state).await;
    Ok(state.agent_manager.list_runs().await)
}

#[tauri::command]
pub async fn list_agent_runs(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<agent_manager::AgentRunSummary>, String> {
    Ok(state.agent_manager.list_runs().await)
}

#[tauri::command]
pub async fn fetch_gemini_models(
    state: State<'_, Arc<AppState>>,
    api_key: String,
) -> Result<Vec<GeminiModelInfo>, String> {
    agent_fetch_models(&state.http_client, api_key).await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn configure_agent_provider(
    state: State<'_, Arc<AppState>>,
    provider: String,
    api_key: String,
    base_url: Option<String>,
    model: Option<String>,
    auto_inject_project_rules: Option<bool>,
    gemini_thinking_mode: Option<String>,
    agent_max_steps: Option<usize>,
    agent_turn_timeout_secs: Option<u64>,
    stream_idle_timeout_secs: Option<u64>,
    agy_binary_path: Option<String>,
    agy_effort: Option<String>,
    agy_sandbox: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    let prov = provider.trim().to_string();
    if !matches!(
        prov.as_str(),
        "antigravity" | "gemini" | "openai_compat" | "anthropic"
    ) {
        return Err(format!("Provider agent tidak dikenal: {prov}"));
    }

    let key_trim = api_key.trim();
    {
        let mut app_cfg = state.config.write().await;
        app_cfg.agent_provider = prov.clone();
        if let Some(rules_flag) = auto_inject_project_rules {
            app_cfg.auto_inject_project_rules = rules_flag;
        }
        if let Some(ref tm) = gemini_thinking_mode {
            let norm = tm.trim().to_ascii_lowercase();
            if !matches!(norm.as_str(), "auto" | "off" | "low" | "medium" | "high") {
                return Err(format!("Mode thinking Gemini tidak valid: {norm}"));
            }
            app_cfg.gemini_thinking_mode = norm;
        }
        if let Some(steps) = agent_max_steps {
            app_cfg.agent_max_steps = steps.clamp(4, 30);
        }
        if let Some(budget) = agent_turn_timeout_secs {
            app_cfg.agent_turn_timeout_secs = budget.clamp(30, 600);
        }
        if let Some(idle) = stream_idle_timeout_secs {
            app_cfg.stream_idle_timeout_secs = idle.clamp(10, 120);
        }
        if let Some(ref bu) = base_url {
            let trimmed_bu = bu.trim().trim_end_matches('/');
            if !trimmed_bu.is_empty() {
                app_cfg.openai_base_url = trimmed_bu.to_string();
            }
        }
        if let Some(ref agy_bin) = agy_binary_path {
            app_cfg.agy_binary_path = agy_bin.trim().to_string();
        }
        if let Some(ref eff) = agy_effort {
            let norm = eff.trim().to_ascii_lowercase();
            if !matches!(norm.as_str(), "" | "low" | "medium" | "high" | "xhigh" | "max") {
                return Err(format!("Effort Antigravity tidak valid: {norm}"));
            }
            app_cfg.agy_effort = norm;
        }
        if let Some(sbx) = agy_sandbox {
            app_cfg.agy_sandbox = sbx;
        }
        if let Some(ref m) = model {
            let m_trim = m.trim();
            if prov == "antigravity" {
                app_cfg.agy_model = m_trim.to_string();
            } else if !m_trim.is_empty() {
                match prov.as_str() {
                    "openai_compat" => app_cfg.openai_model = m_trim.to_string(),
                    "anthropic" => app_cfg.anthropic_model = m_trim.to_string(),
                    _ => app_cfg.gemini_model = m_trim.to_string(),
                }
            }
        }
    }

    if let Some(ref m) = model {
        let m_trim = m.trim();
        if prov == "gemini" && !m_trim.is_empty() {
            state.gemini_config.write().await.model = m_trim.to_string();
        }
    }

    if !key_trim.is_empty() && prov != "antigravity" {
        let mut secs = state.provider_secrets.write().await;
        match prov.as_str() {
            "openai_compat" => {
                if key_trim == "__CLEAR__" {
                    secs.openai_api_key.clear();
                } else {
                    secs.openai_api_key = key_trim.to_string();
                }
            }
            "anthropic" => {
                if key_trim == "__CLEAR__" {
                    secs.anthropic_api_key.clear();
                } else {
                    secs.anthropic_api_key = key_trim.to_string();
                }
            }
            _ => {
                if key_trim == "__CLEAR__" {
                    secs.gemini_api_key.clear();
                } else {
                    secs.gemini_api_key = key_trim.to_string();
                }
            }
        }
        state.secrets_store.save(&secs)?;
    }

    state.invalidate_model_catalog_cache().await;
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn fetch_provider_models(
    state: State<'_, Arc<AppState>>,
    provider: String,
    api_key: String,
    base_url: Option<String>,
) -> Result<Vec<GeminiModelInfo>, String> {
    let trimmed_key = api_key.trim().to_string();
    match provider.trim() {
        "antigravity" => {
            let custom_bin = state.config.read().await.agy_binary_path.clone();
            crate::agy_bridge::fetch_agy_models(Some(&custom_bin)).await
        }
        "anthropic" => Ok(providers::anthropic_known_models()),
        "openai_compat" => {
            let eff_base = base_url
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| {
                    state
                        .config
                        .try_read()
                        .map(|c| c.openai_base_url.clone())
                        .unwrap_or_default()
                });
            let eff_key = if !trimmed_key.is_empty() {
                trimmed_key
            } else {
                state.provider_secrets.read().await.openai_api_key.clone()
            };
            providers::fetch_openai_compat_models(&state.http_client, eff_base, eff_key).await
        }
        _ => {
            let eff_key = if !trimmed_key.is_empty() {
                trimmed_key
            } else {
                state.provider_secrets.read().await.gemini_api_key.clone()
            };
            agent_fetch_models(&state.http_client, eff_key).await
        }
    }
}

#[tauri::command]
pub async fn list_chat_sessions(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<chat_store::ChatSession>, String> {
    let ws = clean_workspace_string(&state).await;
    Ok(state.chat_store.list_sessions(&ws))
}

#[tauri::command]
pub async fn save_chat_session(
    state: State<'_, Arc<AppState>>,
    session: chat_store::ChatSession,
) -> Result<Vec<chat_store::ChatSession>, String> {
    let ws = clean_workspace_string(&state).await;
    state.chat_store.save_session(&ws, session)
}

#[tauri::command]
pub async fn delete_chat_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Vec<chat_store::ChatSession>, String> {
    let ws = clean_workspace_string(&state).await;
    state.chat_store.delete_session(&ws, &session_id)
}

#[tauri::command]
pub async fn list_session_artifacts(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    workspace_alias: Option<String>,
) -> Result<Vec<artifacts::ArtifactDocument>, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    Ok(state
        .artifact_store
        .list_session_artifacts(&ws.clean_path, &session_id)
        .await)
}

#[tauri::command]
pub async fn add_artifact_comment(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    artifact_id: String,
    line_anchor: Option<u32>,
    quote: Option<String>,
    body: String,
    workspace_alias: Option<String>,
) -> Result<artifacts::ArtifactDocument, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let doc = state
        .artifact_store
        .add_comment(
            &ws.clean_path,
            &session_id,
            &artifact_id,
            line_anchor,
            quote,
            &body,
        )
        .await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("artifact-updated", &doc);
    }
    Ok(doc)
}

#[tauri::command]
pub async fn resolve_artifact_comment(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    artifact_id: String,
    comment_id: String,
    resolved: bool,
    workspace_alias: Option<String>,
) -> Result<artifacts::ArtifactDocument, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let doc = state
        .artifact_store
        .resolve_comment(&ws.clean_path, &session_id, &artifact_id, &comment_id, resolved)
        .await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("artifact-updated", &doc);
    }
    Ok(doc)
}

#[tauri::command]
pub async fn approve_artifact(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    artifact_id: String,
    workspace_alias: Option<String>,
) -> Result<artifacts::ArtifactDocument, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let doc = state
        .artifact_store
        .approve_artifact(&ws.clean_path, &session_id, &artifact_id)
        .await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("artifact-updated", &doc);
    }
    if (doc.session_id == "webmcp-latest" || doc.session_id.starts_with("delegated_"))
        && handoff::workspace_has_handoff(&ws)
    {
        let _ = handoff::sync_from_state(
            &state,
            &ws,
            handoff::HandoffTrigger::ArtifactUpdated(doc.session_id.clone()),
            false,
        )
        .await;
    }
    Ok(doc)
}

#[tauri::command]
pub async fn request_artifact_changes(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    artifact_id: String,
    workspace_alias: Option<String>,
) -> Result<ArtifactFeedbackResult, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let (doc, feedback_prompt) = state
        .artifact_store
        .request_changes_and_format_feedback(&ws.clean_path, &session_id, &artifact_id)
        .await?;
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("artifact-updated", &doc);
    }
    if (doc.session_id == "webmcp-latest" || doc.session_id.starts_with("delegated_"))
        && handoff::workspace_has_handoff(&ws)
    {
        let _ = handoff::sync_from_state(
            &state,
            &ws,
            handoff::HandoffTrigger::ArtifactUpdated(doc.session_id.clone()),
            false,
        )
        .await;
    }
    Ok(ArtifactFeedbackResult {
        artifact: doc,
        feedback_prompt,
    })
}

#[tauri::command]
pub async fn export_artifact_to_workspace(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    artifact_id: String,
    workspace_alias: Option<String>,
) -> Result<String, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    state
        .artifact_store
        .export_artifact_to_workspace(&ws.clean_path, &ws.canon_root, &session_id, &artifact_id)
        .await
}

#[tauri::command]
pub async fn create_agent_worktree(
    state: State<'_, Arc<AppState>>,
    run_id: String,
    workspace_alias: Option<String>,
) -> Result<crate::worktree::WorktreeHandle, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let handle = crate::worktree::create_worktree(&ws.canon_root, &run_id)?;
    state.agent_manager.attach_worktree(handle.clone()).await;
    Ok(handle)
}

#[tauri::command]
pub async fn get_worktree_diff(
    state: State<'_, Arc<AppState>>,
    run_id: String,
) -> Result<crate::worktree::WorktreeDiffSummary, String> {
    let handle = state
        .agent_manager
        .get_worktree(&run_id)
        .await
        .ok_or_else(|| format!("Worktree untuk run '{run_id}' tidak ditemukan."))?;
    crate::worktree::get_worktree_diff(&handle)
}

#[tauri::command]
pub async fn merge_worktree_run(
    state: State<'_, Arc<AppState>>,
    run_id: String,
) -> Result<String, String> {
    let handle = state
        .agent_manager
        .get_worktree(&run_id)
        .await
        .ok_or_else(|| format!("Worktree untuk run '{run_id}' tidak ditemukan."))?;
    let msg = crate::worktree::merge_worktree_as_patch(&handle)?;
    state.agent_manager.remove_worktree_record(&run_id).await;
    state.emit_dashboard().await;
    Ok(msg)
}

#[tauri::command]
pub async fn discard_worktree_run(
    state: State<'_, Arc<AppState>>,
    run_id: String,
) -> Result<String, String> {
    let handle = state
        .agent_manager
        .remove_worktree_record(&run_id)
        .await
        .ok_or_else(|| format!("Worktree untuk run '{run_id}' tidak ditemukan."))?;
    let msg = crate::worktree::discard_worktree(&handle)?;
    state.emit_dashboard().await;
    Ok(msg)
}

#[tauri::command]
pub async fn list_agent_worktrees(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::worktree::WorktreeHandle>, String> {
    Ok(state.agent_manager.list_worktrees().await)
}

#[tauri::command]
pub async fn get_agy_status(
    state: State<'_, Arc<AppState>>,
    include_usage: Option<bool>,
) -> Result<crate::agy_bridge::AgyStatusSummary, String> {
    let custom_bin = state.config.read().await.agy_binary_path.clone();
    Ok(crate::agy_bridge::probe_agy_status(
        Some(&custom_bin),
        include_usage.unwrap_or(false),
    )
    .await)
}

#[tauri::command]
pub async fn register_airlock_mcp_in_agy(
    state: State<'_, Arc<AppState>>,
) -> Result<String, String> {
    let custom_bin = state.config.read().await.agy_binary_path.clone();
    crate::agy_bridge::register_airlock_mcp_in_agy(&state, Some(&custom_bin)).await
}
