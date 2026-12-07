use crate::agent_manager::RunContext;
use crate::local_agent::{GeminiModelInfo, TokenUsage, ToolStepTrace};
use crate::process_util::{
    configure_child_process_group, terminate_and_reap_child, ChildTreeGuard,
};
use crate::providers::{
    build_attachment_text_context, emit_stream_chunk, emit_stream_step, emit_stream_thought,
    load_watchdog_settings, AgentAttachment, ProviderTurnOutcome,
};
use crate::security::ansi_regex;
use crate::state::{AppState, PendingToolApproval, ToolApprovalDecision};
use crate::tauri_compat::{AppHandle, Emitter, Manager};
use crate::tools::normalize_guardrail_mode;
use crate::workspace::{clean_path_string, paths_equal, resolve_workspace};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, watch, Mutex, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct AgyStatusSummary {
    pub installed: bool,
    pub binary_path: Option<String>,
    pub version: Option<String>,
    pub usage_text: Option<String>,
    pub airlock_mcp_registered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgyPrintOptions {
    pub binary_path: Option<String>,
    pub cwd: PathBuf,
    pub prompt: String,
    pub model: String,
    pub effort: String,
    pub guardrail_mode: String,
    pub sandbox: bool,
    pub timeout_secs: u64,
    pub json_schema: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgyPrintResult {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub reply: String,
    pub stderr: String,
    pub tool_steps: Vec<String>,
    pub conversation_id: Option<String>,
    pub quota_limited: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpSessionUpdateKind {
    ThoughtDelta(String),
    MessageDelta(String),
    ToolCallStart {
        call_id: String,
        title: String,
        kind: String,
    },
    ToolCallUpdate {
        call_id: String,
        status: String,
        title: Option<String>,
        text: Option<String>,
    },
    PlanUpdate(Vec<String>),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyStreamEvent {
    TextDelta(String),
    FinalResult {
        text: String,
        conversation_id: Option<String>,
        is_error: bool,
    },
    ToolActivity(String),
    ErrorMessage(String),
    Ignore,
}

pub fn resolve_agy_binary(custom_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }

    let exe_name = if cfg!(target_os = "windows") {
        "agy.exe"
    } else {
        "agy"
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(local_app_data)
                .join("agy")
                .join("bin")
                .join("agy.exe");
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(user_profile) = std::env::var_os("USERPROFILE") {
            let p = PathBuf::from(user_profile)
                .join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join("agy.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let p = PathBuf::from(home).join(".local").join("bin").join("agy");
            if p.is_file() {
                return Some(p);
            }
        }
        for sys_dir in ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"] {
            let p = PathBuf::from(sys_dir).join("agy");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

fn configure_agy_base_cmd(bin: &Path, cwd: Option<&Path>) -> Command {
    let mut cmd = Command::new(bin);
    if let Some(dir) = cwd {
        cmd.current_dir(clean_path_string(dir));
    }
    cmd.env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("CI", "true")
        .env("GIT_TERMINAL_PROMPT", "0");
    configure_child_process_group(&mut cmd);
    cmd
}

async fn run_agy_oneshot(
    bin: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    timeout_secs: u64,
) -> Result<(i32, String, String), String> {
    let mut cmd = configure_agy_base_cmd(bin, cwd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan agy {:?}: {e}", args))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).to_string()
    });

    let wait_res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;
    let status = match wait_res {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            terminate_and_reap_child(&mut child).await;
            let _ = out_task.abort();
            let _ = err_task.abort();
            return Err(format!("Gagal menunggu proses agy: {e}"));
        }
        Err(_) => {
            terminate_and_reap_child(&mut child).await;
            let _ = out_task.abort();
            let _ = err_task.abort();
            return Err(format!(
                "Perintah agy {:?} melebihi batas waktu ({timeout_secs}s). Pastikan Anda sudah login via terminal (`agy`).",
                args
            ));
        }
    };

    let stdout_raw = out_task.await.unwrap_or_default();
    let stderr_raw = err_task.await.unwrap_or_default();
    let re = ansi_regex();
    let stdout = re.replace_all(&stdout_raw, "").trim().to_string();
    let stderr = re.replace_all(&stderr_raw, "").trim().to_string();

    Ok((status.code().unwrap_or(-1), stdout, stderr))
}

pub async fn probe_agy_status(custom_path: Option<&str>, include_usage: bool) -> AgyStatusSummary {
    let Some(bin) = resolve_agy_binary(custom_path) else {
        return AgyStatusSummary {
            installed: false,
            binary_path: None,
            version: None,
            usage_text: None,
            airlock_mcp_registered: false,
            error: Some(
                "Binary `agy` tidak ditemukan di PATH maupun lokasi instalasi default.".to_string(),
            ),
        };
    };

    let bin_str = clean_path_string(&bin);
    let mut errors = Vec::new();

    let version = match run_agy_oneshot(&bin, &["--version"], None, 5).await {
        Ok((0, out, _)) if !out.is_empty() => Some(out.lines().next().unwrap_or(&out).trim().to_string()),
        Ok((_, out, err)) => {
            let msg = if !err.is_empty() { err } else { out };
            if !msg.is_empty() {
                errors.push(msg);
            }
            None
        }
        Err(e) => {
            errors.push(e);
            None
        }
    };

    let airlock_mcp_registered = match run_agy_oneshot(&bin, &["mcp", "list"], None, 8).await {
        Ok((0, out, _)) => out.lines().any(|line| {
            let low = line.trim().to_ascii_lowercase();
            low.starts_with("airlock ")
                || low.starts_with("airlock\t")
                || low == "airlock"
                || low.contains("smart-tauri-hub")
        }),
        _ => false,
    };

    let usage_text = if include_usage {
        match run_agy_oneshot(&bin, &["usage"], None, 15).await {
            Ok((0, out, err)) => {
                if !out.is_empty() {
                    Some(out)
                } else if !err.is_empty() {
                    Some(err)
                } else {
                    Some("Tidak ada output usage.".to_string())
                }
            }
            Ok((_, out, err)) => {
                let msg = if !err.is_empty() { err } else { out };
                errors.push(msg.clone());
                Some(msg)
            }
            Err(e) => {
                errors.push(e.clone());
                Some(e)
            }
        }
    } else {
        None
    };

    AgyStatusSummary {
        installed: true,
        binary_path: Some(bin_str),
        version,
        usage_text,
        airlock_mcp_registered,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join(" | "))
        },
    }
}

pub fn parse_agy_models_output(raw: &str) -> Vec<GeminiModelInfo> {
    let re = ansi_regex();
    let cleaned = re.replace_all(raw, "");
    let mut models = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for line in cleaned.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let low = t.to_ascii_lowercase();
        if low.starts_with("fetching")
            || low.starts_with("error:")
            || low.starts_with("available models")
            || low.starts_with("model") && low.contains("description")
            || t.chars().all(|c| c == '-' || c == '=' || c == '─' || c == ' ')
        {
            continue;
        }

        let cleaned_line = t.trim_start_matches(|c: char| c == '-' || c == '*' || c == '•' || c.is_whitespace());
        if cleaned_line.is_empty() {
            continue;
        }

        let (id, desc) = if let Some((left, right)) = cleaned_line.split_once("  ") {
            (left.trim(), right.trim())
        } else if let Some((left, right)) = cleaned_line.split_once('\t') {
            (left.trim(), right.trim())
        } else if let Some((left, right)) = cleaned_line.split_once(" - ") {
            (left.trim(), right.trim())
        } else {
            (cleaned_line.split_whitespace().next().unwrap_or(""), "")
        };

        let id_clean = id.trim_matches(|c| c == '`' || c == '"' || c == '\'').trim();
        if id_clean.is_empty() || id_clean.contains(':') {
            continue;
        }
        if seen.insert(id_clean.to_ascii_lowercase()) {
            models.push(GeminiModelInfo {
                id: id_clean.to_string(),
                display_name: if desc.is_empty() {
                    id_clean.to_string()
                } else {
                    format!("{id_clean} — {desc}")
                },
                description: desc.to_string(),
                input_token_limit: 0,
            });
        }
    }

    models
}

pub async fn fetch_agy_models(custom_path: Option<&str>) -> Result<Vec<GeminiModelInfo>, String> {
    let bin = resolve_agy_binary(custom_path).ok_or_else(|| {
        "Binary `agy` tidak ditemukan. Install Antigravity CLI atau atur path binary-nya.".to_string()
    })?;
    let (code, stdout, stderr) = run_agy_oneshot(&bin, &["models"], None, 15).await?;
    if code != 0 {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if msg.is_empty() {
            format!("`agy models` gagal dengan exit code {code}.")
        } else {
            msg
        });
    }
    let models = parse_agy_models_output(&stdout);
    if models.is_empty() {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if msg.is_empty() {
            "Tidak ada model yang dikembalikan oleh `agy models`.".to_string()
        } else {
            msg
        });
    }
    Ok(models)
}

