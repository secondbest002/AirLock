use crate::handoff_bus::{
    CreateHandoffRequest, HandoffEnvelope, HandoffPayloadType, HandoffPreview, HandoffTargetGroup,
};
use crate::state::AppState;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn list_handoff_targets(
    state: State<'_, Arc<AppState>>,
    source_pack_id: String,
) -> Result<Vec<HandoffTargetGroup>, String> {
    crate::handoff_bus::list_handoff_targets(&state, &source_pack_id).await
}

#[tauri::command]
pub async fn preview_handoff_payload(
    state: State<'_, Arc<AppState>>,
    source_pack_id: Option<String>,
    source_workspace_id: String,
    payload_type: HandoffPayloadType,
    source_rel_path: Option<String>,
    inline_content: Option<String>,
) -> Result<HandoffPreview, String> {
    let pack = source_pack_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("code");
    crate::handoff_bus::preview_handoff_payload(
        &state,
        pack,
        &source_workspace_id,
        payload_type,
        source_rel_path,
        inline_content,
    )
    .await
}

#[tauri::command]
pub async fn execute_cross_pack_handoff(
    state: State<'_, Arc<AppState>>,
    request: CreateHandoffRequest,
) -> Result<HandoffEnvelope, String> {
    crate::handoff_bus::execute_cross_pack_handoff(&state, request).await
}

#[tauri::command]
pub async fn list_cross_pack_handoffs(
    state: State<'_, Arc<AppState>>,
    pack_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<HandoffEnvelope>, String> {
    Ok(crate::handoff_bus::list_cross_pack_handoffs(&state, pack_id.as_deref(), None, limit).await)
}

#[tauri::command]
pub async fn revert_cross_pack_handoff(
    state: State<'_, Arc<AppState>>,
    handoff_id: String,
) -> Result<HandoffEnvelope, String> {
    crate::handoff_bus::revert_cross_pack_handoff(&state, &handoff_id).await
}
