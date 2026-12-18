use crate::mcp_server::auth::{authenticate_request, AuthPrincipal, TokenQuery};
use crate::state::{
    AppState, ElicitationAction, ElicitationResponse, PendingElicitation, PendingToolApproval,
    ToolApprovalDecision,
};
use crate::tools::resolve_tool_approval;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Deserialize)]
pub struct ResolveApprovalPayload {
    pub decision: String,
    #[serde(default)]
    pub content: Option<Value>,
}

fn require_master_principal(principal: Option<AuthPrincipal>) -> Result<(), StatusCode> {
    match principal {
        Some(AuthPrincipal::MasterToken) => Ok(()),
        Some(AuthPrincipal::OAuthClient { .. }) => Err(StatusCode::FORBIDDEN),
        None => Err(StatusCode::UNAUTHORIZED),
    }
}

pub async fn handle_list_pending_approvals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> impl IntoResponse {
    let principal = authenticate_request(&state, &headers, &query, None).await;
    if let Err(code) = require_master_principal(principal) {
        return (code, Json(json!({ "error": "Master token required" }))).into_response();
    }

    let tool_approvals: Vec<PendingToolApproval> = state
        .pending_tool_approvals
        .read()
        .await
        .values()
        .map(|(info, _)| info.clone())
        .collect();
    let elicitations: Vec<PendingElicitation> = state
        .pending_elicitations
        .read()
        .await
        .values()
        .map(|(info, _)| info.clone())
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "tool_approvals": tool_approvals,
            "elicitations": elicitations,
        })),
    )
        .into_response()
}

pub async fn handle_resolve_approval(
    State(state): State<Arc<AppState>>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    Json(payload): Json<ResolveApprovalPayload>,
) -> impl IntoResponse {
    let principal = authenticate_request(&state, &headers, &query, None).await;
    if let Err(code) = require_master_principal(principal) {
        return (code, Json(json!({ "error": "Master token required" }))).into_response();
    }

    let is_tool = state
        .pending_tool_approvals
        .read()
        .await
        .contains_key(&request_id);
    if is_tool {
        let decision = match payload.decision.trim().to_ascii_lowercase().as_str() {
            "allow_once" | "approve_once" | "allow" | "yes" => ToolApprovalDecision::ApproveOnce,
            "allow_session" | "approve_session" | "session" => {
                ToolApprovalDecision::ApproveForSession
            }
            "deny" | "reject" | "no" => ToolApprovalDecision::Deny,
            other => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Invalid tool approval decision: '{other}'") })),
                )
                    .into_response();
            }
        };
        return match resolve_tool_approval(&state, &request_id, decision).await {
            Ok(()) => (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "kind": "tool_approval",
                    "request_id": request_id,
                })),
            )
                .into_response(),
            Err(err) => (StatusCode::NOT_FOUND, Json(json!({ "error": err }))).into_response(),
        };
    }

    let is_elic = state
        .pending_elicitations
        .read()
        .await
        .contains_key(&request_id);
    if is_elic {
        let action = match payload.decision.trim().to_ascii_lowercase().as_str() {
            "accept" | "approve" | "allow" | "yes" => ElicitationAction::Accept,
            "decline" | "deny" | "no" => ElicitationAction::Decline,
            "cancel" => ElicitationAction::Cancel,
            other => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Invalid elicitation decision: '{other}'") })),
                )
                    .into_response();
            }
        };
        let elic_entry = {
            let mut pending = state.pending_elicitations.write().await;
            pending.remove(&request_id)
        };
        if let Some((_, tx)) = elic_entry {
            let _ = tx.send(ElicitationResponse {
                action,
                content: payload.content,
            });
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "kind": "elicitation",
                    "request_id": request_id,
                })),
            )
                .into_response();
        }
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("Pending approval or elicitation '{request_id}' not found") })),
    )
        .into_response()
}

pub(crate) async fn resolve_webhook_url(state: &AppState) -> Option<String> {
    if let Ok(env_url) = std::env::var("AIRLOCK_APPROVAL_WEBHOOK_URL") {
        let trimmed = env_url.trim().to_string();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Some(trimmed);
        }
    }
    let cfg_url = state.config.read().await.approval_webhook_url.trim().to_string();
    if cfg_url.starts_with("http://") || cfg_url.starts_with("https://") {
        return Some(cfg_url);
    }
    None
}

fn sign_webhook_payload(secret: &str, body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    hasher.update(b":");
    hasher.update(body.as_bytes());
    format!("sha256={:x}", hasher.finalize())
}

pub(crate) fn spawn_webhook_notification(state: &AppState, url: String, payload: Value) {
    let client = state.http_client.clone();
    let secret = std::env::var("AIRLOCK_APPROVAL_WEBHOOK_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    tokio::spawn(async move {
        let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        let mut req = client
            .post(&url)
            .timeout(Duration::from_secs(5))
            .header("content-type", "application/json");
        if let Some(sec) = secret {
            req = req.header("x-airlock-signature", sign_webhook_payload(&sec, &body));
        }
        let _ = req.body(body).send().await;
    });
}

fn tty_approvals_enabled() -> bool {
    std::env::var("AIRLOCK_TTY_APPROVALS")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
        && std::io::stdin().is_terminal()
}

