pub use crate::config::{McpToolProfile, McpToolSurface, WebMcpExecutionMode};
use crate::security::{hash_oauth_token, secure_token_eq};
use crate::state::AppState;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Deserialize)]
pub struct TokenQuery {
    pub(crate) token: Option<String>,
    pub(crate) workspace: Option<String>,
    pub(crate) profile: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) surface: Option<String>,
    pub(crate) pack: Option<String>,
}

pub(super) fn extract_tool_profile(
    headers: &HeaderMap,
    query: &TokenQuery,
    default_profile: &str,
) -> McpToolProfile {
    if let Some(q_prof) = query.profile.as_deref().and_then(McpToolProfile::parse) {
        return q_prof;
    }
    if let Some(h_prof) = headers
        .get("x-airlock-profile")
        .and_then(|v| v.to_str().ok())
        .and_then(McpToolProfile::parse)
    {
        return h_prof;
    }
    McpToolProfile::parse(default_profile).unwrap_or(McpToolProfile::Compact)
}

pub(super) fn extract_execution_mode(
    headers: &HeaderMap,
    query: &TokenQuery,
    default_mode: &str,
) -> WebMcpExecutionMode {
    if let Some(q_mode) = query.mode.as_deref().and_then(WebMcpExecutionMode::parse) {
        return q_mode;
    }
    if let Some(h_mode) = headers
        .get("x-airlock-mode")
        .and_then(|v| v.to_str().ok())
        .and_then(WebMcpExecutionMode::parse)
    {
        return h_mode;
    }
    WebMcpExecutionMode::parse(default_mode).unwrap_or(WebMcpExecutionMode::Chat)
}

pub(super) fn extract_tool_surface(
    headers: &HeaderMap,
    query: &TokenQuery,
    default_surface: &str,
) -> McpToolSurface {
    if let Some(q_surf) = query.surface.as_deref().and_then(McpToolSurface::parse) {
        return q_surf;
    }
    if let Some(h_surf) = headers
        .get("x-airlock-surface")
        .and_then(|v| v.to_str().ok())
        .and_then(McpToolSurface::parse)
    {
        return h_surf;
    }
    McpToolSurface::parse(default_surface).unwrap_or(McpToolSurface::Implement)
}

pub(super) fn extract_tool_pack(
    headers: &HeaderMap,
    query: &TokenQuery,
    default_pack: Option<&str>,
) -> Option<String> {
    if let Some(q_pack) = query
        .pack
        .as_deref()
        .and_then(crate::config::normalize_pack_id)
    {
        return Some(q_pack);
    }
    if let Some(h_pack) = headers
        .get("x-airlock-pack")
        .and_then(|v| v.to_str().ok())
        .and_then(crate::config::normalize_pack_id)
    {
        return Some(h_pack);
    }
    default_pack.and_then(crate::config::normalize_pack_id)
}

pub(super) fn extract_pinned_workspace(headers: &HeaderMap, query: &TokenQuery) -> Option<String> {
    query
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| {
            headers
                .get("x-airlock-workspace")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        })
}

pub(crate) async fn compute_base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(url) = state.tunnel_url.read().await.as_ref() {
        return url.trim_end_matches('/').to_string();
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let fallback_host = format!("127.0.0.1:{}", state.server_port.load(Ordering::SeqCst));
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or(&fallback_host);
    format!("{proto}://{host}")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut end_byte = s.len();
    for (count, (idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            end_byte = idx;
            break;
        }
    }
    if end_byte < s.len() {
        format!("{}… [truncated]", &s[..end_byte])
    } else {
        s.to_string()
    }
}

pub(super) fn sanitize_preview(raw: &str, auth_token: &str, max_chars: usize) -> String {
    let redacted = if !auth_token.is_empty() {
        raw.replace(auth_token, "<redacted>")
    } else {
        raw.to_string()
    };
    truncate_chars(&redacted, max_chars)
}

#[derive(Debug, Clone)]
pub(crate) enum AuthPrincipal {
    MasterToken,
    OAuthClient {
        #[allow(dead_code)]
        client_id: String,
        policy: crate::state::ClientScopePolicy,
    },
}

pub(crate) async fn authenticate_request(
    state: &AppState,
    headers: &HeaderMap,
    query: &TokenQuery,
    path_token: Option<&str>,
) -> Option<AuthPrincipal> {
    let expected = state.auth_token.read().await;
    if let Some(pt) = path_token {
        if secure_token_eq(pt.trim(), expected.as_str()) {
            return Some(AuthPrincipal::MasterToken);
        }
    }
    let mut bearer_candidate: Option<String> = None;
    if let Some(auth_val) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
    {
        let token_part = auth_val
            .strip_prefix("Bearer ")
            .or_else(|| auth_val.strip_prefix("bearer "))
            .unwrap_or(auth_val)
            .trim();
        if secure_token_eq(token_part, expected.as_str()) {
            return Some(AuthPrincipal::MasterToken);
        }
        if !token_part.is_empty() {
            bearer_candidate = Some(token_part.to_string());
        }
    }
    drop(expected);

    if let Some(token) = bearer_candidate {
        let now = AppState::now_epoch_secs();
        let token_hash = hash_oauth_token(&token);
        let matched_cid = {
            let tokens = state.oauth_access_tokens.read().await;
            tokens
                .get(&token_hash)
                .filter(|rec| rec.expires_at_epoch.map(|exp| exp > now).unwrap_or(true))
                .map(|rec| rec.client_id.clone())
        };
        if let Some(cid) = matched_cid {
            let mut policy = crate::state::ClientScopePolicy::default();
            if !cid.is_empty() {
                let mut clients = state.oauth_clients.write().await;
                if let Some(client) = clients.get_mut(&cid) {
                    client.last_used_epoch = Some(now);
                    policy = client.policy.clone();
                }
            }
            return Some(AuthPrincipal::OAuthClient {
                client_id: cid,
                policy,
            });
        }
    }

    if let Some(q) = &query.token {
        let expected = state.auth_token.read().await;
        if secure_token_eq(q.trim(), expected.as_str()) {
            return Some(AuthPrincipal::MasterToken);
        }
    }
    None
}

