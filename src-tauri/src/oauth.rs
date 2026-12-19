use crate::mcp_server::compute_base_url;
use crate::security::{hash_oauth_token, secure_token_eq};
use crate::state::{
    AppState, HttpTrafficEntry, OAuthClient, OAuthCode, OAuthDecision, OAuthTokenRecord,
    PendingOAuthInfo,
};
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::tauri_compat::{Emitter, Manager};
use tokio::sync::oneshot;

fn build_protected_resource_url(base: &str, suffix: Option<&str>, raw_query: Option<&str>) -> String {
    let clean_suffix = suffix
        .map(|s| s.trim_start_matches('/'))
        .filter(|s| !s.is_empty())
        .unwrap_or("mcp");

    let safe_query = raw_query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .and_then(|q| {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            let mut count = 0usize;
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                if !k.eq_ignore_ascii_case("token") {
                    ser.append_pair(&k, &v);
                    count += 1;
                }
            }
            if count > 0 {
                Some(ser.finish())
            } else {
                None
            }
        });

    match safe_query {
        Some(qs) => format!("{base}/{clean_suffix}?{qs}"),
        None => format!("{base}/{clean_suffix}"),
    }
}

fn is_persistent_no_rotate_redirect_uri(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    const PERSISTENT_PREFIXES: &[&str] = &[
        "https://oauth-redirect.googleusercontent.com/r/",
        "https://oauth-redirect.googleusercontent.com/a/",
        "https://oauth-redirect-sandbox.googleusercontent.com/r/",
        "https://oauth-redirect-sandbox.googleusercontent.com/a/",
        "https://oauth-redirect-test.googleusercontent.com/r/",
        "https://oauth-redirect-test.googleusercontent.com/a/",
    ];
    PERSISTENT_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn client_uses_persistent_no_rotate(redirect_uris: &[String]) -> bool {
    redirect_uris
        .iter()
        .any(|uri| is_persistent_no_rotate_redirect_uri(uri))
}

fn extract_pack_from_raw_query(raw_query: Option<&str>) -> Option<String> {
    let q = raw_query?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case("pack") {
                if let Some(norm) = crate::config::normalize_pack_id(v) {
                    return Some(norm);
                }
            }
        }
    }
    None
}

fn extract_pack_from_suffix(suffix: Option<&str>) -> Option<String> {
    let clean = suffix?.trim_start_matches('/');
    let rest = clean.strip_prefix("pack/")?;
    let pack_seg = rest.split('/').next()?;
    crate::config::normalize_pack_id(pack_seg)
}

fn oauth_pack_branding(
    suffix: Option<&str>,
    raw_query: Option<&str>,
    headers: &HeaderMap,
) -> (&'static str, &'static str) {
    let pack = extract_pack_from_suffix(suffix)
        .or_else(|| extract_pack_from_raw_query(raw_query))
        .or_else(|| crate::mcp_server::infer_pack_from_headers(headers).map(String::from));
    match pack.as_deref() {
        Some("code") => ("CodeAir", "code"),
        Some("notebook") => ("NotebookAir", "notebook"),
        Some("image") => ("ImageAir", "image"),
        _ => ("AirLock", "airlock"),
    }
}

