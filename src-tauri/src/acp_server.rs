use crate::chat_store::{ChatSession, StoredChatMessage};
use crate::config::AppConfig;
use crate::jobs;
use crate::local_agent::run_agent_turn_with_options;
use crate::memory_store::TraceSpanRecord;
use crate::providers::AgentAttachment;
use crate::state::{AppState, PendingToolApproval, ToolApprovalDecision};
use crate::workspace::{
    default_alias_for_path, ensure_unique_alias, normalize_clean_path, paths_equal,
    WorkspaceProfile,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};

#[derive(Debug, Clone)]
pub enum AcpStreamEvent {
    ThoughtChunk {
        session_id: String,
        text: String,
    },
    MessageChunk {
        session_id: String,
        text: String,
    },
    ToolCallStart {
        session_id: String,
        call_id: String,
        title: String,
        kind: String,
        raw_input: Value,
    },
    ToolCallUpdate {
        session_id: String,
        call_id: String,
        status: String,
        text: String,
    },
    PlanUpdate {
        session_id: String,
        entries: Vec<AcpPlanEntry>,
    },
}

#[derive(Debug, Clone)]
pub struct AcpPlanEntry {
    pub content: String,
    pub status: String,
}

pub struct AcpPermissionRequest {
    pub session_id: String,
    pub info: PendingToolApproval,
    pub reply_tx: oneshot::Sender<ToolApprovalDecision>,
}

struct ActiveAcpIo {
    event_tx: mpsc::UnboundedSender<AcpStreamEvent>,
    permission_tx: mpsc::UnboundedSender<AcpPermissionRequest>,
    current_session_id: RwLock<Option<String>>,
}

pub struct AcpBridgeHandle {
    inner: RwLock<Option<Arc<ActiveAcpIo>>>,
}

impl Default for AcpBridgeHandle {
    fn default() -> Self {
        Self {
            inner: RwLock::new(None),
        }
    }
}

impl AcpBridgeHandle {
    pub async fn attach(
        &self,
        event_tx: mpsc::UnboundedSender<AcpStreamEvent>,
        permission_tx: mpsc::UnboundedSender<AcpPermissionRequest>,
    ) {
        let mut guard = self.inner.write().await;
        *guard = Some(Arc::new(ActiveAcpIo {
            event_tx,
            permission_tx,
            current_session_id: RwLock::new(None),
        }));
    }

    pub async fn detach(&self) {
        let mut guard = self.inner.write().await;
        *guard = None;
    }

    pub async fn set_current_session(&self, session_id: &str) {
        if let Some(io) = self.inner.read().await.as_ref() {
            *io.current_session_id.write().await = Some(session_id.to_string());
        }
    }

    pub async fn current_event_tx(&self) -> Option<mpsc::UnboundedSender<AcpStreamEvent>> {
        self.inner
            .read()
            .await
            .as_ref()
            .map(|io| io.event_tx.clone())
    }

    pub async fn request_permission(
        &self,
        info: &PendingToolApproval,
    ) -> Option<Result<ToolApprovalDecision, String>> {
        let io = self.inner.read().await.clone()?;
        let session_id = io
            .current_session_id
            .read()
            .await
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let (reply_tx, reply_rx) = oneshot::channel::<ToolApprovalDecision>();
        if io
            .permission_tx
            .send(AcpPermissionRequest {
                session_id,
                info: info.clone(),
                reply_tx,
            })
            .is_err()
        {
            return Some(Err("Channel ACP permission tidak lagi aktif.".to_string()));
        }

        match tokio::time::timeout(Duration::from_secs(120), reply_rx).await {
            Ok(Ok(decision)) => Some(Ok(decision)),
            Ok(Err(_)) | Err(_) => Some(Err(format!(
                "Timeout / channel tertutup pada ACP session/request_permission untuk '{}'.",
                info.tool_name
            ))),
        }
    }
}

pub const ACP_PROTOCOL_V1: &str = "1.0";
pub const ACP_PROTOCOL_V2: &str = "2.0";
pub const DEFAULT_LOCAL_MCP_HTTP_ENDPOINT: &str = "http://127.0.0.1:38450/mcp";
const MAX_CONDUCTOR_TRACE_EVENTS: usize = 500;

/// Negotiates ACP protocol version with v2 support and deterministic v1 fallback.
/// Returns `(wire_protocol_version, canonical_version_str)`.
pub fn negotiate_acp_protocol_version(requested: Option<&Value>) -> (Value, String) {
    match requested {
        Some(Value::String(raw)) => match raw.trim() {
            "2.0" | "2" => (json!(ACP_PROTOCOL_V2), ACP_PROTOCOL_V2.to_string()),
            _ => (json!(ACP_PROTOCOL_V1), ACP_PROTOCOL_V1.to_string()),
        },
        Some(Value::Number(num)) => match num.as_u64() {
            Some(2) => (json!(ACP_PROTOCOL_V2), ACP_PROTOCOL_V2.to_string()),
            Some(1) => (json!(1), ACP_PROTOCOL_V1.to_string()),
            _ => (json!(ACP_PROTOCOL_V1), ACP_PROTOCOL_V1.to_string()),
        },
        _ => (json!(ACP_PROTOCOL_V1), ACP_PROTOCOL_V1.to_string()),
    }
}

