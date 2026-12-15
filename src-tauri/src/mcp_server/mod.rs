pub(crate) mod auth;
mod http;
mod rate_limit;
mod rpc;
#[cfg(test)]
mod tests;

pub(crate) use auth::{compute_base_url, McpToolProfile};
#[allow(unused_imports)]
pub(crate) use rpc::{
    handle_single_rpc, handle_single_rpc_with_context, handle_single_rpc_with_request_context,
    RpcRequestContext,
};

use crate::oauth;
use crate::state::AppState;
use crate::tools::{mcp_tools_list, mcp_tools_list_for_profile};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use http::{
    handle_mcp_delete, handle_mcp_delete_with_token, handle_mcp_get, handle_mcp_get_with_token,
    handle_mcp_post, handle_mcp_post_with_token, handle_pack_mcp_delete, handle_pack_mcp_get,
    handle_pack_mcp_post,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tower_http::cors::{AllowOrigin, CorsLayer};

pub async fn total_tools_count(state: &AppState) -> usize {
    let builtin_count = mcp_tools_list()
        .as_array()
        .map(|a| a.len())
        .unwrap_or(28);
    let cfgs = state.resolved_downstream_mcps().await;
    let hub_count = state.mcp_hub.list_aggregated_tools(&cfgs).await.len();
    builtin_count + hub_count
}

const ICON_ICO_BYTES: &[u8] = include_bytes!("../../icons/icon.ico");
const ICON_AIRLOCK_PNG_BYTES: &[u8] = include_bytes!("../../icons/mcp-airlock.png");
const ICON_CODEAIR_PNG_BYTES: &[u8] = include_bytes!("../../icons/mcp-codeair.png");
const ICON_NOTEBOOKAIR_PNG_BYTES: &[u8] = include_bytes!("../../icons/mcp-notebookair.png");
const ICON_AIRLOCK_SVG_BYTES: &[u8] = include_bytes!("../../icons/airlock.svg");
const ICON_CODEAIR_SVG_BYTES: &[u8] = include_bytes!("../../icons/codeair.svg");
const ICON_NOTEBOOKAIR_SVG_BYTES: &[u8] = include_bytes!("../../icons/notebookair.svg");

#[derive(serde::Deserialize, Default)]
struct IconQuery {
    pack: Option<String>,
}

fn static_icon_response(bytes: &'static [u8], content_type: &'static str) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
        .into_response()
}

fn icon_png_for_pack(pack: Option<&str>) -> &'static [u8] {
    match pack
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("code" | "codeair") => ICON_CODEAIR_PNG_BYTES,
        Some("notebook" | "notebookair") => ICON_NOTEBOOKAIR_PNG_BYTES,
        _ => ICON_AIRLOCK_PNG_BYTES,
    }
}

fn icon_svg_for_pack(pack: Option<&str>) -> &'static [u8] {
    match pack
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("code" | "codeair") => ICON_CODEAIR_SVG_BYTES,
        Some("notebook" | "notebookair") => ICON_NOTEBOOKAIR_SVG_BYTES,
        _ => ICON_AIRLOCK_SVG_BYTES,
    }
}

fn encode_data_uri(mime: &str, bytes: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{mime};base64,{b64}")
}

pub(crate) fn icon_png_data_uri_for_pack(pack: Option<&str>) -> &'static str {
    static AIRLOCK: OnceLock<String> = OnceLock::new();
    static CODE: OnceLock<String> = OnceLock::new();
    static NOTEBOOK: OnceLock<String> = OnceLock::new();
    match pack
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("code" | "codeair") => {
            CODE.get_or_init(|| encode_data_uri("image/png", ICON_CODEAIR_PNG_BYTES))
        }
        Some("notebook" | "notebookair") => {
            NOTEBOOK.get_or_init(|| encode_data_uri("image/png", ICON_NOTEBOOKAIR_PNG_BYTES))
        }
        _ => AIRLOCK.get_or_init(|| encode_data_uri("image/png", ICON_AIRLOCK_PNG_BYTES)),
    }
}

