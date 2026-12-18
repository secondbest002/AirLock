use super::auth::{
    authenticate_request, check_auth, compute_base_url, extract_execution_mode,
    extract_pinned_workspace, extract_tool_pack, extract_tool_profile, extract_tool_surface,
    sanitize_preview, unauthorized_response, AuthPrincipal, McpToolProfile, McpToolSurface,
    TokenQuery, WebMcpExecutionMode,
};
use super::rpc::{handle_single_rpc_with_request_context, RpcRequestContext};
use super::total_tools_count;
use crate::state::{AppState, HttpTrafficEntry};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

fn is_rpc_message_read_only(msg: &Value) -> bool {
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
    match method {
        "ping"
        | "tools/list"
        | "resources/list"
        | "resources/read"
        | "prompts/list"
        | "skills/list"
        | "server/discover"
        | "tasks/list"
        | "tasks/get"
        | "tasks/result" => true,
        "tools/call" => {
            let name = msg
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if name.contains("__") {
                return false;
            }
            let args = msg
                .get("params")
                .and_then(|p| p.get("arguments"))
                .unwrap_or(&Value::Null);
            crate::tools::is_tool_read_only(name, args)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_rpc_batch_hybrid(
    state: Arc<AppState>,
    messages: Vec<Value>,
    pinned_ws: Option<String>,
    tool_profile: McpToolProfile,
    execution_mode: WebMcpExecutionMode,
    tool_surface: McpToolSurface,
    tool_pack: Option<String>,
    source: &'static str,
    session_id: Option<String>,
    principal: Option<AuthPrincipal>,
    base_url: Option<String>,
) -> Vec<Value> {
    let len = messages.len();
    let mut results: Vec<Option<Value>> = vec![None; len];
    let mut idx = 0usize;

    while idx < len {
        if is_rpc_message_read_only(&messages[idx]) {
            let mut end = idx + 1;
            while end < len && is_rpc_message_read_only(&messages[end]) {
                end += 1;
            }
            if end - idx == 1 {
                let ctx = RpcRequestContext {
                    pinned_ws: pinned_ws.as_deref(),
                    tool_profile,
                    execution_mode,
                    tool_surface,
                    tool_pack: tool_pack.as_deref(),
                    source,
                    session_id: session_id.as_deref(),
                    principal: principal.as_ref(),
                    base_url: base_url.as_deref(),
                };
                results[idx] =
                    handle_single_rpc_with_request_context(&state, &messages[idx], ctx).await;
            } else {
                let mut set: JoinSet<(usize, Option<Value>)> = JoinSet::new();
                for (pos, msg) in messages.iter().enumerate().take(end).skip(idx) {
                    let st = Arc::clone(&state);
                    let msg_owned = msg.clone();
                    let pin_owned = pinned_ws.clone();
                    let pack_owned = tool_pack.clone();
                    let sid_owned = session_id.clone();
                    let principal_owned = principal.clone();
                    let base_owned = base_url.clone();
                    set.spawn(async move {
                        let ctx = RpcRequestContext {
                            pinned_ws: pin_owned.as_deref(),
                            tool_profile,
                            execution_mode,
                            tool_surface,
                            tool_pack: pack_owned.as_deref(),
                            source,
                            session_id: sid_owned.as_deref(),
                            principal: principal_owned.as_ref(),
                            base_url: base_owned.as_deref(),
                        };
                        let out =
                            handle_single_rpc_with_request_context(&st, &msg_owned, ctx).await;
                        (pos, out)
                    });
                }
                while let Some(joined) = set.join_next().await {
                    if let Ok((pos, out)) = joined {
                        results[pos] = out;
                    }
                }
            }
            idx = end;
        } else {
            let ctx = RpcRequestContext {
                pinned_ws: pinned_ws.as_deref(),
                tool_profile,
                execution_mode,
                tool_surface,
                tool_pack: tool_pack.as_deref(),
                source,
                session_id: session_id.as_deref(),
                principal: principal.as_ref(),
                base_url: base_url.as_deref(),
            };
            results[idx] =
                handle_single_rpc_with_request_context(&state, &messages[idx], ctx).await;
            idx += 1;
        }
    }

    results.into_iter().flatten().collect()
}

fn attach_session_id_header(resp: &mut Response, session_id: Option<&str>) {
    if let Some(sid) = session_id {
        if let Ok(val) = HeaderValue::from_str(sid) {
            resp.headers_mut()
                .insert(HeaderName::from_static("mcp-session-id"), val);
        }
    }
}

fn resolve_pack_route_context(
    query: TokenQuery,
    path_pack: Option<String>,
) -> (TokenQuery, Option<String>, TokenQuery) {
    let Some(raw_pack) = path_pack else {
        return (query.clone(), None, query);
    };
    let clean_pack = crate::config::normalize_pack_id(&raw_pack)
        .unwrap_or_else(|| raw_pack.trim().to_ascii_lowercase());
    let resource_path = format!("pack/{clean_pack}/mcp");
    let mut effective = query.clone();
    effective.pack = Some(clean_pack);
    if effective
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        effective.profile = Some("compact".to_string());
    }
    if effective
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        effective.mode = Some("task".to_string());
    }
    (effective, Some(resource_path), query)
}

async fn process_mcp_get(
    state: Arc<AppState>,
    headers: HeaderMap,
    query: TokenQuery,
    path_token: Option<String>,
    path_pack: Option<String>,
) -> Response {
    let started = Instant::now();
    let (query, resource_path, raw_query) = resolve_pack_route_context(query, path_pack);
    let req_path = if let Some(ref rp) = resource_path {
        format!("/{rp}")
    } else if path_token.is_some() {
        "/mcp/<token>".to_string()
    } else {
        "/mcp".to_string()
    };
    if !check_auth(&state, &headers, &query, path_token.as_deref()).await {
        let base = compute_base_url(&state, &headers).await;
        state
            .record_http_traffic(HttpTrafficEntry {
                timestamp: AppState::now_timestamp(),
                method: "GET".to_string(),
                path: req_path.clone(),
                rpc_method: None,
                status: 401,
                duration_ms: started.elapsed().as_millis() as u64,
                note: "Unauthorized probe (sent OAuth metadata)".to_string(),
                request_preview: None,
                response_preview: None,
            })
            .await;
        return unauthorized_response(&base, resource_path.as_deref(), Some(&raw_query));
    }

    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if accept.contains("text/event-stream") {
        let session_id = headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if let Some(sid) = session_id {
            state
                .record_http_traffic(HttpTrafficEntry {
                    timestamp: AppState::now_timestamp(),
                    method: "GET".to_string(),
                    path: req_path.to_string(),
                    rpc_method: Some("resources/sse".to_string()),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    note: format!("SSE resource subscription stream (session {sid})"),
                    request_preview: None,
                    response_preview: None,
                })
                .await;

            struct SseSessionGuard {
                state: Arc<AppState>,
                sid: String,
            }
            impl Drop for SseSessionGuard {
                fn drop(&mut self) {
                    let st = Arc::clone(&self.state);
                    let sid = std::mem::take(&mut self.sid);
                    if !sid.is_empty() {
                        tokio::spawn(async move {
                            st.resource_subscriptions.clear_session(&sid).await;
                        });
                    }
                }
            }
            let rx = state.resource_subscriptions.subscribe_events();
            let guard = SseSessionGuard {
                state: Arc::clone(&state),
                sid: sid.clone(),
            };
            let stream = Box::pin(futures_util::stream::unfold(
                (rx, guard),
                |(mut rx, guard)| async move {
                    loop {
                        match rx.recv().await {
                            Ok(evt) => {
                                if guard
                                    .state
                                    .resource_subscriptions
                                    .is_session_subscribed(&guard.sid, &evt.uri)
                                    .await
                                {
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "method": "notifications/resources/updated",
                                        "params": { "uri": evt.uri }
                                    });
                                    let data = serde_json::to_string(&payload)
                                        .unwrap_or_else(|_| "{}".to_string());
                                    let ev = Event::default().event("message").data(data);
                                    return Some((Ok::<Event, Infallible>(ev), (rx, guard)));
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                        }
                    }
                },
            ));

            let mut resp = Sse::new(stream)
                .keep_alive(KeepAlive::new().interval(Duration::from_secs(25)).text("keepalive"))
                .into_response();
            resp.headers_mut().insert(
                HeaderName::from_static("x-accel-buffering"),
                HeaderValue::from_static("no"),
            );
            attach_session_id_header(&mut resp, Some(&sid));
            return resp;
        }

        state
            .record_http_traffic(HttpTrafficEntry {
                timestamp: AppState::now_timestamp(),
                method: "GET".to_string(),
                path: req_path.to_string(),
                rpc_method: Some("sse_probe".to_string()),
                status: 405,
                duration_ms: started.elapsed().as_millis() as u64,
                note: "405 Method Not Allowed (stateless POST mode)".to_string(),
                request_preview: None,
                response_preview: None,
            })
            .await;
        let mut resp = (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({ "error": "SSE stream requires Mcp-Session-Id header; use stateless Streamable HTTP POST otherwise" })),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE, OPTIONS"));
        return resp;
    }

    let default_pack = state.config.read().await.webmcp_default_pack.clone();
    let tool_pack = extract_tool_pack(&headers, &query, default_pack.as_deref());
    let ready_note = match tool_pack {
        Some(ref pack) => format!("Ready | pack: {pack}"),
        None => "Ready".to_string(),
    };
    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "GET".to_string(),
            path: req_path.to_string(),
            rpc_method: Some("health_probe".to_string()),
            status: 200,
            duration_ms: started.elapsed().as_millis() as u64,
            note: ready_note,
            request_preview: None,
            response_preview: None,
        })
        .await;

    let tools_count = total_tools_count(&state).await;
    (
        StatusCode::OK,
        Json(json!({
            "status": "ready",
            "protocol": "mcp-streamable-http",
            "protocolVersion": "2025-03-26",
            "tools": tools_count
        })),
    )
        .into_response()
}