pub async fn register_airlock_mcp_in_agy(
    state: &AppState,
    custom_path: Option<&str>,
) -> Result<String, String> {
    let bin = resolve_agy_binary(custom_path).ok_or_else(|| {
        "Binary `agy` tidak ditemukan di PATH maupun lokasi default.".to_string()
    })?;

    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Gagal mendeteksi executable Airlock saat ini: {e}"))?;
    let exe_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (code, stdout, stderr) = if exe_name.contains("airlock_headless") || exe_name.contains("airlock-headless") {
        let port = state.server_port.load(Ordering::SeqCst);
        let token = state.auth_token.read().await.clone();
        let url = format!("http://127.0.0.1:{port}/mcp/{token}");
        run_agy_oneshot(&bin, &["mcp", "add", "--type", "http", "airlock", &url], None, 12).await?
    } else {
        let exe_clean = clean_path_string(&exe_path);
        run_agy_oneshot(
            &bin,
            &["mcp", "add", "--type", "stdio", "airlock", "--", &exe_clean, "--stdio"],
            None,
            12,
        )
        .await?
    };

    if code != 0 {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("`agy mcp add` gagal (exit {code}): {detail}"));
    }

    Ok(if stdout.is_empty() {
        "Airlock berhasil didaftarkan sebagai MCP server 'airlock' di Antigravity CLI.".to_string()
    } else {
        stdout
    })
}