pub async fn handle_oauth_protected_resource(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> impl IntoResponse {
    let base = compute_base_url(&state, &headers).await;
    let resource_url = build_protected_resource_url(&base, None, raw_query.as_deref());
    let (resource_name, icon_stem) = oauth_pack_branding(None, raw_query.as_deref(), &headers);
    Json(json!({
        "resource": resource_url,
        "resource_name": resource_name,
        "logo_uri": format!("{base}/icons/{icon_stem}.png"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp"]
    }))
}

pub async fn handle_oauth_protected_resource_suffix(
    State(state): State<Arc<AppState>>,
    Path(suffix): Path<String>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> impl IntoResponse {
    let base = compute_base_url(&state, &headers).await;
    let resource_url = build_protected_resource_url(&base, Some(&suffix), raw_query.as_deref());
    let (resource_name, icon_stem) =
        oauth_pack_branding(Some(&suffix), raw_query.as_deref(), &headers);
    Json(json!({
        "resource": resource_url,
        "resource_name": resource_name,
        "logo_uri": format!("{base}/icons/{icon_stem}.png"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp"]
    }))
}

fn build_oauth_authorization_server_metadata(
    base: &str,
    suffix: Option<&str>,
    raw_query: Option<&str>,
    headers: &HeaderMap,
) -> Value {
    let (_, icon_stem) = oauth_pack_branding(suffix, raw_query, headers);
    json!({
        "issuer": base,
        "logo_uri": format!("{base}/icons/{icon_stem}.png"),
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "scopes_supported": ["mcp", "mcp:read", "mcp:write"],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
        "token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic", "none"]
    })
}

pub async fn handle_oauth_authorization_server(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> impl IntoResponse {
    let base = compute_base_url(&state, &headers).await;
    Json(build_oauth_authorization_server_metadata(
        &base,
        None,
        raw_query.as_deref(),
        &headers,
    ))
}

pub async fn handle_oauth_authorization_server_suffix(
    State(state): State<Arc<AppState>>,
    Path(suffix): Path<String>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> impl IntoResponse {
    let base = compute_base_url(&state, &headers).await;
    Json(build_oauth_authorization_server_metadata(
        &base,
        Some(&suffix),
        raw_query.as_deref(),
        &headers,
    ))
}

pub fn valid_oauth_resource(raw: &str, expected_base: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return false;
    }
    let (Ok(parsed), Ok(base_parsed)) = (url::Url::parse(trimmed), url::Url::parse(expected_base))
    else {
        return false;
    };
    if parsed.fragment().is_some() {
        return false;
    }
    parsed.scheme().eq_ignore_ascii_case(base_parsed.scheme())
        && parsed
            .host_str()
            .zip(base_parsed.host_str())
            .map(|(a, b)| a.eq_ignore_ascii_case(b))
            .unwrap_or(false)
        && parsed.port_or_known_default() == base_parsed.port_or_known_default()
}

pub fn valid_redirect_uri(raw: &str) -> bool {
    if let Ok(parsed) = url::Url::parse(raw) {
        if parsed.scheme() == "https" {
            return true;
        }
        if parsed.scheme() == "http" {
            if let Some(host) = parsed.host_str() {
                return host == "127.0.0.1" || host == "localhost" || host == "::1";
            }
        }
    }
    false
}

fn redirect_oauth_error(
    redirect_uri: &str,
    oauth_state: Option<&str>,
    error: &str,
    description: &str,
) -> Response {
    let mut target = match url::Url::parse(redirect_uri) {
        Ok(u) => u,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": error, "error_description": description })),
            )
                .into_response()
        }
    };
    {
        let mut qp = target.query_pairs_mut();
        qp.append_pair("error", error);
        qp.append_pair("error_description", description);
        if let Some(st) = oauth_state {
            qp.append_pair("state", st);
        }
    }
    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(loc) = HeaderValue::from_str(target.as_str()) {
        resp.headers_mut().insert(header::LOCATION, loc);
    }
    resp
}

pub const MAX_OAUTH_CLIENTS: usize = 128;
pub const MAX_REDIRECT_URIS_PER_CLIENT: usize = 10;
pub const MAX_CLIENT_NAME_CHARS: usize = 128;
pub const MAX_REDIRECT_URI_CHARS: usize = 512;
pub const OAUTH_ACCESS_TOKEN_TTL_SECS: u64 = 7 * 86400;
pub const OAUTH_REFRESH_TOKEN_TTL_SECS: u64 = 90 * 86400;

pub async fn handle_oauth_register(
    State(state): State<Arc<AppState>>,
    Json(meta): Json<Value>,
) -> Response {
    let raw_uris: Vec<String> = meta
        .get("redirect_uris")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|u| u.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    if raw_uris.len() > MAX_REDIRECT_URIS_PER_CLIENT {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_redirect_uri",
                "error_description": format!("Maximum {MAX_REDIRECT_URIS_PER_CLIENT} redirect_uris allowed per client")
            })),
        )
            .into_response();
    }

    if raw_uris.iter().any(|u| u.len() > MAX_REDIRECT_URI_CHARS) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_redirect_uri",
                "error_description": format!("Each redirect_uri must be at most {MAX_REDIRECT_URI_CHARS} bytes")
            })),
        )
            .into_response();
    }

    let redirect_uris: Vec<String> = raw_uris
        .iter()
        .filter(|u| valid_redirect_uri(u))
        .cloned()
        .collect();

    if raw_uris.is_empty() || redirect_uris.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_redirect_uri",
                "error_description": "At least one valid https or http loopback redirect_uri is required"
            })),
        )
            .into_response();
    }

    let client_name = meta
        .get("client_name")
        .and_then(|v| v.as_str())
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .chars()
                .take(MAX_CLIENT_NAME_CHARS)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());

    let requested_method = meta
        .get("token_endpoint_auth_method")
        .and_then(|v| v.as_str())
        .unwrap_or("client_secret_post");
    let auth_method = match requested_method {
        "none" | "client_secret_post" | "client_secret_basic" => requested_method.to_string(),
        _ => "client_secret_post".to_string(),
    };

    let client_id = format!("mcp_{}", AppState::generate_token());
    let client_secret = if auth_method == "none" {
        String::new()
    } else {
        format!("{}{}", AppState::generate_token(), AppState::generate_token())
    };
    let now = AppState::now_epoch_secs();

    prune_stale_oauth_clients(&state, STALE_OAUTH_CLIENT_MAX_AGE_SECS).await;

    let mut evicted_id: Option<String> = None;
    {
        let mut clients = state.oauth_clients.write().await;
        if clients.len() >= MAX_OAUTH_CLIENTS {
            let oldest_untrusted = clients
                .values()
                .filter(|c| !c.trusted)
                .min_by_key(|c| c.last_used_epoch.unwrap_or(c.created_at_epoch))
                .map(|c| c.client_id.clone());

            if let Some(old_id) = oldest_untrusted {
                clients.remove(&old_id);
                evicted_id = Some(old_id);
            } else {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({
                        "error": "client_limit_reached",
                        "error_description": format!("Maximum {MAX_OAUTH_CLIENTS} trusted OAuth clients reached. Revoke unused clients first.")
                    })),
                )
                    .into_response();
            }
        }
        clients.insert(
            client_id.clone(),
            OAuthClient {
                client_id: client_id.clone(),
                client_secret: client_secret.clone(),
                auth_method: auth_method.clone(),
                client_name: client_name.clone(),
                redirect_uris: redirect_uris.clone(),
                trusted: false,
                created_at_epoch: now,
                last_used_epoch: None,
                policy: crate::state::ClientScopePolicy::default(),
            },
        );
    }
    if let Some(old_id) = evicted_id {
        state
            .oauth_access_tokens
            .write()
            .await
            .retain(|_, rec| rec.client_id != old_id);
        state
            .oauth_refresh_tokens
            .write()
            .await
            .retain(|_, rec| rec.client_id != old_id);
        state
            .oauth_codes
            .write()
            .await
            .retain(|_, code| code.client_id != old_id);
        state
            .provider_secrets
            .write()
            .await
            .oauth_client_secrets
            .remove(&old_id);
    }
    state.save_auth_state().await;
    state.emit_dashboard().await;
    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "POST".to_string(),
            path: "/oauth/register".to_string(),
            rpc_method: Some("oauth/register".to_string()),
            status: 201,
            duration_ms: 0,
            note: format!(
                "Registered client {}{}",
                client_id,
                client_name
                    .as_ref()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default()
            ),
            request_preview: None,
            response_preview: None,
        })
        .await;

    let mut body = json!({
        "client_id": client_id,
        "client_id_issued_at": now,
        "client_secret_expires_at": 0,
        "redirect_uris": redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": auth_method,
        "scope": "mcp"
    });
    if let Some(name) = client_name {
        body["client_name"] = Value::String(name);
    }
    if !client_secret.is_empty() {
        body["client_secret"] = Value::String(client_secret);
    }

    (StatusCode::CREATED, Json(body)).into_response()
}

