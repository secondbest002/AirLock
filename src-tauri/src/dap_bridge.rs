//! Tier 3.2: Headless Debug Adapter Protocol (DAP) over stdio.
//!
//! Speaks standard JSON-RPC DAP (`Content-Length` framing via `lsp_bridge` helpers),
//! auto-detects locally installed debug adapters (`codelldb`, `lldb-dap`, `debugpy`,
//! `js-debug`, `dlv dap`), enforces a strict max-1 concurrent debug session cap with
//! 5-minute idle auto-termination, and wraps adapters in Tier 2 OS process containment
//! (Windows Job Objects + env secret sanitization).

use crate::state::AppState;
use crate::workspace::ResolvedWorkspace;
use serde_json::Value;
use std::time::Duration;

/// Maximum concurrent active DAP debug sessions (low-end PC friendly).
pub const MAX_CONCURRENT_DAP_SESSIONS: usize = 1;
/// Auto-terminate idle debug sessions after 5 minutes.
pub const DAP_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

#[cfg(feature = "dap-bridge")]
mod inner {
    use super::*;
    use crate::lsp_bridge::{read_lsp_message, write_lsp_message};
    use crate::os_sandbox::{
        apply_child_env_sanitization, attach_child_containment, validate_command_escape_targets,
        ProcessContainmentGuard,
    };
    use crate::process_util::configure_child_process_group;
    use crate::security::resolve_jailed_path;
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;
    use std::time::Instant;
    use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};
    use tokio::process::{Child, ChildStdin, ChildStdout, Command};
    use tokio::sync::Mutex;

    const MAX_BUFFERED_EVENTS: usize = 64;
    const DAP_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DapAdapterSpec {
        pub id: String,
        pub language: String,
        pub command: String,
        pub args: Vec<String>,
        pub detected_path: Option<String>,
    }

    pub struct DapSession {
        pub adapter_id: String,
        pub seq: AtomicI64,
        pub child: Child,
        pub stdin: ChildStdin,
        pub stdout: BufReader<ChildStdout>,
        pub events: VecDeque<Value>,
        pub last_activity: Instant,
        pub _containment: Option<ProcessContainmentGuard>,
    }

    impl DapSession {
        pub fn is_idle_expired(&self) -> bool {
            self.last_activity.elapsed() >= DAP_IDLE_TIMEOUT
        }

        pub fn touch(&mut self) {
            self.last_activity = Instant::now();
        }

        pub fn drain_recent_events(&mut self) -> Vec<Value> {
            self.events.drain(..).collect()
        }

        pub async fn terminate(mut self) {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
            drop(self._containment);
        }
    }

    #[derive(Default)]
    pub struct DapManager {
        session: Arc<Mutex<Option<DapSession>>>,
    }

    impl DapManager {
        pub async fn shutdown_all(&self) {
            let mut guard = self.session.lock().await;
            if let Some(sess) = guard.take() {
                sess.terminate().await;
            }
        }

        async fn reap_if_idle(&self) {
            let mut guard = self.session.lock().await;
            let expired = guard
                .as_ref()
                .map(|s| s.is_idle_expired())
                .unwrap_or(false);
            if expired {
                if let Some(sess) = guard.take() {
                    sess.terminate().await;
                }
            }
        }
    }

    /// Sends a DAP request over an async framing pair and reads until the matching
    /// `response` arrives, buffering any interleaved `event` packets.
    pub async fn dap_roundtrip<W, R>(
        writer: &mut W,
        reader: &mut R,
        seq: i64,
        command: &str,
        arguments: Option<Value>,
        events: &mut VecDeque<Value>,
    ) -> Result<Value, String>
    where
        W: AsyncWrite + Unpin,
        R: AsyncBufRead + Unpin,
    {
        let mut req = json!({
            "seq": seq,
            "type": "request",
            "command": command,
        });
        if let Some(args) = arguments {
            req["arguments"] = args;
        }
        write_lsp_message(writer, &req).await?;

        let deadline = tokio::time::Instant::now() + DAP_REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "Timeout menunggu respons DAP untuk command '{command}'."
                ));
            }
            let msg_opt = tokio::time::timeout(remaining, read_lsp_message(reader))
                .await
                .map_err(|_| format!("Timeout menunggu respons DAP untuk command '{command}'."))??;
            let Some(msg) = msg_opt else {
                return Err(format!(
                    "Adapter DAP menutup stream sebelum membalas '{command}'."
                ));
            };
            let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if msg_type == "event" {
                if events.len() >= MAX_BUFFERED_EVENTS {
                    events.pop_front();
                }
                events.push_back(msg);
                continue;
            }
            if msg_type == "request" {
                let req_seq = msg.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
                let req_cmd = msg.get("command").and_then(|v| v.as_str()).unwrap_or("");
                let reply = json!({
                    "seq": 0,
                    "type": "response",
                    "request_seq": req_seq,
                    "success": false,
                    "command": req_cmd,
                    "message": "Reverse request not supported by Airlock DAP bridge",
                });
                let _ = write_lsp_message(writer, &reply).await;
                continue;
            }
            if msg_type == "response"
                && msg.get("request_seq").and_then(|v| v.as_i64()) == Some(seq)
            {
                let success = msg
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !success {
                    let err_msg = msg
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("DAP request gagal.");
                    return Err(format!("DAP '{command}' ditolak: {err_msg}"));
                }
                return Ok(msg);
            }
        }
    }

    fn find_on_path(binary: &str) -> Option<String> {
        let path_var = std::env::var_os("PATH")?;
        #[cfg(target_os = "windows")]
        let candidates: Vec<String> = if binary.ends_with(".exe")
            || binary.ends_with(".cmd")
            || binary.ends_with(".bat")
        {
            vec![binary.to_string()]
        } else {
            vec![
                format!("{binary}.exe"),
                format!("{binary}.cmd"),
                format!("{binary}.bat"),
                binary.to_string(),
            ]
        };
        #[cfg(not(target_os = "windows"))]
        let candidates: Vec<String> = vec![binary.to_string()];

        for dir in std::env::split_paths(&path_var) {
            for cand in &candidates {
                let full = dir.join(cand);
                if full.is_file() {
                    return Some(full.to_string_lossy().to_string());
                }
            }
        }
        None
    }

    pub fn detect_dap_adapters() -> Vec<DapAdapterSpec> {
        let specs = vec![
            ("codelldb", "rust/c/cpp", "codelldb", vec![]),
            ("lldb-dap", "rust/c/cpp", "lldb-dap", vec![]),
            (
                "debugpy",
                "python",
                if cfg!(target_os = "windows") {
                    "python"
                } else {
                    "python3"
                },
                vec!["-m".to_string(), "debugpy.adapter".to_string()],
            ),
            ("js-debug", "node/ts", "js-debug-adapter", vec![]),
            ("dlv", "go", "dlv", vec!["dap".to_string()]),
        ];

        specs
            .into_iter()
            .map(|(id, lang, cmd, args)| {
                let detected_path = find_on_path(cmd);
                DapAdapterSpec {
                    id: id.to_string(),
                    language: lang.to_string(),
                    command: cmd.to_string(),
                    args,
                    detected_path,
                }
            })
            .collect()
    }

    pub fn resolve_adapter_spec(args: &Value) -> Result<DapAdapterSpec, String> {
        if let Some(custom_cmd) = args
            .get("adapter_command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_command_escape_targets(custom_cmd)?;
            let extra_args: Vec<String> = args
                .get("adapter_args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            for a in &extra_args {
                validate_command_escape_targets(a)?;
            }
            return Ok(DapAdapterSpec {
                id: "custom".to_string(),
                language: "custom".to_string(),
                command: custom_cmd.to_string(),
                args: extra_args,
                detected_path: Some(custom_cmd.to_string()),
            });
        }

        let detected = detect_dap_adapters();
        if let Some(requested) = args
            .get("adapter")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        {
            let found = detected
                .into_iter()
                .find(|s| s.id.eq_ignore_ascii_case(&requested))
                .ok_or_else(|| {
                    format!(
                        "Adapter DAP '{requested}' tidak dikenal. Pilihan: codelldb, lldb-dap, debugpy, js-debug, dlv."
                    )
                })?;
            if found.detected_path.is_none() {
                return Err(format!(
                    "Adapter DAP '{}' ('{}') tidak ditemukan di PATH.",
                    found.id, found.command
                ));
            }
            return Ok(found);
        }

        detected
            .into_iter()
            .find(|s| s.detected_path.is_some())
            .ok_or_else(|| {
                "Tidak ada adapter DAP yang terdeteksi di PATH (codelldb, lldb-dap, debugpy, js-debug, dlv). Jalankan op='detect' untuk melihat status."
                    .to_string()
            })
    }

    async fn spawn_dap_session(
        spec: &DapAdapterSpec,
        ws: &ResolvedWorkspace,
        mode: &str,
        args: &Value,
    ) -> Result<(DapSession, Value), String> {
        let mut cmd = Command::new(spec.detected_path.as_deref().unwrap_or(&spec.command));
        cmd.args(&spec.args)
            .current_dir(&ws.canon_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        apply_child_env_sanitization(&mut cmd, &[]);
        configure_child_process_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Gagal menjalankan adapter DAP '{}' ({}): {e}",
                spec.id, spec.command
            )
        })?;
        let pid = child.id();
        let containment = attach_child_containment(pid, Some(1024), Some(32));

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Gagal mengambil stdin adapter DAP.".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Gagal mengambil stdout adapter DAP.".to_string())?;

        let mut session = DapSession {
            adapter_id: spec.id.clone(),
            seq: AtomicI64::new(1),
            child,
            stdin,
            stdout: BufReader::new(stdout),
            events: VecDeque::new(),
            last_activity: Instant::now(),
            _containment: containment,
        };

        // 1. DAP initialize
        let init_seq = session.seq.fetch_add(1, Ordering::SeqCst);
        let init_args = json!({
            "clientID": "airlock-codeair",
            "clientName": "AirLock CodeAir DAP",
            "adapterID": spec.id,
            "pathFormat": "path",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "supportsVariableType": true,
            "supportsRunInTerminalRequest": false,
        });
        let init_res = dap_roundtrip(
            &mut session.stdin,
            &mut session.stdout,
            init_seq,
            "initialize",
            Some(init_args),
            &mut session.events,
        )
        .await;
        if let Err(err) = init_res {
            session.terminate().await;
            return Err(err);
        }

        // 2. DAP launch or attach
        let req_seq = session.seq.fetch_add(1, Ordering::SeqCst);
        let mut target_args = args
            .get("config")
            .and_then(|v| v.as_object())
            .cloned()
            .map(Value::Object)
            .unwrap_or_else(|| json!({}));
        if let Some(obj) = target_args.as_object_mut() {
            if let Some(prog) = args.get("program").and_then(|v| v.as_str()) {
                let resolved_prog = resolve_jailed_path(&ws.canon_root, prog)?
                    .to_string_lossy()
                    .to_string();
                obj.entry("program".to_string())
                    .or_insert_with(|| json!(resolved_prog));
            }
            if let Some(p_args) = args.get("args") {
                obj.entry("args".to_string()).or_insert_with(|| p_args.clone());
            }
            obj.entry("cwd".to_string())
                .or_insert_with(|| json!(ws.canon_root.to_string_lossy().to_string()));
            if let Some(pid_val) = args.get("pid").and_then(|v| v.as_u64()) {
                obj.entry("processId".to_string())
                    .or_insert_with(|| json!(pid_val));
            }
        }

        let launch_res = dap_roundtrip(
            &mut session.stdin,
            &mut session.stdout,
            req_seq,
            mode,
            Some(target_args),
            &mut session.events,
        )
        .await;
        let launch_resp = match launch_res {
            Ok(resp) => resp,
            Err(err) => {
                session.terminate().await;
                return Err(err);
            }
        };

        // 3. configurationDone (best-effort; some adapters require it before running)
        let cfg_seq = session.seq.fetch_add(1, Ordering::SeqCst);
        let _ = dap_roundtrip(
            &mut session.stdin,
            &mut session.stdout,
            cfg_seq,
            "configurationDone",
            Some(json!({})),
            &mut session.events,
        )
        .await;

        session.touch();
        Ok((session, launch_resp))
    }

    pub async fn run_dap_debug(
        state: &AppState,
        ws: &ResolvedWorkspace,
        args: &Value,
    ) -> Result<String, String> {
        let op = args
            .get("op")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Parameter 'op' wajib diisi untuk dap_debug (detect | launch | attach | set_breakpoints | continue | step_over | step_in | stack_trace | locals | evaluate | stop)."
                    .to_string()
            })?;

        state.dap_manager.reap_if_idle().await;

        if op == "detect" {
            let adapters = detect_dap_adapters();
            let active = state.dap_manager.session.lock().await.is_some();
            return serde_json::to_string_pretty(&json!({
                "ok": true,
                "op": "detect",
                "active_session": active,
                "max_concurrent_sessions": MAX_CONCURRENT_DAP_SESSIONS,
                "idle_timeout_secs": DAP_IDLE_TIMEOUT.as_secs(),
                "adapters": adapters,
            }))
            .map_err(|e| format!("Gagal serialisasi hasil detect DAP: {e}"));
        }

        if op == "launch" || op == "attach" {
            let mut guard = state.dap_manager.session.lock().await;
            if let Some(ref existing) = *guard {
                return Err(format!(
                    "Sesi DAP aktif sudah berjalan (adapter: '{}', batas maksimum {} sesi). Jalankan dap_debug(op='stop') terlebih dahulu.",
                    existing.adapter_id, MAX_CONCURRENT_DAP_SESSIONS
                ));
            }
            let spec = resolve_adapter_spec(args)?;
            let (mut session, resp) = spawn_dap_session(&spec, ws, &op, args).await?;
            let events = session.drain_recent_events();
            let adapter_id = session.adapter_id.clone();
            *guard = Some(session);
            return serde_json::to_string_pretty(&json!({
                "ok": true,
                "op": op,
                "adapter": adapter_id,
                "response": resp.get("body").cloned().unwrap_or(Value::Null),
                "events": events,
            }))
            .map_err(|e| format!("Gagal serialisasi hasil DAP: {e}"));
        }

        if op == "stop" {
            let mut guard = state.dap_manager.session.lock().await;
            let Some(mut session) = guard.take() else {
                return serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "stop",
                    "stopped": false,
                    "message": "Tidak ada sesi DAP aktif."
                }))
                .map_err(|e| format!("Gagal serialisasi hasil DAP: {e}"));
            };
            let seq = session.seq.fetch_add(1, Ordering::SeqCst);
            let _ = dap_roundtrip(
                &mut session.stdin,
                &mut session.stdout,
                seq,
                "disconnect",
                Some(json!({ "restart": false, "terminateDebuggee": true })),
                &mut session.events,
            )
            .await;
            let adapter_id = session.adapter_id.clone();
            session.terminate().await;
            return serde_json::to_string_pretty(&json!({
                "ok": true,
                "op": "stop",
                "stopped": true,
                "adapter": adapter_id,
            }))
            .map_err(|e| format!("Gagal serialisasi hasil DAP: {e}"));
        }

        let mut guard = state.dap_manager.session.lock().await;
        let Some(session) = guard.as_mut() else {
            return Err(format!(
                "Tidak ada sesi DAP aktif untuk op='{op}'. Jalankan dap_debug(op='launch') atau op='attach' terlebih dahulu."
            ));
        };
        session.touch();

        let thread_id = args.get("thread_id").and_then(|v| v.as_i64()).unwrap_or(1);

        let body = match op.as_str() {
            "set_breakpoints" => {
                let rel_path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'path' wajib diisi untuk op='set_breakpoints'.".to_string())?;
                let abs = resolve_jailed_path(&ws.canon_root, rel_path)?;
                let lines: Vec<Value> = args
                    .get("lines")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_i64().map(|ln| json!({ "line": ln })))
                            .collect()
                    })
                    .unwrap_or_default();
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "setBreakpoints",
                    Some(json!({
                        "source": { "path": abs.to_string_lossy().to_string() },
                        "breakpoints": lines,
                    })),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            "continue" => {
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "continue",
                    Some(json!({ "threadId": thread_id })),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            "step_over" => {
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "next",
                    Some(json!({ "threadId": thread_id })),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            "step_in" => {
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "stepIn",
                    Some(json!({ "threadId": thread_id })),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            "stack_trace" => {
                let levels = args.get("levels").and_then(|v| v.as_i64()).unwrap_or(20);
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "stackTrace",
                    Some(json!({ "threadId": thread_id, "startFrame": 0, "levels": levels })),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            "locals" => {
                let frame_id = args.get("frame_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let scopes_seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let scopes_resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    scopes_seq,
                    "scopes",
                    Some(json!({ "frameId": frame_id })),
                    &mut session.events,
                )
                .await?;
                let scopes = scopes_resp
                    .get("body")
                    .and_then(|b| b.get("scopes"))
                    .and_then(|s| s.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut vars_by_scope = Vec::new();
                for scope in scopes.into_iter().take(4) {
                    let var_ref = scope
                        .get("variablesReference")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if var_ref <= 0 {
                        continue;
                    }
                    let scope_name = scope
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Scope")
                        .to_string();
                    let var_seq = session.seq.fetch_add(1, Ordering::SeqCst);
                    let var_resp = dap_roundtrip(
                        &mut session.stdin,
                        &mut session.stdout,
                        var_seq,
                        "variables",
                        Some(json!({ "variablesReference": var_ref })),
                        &mut session.events,
                    )
                    .await?;
                    vars_by_scope.push(json!({
                        "scope": scope_name,
                        "variables": var_resp
                            .get("body")
                            .and_then(|b| b.get("variables"))
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                    }));
                }
                json!({ "frame_id": frame_id, "scopes": vars_by_scope })
            }
            "evaluate" => {
                let expression = args
                    .get("expression")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'expression' wajib diisi untuk op='evaluate'.".to_string()
                    })?;
                let mut eval_args = json!({
                    "expression": expression,
                    "context": args.get("context").and_then(|v| v.as_str()).unwrap_or("repl"),
                });
                if let Some(fid) = args.get("frame_id").and_then(|v| v.as_i64()) {
                    eval_args["frameId"] = json!(fid);
                }
                let seq = session.seq.fetch_add(1, Ordering::SeqCst);
                let resp = dap_roundtrip(
                    &mut session.stdin,
                    &mut session.stdout,
                    seq,
                    "evaluate",
                    Some(eval_args),
                    &mut session.events,
                )
                .await?;
                resp.get("body").cloned().unwrap_or(Value::Null)
            }
            other => {
                return Err(format!(
                    "Operasi dap_debug tidak dikenal: '{other}'. Pilihan: detect, launch, attach, set_breakpoints, continue, step_over, step_in, stack_trace, locals, evaluate, stop."
                ));
            }
        };

        let events = session.drain_recent_events();
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "op": op,
            "adapter": session.adapter_id,
            "response": body,
            "events": events,
        }))
        .map_err(|e| format!("Gagal serialisasi hasil DAP: {e}"))
    }
}