/// Checks whether the connecting ACP client advertised native MCP-over-ACP support.
pub fn client_supports_native_mcp_over_acp(client_capabilities: &Value) -> bool {
    match client_capabilities.get("mcpOverAcp") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Object(map)) => {
            let supported = map.get("supported").and_then(Value::as_bool).unwrap_or(true);
            let enabled = map.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            supported && enabled
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpOverAcpDescriptor {
    pub name: String,
    pub workspace_alias: String,
    /// `"mcp-over-acp"` when client supports native MCP-over-ACP, or `"http-polyfill"` for ACP v1 fallback.
    pub transport: String,
    pub endpoint: String,
    pub native: bool,
    pub polyfill: bool,
    pub protocol_version: String,
}

/// Builds MCP server descriptors for an ACP session: native `mcp-over-acp` when supported
/// by the client, or AirLock's local HTTP polyfill fallback for ACP v1 clients.
pub fn build_mcp_over_acp_descriptors(
    workspace_alias: &str,
    http_endpoint: &str,
    supports_native_mcp_over_acp: bool,
) -> Vec<McpOverAcpDescriptor> {
    let clean_alias = workspace_alias.trim().trim_start_matches('@');
    let alias = if clean_alias.is_empty() {
        "default"
    } else {
        clean_alias
    };
    let clean_http = http_endpoint.trim().trim_end_matches('/');
    let endpoint_http = if clean_http.is_empty() {
        DEFAULT_LOCAL_MCP_HTTP_ENDPOINT
    } else {
        clean_http
    };

    if supports_native_mcp_over_acp {
        vec![McpOverAcpDescriptor {
            name: format!("airlock-{alias}"),
            workspace_alias: format!("@{alias}"),
            transport: "mcp-over-acp".to_string(),
            endpoint: format!("acp://mcp/{alias}"),
            native: true,
            polyfill: false,
            protocol_version: ACP_PROTOCOL_V2.to_string(),
        }]
    } else {
        vec![McpOverAcpDescriptor {
            name: format!("airlock-{alias}"),
            workspace_alias: format!("@{alias}"),
            transport: "http-polyfill".to_string(),
            endpoint: endpoint_http.to_string(),
            native: false,
            polyfill: true,
            protocol_version: ACP_PROTOCOL_V1.to_string(),
        }]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AcpConductorTraceEvent {
    pub id: String,
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub phase: String,
    pub method: String,
    pub status: String,
    pub duration_ms: i64,
    pub created_at: String,
}

impl AcpConductorTraceEvent {
    pub fn to_trace_span_record(&self, workspace_id: &str) -> TraceSpanRecord {
        let normalized_status = match self.status.trim().to_ascii_lowercase().as_str() {
            "ok" | "success" | "completed" => "ok",
            "reverted" => "reverted",
            "blocked" | "denied" | "cancelled" => "blocked",
            _ => "error",
        }
        .to_string();
        let duration_ms = self.duration_ms.max(0);
        TraceSpanRecord {
            id: self.id.clone(),
            session_id: self.session_id.clone(),
            workspace_id: workspace_id.to_string(),
            parent_span_id: self.parent_session_id.clone(),
            tool_name: format!("acp:{}:{}", self.phase, self.method),
            status: normalized_status.clone(),
            duration_ms,
            tokens_est: 0,
            input_summary: format!("phase={} method={}", self.phase, self.method),
            output_summary: format!("status={} duration_ms={}", normalized_status, duration_ms),
            created_at: self.created_at.clone(),
        }
    }
}

impl From<AcpConductorTraceEvent> for TraceSpanRecord {
    fn from(event: AcpConductorTraceEvent) -> Self {
        event.to_trace_span_record("acp")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AcpForkedSession {
    pub session_id: String,
    pub parent_session_id: String,
    pub forked_at: String,
    pub cwd_clean: String,
    pub workspace_alias: String,
    pub execution_mode: String,
    pub copied_messages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AcpResumedSession {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub forked_at: Option<String>,
    pub cwd_clean: String,
    pub workspace_alias: String,
    pub execution_mode: String,
    pub restored_messages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpRpcErrorDetail {
    pub code: i64,
    pub reason: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpSessionState {
    pub cwd_clean: String,
    pub workspace_alias: String,
    pub execution_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_at: Option<String>,
    #[serde(default)]
    pub history: Vec<StoredChatMessage>,
}

pub struct AcpSessionHandler {
    state: Arc<AppState>,
    out_tx: mpsc::UnboundedSender<Value>,
    client_capabilities: RwLock<Value>,
    negotiated_protocol_version: RwLock<String>,
    sessions: RwLock<HashMap<String, AcpSessionState>>,
    conductor_traces: RwLock<Vec<AcpConductorTraceEvent>>,
    pending_client_requests: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    next_outbound_id: AtomicU64,
}

impl AcpSessionHandler {
    pub fn new(state: Arc<AppState>, out_tx: mpsc::UnboundedSender<Value>) -> Self {
        Self {
            state,
            out_tx,
            client_capabilities: RwLock::new(json!({})),
            negotiated_protocol_version: RwLock::new(ACP_PROTOCOL_V1.to_string()),
            sessions: RwLock::new(HashMap::new()),
            conductor_traces: RwLock::new(Vec::new()),
            pending_client_requests: Arc::new(Mutex::new(HashMap::new())),
            next_outbound_id: AtomicU64::new(1000),
        }
    }

    pub async fn negotiated_protocol_version(&self) -> String {
        self.negotiated_protocol_version.read().await.clone()
    }

    pub async fn conductor_trace_events(&self) -> Vec<AcpConductorTraceEvent> {
        self.conductor_traces.read().await.clone()
    }

    pub async fn get_session_state(&self, session_id: &str) -> Option<AcpSessionState> {
        self.sessions.read().await.get(session_id).cloned()
    }

    fn emit(&self, msg: Value) {
        let _ = self.out_tx.send(msg);
    }

    fn emit_error(&self, rpc_id: Value, code: i64, message: impl Into<String>) {
        self.emit(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": code,
                "message": message.into()
            }
        }));
    }

    fn emit_error_with_data(
        &self,
        rpc_id: Value,
        code: i64,
        message: impl Into<String>,
        data: Value,
    ) {
        self.emit(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": code,
                "message": message.into(),
                "data": data
            }
        }));
    }

    async fn record_conductor_trace(
        &self,
        session_id: &str,
        parent_session_id: Option<String>,
        phase: &str,
        method: &str,
        status: &str,
        duration_ms: i64,
    ) {
        let event = AcpConductorTraceEvent {
            id: format!("acp_tr_{}", &AppState::generate_token()[..10]),
            session_id: session_id.to_string(),
            parent_session_id,
            phase: phase.to_string(),
            method: method.to_string(),
            status: status.to_string(),
            duration_ms: duration_ms.max(0),
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        let mut traces = self.conductor_traces.write().await;
        traces.push(event);
        if traces.len() > MAX_CONDUCTOR_TRACE_EVENTS {
            let drain_count = traces.len() - MAX_CONDUCTOR_TRACE_EVENTS;
            traces.drain(0..drain_count);
        }
    }

    async fn mcp_descriptors_for_workspace(&self, workspace_alias: &str) -> Vec<McpOverAcpDescriptor> {
        let caps = self.client_capabilities.read().await.clone();
        let supports_native = client_supports_native_mcp_over_acp(&caps);
        build_mcp_over_acp_descriptors(
            workspace_alias,
            DEFAULT_LOCAL_MCP_HTTP_ENDPOINT,
            supports_native,
        )
    }

    /// Forks an existing ACP session into a new isolated session ID while preserving
    /// `parent_session_id` and `forked_at` without mutating the parent session.
    pub async fn fork_acp_session(
        &self,
        parent_session_id: &str,
        title_override: Option<&str>,
    ) -> Result<AcpForkedSession, AcpRpcErrorDetail> {
        let started = Instant::now();
        let parent_id = parent_session_id.trim();
        if parent_id.is_empty() {
            return Err(AcpRpcErrorDetail {
                code: -32602,
                reason: "missing_parent_session_id".to_string(),
                message: "Parameter 'sessionId' (atau 'parentSessionId') wajib diisi.".to_string(),
            });
        }

        let parent_mem = self.sessions.read().await.get(parent_id).cloned();
        let (cwd_clean, workspace_alias, execution_mode, mem_history) = match parent_mem {
            Some(s) => (s.cwd_clean, s.workspace_alias, s.execution_mode, s.history),
            None => {
                let root = self.state.workspace_root.read().await.clone();
                let (cwd, alias) = self
                    .mount_or_resolve_cwd(&root.display().to_string())
                    .await
                    .map_err(|err| AcpRpcErrorDetail {
                        code: -32602,
                        reason: "invalid_cwd".to_string(),
                        message: err,
                    })?;
                let stored = self
                    .state
                    .chat_store
                    .list_sessions(&cwd)
                    .into_iter()
                    .find(|s| s.id == parent_id);
                match stored {
                    Some(chat) => (cwd, alias, "direct".to_string(), chat.messages),
                    None => {
                        self.record_conductor_trace(
                            parent_id,
                            None,
                            "session",
                            "session/fork",
                            "error",
                            started.elapsed().as_millis() as i64,
                        )
                        .await;
                        return Err(AcpRpcErrorDetail {
                            code: -32602,
                            reason: "parent_session_not_found".to_string(),
                            message: format!("Parent session '{parent_id}' tidak ditemukan."),
                        });
                    }
                }
            }
        };

        let stored_parent = self
            .state
            .chat_store
            .list_sessions(&cwd_clean)
            .into_iter()
            .find(|s| s.id == parent_id);

        let copied_history = match &stored_parent {
            Some(chat) if !chat.messages.is_empty() => chat.messages.clone(),
            _ => mem_history,
        };
        let copied_messages = copied_history.len();

        let mut new_session_id = format!("acp_{}", &AppState::generate_token()[..8]);
        if new_session_id == parent_id {
            new_session_id = format!("acp_{}", &AppState::generate_token()[..8]);
        }
        let forked_at = chrono::Utc::now().to_rfc3339();

        let forked_title = title_override
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or_else(|| stored_parent.as_ref().map(|c| format!("{} (fork)", c.title)))
            .unwrap_or_else(|| format!("Fork of {parent_id}"));

        let forked_chat = ChatSession {
            id: new_session_id.clone(),
            title: forked_title,
            created_at: forked_at.clone(),
            updated_at: forked_at.clone(),
            messages: copied_history.clone(),
        };
        let _ = self.state.chat_store.save_session(&cwd_clean, forked_chat);

        let forked_state = AcpSessionState {
            cwd_clean: cwd_clean.clone(),
            workspace_alias: workspace_alias.clone(),
            execution_mode: execution_mode.clone(),
            parent_session_id: Some(parent_id.to_string()),
            forked_at: Some(forked_at.clone()),
            history: copied_history,
        };
        self.sessions
            .write()
            .await
            .insert(new_session_id.clone(), forked_state);
        self.state
            .acp_bridge
            .set_current_session(&new_session_id)
            .await;

        self.record_conductor_trace(
            &new_session_id,
            Some(parent_id.to_string()),
            "session",
            "session/fork",
            "ok",
            started.elapsed().as_millis() as i64,
        )
        .await;

        Ok(AcpForkedSession {
            session_id: new_session_id,
            parent_session_id: parent_id.to_string(),
            forked_at,
            cwd_clean,
            workspace_alias,
            execution_mode,
            copied_messages,
        })
    }

    /// Resumes an active or checkpointed/persisted ACP session by `session_id`,
    /// returning a structured error when the session cannot be found.
    pub async fn resume_acp_session(
        &self,
        session_id: &str,
        cwd_override: Option<&str>,
    ) -> Result<AcpResumedSession, AcpRpcErrorDetail> {
        let started = Instant::now();
        let target_id = session_id.trim();
        if target_id.is_empty() {
            return Err(AcpRpcErrorDetail {
                code: -32602,
                reason: "missing_session_id".to_string(),
                message: "Parameter 'sessionId' wajib diisi.".to_string(),
            });
        }

        let in_mem = self.sessions.read().await.get(target_id).cloned();
        let (cwd_clean, workspace_alias) = if let Some(ref existing) = in_mem {
            (existing.cwd_clean.clone(), existing.workspace_alias.clone())
        } else {
            let raw_cwd = cwd_override.map(str::trim).unwrap_or("");
            if raw_cwd.is_empty() {
                let root = self.state.workspace_root.read().await.clone();
                self.mount_or_resolve_cwd(&root.display().to_string())
                    .await
                    .map_err(|err| AcpRpcErrorDetail {
                        code: -32602,
                        reason: "invalid_cwd".to_string(),
                        message: err,
                    })?
            } else {
                self.mount_or_resolve_cwd(raw_cwd)
                    .await
                    .map_err(|err| AcpRpcErrorDetail {
                        code: -32602,
                        reason: "invalid_cwd".to_string(),
                        message: format!("Invalid 'cwd': {err}"),
                    })?
            }
        };

        let stored = self
            .state
            .chat_store
            .list_sessions(&cwd_clean)
            .into_iter()
            .find(|s| s.id == target_id);

        if stored.is_none() && in_mem.is_none() {
            self.record_conductor_trace(
                target_id,
                None,
                "session",
                "session/resume",
                "error",
                started.elapsed().as_millis() as i64,
            )
            .await;
            return Err(AcpRpcErrorDetail {
                code: -32602,
                reason: "session_not_found".to_string(),
                message: format!("Session '{target_id}' tidak ditemukan untuk di-resume."),
            });
        }

        let messages = match &stored {
            Some(chat) if !chat.messages.is_empty() => chat.messages.clone(),
            _ => in_mem
                .as_ref()
                .map(|s| s.history.clone())
                .unwrap_or_default(),
        };
        let restored_messages = messages.len();

        for msg in &messages {
            if msg.role == "user" {
                self.emit_session_update(
                    target_id,
                    json!({
                        "sessionUpdate": "user_message_chunk",
                        "content": { "type": "text", "text": msg.content }
                    }),
                );
            } else {
                if let Some(thought) = msg.thought.as_ref().filter(|t| !t.is_empty()) {
                    self.emit_session_update(
                        target_id,
                        json!({
                            "sessionUpdate": "agent_thought_chunk",
                            "content": { "type": "text", "text": thought }
                        }),
                    );
                }
                if !msg.content.is_empty() {
                    self.emit_session_update(
                        target_id,
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": msg.content }
                        }),
                    );
                }
            }
        }

        let execution_mode = in_mem
            .as_ref()
            .map(|s| s.execution_mode.clone())
            .unwrap_or_else(|| "direct".to_string());
        let parent_session_id = in_mem.as_ref().and_then(|s| s.parent_session_id.clone());
        let forked_at = in_mem.as_ref().and_then(|s| s.forked_at.clone());

        self.sessions.write().await.insert(
            target_id.to_string(),
            AcpSessionState {
                cwd_clean: cwd_clean.clone(),
                workspace_alias: workspace_alias.clone(),
                execution_mode: execution_mode.clone(),
                parent_session_id: parent_session_id.clone(),
                forked_at: forked_at.clone(),
                history: messages,
            },
        );
        self.state.acp_bridge.set_current_session(target_id).await;

        self.record_conductor_trace(
            target_id,
            parent_session_id.clone(),
            "session",
            "session/resume",
            "ok",
            started.elapsed().as_millis() as i64,
        )
        .await;

        Ok(AcpResumedSession {
            session_id: target_id.to_string(),
            parent_session_id,
            forked_at,
            cwd_clean,
            workspace_alias,
            execution_mode,
            restored_messages,
        })
    }

    fn emit_session_update(&self, session_id: &str, update: Value) {
        self.emit(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": update
            }
        }));
    }

    pub async fn emit_stream_event(&self, evt: AcpStreamEvent) {
        match evt {
            AcpStreamEvent::ThoughtChunk { session_id, text } => {
                self.emit_session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": { "type": "text", "text": text }
                    }),
                );
            }
            AcpStreamEvent::MessageChunk { session_id, text } => {
                self.emit_session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": text }
                    }),
                );
            }
            AcpStreamEvent::ToolCallStart {
                session_id,
                call_id,
                title,
                kind,
                raw_input,
            } => {
                self.emit_session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "tool_call",
                        "toolCallId": call_id,
                        "title": title,
                        "kind": kind,
                        "status": "in_progress",
                        "rawInput": raw_input
                    }),
                );
            }
            AcpStreamEvent::ToolCallUpdate {
                session_id,
                call_id,
                status,
                text,
            } => {
                self.emit_session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": call_id,
                        "status": status,
                        "content": [{
                            "type": "content",
                            "content": { "type": "text", "text": text }
                        }]
                    }),
                );
            }
            AcpStreamEvent::PlanUpdate {
                session_id,
                entries,
            } => {
                let items: Vec<Value> = entries
                    .into_iter()
                    .map(|e| {
                        json!({
                            "content": e.content,
                            "priority": "medium",
                            "status": e.status
                        })
                    })
                    .collect();
                self.emit_session_update(
                    &session_id,
                    json!({
                        "sessionUpdate": "plan",
                        "entries": items
                    }),
                );
            }
        }
    }

    pub async fn forward_permission_request(&self, req: AcpPermissionRequest) {
        let req_id = self.next_outbound_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel::<Value>();
        {
            self.pending_client_requests.lock().await.insert(req_id, tx);
        }

        let call_id = req.info.request_id.clone();
        self.emit(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "session/request_permission",
            "params": {
                "sessionId": req.session_id,
                "toolCall": {
                    "toolCallId": call_id,
                    "title": format!("{} ({})", req.info.tool_name, req.info.summary),
                    "kind": "edit",
                    "status": "pending"
                },
                "options": [
                    { "optionId": "allow_once", "name": "Allow Once", "kind": "allow_once" },
                    { "optionId": "allow_always", "name": "Allow for Session", "kind": "allow_always" },
                    { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }
                ]
            }
        }));

        let pending_map = Arc::clone(&self.pending_client_requests);
        tokio::spawn(async move {
            let decision = match tokio::time::timeout(Duration::from_secs(120), rx).await {
                Ok(Ok(val)) => parse_permission_outcome(&val),
                _ => {
                    pending_map.lock().await.remove(&req_id);
                    ToolApprovalDecision::Deny
                }
            };
            let _ = req.reply_tx.send(decision);
        });
    }

    async fn mount_or_resolve_cwd(&self, raw_cwd: &str) -> Result<(String, String), String> {
        let (_, clean_cwd) = normalize_clean_path(Path::new(raw_cwd.trim()))?;
        let mut cfg_changed = false;
        let alias = {
            let mut cfg = self.state.config.write().await;
            if let Some(existing) = cfg.workspaces.iter_mut().find(|w| paths_equal(&w.path, &clean_cwd)) {
                if !existing.enabled {
                    existing.enabled = true;
                    cfg_changed = true;
                }
                existing.alias.clone()
            } else {
                let alias = ensure_unique_alias(
                    &default_alias_for_path(Path::new(&clean_cwd)),
                    &cfg.workspaces,
                    None,
                );
                let id = format!("ws-{}", &AppState::generate_token()[..8]);
                cfg.workspaces.push(WorkspaceProfile {
                    id,
                    alias: alias.clone(),
                    path: clean_cwd.clone(),
                    enabled: true,
                    guardrail_override: None,
                    allow_sensitive_override: None,
                    extra_sensitive_patterns: Vec::new(),
                    pinned: false,
                });
                cfg_changed = true;
                alias
            }
        };
        if cfg_changed {
            self.state.save_config_state().await;
        }
        Ok((clean_cwd, alias))
    }

    pub async fn handle_incoming_line(self: &Arc<Self>, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                self.emit_error(Value::Null, -32700, format!("Parse error: {e}"));
                return;
            }
        };

        let method_opt = msg.get("method").and_then(|v| v.as_str()).map(str::to_string);
        let id_opt = msg.get("id").cloned();

        // Response to an outbound server->client request (e.g. session/request_permission)
        if method_opt.is_none() {
            if let Some(id_num) = id_opt.as_ref().and_then(|v| v.as_u64()) {
                if let Some(tx) = self.pending_client_requests.lock().await.remove(&id_num) {
                    let _ = tx.send(msg);
                }
            }
            return;
        }

        let method = method_opt.unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        match method.as_str() {
            "initialize" => {
                let started = Instant::now();
                let (wire_ver, canonical_ver) =
                    negotiate_acp_protocol_version(params.get("protocolVersion"));
                *self.negotiated_protocol_version.write().await = canonical_ver;
                if let Some(caps) = params.get("clientCapabilities").cloned() {
                    *self.client_capabilities.write().await = caps;
                }
                self.record_conductor_trace(
                    "acp_conductor",
                    None,
                    "handshake",
                    "initialize",
                    "ok",
                    started.elapsed().as_millis() as i64,
                )
                .await;
                if let Some(rpc_id) = id_opt {
                    self.emit(json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "protocolVersion": wire_ver,
                            "agentCapabilities": {
                                "loadSession": true,
                                "sessionFork": true,
                                "sessionResume": true,
                                "mcpOverAcp": {
                                    "supported": true,
                                    "httpPolyfill": true
                                },
                                "promptCapabilities": {
                                    "image": true,
                                    "embeddedContext": true
                                }
                            },
                            "agentInfo": {
                                "name": "airlock",
                                "title": "Airlock Studio",
                                "version": "0.1.0"
                            }
                        }
                    }));
                }
            }
            "session/new" => {
                let started = Instant::now();
                let Some(rpc_id) = id_opt else { return };
                let cwd_raw = params.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
                let (cwd_clean, ws_alias) = match self.mount_or_resolve_cwd(cwd_raw).await {
                    Ok(pair) => pair,
                    Err(err) => {
                        self.emit_error(rpc_id, -32602, format!("Invalid 'cwd': {err}"));
                        return;
                    }
                };
                let session_id = format!("acp_{}", &AppState::generate_token()[..8]);
                self.sessions.write().await.insert(
                    session_id.clone(),
                    AcpSessionState {
                        cwd_clean,
                        workspace_alias: ws_alias.clone(),
                        execution_mode: "direct".to_string(),
                        parent_session_id: None,
                        forked_at: None,
                        history: Vec::new(),
                    },
                );
                self.state.acp_bridge.set_current_session(&session_id).await;
                let mcp_servers = self.mcp_descriptors_for_workspace(&ws_alias).await;
                self.record_conductor_trace(
                    &session_id,
                    None,
                    "session",
                    "session/new",
                    "ok",
                    started.elapsed().as_millis() as i64,
                )
                .await;
                self.emit(json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": {
                        "sessionId": session_id,
                        "modes": acp_modes_payload("direct"),
                        "mcpServers": mcp_servers
                    }
                }));
            }
            "session/fork" => {
                let Some(rpc_id) = id_opt else { return };
                let parent_id = params
                    .get("sessionId")
                    .or_else(|| params.get("parentSessionId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let title_override = params.get("title").and_then(|v| v.as_str());
                match self.fork_acp_session(parent_id, title_override).await {
                    Ok(forked) => {
                        let mcp_servers = self
                            .mcp_descriptors_for_workspace(&forked.workspace_alias)
                            .await;
                        self.emit(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "sessionId": forked.session_id,
                                "parentSessionId": forked.parent_session_id,
                                "forkedAt": forked.forked_at,
                                "copiedMessages": forked.copied_messages,
                                "modes": acp_modes_payload(&forked.execution_mode),
                                "mcpServers": mcp_servers
                            }
                        }));
                    }
                    Err(err) => {
                        self.emit_error_with_data(
                            rpc_id,
                            err.code,
                            err.message,
                            json!({
                                "reason": err.reason,
                                "parentSessionId": parent_id
                            }),
                        );
                    }
                }
            }
            "session/resume" => {
                let Some(rpc_id) = id_opt else { return };
                let session_id = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let cwd_override = params.get("cwd").and_then(|v| v.as_str());
                match self.resume_acp_session(session_id, cwd_override).await {
                    Ok(resumed) => {
                        let mcp_servers = self
                            .mcp_descriptors_for_workspace(&resumed.workspace_alias)
                            .await;
                        self.emit(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": {
                                "sessionId": resumed.session_id,
                                "resumed": true,
                                "parentSessionId": resumed.parent_session_id,
                                "forkedAt": resumed.forked_at,
                                "restoredMessages": resumed.restored_messages,
                                "modes": acp_modes_payload(&resumed.execution_mode),
                                "mcpServers": mcp_servers
                            }
                        }));
                    }
                    Err(err) => {
                        self.emit_error_with_data(
                            rpc_id,
                            err.code,
                            err.message,
                            json!({
                                "reason": err.reason,
                                "sessionId": session_id
                            }),
                        );
                    }
                }
            }
            "session/load" => {
                let Some(rpc_id) = id_opt else { return };
                let session_id = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if session_id.is_empty() {
                    self.emit_error(rpc_id, -32602, "Parameter 'sessionId' wajib diisi.");
                    return;
                }
                let cwd_raw = params.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
                let (cwd_clean, ws_alias) = if cwd_raw.trim().is_empty() {
                    let root = self.state.workspace_root.read().await.clone();
                    match self.mount_or_resolve_cwd(&root.display().to_string()).await {
                        Ok(pair) => pair,
                        Err(err) => {
                            self.emit_error(rpc_id, -32602, err);
                            return;
                        }
                    }
                } else {
                    match self.mount_or_resolve_cwd(cwd_raw).await {
                        Ok(pair) => pair,
                        Err(err) => {
                            self.emit_error(rpc_id, -32602, format!("Invalid 'cwd': {err}"));
                            return;
                        }
                    }
                };

                let stored = self
                    .state
                    .chat_store
                    .list_sessions(&cwd_clean)
                    .into_iter()
                    .find(|s| s.id == session_id);
                let in_mem_exists = self.sessions.read().await.contains_key(session_id);
                if stored.is_none() && !in_mem_exists {
                    self.emit_error(
                        rpc_id,
                        -32602,
                        format!("Session '{}' tidak ditemukan di ChatStore.", session_id),
                    );
                    return;
                }

                if let Some(chat) = stored {
                    for msg in chat.messages {
                        if msg.role == "user" {
                            self.emit_session_update(
                                session_id,
                                json!({
                                    "sessionUpdate": "user_message_chunk",
                                    "content": { "type": "text", "text": msg.content }
                                }),
                            );
                        } else {
                            if let Some(thought) = msg.thought.filter(|t| !t.is_empty()) {
                                self.emit_session_update(
                                    session_id,
                                    json!({
                                        "sessionUpdate": "agent_thought_chunk",
                                        "content": { "type": "text", "text": thought }
                                    }),
                                );
                            }
                            if !msg.content.is_empty() {
                                self.emit_session_update(
                                    session_id,
                                    json!({
                                        "sessionUpdate": "agent_message_chunk",
                                        "content": { "type": "text", "text": msg.content }
                                    }),
                                );
                            }
                        }
                    }
                }

                let (mode, parent_session_id, forked_at, existing_history) = self
                    .sessions
                    .read()
                    .await
                    .get(session_id)
                    .map(|s| {
                        (
                            s.execution_mode.clone(),
                            s.parent_session_id.clone(),
                            s.forked_at.clone(),
                            s.history.clone(),
                        )
                    })
                    .unwrap_or_else(|| ("direct".to_string(), None, None, Vec::new()));
                self.sessions.write().await.insert(
                    session_id.to_string(),
                    AcpSessionState {
                        cwd_clean,
                        workspace_alias: ws_alias,
                        execution_mode: mode.clone(),
                        parent_session_id,
                        forked_at,
                        history: existing_history,
                    },
                );
                self.state.acp_bridge.set_current_session(session_id).await;
                self.emit(json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": {
                        "modes": acp_modes_payload(&mode)
                    }
                }));
            }
            "session/set_mode" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let mode_id = params
                    .get("modeId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !matches!(mode_id, "direct" | "plan_first") {
                    if let Some(rpc_id) = id_opt {
                        self.emit_error(rpc_id, -32602, format!("Mode ACP tidak valid: '{mode_id}'"));
                    }
                    return;
                }
                let updated = {
                    let mut guard = self.sessions.write().await;
                    if let Some(sess) = guard.get_mut(session_id) {
                        sess.execution_mode = mode_id.to_string();
                        true
                    } else {
                        false
                    }
                };
                if !updated {
                    if let Some(rpc_id) = id_opt {
                        self.emit_error(rpc_id, -32602, format!("Session ACP '{session_id}' tidak ditemukan."));
                    }
                    return;
                }
                self.emit_session_update(
                    session_id,
                    json!({
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": mode_id
                    }),
                );
                if let Some(rpc_id) = id_opt {
                    self.emit(json!({ "jsonrpc": "2.0", "id": rpc_id, "result": {} }));
                }
            }
            "session/prompt" => {
                let Some(rpc_id) = id_opt else { return };
                let session_id = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let sess_opt = self.sessions.read().await.get(&session_id).cloned();
                let Some(sess) = sess_opt else {
                    self.emit_error(rpc_id, -32602, format!("Session ACP '{session_id}' tidak ditemukan."));
                    return;
                };
                let (prompt_text, attachments) =
                    parse_acp_prompt_blocks(params.get("prompt").and_then(|v| v.as_array()));
                if prompt_text.trim().is_empty() && attachments.is_empty() {
                    self.emit_error(rpc_id, -32602, "Prompt ACP tidak boleh kosong.");
                    return;
                }

                self.state.acp_bridge.set_current_session(&session_id).await;
                let this = Arc::clone(self);
                tokio::spawn(async move {
                    let res = run_agent_turn_with_options(
                        Arc::clone(&this.state),
                        prompt_text.clone(),
                        attachments,
                        Some(session_id.clone()),
                        Some(sess.execution_mode),
                        Some(sess.workspace_alias),
                    )
                    .await;

                    match res {
                        Ok(turn_resp) => {
                            this.persist_acp_turn(&sess.cwd_clean, &session_id, &prompt_text, &turn_resp.reply, turn_resp.cancelled);
                            let stop_reason = if turn_resp.cancelled {
                                "cancelled"
                            } else {
                                "end_turn"
                            };
                            this.emit(json!({
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": { "stopReason": stop_reason }
                            }));
                        }
                        Err(err) => {
                            this.emit_error(rpc_id, -32000, err);
                        }
                    }
                });
            }
            "session/cancel" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !session_id.is_empty() {
                    let _ = self.state.agent_manager.cancel_session_runs(session_id).await;
                }
                if let Some(rpc_id) = id_opt {
                    self.emit(json!({ "jsonrpc": "2.0", "id": rpc_id, "result": {} }));
                }
            }
            other => {
                if let Some(rpc_id) = id_opt {
                    self.emit_error(rpc_id, -32601, format!("Method ACP tidak dikenal: {other}"));
                }
            }
        }
    }

    fn persist_acp_turn(
        &self,
        cwd_clean: &str,
        session_id: &str,
        prompt_text: &str,
        reply_text: &str,
        cancelled: bool,
    ) {
        let mut session = self
            .state
            .chat_store
            .list_sessions(cwd_clean)
            .into_iter()
            .find(|s| s.id == session_id)
            .unwrap_or_else(|| ChatSession {
                id: session_id.to_string(),
                title: prompt_text.chars().take(60).collect(),
                created_at: AppState::now_timestamp(),
                updated_at: AppState::now_timestamp(),
                messages: Vec::new(),
            });
        let now = AppState::now_timestamp();
        session.messages.push(StoredChatMessage {
            role: "user".to_string(),
            content: prompt_text.to_string(),
            thought: None,
            steps: Vec::new(),
            usage: None,
            cancelled: false,
            timestamp: now.clone(),
        });
        session.messages.push(StoredChatMessage {
            role: "assistant".to_string(),
            content: reply_text.to_string(),
            thought: None,
            steps: Vec::new(),
            usage: None,
            cancelled,
            timestamp: now.clone(),
        });
        session.updated_at = now;
        let _ = self.state.chat_store.save_session(cwd_clean, session);
    }
}