pub(crate) fn icon_svg_data_uri_for_pack(pack: Option<&str>) -> &'static str {
    static AIRLOCK: OnceLock<String> = OnceLock::new();
    static CODE: OnceLock<String> = OnceLock::new();
    static NOTEBOOK: OnceLock<String> = OnceLock::new();
    match pack
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("code" | "codeair") => {
            CODE.get_or_init(|| encode_data_uri("image/svg+xml", ICON_CODEAIR_SVG_BYTES))
        }
        Some("notebook" | "notebookair") => {
            NOTEBOOK.get_or_init(|| encode_data_uri("image/svg+xml", ICON_NOTEBOOKAIR_SVG_BYTES))
        }
        _ => AIRLOCK.get_or_init(|| encode_data_uri("image/svg+xml", ICON_AIRLOCK_SVG_BYTES)),
    }
}

pub(crate) fn infer_pack_from_headers(headers: &HeaderMap) -> Option<&'static str> {
    if let Some(hdr) = headers
        .get("x-airlock-pack")
        .and_then(|v| v.to_str().ok())
    {
        match hdr.trim().to_ascii_lowercase().as_str() {
            "code" | "codeair" => return Some("code"),
            "notebook" | "notebookair" => return Some("notebook"),
            "image" | "imageair" => return Some("image"),
            _ => {}
        }
    }
    if let Some(host) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
    {
        let first_label = host
            .split(':')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match first_label.as_str() {
            "codeair" | "code-air" => return Some("code"),
            "notebookair" | "notebook-air" => return Some("notebook"),
            "imageair" | "image-air" => return Some("image"),
            _ => {}
        }
    }
    None
}

async fn handle_favicon_ico(headers: HeaderMap, Query(q): Query<IconQuery>) -> Response {
    let resolved_pack = q
        .pack
        .as_deref()
        .or_else(|| infer_pack_from_headers(&headers));
    match resolved_pack
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("code" | "codeair") => static_icon_response(ICON_CODEAIR_PNG_BYTES, "image/png"),
        Some("notebook" | "notebookair") => {
            static_icon_response(ICON_NOTEBOOKAIR_PNG_BYTES, "image/png")
        }
        _ => static_icon_response(ICON_ICO_BYTES, "image/x-icon"),
    }
}

async fn handle_icon_png(headers: HeaderMap, Query(q): Query<IconQuery>) -> Response {
    let resolved_pack = q
        .pack
        .as_deref()
        .or_else(|| infer_pack_from_headers(&headers));
    static_icon_response(icon_png_for_pack(resolved_pack), "image/png")
}

async fn handle_icon_svg(headers: HeaderMap, Query(q): Query<IconQuery>) -> Response {
    let resolved_pack = q
        .pack
        .as_deref()
        .or_else(|| infer_pack_from_headers(&headers));
    static_icon_response(icon_svg_for_pack(resolved_pack), "image/svg+xml")
}

async fn handle_pack_scoped_favicon(Path(pack): Path<String>) -> Response {
    match pack.trim().to_ascii_lowercase().as_str() {
        "code" | "codeair" => static_icon_response(ICON_CODEAIR_PNG_BYTES, "image/png"),
        "notebook" | "notebookair" => static_icon_response(ICON_NOTEBOOKAIR_PNG_BYTES, "image/png"),
        _ => static_icon_response(ICON_ICO_BYTES, "image/x-icon"),
    }
}

async fn handle_pack_scoped_icon_png(Path(pack): Path<String>) -> Response {
    static_icon_response(icon_png_for_pack(Some(&pack)), "image/png")
}

async fn handle_pack_scoped_icon_svg(Path(pack): Path<String>) -> Response {
    static_icon_response(icon_svg_for_pack(Some(&pack)), "image/svg+xml")
}