pub fn parse_acp_session_update(params: &Value) -> AcpSessionUpdateKind {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match kind {
        "agent_thought_chunk" => {
            let text = update
                .pointer("/content/text")
                .and_then(|v| v.as_str())
                .or_else(|| update.get("text").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            AcpSessionUpdateKind::ThoughtDelta(text)
        }
        "agent_message_chunk" => {
            let text = update
                .pointer("/content/text")
                .and_then(|v| v.as_str())
                .or_else(|| update.get("text").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            AcpSessionUpdateKind::MessageDelta(text)
        }
        "tool_call" => {
            let call_id = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = update
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let tool_kind = update
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("other")
                .to_string();
            AcpSessionUpdateKind::ToolCallStart {
                call_id,
                title,
                kind: tool_kind,
            }
        }
        "tool_call_update" => {
            let call_id = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let status = update
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("in_progress")
                .to_string();
            let title = update
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let text = update
                .get("content")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    let parts: Vec<String> = arr
                        .iter()
                        .filter_map(|item| {
                            item.pointer("/content/text")
                                .and_then(|v| v.as_str())
                                .or_else(|| item.get("text").and_then(|v| v.as_str()))
                                .map(str::to_string)
                        })
                        .collect();
                    if parts.is_empty() {
                        None
                    } else {
                        Some(parts.join("\n"))
                    }
                });
            AcpSessionUpdateKind::ToolCallUpdate {
                call_id,
                status,
                title,
                text,
            }
        }
        "plan" => {
            let entries = update
                .get("entries")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| e.get("content").and_then(|v| v.as_str()).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            AcpSessionUpdateKind::PlanUpdate(entries)
        }
        _ => AcpSessionUpdateKind::Other,
    }
}

pub fn classify_acp_tool_is_read_only(kind: &str, title: &str) -> bool {
    let k = kind.trim().to_ascii_lowercase();
    if matches!(k.as_str(), "read" | "search" | "think" | "fetch") {
        return true;
    }
    if matches!(k.as_str(), "edit" | "delete" | "execute" | "move") {
        return false;
    }
    let t = title.trim().to_ascii_lowercase();
    if t.starts_with("read")
        || t.starts_with("search")
        || t.starts_with("list")
        || t.starts_with("grep")
        || t.starts_with("find")
        || t.starts_with("inspect")
        || t.starts_with("view")
    {
        return true;
    }
    false
}

pub fn select_acp_permission_option(
    options: &[Value],
    decision: ToolApprovalDecision,
) -> Option<String> {
    let wanted_kinds: &[&str] = match decision {
        ToolApprovalDecision::ApproveOnce => &["allow_once", "allow_always", "allow"],
        ToolApprovalDecision::ApproveForSession => &["allow_always", "allow_once", "allow"],
        ToolApprovalDecision::Deny => &["reject_once", "reject_always", "reject", "deny"],
    };

    for wk in wanted_kinds {
        if let Some(opt) = options.iter().find(|o| {
            o.get("kind")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(wk))
                .unwrap_or(false)
                || o.get("optionId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case(wk))
                    .unwrap_or(false)
        }) {
            if let Some(id) = opt.get("optionId").and_then(|v| v.as_str()) {
                return Some(id.to_string());
            }
        }
    }

    match decision {
        ToolApprovalDecision::Deny => Some("reject_once".to_string()),
        ToolApprovalDecision::ApproveForSession => Some("allow_always".to_string()),
        ToolApprovalDecision::ApproveOnce => Some("allow_once".to_string()),
    }
}

struct AgyAcpWorker {
    child: Child,
    stdin: ChildStdin,
    stdout_lines: tokio::io::Lines<BufReader<ChildStdout>>,
    acp_session_id: String,
    workspace_clean_path: String,
    sandbox: bool,
    model_applied: String,
    mode_applied: String,
    next_rpc_id: AtomicU64,
}

impl AgyAcpWorker {
    async fn send_json(&mut self, val: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(val)
            .map_err(|e| format!("Gagal serialisasi pesan ACP JSON-RPC: {e}"))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("Gagal menulis ke stdin `agy acp`: {e}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| format!("Gagal flush stdin `agy acp`: {e}"))?;
        Ok(())
    }

    async fn read_rpc_response(&mut self, target_id: u64, timeout_secs: u64) -> Result<Value, String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            let line_opt = tokio::time::timeout_at(deadline, self.stdout_lines.next_line())
                .await
                .map_err(|_| format!("Timeout ({timeout_secs}s) menunggu respons `agy acp` (id={target_id})."))?
                .map_err(|e| format!("Gagal membaca stdout `agy acp`: {e}"))?;
            let Some(line) = line_opt else {
                return Err("Proses `agy acp` berhenti tak terduga (EOF).".to_string());
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if msg.get("id").and_then(|v| v.as_u64()) == Some(target_id)
                && msg.get("method").is_none()
            {
                return Ok(msg);
            }
        }
    }

    async fn terminate(&mut self) {
        terminate_and_reap_child(&mut self.child).await;
    }
}

pub struct AgyAcpClientManager {
    workers: RwLock<HashMap<String, Arc<Mutex<AgyAcpWorker>>>>,
}

impl Default for AgyAcpClientManager {
    fn default() -> Self {
        Self {
            workers: RwLock::new(HashMap::new()),
        }
    }
}