pub async fn handle_oauth_authorize(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let started = Instant::now();
    let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
    if redirect_uri.is_empty() || !valid_redirect_uri(&redirect_uri) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_redirect_uri",
                "error_description": "A valid https or http loopback redirect_uri is required"
            })),
        )
            .into_response();
    }

    let client_id = params.get("client_id").cloned().unwrap_or_default();
    if client_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "error_description": "client_id is required"
            })),
        )
            .into_response();
    }

    let challenge_raw = params.get("code_challenge").cloned().unwrap_or_default();
    let method = params
        .get("code_challenge_method")
        .cloned()
        .unwrap_or_else(|| "S256".to_string());
    if challenge_raw.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "error_description": "PKCE code_challenge (S256) is required"
            })),
        )
            .into_response();
    }
    if method != "S256" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "error_description": "Only code_challenge_method=S256 is supported"
            })),
        )
            .into_response();
    }
    let challenge = Some(challenge_raw);

    let oauth_state = params.get("state").cloned();
    let base = compute_base_url(&state, &headers).await;
    let resource = params
        .get("resource")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref res) = resource {
        if !valid_oauth_resource(res, &base) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_target",
                    "error_description": "Invalid RFC 8707 resource parameter for this MCP server"
                })),
            )
                .into_response();
        }
    }
    let scope = params
        .get("scope")
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "mcp".to_string());

    let (is_trusted_client, client_name) = {
        let clients = state.oauth_clients.read().await;
        let Some(client) = clients.get(&client_id) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_client",
                    "error_description": "Unknown client_id. Register first via /oauth/register."
                })),
            )
                .into_response();
        };
        let uri_allowed = client.redirect_uris.iter().any(|u| u == &redirect_uri);
        if !uri_allowed {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_redirect_uri",
                    "error_description": "redirect_uri is not registered for this client_id"
                })),
            )
                .into_response();
        }
        (client.trusted, client.client_name.clone())
    };

    if !is_trusted_client && state.require_oauth_consent.load(Ordering::SeqCst) {
        let request_id = format!("req_{}", AppState::generate_token());
        let info = PendingOAuthInfo {
            request_id: request_id.clone(),
            client_id: client_id.clone(),
            client_name,
            redirect_uri: redirect_uri.clone(),
            scope,
            created_at: AppState::now_timestamp(),
        };

        let (tx, rx) = oneshot::channel::<OAuthDecision>();
        {
            let mut pending = state.pending_oauth.write().await;
            pending.insert(request_id.clone(), (info.clone(), tx));
        }

        if let Some(app) = state.app_handle.read().await.clone() {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
            let _ = app.emit("oauth-consent-request", &info);
        }

        let decision = tokio::time::timeout(Duration::from_secs(120), rx).await;

        {
            let mut pending = state.pending_oauth.write().await;
            pending.remove(&request_id);
        }
        if let Some(app) = state.app_handle.read().await.clone() {
            let _ = app.emit("oauth-consent-resolved", &request_id);
        }

        match decision {
            Ok(Ok(OAuthDecision::ApproveOnce)) => {}
            Ok(Ok(OAuthDecision::ApproveAndTrust)) => {
                if !client_id.is_empty() {
                    {
                        let mut clients = state.oauth_clients.write().await;
                        if let Some(entry) = clients.get_mut(&client_id) {
                            entry.trusted = true;
                            if !entry.redirect_uris.iter().any(|u| u == &redirect_uri) {
                                entry.redirect_uris.push(redirect_uri.clone());
                            }
                        }
                    }
                    state.save_auth_state().await;
                    state.emit_dashboard().await;
                }
            }
            Ok(Ok(OAuthDecision::Deny)) => {
                state
                    .record_http_traffic(HttpTrafficEntry {
                        timestamp: AppState::now_timestamp(),
                        method: "GET".to_string(),
                        path: "/oauth/authorize".to_string(),
                        rpc_method: Some("oauth/authorize".to_string()),
                        status: 302,
                        duration_ms: started.elapsed().as_millis() as u64,
                        note: "OAuth denied by user".to_string(),
                        request_preview: None,
                        response_preview: None,
                    })
                    .await;
                return redirect_oauth_error(
                    &redirect_uri,
                    oauth_state.as_deref(),
                    "access_denied",
                    "User denied authorization",
                );
            }
            Err(_) | Ok(Err(_)) => {
                state
                    .record_http_traffic(HttpTrafficEntry {
                        timestamp: AppState::now_timestamp(),
                        method: "GET".to_string(),
                        path: "/oauth/authorize".to_string(),
                        rpc_method: Some("oauth/authorize".to_string()),
                        status: 302,
                        duration_ms: started.elapsed().as_millis() as u64,
                        note: "OAuth consent timed out".to_string(),
                        request_preview: None,
                        response_preview: None,
                    })
                    .await;
                return redirect_oauth_error(
                    &redirect_uri,
                    oauth_state.as_deref(),
                    "access_denied",
                    "Authorization timed out",
                );
            }
        }
    }

    let code = format!("{}{}", AppState::generate_token(), AppState::generate_token());
    {
        let mut codes = state.oauth_codes.write().await;
        codes.retain(|_, v| v.expires_at > Instant::now());
        codes.insert(
            code.clone(),
            OAuthCode {
                client_id,
                redirect_uri: redirect_uri.clone(),
                challenge,
                method,
                resource,
                expires_at: Instant::now() + Duration::from_secs(600),
            },
        );
    }

    let mut target = match url::Url::parse(&redirect_uri) {
        Ok(u) => u,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_redirect_uri" })),
            )
                .into_response()
        }
    };
    {
        let mut qp = target.query_pairs_mut();
        qp.append_pair("code", &code);
        if let Some(st) = oauth_state {
            qp.append_pair("state", &st);
        }
        qp.append_pair("iss", &base);
    }

    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(loc) = HeaderValue::from_str(target.as_str()) {
        resp.headers_mut().insert(header::LOCATION, loc);
    }
    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "GET".to_string(),
            path: "/oauth/authorize".to_string(),
            rpc_method: Some("oauth/authorize".to_string()),
            status: 302,
            duration_ms: started.elapsed().as_millis() as u64,
            note: if is_trusted_client {
                "Issued OAuth auth code (trusted client)".to_string()
            } else {
                "Issued OAuth auth code (user approved)".to_string()
            },
            request_preview: None,
            response_preview: None,
        })
        .await;
    resp
}

