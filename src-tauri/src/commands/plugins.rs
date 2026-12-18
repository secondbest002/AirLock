use crate::state::{AppState, DashboardSnapshot};
use crate::{plugins, skills};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn list_skills(state: State<'_, Arc<AppState>>) -> Result<Vec<skills::SkillSummary>, String> {
    let entries = state.refresh_skills().await;
    Ok(entries.into_iter().map(|s| s.summary).collect())
}

#[tauri::command]
pub async fn get_skill_detail(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<skills::SkillDetail, String> {
    let trimmed = name.trim();
    let entries = state.refresh_skills().await;
    let entry = entries
        .into_iter()
        .find(|s| s.summary.name.eq_ignore_ascii_case(trimmed))
        .ok_or_else(|| format!("Skill '{trimmed}' tidak ditemukan."))?;
    Ok(skills::SkillDetail {
        summary: entry.summary,
        body_md: entry.body_md,
        raw_md: entry.raw_md,
    })
}

#[tauri::command]
pub async fn toggle_skill_enabled(
    state: State<'_, Arc<AppState>>,
    name: String,
    enabled: bool,
) -> Result<DashboardSnapshot, String> {
    let norm = name.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err("Nama skill tidak boleh kosong.".to_string());
    }
    {
        let mut cfg = state.config.write().await;
        cfg.disabled_skills
            .retain(|existing| !existing.eq_ignore_ascii_case(&norm));
        if !enabled {
            cfg.disabled_skills.push(norm);
        }
    }
    state.save_config_state().await;
    let _ = state.refresh_skills().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn create_global_skill(
    state: State<'_, Arc<AppState>>,
    name: String,
    description: String,
    body_md: String,
) -> Result<DashboardSnapshot, String> {
    let global_dir = state
        .global_skills_dir()
        .ok_or_else(|| "Direktori global skills tidak tersedia.".to_string())?;
    skills::create_global_skill_file(&global_dir, &name, &description, &body_md)?;
    let _ = state.refresh_skills().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn rescan_skills(state: State<'_, Arc<AppState>>) -> Result<DashboardSnapshot, String> {
    let _ = state.refresh_skills().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn update_skill_discovery_settings(
    state: State<'_, Arc<AppState>>,
    external_skill_dirs: Vec<String>,
    require_workspace_skill_trust: bool,
) -> Result<DashboardSnapshot, String> {
    let mut cleaned: Vec<String> = Vec::new();
    for raw in external_skill_dirs {
        let trimmed = raw.trim().to_string();
        if !trimmed.is_empty() && !cleaned.iter().any(|existing| existing == &trimmed) {
            cleaned.push(trimmed);
        }
    }
    {
        let mut cfg = state.config.write().await;
        cfg.external_skill_dirs = cleaned;
        cfg.require_workspace_skill_trust = require_workspace_skill_trust;
    }
    state.save_config_state().await;
    let _ = state.refresh_skills().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn trust_all_workspace_skills(
    state: State<'_, Arc<AppState>>,
) -> Result<DashboardSnapshot, String> {
    let workspaces = {
        let cfg = state.config.read().await;
        cfg.workspaces.clone()
    };
    let mut ws_roots: Vec<(String, PathBuf)> = Vec::new();
    for w in &workspaces {
        if !w.enabled {
            continue;
        }
        let p = PathBuf::from(&w.path);
        let canon = std::fs::canonicalize(&p).unwrap_or(p);
        if canon.is_dir() {
            ws_roots.push((w.alias.clone(), canon));
        }
    }
    if ws_roots.is_empty() {
        let root = state.workspace_root.read().await.clone();
        if root.is_dir() {
            ws_roots.push(("default".to_string(), root));
        }
    }

    let discovered = skills::discover_skills(&ws_roots, &[], None, &std::collections::HashSet::new());
    {
        let mut cfg = state.config.write().await;
        for entry in discovered {
            if entry.summary.scope == skills::SkillScope::Workspace && entry.summary.parse_error.is_none() {
                let key = skills::normalize_skill_trust_key(&entry.canon_dir);
                let hash = skills::skill_sha256_hex(&entry.raw_md);
                cfg.trusted_skill_hashes.insert(key, hash);
            }
        }
    }
    state.save_config_state().await;
    let _ = state.refresh_skills().await;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn inspect_plugin_source(
    state: State<'_, Arc<AppState>>,
    source_type: String,
    location: String,
    subdir: Option<String>,
) -> Result<plugins::PluginInstallPreview, String> {
    plugins::inspect_plugin_source(&state, &source_type, &location, subdir.as_deref()).await
}

#[tauri::command]
pub async fn cancel_plugin_staging(
    state: State<'_, Arc<AppState>>,
    staging_id: String,
) -> Result<(), String> {
    plugins::cancel_staging(&state, &staging_id).await;
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn confirm_install_plugin(
    state: State<'_, Arc<AppState>>,
    staging_id: String,
    enable_immediately: bool,
    secrets: HashMap<String, String>,
    selected_skills: Option<Vec<String>>,
    selected_mcp_servers: Option<Vec<String>>,
    allow_critical_override: Option<bool>,
    auto_sync_runtime: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    let record = plugins::confirm_install_plugin(
        &state,
        &staging_id,
        enable_immediately,
        secrets,
        selected_skills,
        selected_mcp_servers,
        allow_critical_override.unwrap_or(false),
    )
    .await?;

    if enable_immediately && auto_sync_runtime.unwrap_or(true) && record.runtime.is_some() {
        if let Err(err) =
            plugins::sync_plugin_runtime(Arc::clone(&state), &record.id, Vec::new()).await
        {
            let msg = format!(
                "Auto-setup runtime gagal: {err}. Pastikan 'uv' terpasang lalu klik Setup Runtime."
            );
            {
                let mut cfg = state.config.write().await;
                if let Some(rec) = cfg.installed_plugins.iter_mut().find(|p| p.id == record.id) {
                    rec.runtime_status = "error".to_string();
                }
            }
            state.save_config_state().await;
            for sid in &record.mcp_server_ids {
                state
                    .mcp_hub
                    .mark_server_status(sid, "error", Some(msg.clone()))
                    .await;
            }
        }
    }

    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn scan_plugin_or_skills(
    state: State<'_, Arc<AppState>>,
    target: Option<String>,
) -> Result<Vec<crate::plugin_scanner::SecurityScanReport>, String> {
    plugins::scan_plugin_or_skills(&state, target.as_deref()).await
}

#[tauri::command]
pub async fn run_plugin_doctor(
    state: State<'_, Arc<AppState>>,
    plugin_id: Option<String>,
) -> Result<plugins::PluginDoctorReport, String> {
    plugins::run_plugin_doctor(&state, plugin_id.as_deref()).await
}

#[tauri::command]
pub async fn update_plugin_preview(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
) -> Result<plugins::PluginUpdatePreview, String> {
    plugins::preview_plugin_update(&state, &plugin_id).await
}

#[tauri::command]
pub async fn apply_plugin_update(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    staging_id: String,
    allow_critical_override: Option<bool>,
) -> Result<plugins::PluginUpdateApplyResult, String> {
    let result = plugins::apply_plugin_update(
        Arc::clone(&state),
        &plugin_id,
        &staging_id,
        allow_critical_override.unwrap_or(false),
    )
    .await?;
    state.emit_dashboard().await;
    Ok(result)
}

#[tauri::command]
pub async fn check_vault_updates(
    state: State<'_, Arc<AppState>>,
    auto_apply: Option<bool>,
) -> Result<plugins::VaultUpdateCheckReport, String> {
    let report =
        plugins::check_and_apply_vault_updates(Arc::clone(&state), auto_apply.unwrap_or(false))
            .await;
    state.emit_dashboard().await;
    Ok(report)
}

#[tauri::command]
pub async fn list_vault_catalog(
    state: State<'_, Arc<AppState>>,
) -> Result<plugins::VaultCatalogSnapshot, String> {
    Ok(plugins::list_vault_catalog(&state).await)
}

#[tauri::command]
pub async fn refresh_vaults(
    state: State<'_, Arc<AppState>>,
    vault_id: Option<String>,
) -> Result<plugins::VaultCatalogSnapshot, String> {
    plugins::refresh_vaults(&state, vault_id.as_deref()).await
}

#[tauri::command]
pub async fn install_from_vault(
    state: State<'_, Arc<AppState>>,
    vault_id: String,
    entry_id: String,
) -> Result<plugins::PluginInstallPreview, String> {
    plugins::stage_install_from_vault(&state, &vault_id, &entry_id).await
}

#[tauri::command]
pub async fn set_plugin_update_policy(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    policy: String,
) -> Result<DashboardSnapshot, String> {
    plugins::set_plugin_update_policy(&state, &plugin_id, &policy).await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn set_plugin_dev_override(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    local_path: Option<String>,
) -> Result<DashboardSnapshot, String> {
    plugins::set_plugin_dev_override(&state, &plugin_id, local_path.as_deref()).await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn upsert_vault_source(
    state: State<'_, Arc<AppState>>,
    id: Option<String>,
    display_name: String,
    registry_url: String,
    enabled: Option<bool>,
) -> Result<Vec<plugins::VaultSourceConfig>, String> {
    plugins::upsert_vault_source(&state, id.as_deref(), &display_name, &registry_url, enabled).await
}

#[tauri::command]
pub async fn remove_vault_source(
    state: State<'_, Arc<AppState>>,
    vault_id: String,
) -> Result<Vec<plugins::VaultSourceConfig>, String> {
    plugins::remove_vault_source(&state, &vault_id).await
}

#[tauri::command]
pub async fn toggle_plugin(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    enabled: bool,
) -> Result<DashboardSnapshot, String> {
    plugins::toggle_plugin(&state, &plugin_id, enabled).await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn update_plugin_secrets(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    secrets: HashMap<String, String>,
) -> Result<DashboardSnapshot, String> {
    plugins::update_plugin_secrets(&state, &plugin_id, secrets).await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn sync_plugin_runtime(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    extras: Vec<String>,
) -> Result<plugins::PluginRuntimeSyncResult, String> {
    plugins::sync_plugin_runtime(Arc::clone(&state), &plugin_id, extras).await
}

#[tauri::command]
pub async fn get_plugin_disk_usage(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
) -> Result<plugins::PluginDiskUsage, String> {
    plugins::get_plugin_disk_usage(&state, &plugin_id).await
}

#[tauri::command]
pub async fn purge_plugin_runtime(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    include_caches: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    plugins::purge_plugin_runtime(&state, &plugin_id, include_caches.unwrap_or(true)).await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn uninstall_plugin(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    purge_runtime: Option<bool>,
) -> Result<DashboardSnapshot, String> {
    plugins::uninstall_plugin_with_options(&state, &plugin_id, purge_runtime.unwrap_or(true))
        .await?;
    let snap = state.snapshot().await;
    state.emit_dashboard().await;
    Ok(snap)
}

#[tauri::command]
pub async fn invoke_pack_tool(
    state: State<'_, Arc<AppState>>,
    plugin_id: String,
    tool_name: String,
    args: Option<Value>,
    workspace: Option<String>,
) -> Result<plugins::PackToolCallResult, String> {
    plugins::invoke_pack_tool(
        &state,
        &plugin_id,
        &tool_name,
        args.unwrap_or_else(|| serde_json::json!({})),
        workspace.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn list_bundled_plugins(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<plugins::BundledPluginCandidate>, String> {
    Ok(plugins::list_bundled_plugins(&state).await)
}

#[tauri::command]
pub async fn list_pack_workspaces(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
) -> Result<plugins::PackWorkspaceState, String> {
    plugins::list_pack_workspaces(&state, &pack_id).await
}

#[tauri::command]
pub async fn add_pack_workspace(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    path: String,
    name: Option<String>,
) -> Result<plugins::PackWorkspaceState, String> {
    plugins::add_pack_workspace(&state, &pack_id, &path, name.as_deref()).await
}

#[tauri::command]
pub async fn set_active_pack_workspace(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    workspace_id: String,
) -> Result<plugins::PackWorkspaceState, String> {
    plugins::set_active_pack_workspace(&state, &pack_id, &workspace_id).await
}

#[tauri::command]
pub async fn remove_pack_workspace(
    state: State<'_, Arc<AppState>>,
    pack_id: String,
    workspace_id: String,
) -> Result<plugins::PackWorkspaceState, String> {
    plugins::remove_pack_workspace(&state, &pack_id, &workspace_id).await
}