impl AgyAcpClientManager {
    pub async fn reset_session(&self, session_id: Option<&str>) {
        let removed = {
            let mut guard = self.workers.write().await;
            if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
                guard.remove(sid).into_iter().collect::<Vec<_>>()
            } else {
                guard.drain().map(|(_, v)| v).collect::<Vec<_>>()
            }
        };
        for worker_arc in removed {
            let mut w = worker_arc.lock().await;
            w.terminate().await;
        }
    }

    pub async fn shutdown_all(&self) {
        self.reset_session(None).await;
    }

    async fn get_or_spawn_worker(
        &self,
        session_id: &str,
        bin: &Path,
        clean_ws_path: &str,
        sandbox: bool,
    ) -> Result<Arc<Mutex<AgyAcpWorker>>, String> {
        let existing = { self.workers.read().await.get(session_id).cloned() };
        if let Some(worker_arc) = existing {
            let mut need_respawn = false;
            {
                let mut w = worker_arc.lock().await;
                let exited = matches!(w.child.try_wait(), Ok(Some(_)) | Err(_));
                if exited
                    || !paths_equal(&w.workspace_clean_path, clean_ws_path)
                    || w.sandbox != sandbox
                {
                    need_respawn = true;
                    w.terminate().await;
                }
            }
            if !need_respawn {
                return Ok(worker_arc);
            }
            self.workers.write().await.remove(session_id);
        }

        let mut cmd = configure_agy_base_cmd(bin, Some(Path::new(clean_ws_path)));
        cmd.arg("acp").arg("--stdio");
        if sandbox {
            cmd.arg("--sandbox");
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Gagal menjalankan `agy acp --stdio`: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Gagal membuka stdin `agy acp`.".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Gagal membuka stdout `agy acp`.".to_string())?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr).lines();
                while let Ok(Some(_)) = reader.next_line().await {}
            });
        }

        let mut worker = AgyAcpWorker {
            child,
            stdin,
            stdout_lines: BufReader::new(stdout).lines(),
            acp_session_id: String::new(),
            workspace_clean_path: clean_ws_path.to_string(),
            sandbox,
            model_applied: String::new(),
            mode_applied: String::new(),
            next_rpc_id: AtomicU64::new(1),
        };

        let init_id = worker.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "airlock",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        });
        if let Err(e) = worker.send_json(&init_req).await {
            worker.terminate().await;
            return Err(e);
        }
        let init_resp = match worker.read_rpc_response(init_id, 20).await {
            Ok(v) => v,
            Err(e) => {
                worker.terminate().await;
                return Err(e);
            }
        };
        if let Some(err) = init_resp.get("error") {
            worker.terminate().await;
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Handshake `initialize` ditolak oleh `agy acp`.");
            return Err(msg.to_string());
        }

        let sess_id = worker.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let new_sess_req = json!({
            "jsonrpc": "2.0",
            "id": sess_id,
            "method": "session/new",
            "params": {
                "cwd": clean_ws_path,
                "mcpServers": []
            }
        });
        if let Err(e) = worker.send_json(&new_sess_req).await {
            worker.terminate().await;
            return Err(e);
        }
        let sess_resp = match worker.read_rpc_response(sess_id, 20).await {
            Ok(v) => v,
            Err(e) => {
                worker.terminate().await;
                return Err(e);
            }
        };
        if let Some(err) = sess_resp.get("error") {
            worker.terminate().await;
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Gagal membuat sesi `agy acp`. Pastikan Anda sudah login via `agy`.");
            return Err(msg.to_string());
        }

        let acp_sid = sess_resp
            .pointer("/result/sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if acp_sid.is_empty() {
            worker.terminate().await;
            return Err("`agy acp session/new` tidak mengembalikan sessionId.".to_string());
        }
        worker.acp_session_id = acp_sid;

        let arc = Arc::new(Mutex::new(worker));
        self.workers
            .write()
            .await
            .insert(session_id.to_string(), Arc::clone(&arc));
        Ok(arc)
    }
}

async fn resolve_acp_permission(
    state: &AppState,
    run_ctx: &RunContext,
    ws_alias: &str,
    effective_guardrail: &str,
    params: &Value,
) -> String {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let tool_title = tool_call
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Antigravity Tool");
    let tool_kind = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("other");
    let options = params
        .get("options")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let is_ro = classify_acp_tool_is_read_only(tool_kind, tool_title);
    let norm_mode = normalize_guardrail_mode(effective_guardrail);

    if norm_mode == "read_only" && !is_ro {
        return select_acp_permission_option(options, ToolApprovalDecision::Deny)
            .unwrap_or_else(|| "reject_once".to_string());
    }

    if norm_mode == "autonomous" || is_ro {
        return select_acp_permission_option(options, ToolApprovalDecision::ApproveOnce)
            .unwrap_or_else(|| "allow_once".to_string());
    }

    // safe_edit + mutating tool: bridge through Airlock HITL approval popup & remote webhook
    let session_key = format!("agy::{}::{}", run_ctx.workspace_id, tool_kind);
    if state
        .session_approved_tools
        .read()
        .await
        .contains(&session_key)
    {
        return select_acp_permission_option(options, ToolApprovalDecision::ApproveOnce)
            .unwrap_or_else(|| "allow_once".to_string());
    }

    let request_id = format!("hitl_{}", AppState::generate_token());
    let args_preview: String = serde_json::to_string_pretty(tool_call)
        .unwrap_or_else(|_| "{}".to_string())
        .chars()
        .take(1200)
        .collect();
    let info = PendingToolApproval {
        request_id: request_id.clone(),
        source: "Antigravity (agy acp)".to_string(),
        tool_name: format!("agy:{tool_kind}"),
        summary: format!(
            "Antigravity ingin menjalankan '{tool_title}' [workspace: @{ws_alias}] dalam mode Safe-Edit."
        ),
        args_preview,
        created_at: AppState::now_timestamp(),
    };

    let (tx, rx) = oneshot::channel::<ToolApprovalDecision>();
    {
        state
            .pending_tool_approvals
            .write()
            .await
            .insert(request_id.clone(), (info.clone(), tx));
    }

    if let Some(app) = state.app_handle.read().await.clone() {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
        }
        let _ = app.emit("tool-approval-request", &info);
    }
    crate::approval_channel::notify_tool_approval_requested(state, &info).await;

    state
        .agent_manager
        .notify_run_status(
            &run_ctx.run_id,
            crate::agent_manager::AgentRunStatus::AwaitingApproval,
            format!("Menunggu persetujuan HITL untuk '{tool_title}'"),
            Some(format!("Pending HITL '{request_id}' on Airlock UI")),
        )
        .await;

    let decision = match tokio::time::timeout(Duration::from_secs(90), rx).await {
        Ok(Ok(d)) => d,
        _ => ToolApprovalDecision::Deny,
    };

    state
        .agent_manager
        .notify_run_status(
            &run_ctx.run_id,
            crate::agent_manager::AgentRunStatus::Running,
            format!("Melanjutkan setelah konfirmasi '{tool_title}'"),
            None,
        )
        .await;

    {
        state.pending_tool_approvals.write().await.remove(&request_id);
    }
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("tool-approval-resolved", &request_id);
    }

    if decision == ToolApprovalDecision::ApproveForSession {
        state
            .session_approved_tools
            .write()
            .await
            .insert(session_key);
    }

    select_acp_permission_option(options, decision).unwrap_or_else(|| "reject_once".to_string())
}