pub(super) async fn check_auth(
    state: &AppState,
    headers: &HeaderMap,
    query: &TokenQuery,
    path_token: Option<&str>,
) -> bool {
    authenticate_request(state, headers, query, path_token)
        .await
        .is_some()
}

fn build_safe_resource_query(query: &TokenQuery) -> Option<String> {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    let mut count = 0usize;
    if let Some(p) = query.profile.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ser.append_pair("profile", p);
        count += 1;
    }
    if let Some(w) = query.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ser.append_pair("workspace", w);
        count += 1;
    }
    if let Some(m) = query.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ser.append_pair("mode", m);
        count += 1;
    }
    if let Some(s) = query.surface.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ser.append_pair("surface", s);
        count += 1;
    }
    if let Some(pack) = query
        .pack
        .as_deref()
        .and_then(crate::config::normalize_pack_id)
    {
        ser.append_pair("pack", &pack);
        count += 1;
    }
    if count > 0 {
        Some(ser.finish())
    } else {
        None
    }
}

pub(super) fn unauthorized_response(
    base: &str,
    resource_path: Option<&str>,
    query: Option<&TokenQuery>,
) -> Response {
    let mut resp = (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized", "message": "Invalid or missing Bearer token" })),
    )
        .into_response();
    let clean_path = resource_path
        .map(|p| p.trim_start_matches('/'))
        .filter(|p| !p.is_empty());
    let qs = query.and_then(build_safe_resource_query);
    let meta_url = match (clean_path, qs) {
        (Some(path), Some(qs)) => format!("{base}/.well-known/oauth-protected-resource/{path}?{qs}"),
        (Some(path), None) => format!("{base}/.well-known/oauth-protected-resource/{path}"),
        (None, Some(qs)) => format!("{base}/.well-known/oauth-protected-resource/mcp?{qs}"),
        (None, None) => format!("{base}/.well-known/oauth-protected-resource"),
    };
    let header_val = format!("Bearer resource_metadata=\"{meta_url}\"");
    if let Ok(val) = HeaderValue::from_str(&header_val) {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_tool_surface_priority_and_default() {
        let mut headers = HeaderMap::new();
        headers.insert("x-airlock-surface", HeaderValue::from_static("core"));

        let q_override = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: Some("audit".to_string()),
            pack: None,
        };
        assert_eq!(
            extract_tool_surface(&headers, &q_override, "implement"),
            McpToolSurface::Audit
        );

        let q_empty = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: None,
            pack: None,
        };
        assert_eq!(
            extract_tool_surface(&headers, &q_empty, "implement"),
            McpToolSurface::Core
        );

        let empty_headers = HeaderMap::new();
        assert_eq!(
            extract_tool_surface(&empty_headers, &q_empty, "audit"),
            McpToolSurface::Audit
        );
        assert_eq!(
            extract_tool_surface(&empty_headers, &q_empty, "unknown"),
            McpToolSurface::Implement
        );
    }

    #[test]
    fn test_build_safe_resource_query_includes_surface_and_strips_token() {
        let q = TokenQuery {
            token: Some("secret-token".to_string()),
            workspace: Some("@app".to_string()),
            profile: Some("compact".to_string()),
            mode: Some("task".to_string()),
            surface: Some("audit".to_string()),
            pack: Some("Notebook".to_string()),
        };
        let qs = build_safe_resource_query(&q).expect("expected query string");
        assert!(qs.contains("surface=audit"), "qs={qs}");
        assert!(qs.contains("pack=notebook"), "qs={qs}");
        assert!(qs.contains("profile=compact"), "qs={qs}");
        assert!(qs.contains("mode=task"), "qs={qs}");
        assert!(!qs.contains("secret-token"), "qs={qs}");
    }

    #[test]
    fn test_extract_tool_pack_priority_and_sanitization() {
        let mut headers = HeaderMap::new();
        headers.insert("x-airlock-pack", HeaderValue::from_static("code"));

        let q_override = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: None,
            pack: Some(" Notebook ".to_string()),
        };
        assert_eq!(
            extract_tool_pack(&headers, &q_override, Some("fallback")),
            Some("notebook".to_string())
        );

        let q_invalid = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: None,
            pack: Some("../evil".to_string()),
        };
        assert_eq!(
            extract_tool_pack(&headers, &q_invalid, Some("fallback")),
            Some("code".to_string())
        );

        let empty_headers = HeaderMap::new();
        let q_empty = TokenQuery {
            token: None,
            workspace: None,
            profile: None,
            mode: None,
            surface: None,
            pack: None,
        };
        assert_eq!(
            extract_tool_pack(&empty_headers, &q_empty, Some("Notebook")),
            Some("notebook".to_string())
        );
        assert_eq!(extract_tool_pack(&empty_headers, &q_empty, None), None);
    }
}