const MAX_ROTATED_REFRESH_HISTORY: usize = 512;

fn rotated_refresh_history() -> &'static std::sync::Mutex<std::collections::VecDeque<(String, String)>> {
    static HIST: std::sync::OnceLock<std::sync::Mutex<std::collections::VecDeque<(String, String)>>> =
        std::sync::OnceLock::new();
    HIST.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()))
}

fn record_rotated_refresh_client(rt_hash: String, client_id: String) {
    if client_id.is_empty() {
        return;
    }
    let mut guard = rotated_refresh_history().lock().unwrap_or_else(|e| e.into_inner());
    guard.push_back((rt_hash, client_id));
    while guard.len() > MAX_ROTATED_REFRESH_HISTORY {
        guard.pop_front();
    }
}

fn take_rotated_refresh_client(rt_hash: &str) -> Option<String> {
    let mut guard = rotated_refresh_history().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .position(|(h, _)| h == rt_hash)
        .and_then(|idx| guard.remove(idx).map(|(_, cid)| cid))
}

pub async fn handle_oauth_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: String,
) -> Response {
    let form: HashMap<String, String> = url::form_urlencoded::parse(raw_body.as_bytes())
        .into_owned()
        .collect();

    let mut client_id = form.get("client_id").cloned().unwrap_or_default();
    let mut client_secret = form.get("client_secret").cloned().unwrap_or_default();

    if let Some(basic) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Basic "))
    {
        if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(basic.trim()) {
            if let Ok(creds) = String::from_utf8(decoded) {
                if let Some((id, sec)) = creds.split_once(':') {
                    if client_id.is_empty() {
                        client_id = id.to_string();
                    }
                    if client_secret.is_empty() {
                        client_secret = sec.to_string();
                    }
                }
            }
        }
    }

    let grant_type = form
        .get("grant_type")
        .map(|s| s.as_str())
        .unwrap_or("authorization_code");

    let now = AppState::now_epoch_secs();
    let base = compute_base_url(&state, &headers).await;
    let req_resource = form
        .get("resource")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref res) = req_resource {
        if !valid_oauth_resource(res, &base) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_target",
                    "error_description": "Invalid RFC 8707 resource parameter"
                })),
            )
                .into_response();
        }
    }

    if grant_type == "refresh_token" {
        let rt = form.get("refresh_token").cloned().unwrap_or_default();
        let rt_hash = hash_oauth_token(&rt);
        let rec_opt = state.oauth_refresh_tokens.write().await.remove(&rt_hash);
        let Some(rec) = rec_opt else {
            // Detect refresh-token reuse and revoke all tokens issued to that client
            if let Some(reused_cid) = take_rotated_refresh_client(&rt_hash) {
                state
                    .oauth_access_tokens
                    .write()
                    .await
                    .retain(|_, r| r.client_id != reused_cid);
                state
                    .oauth_refresh_tokens
                    .write()
                    .await
                    .retain(|_, r| r.client_id != reused_cid);
                state.save_auth_state().await;
                state.emit_dashboard().await;
            }
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant", "error_description": "Unknown refresh token" })),
            )
                .into_response();
        };
        if rec.expires_at_epoch.map(|e| e <= now).unwrap_or(false) {
            state.save_auth_state().await;
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant", "error_description": "Expired refresh token" })),
            )
                .into_response();
        }
        let cid = rec.client_id;
        if !client_id.is_empty() && client_id != cid {
            // Restore token on caller mismatch to avoid trivial DoS against legitimate client
            state.oauth_refresh_tokens.write().await.insert(
                rt_hash,
                OAuthTokenRecord {
                    client_id: cid,
                    expires_at_epoch: rec.expires_at_epoch,
                    issued_at_epoch: rec.issued_at_epoch,
                    resource: rec.resource,
                },
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant", "error_description": "client_id mismatch" })),
            )
                .into_response();
        }
        // RFC 8707 resource binding check on refresh
        if let (Some(bound_res), Some(requested_res)) =
            (rec.resource.as_deref(), req_resource.as_deref())
        {
            if bound_res != requested_res {
                state.oauth_refresh_tokens.write().await.insert(
                    rt_hash,
                    OAuthTokenRecord {
                        client_id: cid,
                        expires_at_epoch: rec.expires_at_epoch,
                        issued_at_epoch: rec.issued_at_epoch,
                        resource: rec.resource,
                    },
                );
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "invalid_target",
                        "error_description": "resource parameter does not match bound token resource"
                    })),
                )
                    .into_response();
            }
        }
        let effective_resource = req_resource.or(rec.resource);
        let persistent_no_rotate = {
            let mut clients = state.oauth_clients.write().await;
            let mut no_rotate = false;
            if !cid.is_empty() {
                let Some(client) = clients.get_mut(&cid) else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_grant", "error_description": "Client has been revoked" })),
                    )
                        .into_response();
                };
                if client.auth_method != "none"
                    && !client.client_secret.is_empty()
                    && !secure_token_eq(&client.client_secret, &client_secret)
                {
                    state.oauth_refresh_tokens.write().await.insert(
                        rt_hash,
                        OAuthTokenRecord {
                            client_id: cid,
                            expires_at_epoch: rec.expires_at_epoch,
                            issued_at_epoch: rec.issued_at_epoch,
                            resource: effective_resource,
                        },
                    );
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "invalid_client", "error_description": "Client secret mismatch" })),
                    )
                        .into_response();
                }
                client.last_used_epoch = Some(now);
                no_rotate = client_uses_persistent_no_rotate(&client.redirect_uris);
            }
            no_rotate
        };

        let access = format!("smcp_at_{}{}", AppState::generate_token(), AppState::generate_token());
        let exp_epoch = now + OAUTH_ACCESS_TOKEN_TTL_SECS;
        let refresh_exp_epoch = now + OAUTH_REFRESH_TOKEN_TTL_SECS;
        let (response_refresh, traffic_note) = if persistent_no_rotate {
            // Google Connected Apps Persistent Linking requires returning the same
            // refresh token and extending backend expiry rather than rotating it.
            state.oauth_refresh_tokens.write().await.insert(
                rt_hash,
                OAuthTokenRecord {
                    client_id: cid.clone(),
                    expires_at_epoch: Some(refresh_exp_epoch),
                    issued_at_epoch: rec.issued_at_epoch,
                    resource: effective_resource.clone(),
                },
            );
            (rt, "Refreshed OAuth token (persistent no-rotate policy)")
        } else {
            // Record rotated refresh token hash for reuse detection
            record_rotated_refresh_client(rt_hash, cid.clone());
            let new_refresh = format!("smcp_rt_{}{}", AppState::generate_token(), AppState::generate_token());
            state.oauth_refresh_tokens.write().await.insert(
                hash_oauth_token(&new_refresh),
                OAuthTokenRecord {
                    client_id: cid.clone(),
                    expires_at_epoch: Some(refresh_exp_epoch),
                    issued_at_epoch: now,
                    resource: effective_resource.clone(),
                },
            );
            (new_refresh, "Refreshed & rotated OAuth token")
        };
        state.oauth_access_tokens.write().await.insert(
            hash_oauth_token(&access),
            OAuthTokenRecord {
                client_id: cid,
                expires_at_epoch: Some(exp_epoch),
                issued_at_epoch: now,
                resource: effective_resource.clone(),
            },
        );
        state.save_auth_state().await;
        state.emit_dashboard().await;
        state
            .record_http_traffic(HttpTrafficEntry {
                timestamp: AppState::now_timestamp(),
                method: "POST".to_string(),
                path: "/oauth/token".to_string(),
                rpc_method: Some("oauth/refresh".to_string()),
                status: 200,
                duration_ms: 0,
                note: traffic_note.to_string(),
                request_preview: None,
                response_preview: None,
            })
            .await;
        let mut refresh_body = json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": OAUTH_ACCESS_TOKEN_TTL_SECS,
            "refresh_token": response_refresh,
            "scope": "mcp"
        });
        if let Some(res) = effective_resource {
            refresh_body["resource"] = Value::String(res);
        }
        return (StatusCode::OK, Json(refresh_body)).into_response();
    }

    let code = form.get("code").cloned().unwrap_or_default();
    let rec = state.oauth_codes.write().await.remove(&code);
    let Some(rec) = rec else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "Unknown or expired code" })),
        )
            .into_response();
    };
    if rec.expires_at < Instant::now() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "Expired code" })),
        )
            .into_response();
    }
    if !rec.client_id.is_empty() && rec.client_id != client_id {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "client_id mismatch" })),
        )
            .into_response();
    }
    let redirect_uri = form.get("redirect_uri").cloned().unwrap_or_default();
    if !rec.redirect_uri.is_empty() && redirect_uri != rec.redirect_uri {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "redirect_uri mismatch" })),
        )
            .into_response();
    }
    if let (Some(code_res), Some(token_res)) = (rec.resource.as_deref(), req_resource.as_deref()) {
        if code_res != token_res {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_target",
                    "error_description": "resource parameter does not match authorization request"
                })),
            )
                .into_response();
        }
    }
    let effective_resource = req_resource.or(rec.resource.clone());

    let Some(challenge) = &rec.challenge else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "PKCE code_challenge missing" })),
        )
            .into_response();
    };
    if rec.method != "S256" {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "Unsupported PKCE method" })),
        )
            .into_response();
    }
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let digest = Sha256::digest(verifier.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(digest);
    if verifier.is_empty() || !secure_token_eq(&computed, challenge) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_grant", "error_description": "PKCE verification failed" })),
        )
            .into_response();
    }

    let effective_client_id = if !rec.client_id.is_empty() {
        rec.client_id.clone()
    } else {
        client_id.clone()
    };

    {
        let mut clients = state.oauth_clients.write().await;
        let Some(client) = clients.get_mut(&effective_client_id) else {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid_client", "error_description": "Unknown or revoked OAuth client" })),
            )
                .into_response();
        };
        if client.auth_method != "none"
            && !client.client_secret.is_empty()
            && !secure_token_eq(&client.client_secret, &client_secret)
        {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid_client", "error_description": "Client secret mismatch" })),
            )
                .into_response();
        }
        client.last_used_epoch = Some(now);
    }

    let access = format!("smcp_at_{}{}", AppState::generate_token(), AppState::generate_token());
    let refresh = format!("smcp_rt_{}{}", AppState::generate_token(), AppState::generate_token());
    let exp_epoch = now + OAUTH_ACCESS_TOKEN_TTL_SECS;
    let refresh_exp_epoch = now + OAUTH_REFRESH_TOKEN_TTL_SECS;

    state.oauth_access_tokens.write().await.insert(
        hash_oauth_token(&access),
        OAuthTokenRecord {
            client_id: effective_client_id.clone(),
            expires_at_epoch: Some(exp_epoch),
            issued_at_epoch: now,
            resource: effective_resource.clone(),
        },
    );
    state.oauth_refresh_tokens.write().await.insert(
        hash_oauth_token(&refresh),
        OAuthTokenRecord {
            client_id: effective_client_id,
            expires_at_epoch: Some(refresh_exp_epoch),
            issued_at_epoch: now,
            resource: effective_resource.clone(),
        },
    );
    state.save_auth_state().await;
    state.emit_dashboard().await;
    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "POST".to_string(),
            path: "/oauth/token".to_string(),
            rpc_method: Some("oauth/token".to_string()),
            status: 200,
            duration_ms: 0,
            note: "Minted OAuth access & refresh token".to_string(),
            request_preview: None,
            response_preview: None,
        })
        .await;

    let mut token_body = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": OAUTH_ACCESS_TOKEN_TTL_SECS,
        "refresh_token": refresh,
        "scope": "mcp"
    });
    if let Some(res) = effective_resource {
        token_body["resource"] = Value::String(res);
    }

    (StatusCode::OK, Json(token_body)).into_response()
}