pub(super) async fn handle_mcp_get(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_get(state, headers, query, None, None).await
}

pub(super) async fn handle_mcp_get_with_token(
    State(state): State<Arc<AppState>>,
    Path(path_token): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_get(state, headers, query, Some(path_token), None).await
}

pub(super) async fn handle_pack_mcp_get(
    State(state): State<Arc<AppState>>,
    Path(pack): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_get(state, headers, query, None, Some(pack)).await
}

async fn process_mcp_post(
    state: Arc<AppState>,
    headers: HeaderMap,
    query: TokenQuery,
    path_token: Option<String>,
    path_pack: Option<String>,
    body: Bytes,
) -> Response {
    let started = Instant::now();
    let (query, resource_path, raw_query) = resolve_pack_route_context(query, path_pack);
    let req_path = if let Some(ref rp) = resource_path {
        format!("/{rp}")
    } else if path_token.is_some() {
        "/mcp/<token>".to_string()
    } else {
        "/mcp".to_string()
    };
    let auth_token = state.auth_token.read().await.clone();

    let Some(principal) = authenticate_request(&state, &headers, &query, path_token.as_deref()).await else {
        let base = compute_base_url(&state, &headers).await;
        let req_preview = std::str::from_utf8(&body)
            .ok()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| sanitize_preview(raw, &auth_token, 3000));
        state
            .record_http_traffic(HttpTrafficEntry {
                timestamp: AppState::now_timestamp(),
                method: "POST".to_string(),
                path: req_path.clone(),
                rpc_method: None,
                status: 401,
                duration_ms: started.elapsed().as_millis() as u64,
                note: "Unauthorized POST".to_string(),
                request_preview: req_preview,
                response_preview: None,
            })
            .await;
        return unauthorized_response(&base, resource_path.as_deref(), Some(&raw_query));
    };

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("Invalid JSON payload: {err}")
                    }
                })),
            )
                .into_response();
        }
    };
    let req_preview = serde_json::to_string_pretty(&payload)
        .ok()
        .map(|raw| sanitize_preview(&raw, &auth_token, 3000));

    let is_batch = payload.is_array();
    let messages = match payload {
        Value::Array(arr) => arr,
        other => vec![other],
    };

    let rpc_summary = messages
        .iter()
        .filter_map(|m| {
            let method = m.get("method").and_then(|v| v.as_str())?;
            if method == "tools/call" {
                let tname = m
                    .get("params")
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                Some(format!("tools/call({tname})"))
            } else {
                Some(method.to_string())
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let is_init = messages
        .iter()
        .any(|m| m.get("method").and_then(|v| v.as_str()) == Some("initialize"));

    let session_id = if is_init {
        Some(AppState::generate_token())
    } else {
        headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string())
    };

    let pinned_ws = extract_pinned_workspace(&headers, &query);
    let (default_profile, default_mode, default_surface, default_pack, sse_keepalive_enabled) = {
        let cfg = state.config.read().await;
        (
            cfg.webmcp_default_profile.clone(),
            cfg.webmcp_execution_mode.clone(),
            cfg.webmcp_tool_surface.clone(),
            cfg.webmcp_default_pack.clone(),
            cfg.webmcp_sse_keepalive,
        )
    };
    let tool_profile = extract_tool_profile(&headers, &query, &default_profile);
    let execution_mode = extract_execution_mode(&headers, &query, &default_mode);
    let tool_surface = extract_tool_surface(&headers, &query, &default_surface);
    let tool_pack = extract_tool_pack(&headers, &query, default_pack.as_deref());
    let effective_sse_keepalive = sse_keepalive_enabled || execution_mode.is_autonomous_like();

    let mcp_method_hdr = headers
        .get("mcp-method")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mcp_name_hdr = headers
        .get("mcp-name")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut note_parts = Vec::new();
    if let Some(ref pin) = pinned_ws {
        let clean = pin.strip_prefix('@').unwrap_or(pin);
        note_parts.push(format!("ws: @{clean}"));
    }
    if execution_mode != WebMcpExecutionMode::Chat {
        note_parts.push(format!("mode: {}", execution_mode.as_str()));
    }
    if tool_surface != McpToolSurface::Implement {
        note_parts.push(format!("surface: {}", tool_surface.as_str()));
    }
    if let Some(ref pack) = tool_pack {
        note_parts.push(format!("pack: {pack}"));
    }
    if let Some(ref m) = mcp_method_hdr {
        note_parts.push(format!("Mcp-Method: {m}"));
    }
    if let Some(ref n) = mcp_name_hdr {
        note_parts.push(format!("Mcp-Name: {n}"));
    }
    let ok_note = if note_parts.is_empty() {
        "OK".to_string()
    } else {
        note_parts.join(" | ")
    };

    let accepts_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/event-stream");
    let has_tools_call = messages
        .iter()
        .any(|m| m.get("method").and_then(|v| v.as_str()) == Some("tools/call"));
    let first_req_id = messages
        .iter()
        .find_map(|m| m.get("id").cloned())
        .unwrap_or(Value::Null);

    let request_base_url = Some(compute_base_url(&state, &headers).await);

    let outs = if !is_init && effective_sse_keepalive && accepts_sse && has_tools_call {
        let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<Value>>();
        let st_bg = Arc::clone(&state);
        let msgs_bg = messages;
        let pin_bg = pinned_ws.clone();
        let pack_bg = tool_pack.clone();
        let sid_bg = session_id.clone();
        let principal_bg = Some(principal.clone());
        let base_bg = request_base_url.clone();
        tokio::spawn(async move {
            let res = execute_rpc_batch_hybrid(
                st_bg,
                msgs_bg,
                pin_bg,
                tool_profile,
                execution_mode,
                tool_surface,
                pack_bg,
                "WebMCP",
                sid_bg,
                principal_bg,
                base_bg,
            )
            .await;
            let _ = tx.send(res);
        });

        let wait_fast = tokio::time::sleep(Duration::from_secs(3));
        tokio::pin!(wait_fast);
        tokio::select! {
            res = &mut rx => res.unwrap_or_default(),
            _ = &mut wait_fast => {
                let sse_note = if note_parts.is_empty() {
                    "SSE keepalive stream".to_string()
                } else {
                    format!("{ok_note} | SSE keepalive")
                };
                state
                    .record_http_traffic(HttpTrafficEntry {
                        timestamp: AppState::now_timestamp(),
                        method: "POST".to_string(),
                        path: req_path.to_string(),
                        rpc_method: if rpc_summary.is_empty() {
                            None
                        } else {
                            Some(rpc_summary)
                        },
                        status: 200,
                        duration_ms: started.elapsed().as_millis() as u64,
                        note: sse_note,
                        request_preview: req_preview,
                        response_preview: Some("(streaming final result via SSE)".to_string()),
                    })
                    .await;

                let stream = futures_util::stream::once(async move {
                    let body = match rx.await {
                        Ok(outs) => {
                            if is_batch {
                                Value::Array(outs)
                            } else {
                                outs.into_iter().next().unwrap_or_else(|| {
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": first_req_id,
                                        "error": {
                                            "code": -32603,
                                            "message": "SSE tool execution returned empty response"
                                        }
                                    })
                                })
                            }
                        }
                        Err(_) => json!({
                            "jsonrpc": "2.0",
                            "id": first_req_id,
                            "error": {
                                "code": -32603,
                                "message": "SSE worker task terminated before producing a response"
                            }
                        }),
                    };
                    let data = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
                    Ok::<Event, Infallible>(Event::default().event("message").data(data))
                });
                let mut resp = Sse::new(stream)
                    .keep_alive(KeepAlive::new().interval(Duration::from_secs(6)).text("keepalive"))
                    .into_response();
                resp.headers_mut().insert(
                    HeaderName::from_static("x-accel-buffering"),
                    HeaderValue::from_static("no"),
                );
                attach_session_id_header(&mut resp, session_id.as_deref());
                return resp;
            }
        }
    } else {
        execute_rpc_batch_hybrid(
            Arc::clone(&state),
            messages,
            pinned_ws.clone(),
            tool_profile,
            execution_mode,
            tool_surface,
            tool_pack,
            "WebMCP",
            session_id.clone(),
            Some(principal),
            request_base_url,
        )
        .await
    };

    let status_code = if outs.is_empty() { 202 } else { 200 };
    if outs.is_empty() {
        let notif_note = if note_parts.is_empty() {
            "Accepted notification".to_string()
        } else {
            format!("Accepted notification ({})", note_parts.join(" | "))
        };
        state
            .record_http_traffic(HttpTrafficEntry {
                timestamp: AppState::now_timestamp(),
                method: "POST".to_string(),
                path: req_path.to_string(),
                rpc_method: if rpc_summary.is_empty() {
                    None
                } else {
                    Some(rpc_summary)
                },
                status: status_code,
                duration_ms: started.elapsed().as_millis() as u64,
                note: notif_note,
                request_preview: req_preview,
                response_preview: None,
            })
            .await;
        let mut resp = StatusCode::ACCEPTED.into_response();
        attach_session_id_header(&mut resp, session_id.as_deref());
        return resp;
    }

    let body = if is_batch {
        Value::Array(outs)
    } else {
        outs.into_iter().next().unwrap_or(Value::Null)
    };
    let resp_preview = serde_json::to_string_pretty(&body)
        .ok()
        .map(|raw| sanitize_preview(&raw, &auth_token, 3000));

    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "POST".to_string(),
            path: req_path.to_string(),
            rpc_method: if rpc_summary.is_empty() {
                None
            } else {
                Some(rpc_summary)
            },
            status: status_code,
            duration_ms: started.elapsed().as_millis() as u64,
            note: ok_note,
            request_preview: req_preview,
            response_preview: resp_preview,
        })
        .await;

    let mut resp = (StatusCode::OK, Json(body)).into_response();
    attach_session_id_header(&mut resp, session_id.as_deref());
    resp
}

