use crate::automations::{AutomationInput, AutomationRunRecord, AutomationSummary};
use crate::state::AppState;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn list_automations(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<AutomationSummary>, String> {
    Ok(state.automations.list_automations().await)
}

#[tauri::command]
pub async fn upsert_automation(
    state: State<'_, Arc<AppState>>,
    input: AutomationInput,
) -> Result<AutomationSummary, String> {
    let saved = state.automations.upsert_automation(input).await?;
    state.emit_dashboard().await;
    Ok(saved)
}

#[tauri::command]
pub async fn toggle_automation(
    state: State<'_, Arc<AppState>>,
    id: String,
    enabled: bool,
) -> Result<AutomationSummary, String> {
    let updated = state.automations.toggle_automation(&id, enabled).await?;
    state.emit_dashboard().await;
    Ok(updated)
}

#[tauri::command]
pub async fn clear_automation_pause(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<AutomationSummary, String> {
    let updated = state.automations.clear_pause(&id).await?;
    state.emit_dashboard().await;
    Ok(updated)
}

#[tauri::command]
pub async fn delete_automation(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.automations.delete_automation(&id)?;
    state.emit_dashboard().await;
    Ok(())
}

#[tauri::command]
pub async fn run_automation_now(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<String, String> {
    crate::automations::run_automation_now(state.inner().clone(), &id).await
}

#[tauri::command]
pub async fn cancel_automation_run(
    state: State<'_, Arc<AppState>>,
    run_id: String,
) -> Result<bool, String> {
    Ok(state.automations.cancel_run(&run_id).await)
}

#[tauri::command]
pub async fn list_automation_runs(
    state: State<'_, Arc<AppState>>,
    automation_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<AutomationRunRecord>, String> {
    Ok(state
        .automations
        .list_runs(automation_id.as_deref(), limit.unwrap_or(50)))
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