pub async fn run_agy_acp_turn(
    state: Arc<AppState>,
    prompt: String,
    attachments: Vec<AgentAttachment>,
    app_handle: Option<AppHandle>,
    mut cancel_rx: watch::Receiver<bool>,
    root_path: &Path,
    run_ctx: RunContext,
) -> Result<ProviderTurnOutcome, String> {
    let (custom_bin, cfg_model, cfg_sandbox) = {
        let cfg = state.config.read().await;
        (
            cfg.agy_binary_path.clone(),
            cfg.agy_model.clone(),
            cfg.agy_sandbox,
        )
    };
    let bin = resolve_agy_binary(Some(&custom_bin)).ok_or_else(|| {
        "Binary `agy` tidak ditemukan. Install Antigravity CLI atau atur path binary di panel Antigravity.".to_string()
    })?;

    let ws = resolve_workspace(&state, Some(&run_ctx.workspace_alias), None).await?;
    let clean_ws = clean_path_string(root_path);
    let watchdog = load_watchdog_settings(&state).await;

    emit_stream_step(&app_handle, &state, &run_ctx, 0, watchdog.max_steps, "Menghubungkan ke Antigravity ACP...").await;

    let worker_arc = state
        .agy_acp
        .get_or_spawn_worker(&run_ctx.session_id, &bin, &clean_ws, cfg_sandbox)
        .await?;

    let mut worker = worker_arc.lock().await;

    let target_mode = if run_ctx.execution_mode == "plan_first" {
        "plan"
    } else if ws.effective_guardrail == "read_only" {
        "plan"
    } else {
        "auto"
    };
    if worker.mode_applied != target_mode {
        let mode_req_id = worker.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let mode_req = json!({
            "jsonrpc": "2.0",
            "id": mode_req_id,
            "method": "session/set_mode",
            "params": {
                "sessionId": worker.acp_session_id,
                "modeId": target_mode
            }
        });
        if worker.send_json(&mode_req).await.is_ok() {
            let _ = worker.read_rpc_response(mode_req_id, 5).await;
            worker.mode_applied = target_mode.to_string();
        }
    }

    let target_model = run_ctx
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg_model.trim());
    if !target_model.is_empty() && worker.model_applied != target_model {
        let model_req_id = worker.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let model_req = json!({
            "jsonrpc": "2.0",
            "id": model_req_id,
            "method": "session/set_model",
            "params": {
                "sessionId": worker.acp_session_id,
                "modelId": target_model
            }
        });
        if worker.send_json(&model_req).await.is_ok() {
            let _ = worker.read_rpc_response(model_req_id, 5).await;
            worker.model_applied = target_model.to_string();
        }
    }

    let attachment_text = build_attachment_text_context(&state, &attachments).await?;
    let mut full_prompt = prompt.clone();
    if run_ctx.execution_mode == "plan_first" {
        full_prompt.push_str(
            "\n\n[Plan Mode Active: Inspect read-only first and present an explicit plan before editing files.]",
        );
    }
    if !attachment_text.is_empty() {
        full_prompt.push_str("\n\n");
        full_prompt.push_str(&attachment_text);
    }

    let mut prompt_blocks = vec![json!({
        "type": "text",
        "text": full_prompt
    })];
    for att in &attachments {
        if att.kind == "image" {
            if let Some(b64) = att
                .data_base64
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                prompt_blocks.push(json!({
                    "type": "image",
                    "mimeType": att.mime_type.as_deref().unwrap_or("image/png"),
                    "data": b64
                }));
            }
        }
    }

    let prompt_req_id = worker.next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let prompt_req = json!({
        "jsonrpc": "2.0",
        "id": prompt_req_id,
        "method": "session/prompt",
        "params": {
            "sessionId": worker.acp_session_id,
            "prompt": prompt_blocks
        }
    });
    worker.send_json(&prompt_req).await?;

    let mut reply_buf = String::new();
    let mut steps: Vec<ToolStepTrace> = Vec::new();
    let mut step_index_by_call_id: HashMap<String, usize> = HashMap::new();
    let mut cancelled = false;
    let mut timed_out = false;
    let mut usage = TokenUsage::default();
    let turn_deadline = tokio::time::Instant::now() + Duration::from_secs(watchdog.turn_budget_secs);

    loop {
        if *cancel_rx.borrow() {
            cancelled = true;
            break;
        }
        let line_opt = tokio::select! {
            _ = async { let _ = cancel_rx.wait_for(|&c| c).await; } => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep_until(turn_deadline) => {
                timed_out = true;
                break;
            }
            read_res = worker.stdout_lines.next_line() => {
                read_res.map_err(|e| format!("Gagal membaca stream `agy acp`: {e}"))?
            }
        };

        let Some(line) = line_opt else {
            return Err("Koneksi `agy acp` tertutup sebelum turn selesai.".to_string());
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
            let params = msg.get("params").unwrap_or(&Value::Null);
            match method {
                "session/update" => match parse_acp_session_update(params) {
                    AcpSessionUpdateKind::ThoughtDelta(delta) => {
                        emit_stream_thought(&app_handle, &run_ctx, &delta);
                    }
                    AcpSessionUpdateKind::MessageDelta(delta) => {
                        reply_buf.push_str(&delta);
                        emit_stream_chunk(&app_handle, &run_ctx, &delta);
                    }
                    AcpSessionUpdateKind::ToolCallStart {
                        call_id,
                        title,
                        kind,
                    } => {
                        let idx = if let Some(&existing) = step_index_by_call_id.get(&call_id) {
                            existing
                        } else {
                            steps.push(ToolStepTrace {
                                tool_name: format!("agy:{kind}"),
                                summary: title.clone(),
                                tokens_saved: 0,
                            });
                            let new_idx = steps.len() - 1;
                            if !call_id.is_empty() {
                                step_index_by_call_id.insert(call_id, new_idx);
                            }
                            new_idx
                        };
                        emit_stream_step(
                            &app_handle,
                            &state,
                            &run_ctx,
                            idx + 1,
                            watchdog.max_steps,
                            &format!("agy: {title}"),
                        )
                        .await;
                    }
                    AcpSessionUpdateKind::ToolCallUpdate {
                        call_id,
                        status,
                        title,
                        text,
                    } => {
                        if let Some(&idx) = step_index_by_call_id.get(&call_id) {
                            if let Some(step) = steps.get_mut(idx) {
                                let label = title.unwrap_or_else(|| step.summary.clone());
                                let snippet = text
                                    .as_deref()
                                    .map(|s| s.lines().next().unwrap_or("").chars().take(80).collect::<String>())
                                    .unwrap_or_default();
                                step.summary = if snippet.is_empty() {
                                    format!("{label} ({status})")
                                } else {
                                    format!("{label} ({status}): {snippet}")
                                };
                            }
                        }
                    }
                    AcpSessionUpdateKind::PlanUpdate(entries) => {
                        if !entries.is_empty() {
                            emit_stream_step(
                                &app_handle,
                                &state,
                                &run_ctx,
                                steps.len(),
                                watchdog.max_steps,
                                &format!("Plan: {}", entries[0]),
                            )
                            .await;
                        }
                    }
                    AcpSessionUpdateKind::Other => {}
                },
                "session/request_permission" => {
                    if let Some(incoming_id) = msg.get("id").cloned() {
                        let option_id = resolve_acp_permission(
                            &state,
                            &run_ctx,
                            &ws.alias,
                            &ws.effective_guardrail,
                            params,
                        )
                        .await;
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": incoming_id,
                            "result": {
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": option_id
                                }
                            }
                        });
                        worker.send_json(&reply).await?;
                    }
                }
                _ => {}
            }
            continue;
        }

        if msg.get("id").and_then(|v| v.as_u64()) == Some(prompt_req_id) {
            if let Some(err) = msg.get("error") {
                let err_msg = err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Antigravity ACP error");
                return Err(err_msg.to_string());
            }
            if let Some(u) = msg.pointer("/result/usage") {
                usage.prompt_tokens = u.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
                usage.output_tokens = u.get("outputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
                usage.total_tokens = u
                    .get("totalTokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(usage.prompt_tokens + usage.output_tokens);
            }
            if reply_buf.trim().is_empty() {
                if let Some(txt) = msg
                    .pointer("/result/stopReason")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    reply_buf = format!("(Turn selesai: {txt})");
                }
            }
            break;
        }
    }

    if cancelled || timed_out {
        if timed_out {
            if reply_buf.is_empty() {
                reply_buf = format!("(Timeout budget {}s tercapai pada Antigravity ACP.)", watchdog.turn_budget_secs);
            } else {
                reply_buf.push_str(&format!("\n\n[Timeout budget {}s tercapai]", watchdog.turn_budget_secs));
            }
        }
        let cancel_notif = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": worker.acp_session_id }
        });
        let _ = worker.send_json(&cancel_notif).await;
        if let Err(e) = worker.read_rpc_response(prompt_req_id, 2).await {
            let _ = e;
            worker.terminate().await;
            drop(worker);
            self_evict_worker(&state, &run_ctx.session_id).await;
        }
    }

    Ok(ProviderTurnOutcome {
        reply: reply_buf,
        steps,
        usage,
        cancelled,
        awaiting_approval: false,
        checkpoint: None,
    })
}