fn acp_modes_payload(current_mode: &str) -> Value {
    json!({
        "currentModeId": current_mode,
        "availableModes": [
            {
                "id": "direct",
                "name": "Direct",
                "description": "Eksekusi agent langsung dengan guardrail aktif."
            },
            {
                "id": "plan_first",
                "name": "Plan First",
                "description": "Wajib membuat dan menyetujui implementation_plan sebelum edit."
            }
        ]
    })
}

fn parse_permission_outcome(resp: &Value) -> ToolApprovalDecision {
    let outcome = &resp["result"]["outcome"];
    if outcome["outcome"].as_str() == Some("cancelled") {
        return ToolApprovalDecision::Deny;
    }
    let opt = outcome["optionId"]
        .as_str()
        .or_else(|| resp["result"]["optionId"].as_str())
        .unwrap_or("");
    match opt {
        "allow_once" | "allow-once" => ToolApprovalDecision::ApproveOnce,
        "allow_always" | "allow-always" => ToolApprovalDecision::ApproveForSession,
        _ => ToolApprovalDecision::Deny,
    }
}

fn parse_acp_prompt_blocks(blocks_opt: Option<&Vec<Value>>) -> (String, Vec<AgentAttachment>) {
    let Some(blocks) = blocks_opt else {
        return (String::new(), Vec::new());
    };
    let mut text_parts = Vec::new();
    let mut attachments = Vec::new();

    for (idx, block) in blocks.iter().enumerate() {
        let kind = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "text" => {
                if let Some(txt) = block.get("text").and_then(|v| v.as_str()) {
                    if !txt.trim().is_empty() {
                        text_parts.push(txt.to_string());
                    }
                }
            }
            "resource" => {
                let res = &block["resource"];
                let uri = res.get("uri").and_then(|v| v.as_str()).unwrap_or("resource");
                if let Some(txt) = res.get("text").and_then(|v| v.as_str()) {
                    text_parts.push(format!("<resource uri=\"{uri}\">\n{txt}\n</resource>"));
                } else {
                    text_parts.push(format!("<resource uri=\"{uri}\" />"));
                }
            }
            "resource_link" => {
                let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("link");
                let uri = block.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                text_parts.push(format!("[Resource: {name} ({uri})]"));
            }
            "image" => {
                if let Some(data) = block.get("data").and_then(|v| v.as_str()) {
                    let mime = block
                        .get("mimeType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("image/png")
                        .to_string();
                    attachments.push(AgentAttachment {
                        kind: "image".to_string(),
                        name: format!("acp_image_{}.png", idx + 1),
                        workspace: None,
                        path: None,
                        mime_type: Some(mime),
                        data_base64: Some(data.to_string()),
                    });
                }
            }
            _ => {}
        }
    }

    (text_parts.join("\n\n"), attachments)
}

