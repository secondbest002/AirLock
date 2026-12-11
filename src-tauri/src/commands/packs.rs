use crate::packs::{AirPackDescriptor, UnifiedWorkspaceRecord};
use crate::state::AppState;
use crate::workspace::{
    default_alias_for_path, ensure_unique_alias, normalize_clean_path, paths_equal,
    valid_guardrail_value, WorkspaceProfile,
};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn list_airpacks(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<AirPackDescriptor>, String> {
    Ok(crate::packs::list_airpacks(&state).await)
}

#[tauri::command]
pub async fn list_workspaces_by_pack(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
) -> Result<Vec<UnifiedWorkspaceRecord>, String> {
    crate::packs::list_workspaces_by_pack(&state, &pack_id).await
}

#[tauri::command]
pub async fn register_pack_workspace(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    path: String,
    alias: Option<String>,
    guardrail_override: Option<String>,
    set_default: Option<bool>,
) -> Result<Vec<UnifiedWorkspaceRecord>, String> {
    let key = crate::config::normalize_pack_id(&pack_id)
        .ok_or_else(|| format!("pack_id tidak valid: '{pack_id}'"))?;
    let (canon, clean_canon) = normalize_clean_path(&PathBuf::from(path.trim()))?;

    crate::packs::assert_path_pack_exclusive(&state, &key, &clean_canon).await?;

    if key == "code" {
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
                    .map(str::to_string)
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
        state.emit_dashboard().await;
    } else {
        crate::plugins::add_pack_workspace(&state, &key, &clean_canon, alias.as_deref()).await?;
        state.emit_dashboard().await;
    }

    crate::packs::list_workspaces_by_pack(&state, &key).await
}

#[tauri::command]
pub async fn set_default_pack_workspace(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    workspace_id: String,
) -> Result<Vec<UnifiedWorkspaceRecord>, String> {
    let key = crate::config::normalize_pack_id(&pack_id)
        .ok_or_else(|| format!("pack_id tidak valid: '{pack_id}'"))?;

    if key == "code" {
        let target_id = workspace_id.trim().to_string();
        {
            let mut cfg = state.config.write().await;
            if !cfg.workspaces.iter().any(|w| w.id == target_id) {
                return Err(format!("CodeAir workspace tidak ditemukan: '{target_id}'"));
            }
            cfg.default_workspace_id = Some(target_id.clone());
        }
        *state.default_workspace_id.write().await = target_id;
        state.sync_default_workspace_root().await;
        state.save_config_state().await;
        state.emit_dashboard().await;
    } else {
        crate::plugins::set_active_pack_workspace(&state, &key, &workspace_id).await?;
        state.emit_dashboard().await;
    }

    crate::packs::list_workspaces_by_pack(&state, &key).await
}

#[tauri::command]
pub async fn remove_pack_workspace_unified(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    workspace_id: String,
) -> Result<Vec<UnifiedWorkspaceRecord>, String> {
    let key = crate::config::normalize_pack_id(&pack_id)
        .ok_or_else(|| format!("pack_id tidak valid: '{pack_id}'"))?;

    if key == "code" {
        let target_id = workspace_id.trim().to_string();
        let next_def = {
            let mut cfg = state.config.write().await;
            let before = cfg.workspaces.len();
            cfg.workspaces.retain(|w| w.id != target_id);
            if cfg.workspaces.len() == before {
                return Err(format!("CodeAir workspace tidak ditemukan: '{target_id}'"));
            }
            if cfg.default_workspace_id.as_deref() == Some(target_id.as_str()) {
                cfg.default_workspace_id = cfg.workspaces.first().map(|w| w.id.clone());
            }
            cfg.default_workspace_id.clone().unwrap_or_default()
        };
        *state.default_workspace_id.write().await = next_def;
        state.sync_default_workspace_root().await;
        state.save_config_state().await;
        state.emit_dashboard().await;
    } else {
        crate::plugins::remove_pack_workspace(&state, &key, &workspace_id).await?;
        state.emit_dashboard().await;
    }

    crate::packs::list_workspaces_by_pack(&state, &key).await
}