async fn handle_pack_icon_asset(Path(asset): Path<String>) -> Response {
    let lower = asset.trim().to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".svg") {
        static_icon_response(icon_svg_for_pack(Some(stem)), "image/svg+xml")
    } else if let Some(stem) = lower.strip_suffix(".png") {
        static_icon_response(icon_png_for_pack(Some(stem)), "image/png")
    } else if lower == "favicon.ico" {
        static_icon_response(ICON_ICO_BYTES, "image/x-icon")
    } else {
        static_icon_response(icon_png_for_pack(Some(&lower)), "image/png")
    }
}

async fn handle_health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tools = total_tools_count(&state).await;
    Json(json!({
        "status": "ok",
        "service": "airlock",
        "brand": "airlock",
        "version": env!("CARGO_PKG_VERSION"),
        "portable": crate::snapshots::is_portable_mode(),
        "tools": tools
    }))
}

fn is_allowed_origin(state: &AppState, origin: &HeaderValue) -> bool {
    let Ok(raw) = origin.to_str() else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "https://gemini.google.com"
            | "https://claude.ai"
            | "https://chatgpt.com"
            | "https://aistudio.google.com"
            | "http://localhost:1420"
            | "http://127.0.0.1:1420"
            | "tauri://localhost"
            | "http://tauri.localhost"
            | "https://tauri.localhost"
    ) {
        return true;
    }
    if let Ok(origin_url) = url::Url::parse(&lower) {
        if origin_url.scheme() == "https" {
            if let Some(host) = origin_url.host_str() {
                if host.ends_with(".ts.net") || host.ends_with(".trycloudflare.com") {
                    return true;
                }
            }
        }
        if let Ok(guard) = state.tunnel_url.try_read() {
            if let Some(tunnel_raw) = guard.as_ref() {
                if let Ok(tunnel_parsed) = url::Url::parse(&tunnel_raw.trim().to_ascii_lowercase()) {
                    if origin_url.scheme() == tunnel_parsed.scheme()
                        && origin_url.host_str() == tunnel_parsed.host_str()
                        && origin_url.port_or_known_default()
                            == tunnel_parsed.port_or_known_default()
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let state_for_cors = state.clone();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _parts| {
            is_allowed_origin(&state_for_cors, origin)
        }))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            HeaderName::from_static("mcp-session-id"),
            HeaderName::from_static("mcp-protocol-version"),
            HeaderName::from_static("mcp-method"),
            HeaderName::from_static("mcp-name"),
            HeaderName::from_static("x-airlock-workspace"),
            HeaderName::from_static("x-airlock-profile"),
            HeaderName::from_static("x-airlock-mode"),
            HeaderName::from_static("x-airlock-surface"),
            HeaderName::from_static("x-airlock-pack"),
        ])
        .expose_headers([
            HeaderName::from_static("mcp-session-id"),
            header::WWW_AUTHENTICATE,
        ]);

    let register_limiter = rate_limit::RateLimitLayerState {
        limiter: Arc::new(rate_limit::SlidingWindowLimiter::new(
            10,
            Duration::from_secs(60),
        )),
        app_state: state.clone(),
    };
    let token_limiter = rate_limit::RateLimitLayerState {
        limiter: Arc::new(rate_limit::SlidingWindowLimiter::new(
            30,
            Duration::from_secs(60),
        )),
        app_state: state.clone(),
    };
    let authorize_limiter = rate_limit::RateLimitLayerState {
        limiter: Arc::new(rate_limit::SlidingWindowLimiter::new(
            30,
            Duration::from_secs(60),
        )),
        app_state: state.clone(),
    };

    Router::new()
        .route("/health", get(handle_health))
        .route("/favicon.ico", get(handle_favicon_ico))
        .route("/favicon.png", get(handle_icon_png))
        .route("/icon.png", get(handle_icon_png))
        .route("/icon.svg", get(handle_icon_svg))
        .route("/icons/:asset", get(handle_pack_icon_asset))
        .route("/pack/:pack/favicon.ico", get(handle_pack_scoped_favicon))
        .route("/pack/:pack/icon.png", get(handle_pack_scoped_icon_png))
        .route("/pack/:pack/icon.svg", get(handle_pack_scoped_icon_svg))
        .route(
            "/api/approvals/pending",
            get(crate::approval_channel::handle_list_pending_approvals),
        )
        .route(
            "/api/approvals/:id/resolve",
            post(crate::approval_channel::handle_resolve_approval),
        )
        .route(
            "/api/automations/:id/trigger",
            post(crate::automations::handle_trigger_webhook),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::handle_oauth_protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/*suffix",
            get(oauth::handle_oauth_protected_resource_suffix),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::handle_oauth_authorization_server),
        )
        .route(
            "/.well-known/oauth-authorization-server/*suffix",
            get(oauth::handle_oauth_authorization_server_suffix),
        )
        .route(
            "/.well-known/openid-configuration",
            get(oauth::handle_oauth_authorization_server),
        )
        .route(
            "/.well-known/openid-configuration/*suffix",
            get(oauth::handle_oauth_authorization_server_suffix),
        )
        .route(
            "/oauth/register",
            post(oauth::handle_oauth_register)
                .layer(DefaultBodyLimit::max(64 * 1024))
                .layer(axum::middleware::from_fn_with_state(
                    register_limiter,
                    rate_limit::rate_limit_middleware,
                )),
        )
        .route(
            "/oauth/authorize",
            get(oauth::handle_oauth_authorize).layer(axum::middleware::from_fn_with_state(
                authorize_limiter,
                rate_limit::rate_limit_middleware,
            )),
        )
        .route(
            "/oauth/token",
            post(oauth::handle_oauth_token)
                .layer(DefaultBodyLimit::max(64 * 1024))
                .layer(axum::middleware::from_fn_with_state(
                    token_limiter,
                    rate_limit::rate_limit_middleware,
                )),
        )
        .route(
            "/mcp",
            get(handle_mcp_get)
                .post(handle_mcp_post)
                .delete(handle_mcp_delete),
        )
        .route(
            "/mcp/:path_token",
            get(handle_mcp_get_with_token)
                .post(handle_mcp_post_with_token)
                .delete(handle_mcp_delete_with_token),
        )
        .route(
            "/pack/:pack/mcp",
            get(handle_pack_mcp_get)
                .post(handle_pack_mcp_post)
                .delete(handle_pack_mcp_delete),
        )
        .route(
            "/",
            get(handle_mcp_get)
                .post(handle_mcp_post)
                .delete(handle_mcp_delete),
        )
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(cors)
        .with_state(state)
}

pub async fn start_server(state: Arc<AppState>) -> Result<(), String> {
    if state.server_running.load(Ordering::SeqCst) {
        return Ok(());
    }

    let addr = format!("127.0.0.1:{}", state.server_port.load(Ordering::SeqCst));
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("Gagal membuka port {addr}: {e}"))?;

    let (tx, rx) = oneshot::channel::<()>();
    {
        let mut shutdown_guard = state.server_shutdown.lock().await;
        *shutdown_guard = Some(tx);
    }

    state.server_running.store(true, Ordering::SeqCst);
    state.touch_activity().await;
    state.emit_dashboard().await;

    let app = build_router(state.clone());
    let state_for_task = state.clone();

    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = rx.await;
        })
        .await;
        state_for_task.server_running.store(false, Ordering::SeqCst);
        state_for_task.emit_dashboard().await;
    });

    Ok(())
}

pub async fn stop_server(state: &Arc<AppState>) {
    let tx = {
        let mut guard = state.server_shutdown.lock().await;
        guard.take()
    };
    if let Some(sender) = tx {
        let _ = sender.send(());
    }
    state.server_running.store(false, Ordering::SeqCst);
    state.emit_dashboard().await;
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReport {
    pub server_running: bool,
    pub port: u16,
    pub health_ok: bool,
    pub mcp_initialize_ok: bool,
    pub tools_count: usize,
    pub latency_ms: u64,
    pub tunnel_active: bool,
    pub tunnel_url: Option<String>,
    pub oauth_clients_count: usize,
    pub notes: Vec<String>,
}

pub async fn run_self_diagnostic(state: &AppState) -> DiagnosticReport {
    let server_running = state.server_running.load(Ordering::SeqCst);
    let port = state.server_port.load(Ordering::SeqCst);
    let tunnel_active = state.tunnel_running.load(Ordering::SeqCst);
    let tunnel_url = state.tunnel_url.read().await.clone();
    let oauth_clients_count = state.oauth_clients.read().await.len();
    let auth_token = state.auth_token.read().await.clone();

    let mut notes = Vec::new();
    if !server_running {
        notes.push("MCP Server saat ini offline. Klik Start Server untuk memulai listener.".to_string());
        return DiagnosticReport {
            server_running,
            port,
            health_ok: false,
            mcp_initialize_ok: false,
            tools_count: 0,
            latency_ms: 0,
            tunnel_active,
            tunnel_url,
            oauth_clients_count,
            notes,
        };
    }

    let started = Instant::now();
    let client = &state.http_client;
    let diag_timeout = Duration::from_secs(4);

    let base_local = format!("http://127.0.0.1:{port}");
    let health_ok = match client
        .get(format!("{base_local}/health"))
        .timeout(diag_timeout)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => true,
        Ok(r) => {
            notes.push(format!("GET /health mengembalikan status {}.", r.status()));
            false
        }
        Err(e) => {
            notes.push(format!("GET /health gagal: {e}"));
            false
        }
    };

    let mcp_initialize_ok = match client
        .post(format!("{base_local}/mcp"))
        .timeout(diag_timeout)
        .bearer_auth(&auth_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 9001,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => v["result"]["serverInfo"]["name"]
                .as_str()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false),
            Err(e) => {
                notes.push(format!("Respons initialize tidak valid: {e}"));
                false
            }
        },
        Ok(r) => {
            notes.push(format!("POST /mcp initialize mengembalikan status {}.", r.status()));
            false
        }
        Err(e) => {
            notes.push(format!("POST /mcp initialize gagal: {e}"));
            false
        }
    };

    let tools_count = match client
        .post(format!("{base_local}/mcp?profile=full"))
        .timeout(diag_timeout)
        .bearer_auth(&auth_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 9002,
            "method": "tools/list"
        }))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => v["result"]["tools"]
                .as_array()
                .map(|arr| arr.len())
                .unwrap_or(0),
            Err(_) => 0,
        },
        _ => 0,
    };

    let latency_ms = started.elapsed().as_millis() as u64;

    let expected_builtin =
        mcp_tools_list_for_profile(McpToolProfile::Full, false, true, true)
            .as_array()
            .map(|a| a.len())
            .unwrap_or(27);
    if health_ok && mcp_initialize_ok && tools_count >= expected_builtin {
        notes.push(format!("Loopback MCP sehat ({latency_ms}ms, {tools_count} tools siap)."));
    }
    if !tunnel_active {
        notes.push("Tunnel remote tidak aktif (hanya dapat diakses dari localhost saat ini).".to_string());
    } else if let Some(url) = &tunnel_url {
        notes.push(format!("Tunnel aktif mengarah ke {url}."));
    } else {
        notes.push("Tunnel sedang berjalan tetapi URL publik belum tersedia.".to_string());
    }
    if oauth_clients_count == 0 {
        notes.push("Belum ada OAuth client terdaftar (normal jika baru menggunakan Bearer token statis).".to_string());
    }

    DiagnosticReport {
        server_running,
        port,
        health_ok,
        mcp_initialize_ok,
        tools_count,
        latency_ms,
        tunnel_active,
        tunnel_url,
        oauth_clients_count,
        notes,
    }
}