pub async fn resolve_oauth_consent(
    state: &AppState,
    request_id: &str,
    decision: OAuthDecision,
) -> Result<(), String> {
    let entry = {
        let mut pending = state.pending_oauth.write().await;
        pending.remove(request_id)
    };
    let Some((_, tx)) = entry else {
        return Err("Permintaan OAuth sudah kadaluarsa atau tidak ditemukan.".to_string());
    };
    let _ = tx.send(decision);
    Ok(())
}

pub async fn update_oauth_client_policy(
    state: &AppState,
    client_id: &str,
    policy: crate::state::ClientScopePolicy,
) -> Result<(), String> {
    let cid = client_id.trim();
    if cid.is_empty() {
        return Err("client_id tidak boleh kosong.".to_string());
    }
    {
        let mut clients = state.oauth_clients.write().await;
        let client = clients
            .get_mut(cid)
            .ok_or_else(|| format!("OAuth client '{cid}' tidak ditemukan."))?;
        client.policy = policy;
    }
    state.save_auth_state().await;
    state.emit_dashboard().await;
    Ok(())
}

pub async fn revoke_oauth_client(state: &AppState, client_id: &str) -> Result<String, String> {
    let removed = {
        let mut clients = state.oauth_clients.write().await;
        clients.remove(client_id)
    };
    if removed.is_none() {
        return Err(format!("OAuth client '{client_id}' tidak ditemukan."));
    }
    state
        .oauth_access_tokens
        .write()
        .await
        .retain(|_, rec| rec.client_id != client_id);
    state
        .oauth_refresh_tokens
        .write()
        .await
        .retain(|_, rec| rec.client_id != client_id);
    state
        .oauth_codes
        .write()
        .await
        .retain(|_, code| code.client_id != client_id);
    state
        .provider_secrets
        .write()
        .await
        .oauth_client_secrets
        .remove(client_id);

    state.save_auth_state().await;
    state.emit_dashboard().await;
    Ok(format!("OAuth client '{client_id}' dan seluruh tokennya telah dicabut."))
}