async fn self_evict_worker(state: &AppState, session_id: &str) {
    state.agy_acp.workers.write().await.remove(session_id);
}

pub fn parse_agy_stream_json_line(line: &str) -> AgyStreamEvent {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return AgyStreamEvent::Ignore;
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return AgyStreamEvent::TextDelta(format!("{trimmed}\n"));
    };

    let evt_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if evt_type == "error" || val.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
        let msg = val
            .get("error")
            .and_then(|v| v.as_str())
            .or_else(|| val.pointer("/error/message").and_then(|v| v.as_str()))
            .or_else(|| val.get("message").and_then(|v| v.as_str()))
            .or_else(|| val.get("result").and_then(|v| v.as_str()))
            .unwrap_or(trimmed);
        return AgyStreamEvent::ErrorMessage(msg.to_string());
    }

    if evt_type == "result" || (val.get("result").is_some() && val.get("session_id").is_some()) {
        let text = val
            .get("result")
            .and_then(|v| v.as_str())
            .or_else(|| val.get("response").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let conv_id = val
            .get("conversation_id")
            .or_else(|| val.get("conversationId"))
            .or_else(|| val.get("session_id"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        return AgyStreamEvent::FinalResult {
            text,
            conversation_id: conv_id,
            is_error: false,
        };
    }

    if evt_type == "tool_use" || evt_type == "tool_call" || evt_type == "tool" {
        let name = val
            .get("name")
            .or_else(|| val.get("tool"))
            .or_else(|| val.pointer("/tool/name"))
            .and_then(|v| v.as_str())
            .unwrap_or("tool");
        return AgyStreamEvent::ToolActivity(name.to_string());
    }

    if let Some(delta) = val
        .get("delta")
        .and_then(|v| v.as_str())
        .or_else(|| val.pointer("/delta/text").and_then(|v| v.as_str()))
        .or_else(|| val.get("text").and_then(|v| v.as_str()))
    {
        return AgyStreamEvent::TextDelta(delta.to_string());
    }

    if evt_type == "assistant" {
        if let Some(arr) = val.pointer("/message/content").and_then(|v| v.as_array()) {
            let mut joined = String::new();
            for item in arr {
                if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                    joined.push_str(t);
                }
            }
            if !joined.is_empty() {
                return AgyStreamEvent::TextDelta(joined);
            }
        }
    }

    AgyStreamEvent::Ignore
}

pub fn is_agy_quota_or_rate_limit_error(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("quota")
        || low.contains("rate limit")
        || low.contains("rate_limit")
        || low.contains("resource_exhausted")
        || low.contains("429")
        || low.contains("too many requests")
        || low.contains("usage limit")
}

pub async fn run_agy_print_headless(
    opts: AgyPrintOptions,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<AgyPrintResult, String> {
    let bin = resolve_agy_binary(opts.binary_path.as_deref()).ok_or_else(|| {
        "Binary `agy` tidak ditemukan. Install Antigravity CLI atau atur `agy_binary_path`.".to_string()
    })?;

    let timeout_secs = opts.timeout_secs.clamp(15, 1800);
    let mapped_mode = match normalize_guardrail_mode(&opts.guardrail_mode) {
        "read_only" => "plan",
        "safe_edit" => "accept-edits",
        _ => "auto",
    };

    let mut cmd = configure_agy_base_cmd(&bin, Some(&opts.cwd));
    cmd.arg("-p")
        .arg(&opts.prompt)
        .arg("--output-format")
        .arg("stream-json")
        .arg("--disable-slash-commands")
        .arg("--mode")
        .arg(mapped_mode)
        .arg("--print-timeout")
        .arg(format!("{timeout_secs}s"));

    if !opts.model.trim().is_empty() {
        cmd.arg("--model").arg(opts.model.trim());
    }
    if !opts.effort.trim().is_empty() {
        cmd.arg("--effort").arg(opts.effort.trim());
    }
    if opts.sandbox {
        cmd.arg("--sandbox");
    }
    if let Some(schema) = opts.json_schema.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--json-schema").arg(schema);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan `agy -p`: {e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let mut tree_guard = ChildTreeGuard::new(child);

    let out_task = tokio::spawn(async move {
        let mut streamed = String::new();
        let mut final_result_text: Option<String> = None;
        let mut conv_id: Option<String> = None;
        let mut tool_steps: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let re = ansi_regex();
        if let Some(pipe) = stdout_pipe {
            let mut reader = BufReader::new(pipe).lines();
            while let Ok(Some(raw_line)) = reader.next_line().await {
                let clean = re.replace_all(&raw_line, "");
                match parse_agy_stream_json_line(&clean) {
                    AgyStreamEvent::TextDelta(t) => streamed.push_str(&t),
                    AgyStreamEvent::FinalResult {
                        text,
                        conversation_id,
                        is_error,
                    } => {
                        if conversation_id.is_some() {
                            conv_id = conversation_id;
                        }
                        if is_error && !text.is_empty() {
                            errors.push(text.clone());
                        }
                        if !text.is_empty() {
                            final_result_text = Some(text);
                        }
                    }
                    AgyStreamEvent::ToolActivity(name) => {
                        if tool_steps.len() < 40 {
                            tool_steps.push(name);
                        }
                    }
                    AgyStreamEvent::ErrorMessage(msg) => errors.push(msg),
                    AgyStreamEvent::Ignore => {}
                }
            }
        }
        (
            final_result_text.unwrap_or(streamed),
            conv_id,
            tool_steps,
            errors.join("\n"),
        )
    });

    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        let re = ansi_regex();
        let raw = String::from_utf8_lossy(&buf).to_string();
        re.replace_all(&raw, "").trim().to_string()
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs + 10);
    let mut cancelled = false;
    let mut timed_out = false;
    let exit_code: Option<i32>;

    loop {
        if *cancel_rx.borrow() {
            cancelled = true;
            tree_guard.kill_tree_now();
            exit_code = None;
            break;
        }
        let child_opt = tree_guard.child_mut();
        let Some(c) = child_opt else {
            exit_code = None;
            break;
        };
        tokio::select! {
            _ = async { let _ = cancel_rx.wait_for(|&v| v).await; } => {
                cancelled = true;
                tree_guard.kill_tree_now();
                exit_code = None;
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                tree_guard.kill_tree_now();
                exit_code = None;
                break;
            }
            res = c.wait() => {
                tree_guard.disarm();
                exit_code = match res {
                    Ok(st) => st.code(),
                    Err(_) => Some(-1),
                };
                break;
            }
        }
    }

    let (reply, conv_id, tool_steps, json_errs) =
        tokio::time::timeout(Duration::from_secs(2), out_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
    let stderr_raw = tokio::time::timeout(Duration::from_secs(2), err_task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    let combined_err = [stderr_raw, json_errs]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let quota_limited =
        is_agy_quota_or_rate_limit_error(&combined_err) || is_agy_quota_or_rate_limit_error(&reply);

    if timed_out {
        return Err(format!(
            "`agy -p` melebihi batas waktu ({timeout_secs}s). Partial output:\n{}",
            reply.chars().take(1200).collect::<String>()
        ));
    }

    let success = !cancelled && exit_code == Some(0) && !quota_limited;
    Ok(AgyPrintResult {
        success,
        exit_code,
        reply: reply.trim().to_string(),
        stderr: combined_err,
        tool_steps,
        conversation_id: conv_id,
        quota_limited,
        cancelled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_acp_session_update_variants() {
        let thought = json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "thinking..." }
            }
        });
        assert_eq!(
            parse_acp_session_update(&thought),
            AcpSessionUpdateKind::ThoughtDelta("thinking...".to_string())
        );

        let msg = json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "hello" }
            }
        });
        assert_eq!(
            parse_acp_session_update(&msg),
            AcpSessionUpdateKind::MessageDelta("hello".to_string())
        );

        let tool = json!({
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc1",
                "title": "Read main.rs",
                "kind": "read"
            }
        });
        assert_eq!(
            parse_acp_session_update(&tool),
            AcpSessionUpdateKind::ToolCallStart {
                call_id: "tc1".to_string(),
                title: "Read main.rs".to_string(),
                kind: "read".to_string()
            }
        );

        let update = json!({
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc1",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "done" } }]
            }
        });
        assert_eq!(
            parse_acp_session_update(&update),
            AcpSessionUpdateKind::ToolCallUpdate {
                call_id: "tc1".to_string(),
                status: "completed".to_string(),
                title: None,
                text: Some("done".to_string())
            }
        );

        let plan = json!({
            "update": {
                "sessionUpdate": "plan",
                "entries": [{ "content": "Inspect codebase" }]
            }
        });
        assert_eq!(
            parse_acp_session_update(&plan),
            AcpSessionUpdateKind::PlanUpdate(vec!["Inspect codebase".to_string()])
        );
    }

    #[test]
    fn test_classify_acp_tool_and_select_permission_option() {
        assert!(classify_acp_tool_is_read_only("read", "Read file"));
        assert!(classify_acp_tool_is_read_only("search", "Search code"));
        assert!(!classify_acp_tool_is_read_only("edit", "Edit file"));
        assert!(!classify_acp_tool_is_read_only("execute", "Run shell"));
        assert!(classify_acp_tool_is_read_only("other", "read_file_range"));
        assert!(!classify_acp_tool_is_read_only("other", "write_file"));

        let opts = vec![
            json!({ "optionId": "opt_once", "kind": "allow_once" }),
            json!({ "optionId": "opt_always", "kind": "allow_always" }),
            json!({ "optionId": "opt_deny", "kind": "reject_once" }),
        ];
        assert_eq!(
            select_acp_permission_option(&opts, ToolApprovalDecision::ApproveOnce),
            Some("opt_once".to_string())
        );
        assert_eq!(
            select_acp_permission_option(&opts, ToolApprovalDecision::ApproveForSession),
            Some("opt_always".to_string())
        );
        assert_eq!(
            select_acp_permission_option(&opts, ToolApprovalDecision::Deny),
            Some("opt_deny".to_string())
        );
    }

    #[test]
    fn test_parse_agy_stream_json_line_and_quota_detection() {
        assert_eq!(
            parse_agy_stream_json_line(r#"{"type":"content_block_delta","delta":{"text":"Hi "}}"#),
            AgyStreamEvent::TextDelta("Hi ".to_string())
        );
        assert_eq!(
            parse_agy_stream_json_line(
                r#"{"type":"result","result":"Final answer","conversation_id":"conv-123"}"#
            ),
            AgyStreamEvent::FinalResult {
                text: "Final answer".to_string(),
                conversation_id: Some("conv-123".to_string()),
                is_error: false
            }
        );
        assert_eq!(
            parse_agy_stream_json_line(r#"{"type":"tool_use","name":"read_file"}"#),
            AgyStreamEvent::ToolActivity("read_file".to_string())
        );
        assert_eq!(
            parse_agy_stream_json_line(r#"{"type":"error","error":{"message":"Quota exceeded (429)"}}"#),
            AgyStreamEvent::ErrorMessage("Quota exceeded (429)".to_string())
        );
        assert_eq!(
            parse_agy_stream_json_line("plain text fallback"),
            AgyStreamEvent::TextDelta("plain text fallback\n".to_string())
        );
        assert!(is_agy_quota_or_rate_limit_error("RESOURCE_EXHAUSTED: 429 quota exceeded"));
        assert!(!is_agy_quota_or_rate_limit_error("Compiled 12 crates successfully"));
    }

    #[test]
    fn test_parse_agy_models_output() {
        let sample = "\u{1b}[36mFetching available models...\u{1b}[0m\n\
                      MODEL                  DESCRIPTION\n\
                      -------------------------------------\n\
                      gemini-3-flash         Fast coding model\n\
                      gemini-3-pro           Deep reasoning\n";
        let parsed = parse_agy_models_output(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "gemini-3-flash");
        assert_eq!(parsed[1].id, "gemini-3-pro");
    }
}