#[cfg(feature = "dap-bridge")]
pub use inner::DapManager;

#[cfg(not(feature = "dap-bridge"))]
#[derive(Default)]
pub struct DapManager;

#[cfg(not(feature = "dap-bridge"))]
impl DapManager {
    pub async fn shutdown_all(&self) {}
}

/// Executes a headless DAP debugging operation against the active workspace.
pub async fn exec_dap_debug(
    state: &AppState,
    _source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    #[cfg(feature = "dap-bridge")]
    {
        inner::run_dap_debug(state, ws, args).await
    }
    #[cfg(not(feature = "dap-bridge"))]
    {
        let _ = (state, ws, args);
        Err(
            "Fitur 'dap-bridge' (Headless DAP) belum diaktifkan pada build AirLock ini. Kompilasi dengan `--features dap-bridge` atau `--features tier3-all`."
                .to_string(),
        )
    }
}

#[cfg(all(test, feature = "dap-bridge"))]
mod tests {
    use super::inner::*;
    use super::*;
    use crate::lsp_bridge::{read_lsp_message, write_lsp_message};
    use serde_json::json;
    use std::collections::VecDeque;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn test_dap_framing_roundtrip_and_event_buffering() {
        let (mut client_tx, server_rx) = tokio::io::duplex(4096);
        let (mut server_tx, client_rx) = tokio::io::duplex(4096);
        let mut server_reader = BufReader::new(server_rx);
        let mut client_reader = BufReader::new(client_rx);

        let server_task = tokio::spawn(async move {
            let req = read_lsp_message(&mut server_reader)
                .await
                .unwrap()
                .expect("request expected");
            assert_eq!(req["command"], json!("stackTrace"));
            let req_seq = req["seq"].as_i64().unwrap();

            // Interleave an event before sending the response
            write_lsp_message(
                &mut server_tx,
                &json!({
                    "seq": 10,
                    "type": "event",
                    "event": "stopped",
                    "body": { "reason": "breakpoint", "threadId": 1 }
                }),
            )
            .await
            .unwrap();

            write_lsp_message(
                &mut server_tx,
                &json!({
                    "seq": 11,
                    "type": "response",
                    "request_seq": req_seq,
                    "success": true,
                    "command": "stackTrace",
                    "body": {
                        "stackFrames": [
                            { "id": 1, "name": "main", "line": 42 }
                        ]
                    }
                }),
            )
            .await
            .unwrap();
        });

        let mut events = VecDeque::new();
        let resp = dap_roundtrip(
            &mut client_tx,
            &mut client_reader,
            7,
            "stackTrace",
            Some(json!({ "threadId": 1 })),
            &mut events,
        )
        .await
        .expect("roundtrip must succeed");

        server_task.await.unwrap();
        assert_eq!(resp["body"]["stackFrames"][0]["name"], json!("main"));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["event"], json!("stopped"));
    }

    #[test]
    fn test_dap_adapter_detect_and_custom_escape_guard() {
        let detected = detect_dap_adapters();
        assert!(detected.len() >= 5);
        assert!(detected.iter().any(|a| a.id == "codelldb"));
        assert!(detected.iter().any(|a| a.id == "debugpy"));
        assert!(detected.iter().any(|a| a.id == "dlv"));

        let err = resolve_adapter_spec(&json!({
            "adapter_command": "cat .git/hooks/pre-commit"
        }))
        .expect_err("must block protected escape target in adapter_command");
        assert!(err.contains("Escape-Target") || err.contains("terlindungi"));
    }

    #[tokio::test]
    async fn test_dap_detect_op_works_without_active_session() {
        let dir = std::env::temp_dir().join(format!("airlock_dap_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(dir.clone());
        let canon = std::fs::canonicalize(&dir).unwrap();
        let ws = ResolvedWorkspace {
            id: "ws-dap-test".to_string(),
            alias: "@test".to_string(),
            canon_root: canon.clone(),
            clean_path: canon.display().to_string(),
            effective_guardrail: "autonomous".to_string(),
            effective_allow_sensitive: false,
            effective_sensitive_patterns: Vec::new(),
        };

        let out = exec_dap_debug(&state, "Test", &ws, &json!({ "op": "detect" }))
            .await
            .expect("detect must succeed");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["active_session"], json!(false));
        assert_eq!(parsed["max_concurrent_sessions"], json!(1));

        let stop_out = exec_dap_debug(&state, "Test", &ws, &json!({ "op": "stop" }))
            .await
            .expect("stop without active session must succeed cleanly");
        let stop_parsed: Value = serde_json::from_str(&stop_out).unwrap();
        assert_eq!(stop_parsed["stopped"], json!(false));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