pub async fn revoke_all_oauth(state: &AppState) -> usize {
    let cleared_clients = {
        let mut clients = state.oauth_clients.write().await;
        let count = clients.len();
        clients.clear();
        count
    };
    let cleared_access = {
        let mut at = state.oauth_access_tokens.write().await;
        let count = at.len();
        at.clear();
        count
    };
    let cleared_refresh = {
        let mut rt = state.oauth_refresh_tokens.write().await;
        let count = rt.len();
        rt.clear();
        count
    };
    state.oauth_codes.write().await.clear();
    state
        .provider_secrets
        .write()
        .await
        .oauth_client_secrets
        .clear();

    let pending_senders: Vec<oneshot::Sender<OAuthDecision>> = {
        let mut pending = state.pending_oauth.write().await;
        pending.drain().map(|(_, (_, tx))| tx).collect()
    };
    for tx in pending_senders {
        let _ = tx.send(OAuthDecision::Deny);
    }

    state.save_auth_state().await;
    state.emit_dashboard().await;
    cleared_clients + cleared_access + cleared_refresh
}

pub const STALE_OAUTH_CLIENT_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

pub async fn prune_stale_oauth_clients(state: &AppState, max_age_secs: u64) -> usize {
    let now = AppState::now_epoch_secs();
    let stale_ids: Vec<String> = {
        let clients = state.oauth_clients.read().await;
        clients
            .iter()
            .filter(|(_, client)| {
                let last_activity = client.last_used_epoch.unwrap_or(client.created_at_epoch);
                !client.trusted && now.saturating_sub(last_activity) >= max_age_secs
            })
            .map(|(id, _)| id.clone())
            .collect()
    };

    if stale_ids.is_empty() {
        return 0;
    }

    {
        let mut clients = state.oauth_clients.write().await;
        for id in &stale_ids {
            clients.remove(id);
        }
    }
    state
        .oauth_access_tokens
        .write()
        .await
        .retain(|_, rec| !stale_ids.contains(&rec.client_id));
    state
        .oauth_refresh_tokens
        .write()
        .await
        .retain(|_, rec| !stale_ids.contains(&rec.client_id));
    state
        .oauth_codes
        .write()
        .await
        .retain(|_, code| !stale_ids.contains(&code.client_id));
    {
        let mut secrets = state.provider_secrets.write().await;
        for id in &stale_ids {
            secrets.oauth_client_secrets.remove(id);
        }
    }

    state.save_auth_state().await;
    state.emit_dashboard().await;
    stale_ids.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_oauth_register_enforces_redirect_uri_and_client_caps() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_oauth_caps_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let state = Arc::new(AppState::new(temp_dir.clone()));

        // 1. > MAX_REDIRECT_URIS_PER_CLIENT rejected with 400
        let too_many_uris: Vec<String> = (0..=MAX_REDIRECT_URIS_PER_CLIENT)
            .map(|i| format!("https://example.com/cb/{i}"))
            .collect();
        let resp = handle_oauth_register(
            State(state.clone()),
            Json(json!({
                "client_name": "ExcessiveURIs",
                "redirect_uris": too_many_uris
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // 2. Fill with MAX_OAUTH_CLIENTS untrusted clients, then register one more -> evicts oldest untrusted
        let now = AppState::now_epoch_secs();
        {
            let mut clients = state.oauth_clients.write().await;
            for i in 0..MAX_OAUTH_CLIENTS {
                let cid = format!("mcp_seed_{i}");
                clients.insert(
                    cid.clone(),
                    OAuthClient {
                        client_id: cid,
                        client_secret: String::new(),
                        auth_method: "none".to_string(),
                        client_name: Some(format!("Seed {i}")),
                        redirect_uris: vec!["https://example.com/cb".to_string()],
                        trusted: false,
                        created_at_epoch: now - (MAX_OAUTH_CLIENTS as u64 - i as u64),
                        last_used_epoch: None,
                        policy: crate::state::ClientScopePolicy::default(),
                    },
                );
            }
        }

        let resp_evict = handle_oauth_register(
            State(state.clone()),
            Json(json!({
                "client_name": "  New\x07Client  ",
                "redirect_uris": ["https://example.com/cb"]
            })),
        )
        .await;
        assert_eq!(resp_evict.status(), StatusCode::CREATED);
        {
            let clients = state.oauth_clients.read().await;
            assert_eq!(clients.len(), MAX_OAUTH_CLIENTS);
            assert!(
                !clients.contains_key("mcp_seed_0"),
                "oldest untrusted client should have been evicted"
            );
        }

        // 3. When all MAX_OAUTH_CLIENTS are trusted, reject with 429
        {
            let mut clients = state.oauth_clients.write().await;
            for c in clients.values_mut() {
                c.trusted = true;
            }
        }
        let resp_full = handle_oauth_register(
            State(state.clone()),
            Json(json!({
                "client_name": "BlockedByTrustedCap",
                "redirect_uris": ["https://example.com/cb"]
            })),
        )
        .await;
        assert_eq!(resp_full.status(), StatusCode::TOO_MANY_REQUESTS);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_oauth_refresh_invalid_grant_returns_400_rfc6749() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_oauth_refresh_400_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let state = Arc::new(AppState::new(temp_dir.clone()));

        let resp = handle_oauth_token(
            State(state),
            HeaderMap::new(),
            "grant_type=refresh_token&refresh_token=smcp_rt_unknown".to_string(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_oauth_refresh_persistent_no_rotate_for_google_redirect_uri() {
        use axum::body::to_bytes;

        let temp_dir = std::env::temp_dir().join("smart_mcp_oauth_google_no_rotate_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let state = Arc::new(AppState::new(temp_dir.clone()));
        let now = AppState::now_epoch_secs();
        let cid = "mcp_google_persistent".to_string();
        let rt = "smcp_rt_google_seed_token".to_string();
        let rt_hash = hash_oauth_token(&rt);

        state.oauth_clients.write().await.insert(
            cid.clone(),
            OAuthClient {
                client_id: cid.clone(),
                client_secret: String::new(),
                auth_method: "none".to_string(),
                client_name: Some("Gemini Connected App".to_string()),
                redirect_uris: vec![
                    "https://oauth-redirect.googleusercontent.com/r/airlock-test".to_string(),
                ],
                trusted: true,
                created_at_epoch: now,
                last_used_epoch: None,
                policy: crate::state::ClientScopePolicy::default(),
            },
        );
        state.oauth_refresh_tokens.write().await.insert(
            rt_hash.clone(),
            OAuthTokenRecord {
                client_id: cid.clone(),
                expires_at_epoch: Some(now + 60),
                issued_at_epoch: now.saturating_sub(100),
                resource: None,
            },
        );

        let form = format!("grant_type=refresh_token&client_id={cid}&refresh_token={rt}");
        let r1 = handle_oauth_token(State(state.clone()), HeaderMap::new(), form.clone()).await;
        assert_eq!(r1.status(), StatusCode::OK);
        let b1 = to_bytes(r1.into_body(), 1024 * 64).await.unwrap();
        let j1: Value = serde_json::from_slice(&b1).unwrap();
        assert_eq!(j1["refresh_token"].as_str(), Some(rt.as_str()));

        // Consecutive refresh with the same refresh token must succeed
        let r2 = handle_oauth_token(State(state.clone()), HeaderMap::new(), form).await;
        assert_eq!(r2.status(), StatusCode::OK);
        let b2 = to_bytes(r2.into_body(), 1024 * 64).await.unwrap();
        let j2: Value = serde_json::from_slice(&b2).unwrap();
        assert_eq!(j2["refresh_token"].as_str(), Some(rt.as_str()));

        let rec = state.oauth_refresh_tokens.read().await.get(&rt_hash).cloned().unwrap();
        assert!(rec.expires_at_epoch.unwrap_or(0) > now + 60);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_oauth_refresh_rotates_strictly_for_standard_clients() {
        use axum::body::to_bytes;

        let temp_dir = std::env::temp_dir().join("smart_mcp_oauth_strict_rotate_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let state = Arc::new(AppState::new(temp_dir.clone()));
        let now = AppState::now_epoch_secs();
        let cid = "mcp_standard_client".to_string();
        let rt = "smcp_rt_standard_seed_token".to_string();
        let rt_hash = hash_oauth_token(&rt);

        state.oauth_clients.write().await.insert(
            cid.clone(),
            OAuthClient {
                client_id: cid.clone(),
                client_secret: String::new(),
                auth_method: "none".to_string(),
                client_name: Some("Standard MCP Client".to_string()),
                redirect_uris: vec!["https://example.com/oauth/callback".to_string()],
                trusted: true,
                created_at_epoch: now,
                last_used_epoch: None,
                policy: crate::state::ClientScopePolicy::default(),
            },
        );
        state.oauth_refresh_tokens.write().await.insert(
            rt_hash,
            OAuthTokenRecord {
                client_id: cid.clone(),
                expires_at_epoch: Some(now + 60),
                issued_at_epoch: now,
                resource: None,
            },
        );

        let form = format!("grant_type=refresh_token&client_id={cid}&refresh_token={rt}");
        let r1 = handle_oauth_token(State(state.clone()), HeaderMap::new(), form.clone()).await;
        assert_eq!(r1.status(), StatusCode::OK);
        let b1 = to_bytes(r1.into_body(), 1024 * 64).await.unwrap();
        let j1: Value = serde_json::from_slice(&b1).unwrap();
        let rotated_rt = j1["refresh_token"].as_str().unwrap().to_string();
        assert_ne!(rotated_rt, rt);

        // Reusing old refresh token must fail and revoke rotated token
        let r2 = handle_oauth_token(State(state.clone()), HeaderMap::new(), form).await;
        assert_eq!(r2.status(), StatusCode::BAD_REQUEST);
        assert!(
            !state
                .oauth_refresh_tokens
                .read()
                .await
                .contains_key(&hash_oauth_token(&rotated_rt))
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