pub fn extract_plan_entries_from_markdown(md: &str) -> Vec<AcpPlanEntry> {
    let mut out = Vec::new();
    for raw in md.lines() {
        let trimmed = raw.trim();
        let (status, rest) = if let Some(r) = trimmed.strip_prefix("- [x] ").or_else(|| trimmed.strip_prefix("- [X] ")) {
            ("completed", r)
        } else if let Some(r) = trimmed.strip_prefix("- [/] ") {
            ("in_progress", r)
        } else if let Some(r) = trimmed.strip_prefix("- [ ] ") {
            ("pending", r)
        } else {
            continue;
        };
        let clean = rest.trim();
        if !clean.is_empty() {
            out.push(AcpPlanEntry {
                content: clean.chars().take(160).collect(),
                status: status.to_string(),
            });
            if out.len() >= 25 {
                break;
            }
        }
    }
    out
}

pub fn run_acp_server() -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[airlock --acp] Gagal inisialisasi Tokio runtime: {e}");
            return 1;
        }
    };

    rt.block_on(async move {
        let cfg_path = AppConfig::default_path();
        let auth_path = AppState::default_auth_file_path();
        let ws = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let state = Arc::new(AppState::new_persistent(ws, auth_path, cfg_path));

        let downstream = state.resolved_downstream_mcps().await;
        if !downstream.is_empty() {
            let ready = state.filter_ready_downstream_mcps(&downstream).await;
            if !ready.is_empty() {
                state.mcp_hub.refresh_all(&state.http_client, &ready).await;
            }
        }

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let writer_handle = tokio::task::spawn_blocking(move || {
            let stdout = std::io::stdout();
            while let Some(msg) = out_rx.blocking_recv() {
                if let Ok(line) = serde_json::to_string(&msg) {
                    let mut out = stdout.lock();
                    let _ = writeln!(out, "{line}");
                    let _ = out.flush();
                }
            }
        });

        let (evt_tx, mut evt_rx) = mpsc::unbounded_channel::<AcpStreamEvent>();
        let (perm_tx, mut perm_rx) = mpsc::unbounded_channel::<AcpPermissionRequest>();
        state.acp_bridge.attach(evt_tx, perm_tx).await;

        let handler = Arc::new(AcpSessionHandler::new(Arc::clone(&state), out_tx.clone()));
        let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            let locked = stdin.lock();
            for line_res in locked.lines() {
                match line_res {
                    Ok(line) => {
                        if line_tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        loop {
            tokio::select! {
                maybe_line = line_rx.recv() => {
                    match maybe_line {
                        Some(l) => {
                            handler.handle_incoming_line(&l).await;
                        }
                        None => break,
                    }
                }
                maybe_evt = evt_rx.recv() => {
                    if let Some(evt) = maybe_evt {
                        handler.emit_stream_event(evt).await;
                    }
                }
                maybe_perm = perm_rx.recv() => {
                    if let Some(req) = maybe_perm {
                        handler.forward_permission_request(req).await;
                    }
                }
            }
        }

        state.acp_bridge.detach().await;
        jobs::stop_all_jobs(&state).await;
        state.mcp_hub.shutdown_all().await;
        state.lsp_manager.shutdown_all().await;
        drop(out_tx);
        let _ = writer_handle.await;
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_acp_initialize_session_new_and_cancel_protocol() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_acp_protocol_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = Arc::new(AppState::new(temp_dir.clone()));
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let handler = Arc::new(AcpSessionHandler::new(Arc::clone(&state), out_tx));

        // 1. initialize
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": 1,
                        "clientCapabilities": { "fs": { "readTextFile": true }, "terminal": true }
                    }
                })
                .to_string(),
            )
            .await;

        let init_msg = out_rx.recv().await.expect("initialize reply");
        assert_eq!(init_msg["id"], 1);
        assert_eq!(init_msg["result"]["agentInfo"]["name"], "airlock");
        assert_eq!(init_msg["result"]["agentCapabilities"]["loadSession"], true);

        // 2. session/new with real cwd
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "session/new",
                    "params": { "cwd": temp_dir.to_string_lossy().to_string() }
                })
                .to_string(),
            )
            .await;

        let new_msg = out_rx.recv().await.expect("session/new reply");
        let session_id = new_msg["result"]["sessionId"]
            .as_str()
            .expect("sessionId present")
            .to_string();
        assert!(session_id.starts_with("acp_"));
        assert_eq!(new_msg["result"]["modes"]["currentModeId"], "direct");

        // 3. session/set_mode -> emits update + ok response
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "session/set_mode",
                    "params": { "sessionId": session_id, "modeId": "plan_first" }
                })
                .to_string(),
            )
            .await;
        let mode_update = out_rx.recv().await.expect("mode update notification");
        assert_eq!(mode_update["method"], "session/update");
        assert_eq!(mode_update["params"]["update"]["currentModeId"], "plan_first");
        let mode_ok = out_rx.recv().await.expect("set_mode reply");
        assert_eq!(mode_ok["id"], 3);

        // 4. session/cancel notification + parse error framing check (must be single-line NDJSON)
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/cancel",
                    "params": { "sessionId": session_id }
                })
                .to_string(),
            )
            .await;
        handler.handle_incoming_line("{invalid-json").await;
        let parse_err = out_rx.recv().await.expect("parse error");
        assert_eq!(parse_err["error"]["code"], -32700);

        let serialized_ndjson = serde_json::to_string(&init_msg).unwrap();
        assert!(!serialized_ndjson.contains('\n') && !serialized_ndjson.contains('\r'));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_acp_v2_negotiation_and_v1_fallback() {
        let temp_dir = std::env::temp_dir().join(format!(
            "airlock_acp_v2_neg_{}",
            AppState::generate_token()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let state = Arc::new(AppState::new(temp_dir.clone()));
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let handler = Arc::new(AcpSessionHandler::new(Arc::clone(&state), out_tx));

        // 1. ACP v2 client negotiation
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2.0",
                        "clientCapabilities": {
                            "mcpOverAcp": { "supported": true }
                        }
                    }
                })
                .to_string(),
            )
            .await;

        let v2_reply = out_rx.recv().await.expect("v2 initialize reply");
        assert_eq!(v2_reply["result"]["protocolVersion"], "2.0");
        assert_eq!(handler.negotiated_protocol_version().await, "2.0");
        let caps = &v2_reply["result"]["agentCapabilities"];
        assert_eq!(caps["loadSession"], true);
        assert_eq!(caps["sessionFork"], true);
        assert_eq!(caps["sessionResume"], true);
        assert_eq!(caps["mcpOverAcp"]["supported"], true);
        assert_eq!(caps["mcpOverAcp"]["httpPolyfill"], true);

        // 2. Unknown/unsupported version falls back cleanly to "1.0"
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 11,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "9.9",
                        "clientCapabilities": {}
                    }
                })
                .to_string(),
            )
            .await;

        let fallback_reply = out_rx.recv().await.expect("v1 fallback reply");
        assert_eq!(fallback_reply["result"]["protocolVersion"], "1.0");
        assert_eq!(handler.negotiated_protocol_version().await, "1.0");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_acp_session_fork_preserves_parent_isolation() {
        let temp_dir = std::env::temp_dir().join(format!(
            "airlock_acp_fork_{}",
            AppState::generate_token()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let auth_path = temp_dir.join("auth.json");
        let cfg_path = temp_dir.join("config.json");
        let state = Arc::new(AppState::new_persistent(
            temp_dir.clone(),
            auth_path,
            cfg_path,
        ));
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let handler = Arc::new(AcpSessionHandler::new(Arc::clone(&state), out_tx));

        // Create parent session via session/new
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "session/new",
                    "params": { "cwd": temp_dir.to_string_lossy().to_string() }
                })
                .to_string(),
            )
            .await;
        let new_reply = out_rx.recv().await.expect("session/new reply");
        let parent_id = new_reply["result"]["sessionId"]
            .as_str()
            .expect("parent sessionId")
            .to_string();

        // Persist a turn into the parent session
        let parent_state_before = handler
            .get_session_state(&parent_id)
            .await
            .expect("parent state");
        handler.persist_acp_turn(
            &parent_state_before.cwd_clean,
            &parent_id,
            "Explain Pillar 4",
            "ACP v2 Conductor ready.",
            false,
        );

        // Fork the parent session via JSON-RPC session/fork
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "session/fork",
                    "params": {
                        "sessionId": parent_id,
                        "title": "Experiment Branch"
                    }
                })
                .to_string(),
            )
            .await;
        let fork_reply = out_rx.recv().await.expect("session/fork reply");
        assert_eq!(fork_reply["id"], 2);
        let fork_id = fork_reply["result"]["sessionId"]
            .as_str()
            .expect("fork sessionId")
            .to_string();
        assert_ne!(fork_id, parent_id);
        assert_eq!(fork_reply["result"]["parentSessionId"], parent_id);
        assert!(fork_reply["result"]["forkedAt"]
            .as_str()
            .map(|s| !s.is_empty())
            .unwrap_or(false));
        assert_eq!(fork_reply["result"]["copiedMessages"], 2);

        // Mutate the forked session's execution mode and add a turn
        handler
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "session/set_mode",
                    "params": { "sessionId": fork_id, "modeId": "plan_first" }
                })
                .to_string(),
            )
            .await;
        let _ = out_rx.recv().await; // session/update
        let _ = out_rx.recv().await; // set_mode ok
        handler.persist_acp_turn(
            &parent_state_before.cwd_clean,
            &fork_id,
            "Only in fork",
            "Fork-only reply",
            false,
        );

        // Parent must remain completely untouched (mode still "direct", still 2 messages, no parent_session_id)
        let parent_after = handler
            .get_session_state(&parent_id)
            .await
            .expect("parent still present");
        let fork_after = handler
            .get_session_state(&fork_id)
            .await
            .expect("fork present");
        assert_eq!(parent_after.execution_mode, "direct");
        assert_eq!(parent_after.parent_session_id, None);
        assert_eq!(fork_after.execution_mode, "plan_first");
        assert_eq!(fork_after.parent_session_id.as_deref(), Some(parent_id.as_str()));
        assert!(fork_after.forked_at.is_some());

        let stored_sessions = state.chat_store.list_sessions(&parent_state_before.cwd_clean);
        let stored_parent = stored_sessions
            .iter()
            .find(|s| s.id == parent_id)
            .expect("stored parent");
        let stored_fork = stored_sessions
            .iter()
            .find(|s| s.id == fork_id)
            .expect("stored fork");
        assert_eq!(stored_parent.messages.len(), 2);
        assert_eq!(stored_fork.messages.len(), 4);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_acp_session_resume_restores_checkpoint_and_errors_on_missing() {
        let temp_dir = std::env::temp_dir().join(format!(
            "airlock_acp_resume_{}",
            AppState::generate_token()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let auth_path = temp_dir.join("auth.json");
        let cfg_path = temp_dir.join("config.json");
        let state = Arc::new(AppState::new_persistent(
            temp_dir.clone(),
            auth_path,
            cfg_path,
        ));

        // Handler 1 creates and persists a session
        let (tx1, mut rx1) = mpsc::unbounded_channel::<Value>();
        let handler1 = Arc::new(AcpSessionHandler::new(Arc::clone(&state), tx1));
        handler1
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "session/new",
                    "params": { "cwd": temp_dir.to_string_lossy().to_string() }
                })
                .to_string(),
            )
            .await;
        let new_reply = rx1.recv().await.expect("session/new");
        let saved_id = new_reply["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let saved_cwd = handler1
            .get_session_state(&saved_id)
            .await
            .unwrap()
            .cwd_clean;
        handler1.persist_acp_turn(&saved_cwd, &saved_id, "Checkpoint Q", "Checkpoint A", false);

        // Fresh Handler 2 (empty in-memory sessions) resumes from ChatStore checkpoint
        let (tx2, mut rx2) = mpsc::unbounded_channel::<Value>();
        let handler2 = Arc::new(AcpSessionHandler::new(Arc::clone(&state), tx2));
        handler2
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 20,
                    "method": "session/resume",
                    "params": {
                        "sessionId": saved_id,
                        "cwd": temp_dir.to_string_lossy().to_string()
                    }
                })
                .to_string(),
            )
            .await;

        // Replay notifications: user_message_chunk + agent_message_chunk, then RPC reply
        let replay_user = rx2.recv().await.expect("user replay");
        assert_eq!(replay_user["method"], "session/update");
        assert_eq!(
            replay_user["params"]["update"]["sessionUpdate"],
            "user_message_chunk"
        );
        let replay_agent = rx2.recv().await.expect("agent replay");
        assert_eq!(
            replay_agent["params"]["update"]["sessionUpdate"],
            "agent_message_chunk"
        );
        let resume_reply = rx2.recv().await.expect("resume reply");
        assert_eq!(resume_reply["id"], 20);
        assert_eq!(resume_reply["result"]["resumed"], true);
        assert_eq!(resume_reply["result"]["sessionId"], saved_id);
        assert_eq!(resume_reply["result"]["restoredMessages"], 2);
        assert!(handler2.get_session_state(&saved_id).await.is_some());

        // Resuming an unknown session ID must return a structured JSON-RPC error
        handler2
            .handle_incoming_line(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 21,
                    "method": "session/resume",
                    "params": {
                        "sessionId": "acp_nonexistent_999",
                        "cwd": temp_dir.to_string_lossy().to_string()
                    }
                })
                .to_string(),
            )
            .await;
        let err_reply = rx2.recv().await.expect("missing session error");
        assert_eq!(err_reply["id"], 21);
        assert_eq!(err_reply["error"]["code"], -32602);
        assert_eq!(err_reply["error"]["data"]["reason"], "session_not_found");
        assert_eq!(
            err_reply["error"]["data"]["sessionId"],
            "acp_nonexistent_999"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_build_mcp_over_acp_descriptors_native_vs_http_polyfill() {
        let native = build_mcp_over_acp_descriptors(
            "@tauri-mcp-hub",
            "http://127.0.0.1:38450/mcp/",
            true,
        );
        assert_eq!(native.len(), 1);
        assert_eq!(native[0].name, "airlock-tauri-mcp-hub");
        assert_eq!(native[0].workspace_alias, "@tauri-mcp-hub");
        assert_eq!(native[0].transport, "mcp-over-acp");
        assert_eq!(native[0].endpoint, "acp://mcp/tauri-mcp-hub");
        assert!(native[0].native);
        assert!(!native[0].polyfill);
        assert_eq!(native[0].protocol_version, ACP_PROTOCOL_V2);

        let polyfill = build_mcp_over_acp_descriptors(
            "tauri-mcp-hub",
            "http://127.0.0.1:38450/mcp/",
            false,
        );
        assert_eq!(polyfill.len(), 1);
        assert_eq!(polyfill[0].transport, "http-polyfill");
        assert_eq!(polyfill[0].endpoint, "http://127.0.0.1:38450/mcp");
        assert!(!polyfill[0].native);
        assert!(polyfill[0].polyfill);
        assert_eq!(polyfill[0].protocol_version, ACP_PROTOCOL_V1);
    }

    #[test]
    fn test_acp_conductor_trace_event_to_trace_span_record() {
        let evt = AcpConductorTraceEvent {
            id: "acp_tr_001".to_string(),
            session_id: "acp_child123".to_string(),
            parent_session_id: Some("acp_root000".to_string()),
            phase: "session".to_string(),
            method: "session/fork".to_string(),
            status: "completed".to_string(),
            duration_ms: 42,
            created_at: "2026-12-05T14:00:00Z".to_string(),
        };

        let span = evt.to_trace_span_record("ws_tauri");
        assert_eq!(span.id, "acp_tr_001");
        assert_eq!(span.session_id, "acp_child123");
        assert_eq!(span.workspace_id, "ws_tauri");
        assert_eq!(span.parent_span_id.as_deref(), Some("acp_root000"));
        assert_eq!(span.tool_name, "acp:session:session/fork");
        assert_eq!(span.status, "ok");
        assert_eq!(span.duration_ms, 42);
        assert_eq!(span.tokens_est, 0);
        assert_eq!(span.created_at, "2026-12-05T14:00:00Z");

        let blocked_evt = AcpConductorTraceEvent {
            status: "cancelled".to_string(),
            duration_ms: -5,
            ..evt
        };
        let via_from: TraceSpanRecord = blocked_evt.into();
        assert_eq!(via_from.workspace_id, "acp");
        assert_eq!(via_from.status, "blocked");
        assert_eq!(via_from.duration_ms, 0);
    }
}
