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
    mcp_hub, mcp_server, oauth, plugins, providers, secrets, security, skills, tools, tunnel,
    updater,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager, State};

#[tauri::command]
pub async fn get_dashboard_state(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    Ok(state.snapshot().await)
}

#[tauri::command]
pub async fn set_workspace_root(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<DashboardSnapshot, String> {
    let (canon, clean_canon) = normalize_clean_path(&PathBuf::from(path.trim()))?;
    let chosen_id = {
        let mut cfg = state.config.write().await;
        let id = if let Some(existing) = cfg
            .workspaces
            .iter_mut()
            .find(|w| paths_equal(&w.path, &clean_canon))
        {
            existing.enabled = true;
            existing.id.clone()
        } else {
            let new_id = format!("ws-{}", &AppState::generate_token()[..8]);
            let alias = ensure_unique_alias(&default_alias_for_path(&canon), &cfg.workspaces, None);
            cfg.workspaces.push(WorkspaceProfile {
                id: new_id.clone(),
                alias,
                path: clean_canon.clone(),
                enabled: true,
                guardrail_override: None,
                allow_sensitive_override: None,
                extra_sensitive_patterns: Vec::new(),
                pinned: false,
            });
            new_id
        };
        cfg.default_workspace_id = Some(id.clone());
        cfg.record_recent_workspace(&clean_canon);
        id
    };
    *state.default_workspace_id.write().await = chosen_id;
    state.sync_default_workspace_root().await;
    state.save_config_state().await;
    state.save_auth_state().await;
    state.touch_activity().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn add_workspace(
    state: State<'_, Arc<AppState>>,
    path: String,
    alias: Option<String>,
    guardrail_override: Option<String>,
    set_default: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    let (canon, clean_canon) = normalize_clean_path(&PathBuf::from(path.trim()))?;
    let parsed_guard = match guardrail_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "inherit")
    {
        Some(g) if valid_guardrail_value(g) => Some(g.to_string()),
        Some(other) => return Err(format!("Guardrail override tidak valid: {other}")),
        None => None,
    };

    let target_id = {
        let mut cfg = state.config.write().await;
        let existing_idx = cfg
            .workspaces
            .iter()
            .position(|w| paths_equal(&w.path, &clean_canon));

        let id = if let Some(idx) = existing_idx {
            let existing_id = cfg.workspaces[idx].id.clone();
            if let Some(raw_alias) = alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let unique = ensure_unique_alias(raw_alias, &cfg.workspaces, Some(&existing_id));
                cfg.workspaces[idx].alias = unique;
            }
            if guardrail_override.is_some() {
                cfg.workspaces[idx].guardrail_override = parsed_guard;
            }
            cfg.workspaces[idx].enabled = true;
            existing_id
        } else {
            let new_id = format!("ws-{}", &AppState::generate_token()[..8]);
            let base_alias = alias
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| default_alias_for_path(&canon));
            let unique_alias = ensure_unique_alias(&base_alias, &cfg.workspaces, None);
            cfg.workspaces.push(WorkspaceProfile {
                id: new_id.clone(),
                alias: unique_alias,
                path: clean_canon.clone(),
                enabled: true,
                guardrail_override: parsed_guard,
                allow_sensitive_override: None,
                extra_sensitive_patterns: Vec::new(),
                pinned: false,
            });
            new_id
        };

        cfg.record_recent_workspace(&clean_canon);
        if set_default.unwrap_or(false) || cfg.workspaces.len() == 1 {
            cfg.default_workspace_id = Some(id.clone());
        }
        id
    };

    let should_set_def = set_default.unwrap_or(false)
        || state.default_workspace_id.read().await.trim().is_empty();
    if should_set_def {
        *state.default_workspace_id.write().await = target_id;
    }

    state.sync_default_workspace_root().await;
    state.save_config_state().await;
    state.save_auth_state().await;
    state.touch_activity().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn update_workspace(
    state: State<'_, Arc<AppState>>,
    id: String,
    alias: Option<String>,
    enabled: Option<bool>,
    guardrail_override: Option<String>,
    allow_sensitive_override: Option<Option<bool>>,
    pinned: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    let ws_id = id.trim().to_string();
    let mut clear_session_cache = false;

    {
        let mut cfg = state.config.write().await;
        let snapshot_list = cfg.workspaces.clone();
        let idx = cfg
            .workspaces
            .iter()
            .position(|w| w.id == ws_id)
            .ok_or_else(|| format!("Workspace '{ws_id}' tidak ditemukan."))?;

        if let Some(en) = enabled {
            if !en {
                let other_enabled = cfg
                    .workspaces
                    .iter()
                    .enumerate()
                    .any(|(i, w)| i != idx && w.enabled);
                if !other_enabled {
                    return Err("Minimal satu workspace harus tetap aktif.".to_string());
                }
            }
            cfg.workspaces[idx].enabled = en;
            clear_session_cache = true;
        }

        if let Some(raw_alias) = alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let unique = ensure_unique_alias(raw_alias, &snapshot_list, Some(&ws_id));
            cfg.workspaces[idx].alias = unique;
        }

        if let Some(ref g_raw) = guardrail_override {
            let trimmed = g_raw.trim();
            if trimmed.is_empty() || trimmed == "inherit" {
                cfg.workspaces[idx].guardrail_override = None;
            } else if valid_guardrail_value(trimmed) {
                cfg.workspaces[idx].guardrail_override = Some(trimmed.to_string());
            } else {
                return Err(format!("Guardrail override tidak valid: {trimmed}"));
            }
            clear_session_cache = true;
        }

        if let Some(sens_ov) = allow_sensitive_override {
            cfg.workspaces[idx].allow_sensitive_override = sens_ov;
        }

        if let Some(pin) = pinned {
            cfg.workspaces[idx].pinned = pin;
        }

        // If default workspace was disabled, promote first remaining enabled workspace
        if cfg.default_workspace_id.as_deref() == Some(&ws_id) && !cfg.workspaces[idx].enabled {
            let next_def = cfg
                .workspaces
                .iter()
                .find(|w| w.enabled)
                .map(|w| w.id.clone());
            cfg.default_workspace_id = next_def;
        }
    }

    if clear_session_cache {
        let prefix = format!("{ws_id}::");
        state
            .session_approved_tools
            .write()
            .await
            .retain(|k| !k.starts_with(&prefix));
    }

    let next_def_id = state.config.read().await.default_workspace_id.clone().unwrap_or_default();
    *state.default_workspace_id.write().await = next_def_id;
    state.sync_default_workspace_root().await;
    state.save_config_state().await;
    state.save_auth_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn remove_workspace(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<DashboardSnapshot, String> {
    let ws_id = id.trim().to_string();
    {
        let mut cfg = state.config.write().await;
        if cfg.workspaces.len() <= 1 {
            return Err("Tidak dapat menghapus satu-satunya workspace yang terpasang.".to_string());
        }
        let before = cfg.workspaces.len();
        cfg.workspaces.retain(|w| w.id != ws_id);
        if cfg.workspaces.len() == before {
            return Err(format!("Workspace '{ws_id}' tidak ditemukan."));
        }
        if !cfg.workspaces.iter().any(|w| w.enabled) {
            if let Some(first) = cfg.workspaces.first_mut() {
                first.enabled = true;
            }
        }
        if cfg.default_workspace_id.as_deref() == Some(&ws_id) {
            cfg.default_workspace_id = cfg
                .workspaces
                .iter()
                .find(|w| w.enabled)
                .map(|w| w.id.clone());
        }
    }

    let prefix = format!("{ws_id}::");
    state
        .session_approved_tools
        .write()
        .await
        .retain(|k| !k.starts_with(&prefix));

    let next_def_id = state.config.read().await.default_workspace_id.clone().unwrap_or_default();
    *state.default_workspace_id.write().await = next_def_id;
    state.sync_default_workspace_root().await;
    state.save_config_state().await;
    state.save_auth_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn set_default_workspace(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<DashboardSnapshot, String> {
    let ws_id = id.trim().to_string();
    let (prof_id, prof_path) = {
        let mut cfg = state.config.write().await;
        let (pid, ppath) = {
            let prof = cfg
                .workspaces
                .iter_mut()
                .find(|w| w.id == ws_id || w.alias.eq_ignore_ascii_case(&ws_id))
                .ok_or_else(|| format!("Workspace '{ws_id}' tidak ditemukan."))?;
            prof.enabled = true;
            (prof.id.clone(), prof.path.clone())
        };
        cfg.default_workspace_id = Some(pid.clone());
        cfg.record_recent_workspace(&ppath);
        (pid, ppath)
    };
    let _ = prof_path;
    *state.default_workspace_id.write().await = prof_id;
    state.sync_default_workspace_root().await;
    state.save_config_state().await;
    state.save_auth_state().await;
    state.touch_activity().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn sync_workspace_handoff_now(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
) -> Result<String, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    handoff::sync_from_state(&state, &ws, handoff::HandoffTrigger::ManualSync, true).await
}

#[tauri::command]
pub async fn get_antigravity_handoff_prompt(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
) -> Result<String, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let _ = handoff::sync_from_state(&state, &ws, handoff::HandoffTrigger::ManualSync, true).await;
    if let Some(cp) = checkpoints::load_checkpoint_struct(&state, &ws.id) {
        Ok(checkpoints::build_antigravity_handoff_prompt(&cp))
    } else {
        Ok(checkpoints::build_fallback_antigravity_handoff_prompt(&ws.alias))
    }
}

#[tauri::command]
pub async fn toggle_pin_workspace(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<DashboardSnapshot, String> {
    let trimmed = path.trim();
    let candidate = PathBuf::from(trimmed);
    let clean_path = if candidate.exists() {
        let raw = std::fs::canonicalize(&candidate)
            .unwrap_or(candidate)
            .display()
            .to_string();
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
    } else {
        trimmed.to_string()
    };

    {
        let mut cfg = state.config.write().await;
        cfg.toggle_pin_workspace(&clean_path);
    }
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[cfg(target_os = "windows")]
fn resolve_vscode_from_bin_dir(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let direct_exe = dir.join("Code.exe");
    if direct_exe.is_file() {
        return Some(direct_exe);
    }
    let code_cmd = dir.join("code.cmd");
    if code_cmd.is_file() {
        if let Some(parent_exe) = dir.parent().map(|p| p.join("Code.exe")) {
            if parent_exe.is_file() {
                return Some(parent_exe);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn resolve_vscode_executable() -> Option<std::path::PathBuf> {
    let mut standard_candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        standard_candidates.push(
            std::path::PathBuf::from(local_app_data)
                .join("Programs")
                .join("Microsoft VS Code")
                .join("Code.exe"),
        );
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = std::env::var_os(env_key) {
            standard_candidates.push(
                std::path::PathBuf::from(pf)
                    .join("Microsoft VS Code")
                    .join("Code.exe"),
            );
        }
    }
    if let Some(found) = standard_candidates.into_iter().find(|p| p.is_file()) {
        return Some(found);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = resolve_vscode_from_bin_dir(&dir) {
                return Some(found);
            }
        }
    }
    None
}

#[tauri::command]
pub async fn open_in_editor(
    state: State<'_, Arc<AppState>>,
    rel_path: Option<String>,
    mode: String,
    workspace_alias: Option<String>,
    workspace_root: Option<String>,
) -> Result<String, String> {
    let root = if let Some(explicit_root) = workspace_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        normalize_clean_path(std::path::Path::new(explicit_root))
            .map(|(canon, _)| canon)?
    } else if let Some(alias) = workspace_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        resolve_workspace(&state, Some(alias), None).await?.canon_root
    } else {
        state.workspace_root.read().await.clone()
    };
    let target = security::resolve_jailed_path(&root, rel_path.as_deref().unwrap_or("."))?;
    if !target.exists() {
        return Err(format!("Target path tidak ditemukan: {}", target.display()));
    }

    let raw = target.display().to_string();
    let clean_path = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();

    match mode.trim() {
        "vscode" => {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                let code_exe = resolve_vscode_executable().ok_or_else(|| {
                    "VS Code (Code.exe) tidak ditemukan di lokasi instalasi standar atau PATH."
                        .to_string()
                })?;
                std::process::Command::new(&code_exe)
                    .args(["-g", &clean_path])
                    .creation_flags(0x08000000)
                    .spawn()
                    .map_err(|e| format!("Gagal membuka VS Code ({}): {e}", code_exe.display()))?;
            }
            #[cfg(not(target_os = "windows"))]
            {
                std::process::Command::new("code")
                    .args(["-g", &clean_path])
                    .spawn()
                    .map_err(|e| format!("Gagal membuka VS Code: {e}"))?;
            }
            Ok(format!("Membuka {clean_path} di VS Code."))
        }
        "explorer" => {
            #[cfg(target_os = "windows")]
            {
                if target.is_file() {
                    std::process::Command::new("explorer.exe")
                        .arg(format!("/select,{clean_path}"))
                        .spawn()
                        .map_err(|e| format!("Gagal membuka Explorer: {e}"))?;
                } else {
                    std::process::Command::new("explorer.exe")
                        .arg(&clean_path)
                        .spawn()
                        .map_err(|e| format!("Gagal membuka Explorer: {e}"))?;
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                std::process::Command::new("xdg-open")
                    .arg(&clean_path)
                    .spawn()
                    .map_err(|e| format!("Gagal membuka file manager: {e}"))?;
            }
            Ok(format!("Membuka {clean_path} di Explorer."))
        }
        other => Err(format!("Mode editor tidak dikenal: {other}")),
    }
}

#[tauri::command]
pub async fn set_guardrail_mode(
    state: State<'_, Arc<AppState>>,
    mode: String,
) -> Result<DashboardSnapshot, String> {
    let norm = mode.trim().to_string();
    if !matches!(norm.as_str(), "read_only" | "safe_edit" | "autonomous") {
        return Err(format!("Guardrail mode tidak valid: {norm}"));
    }
    *state.guardrail_mode.write().await = norm;
    state.session_approved_tools.write().await.clear();
    state.save_config_state().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn list_workflows(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
) -> Result<Vec<hooks::WorkflowSummary>, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    Ok(hooks::list_workflows(&ws.canon_root))
}

#[tauri::command]
pub async fn get_workspace_hooks_status(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
) -> Result<hooks::HooksStatusSummary, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    Ok(hooks::get_hooks_status(&state, &ws).await)
}

#[tauri::command]
pub async fn trust_workspace_hooks(
    state: State<'_, Arc<AppState>>,
    workspace_alias: Option<String>,
    expected_sha256: String,
) -> Result<hooks::HooksStatusSummary, String> {
    let ws = resolve_workspace(&state, workspace_alias.as_deref(), None).await?;
    let status = hooks::trust_workspace_hooks(&state, &ws, &expected_sha256).await?;
    state.emit_dashboard().await;
    Ok(status)
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_vscode_from_bin_dir_prefers_direct_code_exe_without_cmd() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_vscode_resolve_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let bin_dir = temp_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let code_exe = temp_dir.join("Code.exe");
        std::fs::write(&code_exe, b"stub").unwrap();
        std::fs::write(bin_dir.join("code.cmd"), b"@echo off").unwrap();

        let resolved = resolve_vscode_from_bin_dir(&bin_dir);
        assert_eq!(resolved.as_deref(), Some(code_exe.as_path()));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