pub(super) async fn handle_mcp_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    body: Bytes,
) -> Response {
    process_mcp_post(state, headers, query, None, None, body).await
}

pub(super) async fn handle_mcp_post_with_token(
    State(state): State<Arc<AppState>>,
    Path(path_token): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    body: Bytes,
) -> Response {
    process_mcp_post(state, headers, query, Some(path_token), None, body).await
}

pub(super) async fn handle_pack_mcp_post(
    State(state): State<Arc<AppState>>,
    Path(pack): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    body: Bytes,
) -> Response {
    process_mcp_post(state, headers, query, None, Some(pack), body).await
}

async fn process_mcp_delete(
    state: Arc<AppState>,
    headers: HeaderMap,
    query: TokenQuery,
    path_token: Option<String>,
    path_pack: Option<String>,
) -> Response {
    let (query, resource_path, raw_query) = resolve_pack_route_context(query, path_pack);
    let req_path = if let Some(ref rp) = resource_path {
        format!("/{rp}")
    } else if path_token.is_some() {
        "/mcp/<token>".to_string()
    } else {
        "/mcp".to_string()
    };
    if !check_auth(&state, &headers, &query, path_token.as_deref()).await {
        let base = compute_base_url(&state, &headers).await;
        return unauthorized_response(&base, resource_path.as_deref(), Some(&raw_query));
    }
    if let Some(sid) = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state.resource_subscriptions.clear_session(sid).await;
    }
    state
        .record_http_traffic(HttpTrafficEntry {
            timestamp: AppState::now_timestamp(),
            method: "DELETE".to_string(),
            path: req_path,
            rpc_method: Some("session/close".to_string()),
            status: 200,
            duration_ms: 0,
            note: "Session closed".to_string(),
            request_preview: None,
            response_preview: None,
        })
        .await;
    (StatusCode::OK, Json(json!({ "closed": true }))).into_response()
}

pub(super) async fn handle_mcp_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_delete(state, headers, query, None, None).await
}

pub(super) async fn handle_mcp_delete_with_token(
    State(state): State<Arc<AppState>>,
    Path(path_token): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_delete(state, headers, query, Some(path_token), None).await
}

pub(super) async fn handle_pack_mcp_delete(
    State(state): State<Arc<AppState>>,
    Path(pack): Path<String>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    process_mcp_delete(state, headers, query, None, Some(pack)).await
}