pub async fn notify_tool_approval_requested(state: &AppState, info: &PendingToolApproval) {
    if let Some(url) = resolve_webhook_url(state).await {
        spawn_webhook_notification(
            state,
            url,
            json!({
                "event": "tool_approval_requested",
                "request_id": info.request_id,
                "resolve_endpoint": format!("/api/approvals/{}/resolve", info.request_id),
                "details": info,
            }),
        );
    }

    // Optional interactive TTY fallback when running headless without a desktop GUI.
    if state.app_handle.read().await.is_none() && tty_approvals_enabled() {
        let req_id = info.request_id.clone();
        let summary = info.summary.clone();
        let port = state.server_port.load(std::sync::atomic::Ordering::SeqCst);
        let token = state.auth_token.read().await.clone();
        let client = state.http_client.clone();
        tokio::spawn(async move {
            let decision_str = tokio::task::spawn_blocking(move || {
                let mut err = std::io::stderr();
                let _ = write!(
                    err,
                    "\n[airlock-headless HITL] {summary}\nApprove? [y]es / [s]ession / [n]o: "
                );
                let _ = err.flush();
                let mut input = String::new();
                if std::io::stdin().read_line(&mut input).is_ok() {
                    match input.trim().to_ascii_lowercase().as_str() {
                        "y" | "yes" => Some("allow_once"),
                        "s" | "session" => Some("allow_session"),
                        _ => Some("deny"),
                    }
                } else {
                    None
                }
            })
            .await
            .ok()
            .flatten();

            if let Some(decision) = decision_str {
                let url = format!("http://127.0.0.1:{port}/api/approvals/{req_id}/resolve");
                let _ = client
                    .post(url)
                    .timeout(Duration::from_secs(5))
                    .bearer_auth(&token)
                    .json(&json!({ "decision": decision }))
                    .send()
                    .await;
            }
        });
    }
}

pub async fn notify_elicitation_requested(state: &AppState, info: &PendingElicitation) {
    if let Some(url) = resolve_webhook_url(state).await {
        spawn_webhook_notification(
            state,
            url,
            json!({
                "event": "elicitation_requested",
                "request_id": info.request_id,
                "resolve_endpoint": format!("/api/approvals/{}/resolve", info.request_id),
                "details": info,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::AUTHORIZATION;
    use axum::http::HeaderValue;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn test_approval_channel_resolves_tool_approval_and_elicitation() {
        let temp_dir = std::env::temp_dir().join("airlock_approval_channel_test");
        let _ = std::fs::create_dir_all(&temp_dir);
        let state = Arc::new(AppState::new(temp_dir.clone()));
        let token = state.auth_token.read().await.clone();

        let (tx_tool, rx_tool) = oneshot::channel();
        state.pending_tool_approvals.write().await.insert(
            "hitl_test_1".to_string(),
            (
                PendingToolApproval {
                    request_id: "hitl_test_1".to_string(),
                    source: "WebMCP".to_string(),
                    tool_name: "run_command".to_string(),
                    summary: "Run cargo test".to_string(),
                    args_preview: "{}".to_string(),
                    created_at: AppState::now_timestamp(),
                },
                tx_tool,
            ),
        );

        let (tx_elic, rx_elic) = oneshot::channel();
        state.pending_elicitations.write().await.insert(
            "elic_test_1".to_string(),
            (
                PendingElicitation {
                    request_id: "elic_test_1".to_string(),
                    server_id: "srv1".to_string(),
                    server_name: "MockSrv".to_string(),
                    message: "Provide env?".to_string(),
                    requested_schema: Some(json!({})),
                    created_at: AppState::now_timestamp(),
                },
                tx_elic,
            ),
        );

        let empty_query = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: None,
            pack: None,
        };

        // Unauthenticated call must be rejected with 401
        let unauth = handle_list_pending_approvals(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Query(TokenQuery {
                token: None,
                workspace: None,
                profile: None,
                mode: None,
                surface: None,
                pack: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );

        // Resolve tool approval
        let resp_tool = handle_resolve_approval(
            State(Arc::clone(&state)),
            Path("hitl_test_1".to_string()),
            headers.clone(),
            Query(empty_query),
            Json(ResolveApprovalPayload {
                decision: "allow_once".to_string(),
                content: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(resp_tool.status(), StatusCode::OK);
        assert_eq!(rx_tool.await.unwrap(), ToolApprovalDecision::ApproveOnce);

        // Resolve elicitation
        let resp_elic = handle_resolve_approval(
            State(Arc::clone(&state)),
            Path("elic_test_1".to_string()),
            headers,
            Query(TokenQuery {
                token: None,
                workspace: None,
                profile: None,
                mode: None,
                surface: None,
                pack: None,
            }),
            Json(ResolveApprovalPayload {
                decision: "accept".to_string(),
                content: Some(json!({ "env": "staging" })),
            }),
        )
        .await
        .into_response();
        assert_eq!(resp_elic.status(), StatusCode::OK);
        let elic_reply = rx_elic.await.unwrap();
        assert_eq!(elic_reply.action, ElicitationAction::Accept);
        assert_eq!(elic_reply.content, Some(json!({ "env": "staging" })));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
