use crate::process_util::{
    configure_child_process_group, terminate_and_reap_child, ChildTreeGuard,
};
use crate::security::ansi_regex;
use crate::state::AppState;
use crate::tools::normalize_guardrail_mode;
use crate::workspace::clean_path_string;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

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

fn redact_mcp_token_in_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find("/mcp/") {
        out.push_str(&rest[..idx + 5]);
        let after = &rest[idx + 5..];
        let token_len = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']' | '}' | '?' | '#' | '&')
            })
            .unwrap_or(after.len());
        if token_len > 0 {
            out.push_str("<redacted>");
            rest = &after[token_len..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn redact_agy_args_for_error(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| redact_mcp_token_in_str(a)).collect()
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

    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "Gagal menjalankan agy {:?}: {}",
            redact_agy_args_for_error(args),
            redact_mcp_token_in_str(&e.to_string())
        )
    })?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    const MAX_AGY_ONESHOT_BYTES: u64 = 4 * 1024 * 1024;
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = tokio::io::AsyncReadExt::take(pipe, MAX_AGY_ONESHOT_BYTES)
                .read_to_end(&mut buf)
                .await;
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = tokio::io::AsyncReadExt::take(pipe, MAX_AGY_ONESHOT_BYTES)
                .read_to_end(&mut buf)
                .await;
        }
        String::from_utf8_lossy(&buf).to_string()
    });

    let wait_res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;
    let status = match wait_res {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            terminate_and_reap_child(&mut child).await;
            out_task.abort();
            err_task.abort();
            return Err(format!(
                "Gagal menunggu proses agy: {}",
                redact_mcp_token_in_str(&e.to_string())
            ));
        }
        Err(_) => {
            terminate_and_reap_child(&mut child).await;
            out_task.abort();
            err_task.abort();
            return Err(format!(
                "Perintah agy {:?} melebihi batas waktu ({timeout_secs}s). Pastikan Anda sudah login via terminal (`agy`).",
                redact_agy_args_for_error(args)
            ));
        }
    };

    let stdout_raw = out_task.await.unwrap_or_default();
    let stderr_raw = err_task.await.unwrap_or_default();
    let re = ansi_regex();
    let stdout = redact_mcp_token_in_str(re.replace_all(&stdout_raw, "").trim());
    let stderr = redact_mcp_token_in_str(re.replace_all(&stderr_raw, "").trim());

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
        let detail = redact_mcp_token_in_str(if !stderr.is_empty() { &stderr } else { &stdout });
        return Err(format!("`agy mcp add` gagal (exit {code}): {detail}"));
    }

    Ok(if stdout.is_empty() {
        "Airlock berhasil didaftarkan sebagai MCP server 'airlock' di Antigravity CLI.".to_string()
    } else {
        stdout
    })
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
                    AgyStreamEvent::TextDelta(t) => {
                        if streamed.len() < 2 * 1024 * 1024 {
                            streamed.push_str(&t);
                        }
                    }
                    AgyStreamEvent::FinalResult {
                        text,
                        conversation_id,
                        is_error,
                    } => {
                        if conversation_id.is_some() {
                            conv_id = conversation_id;
                        }
                        if is_error && !text.is_empty() && errors.len() < 50 {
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
    let (cancelled, timed_out, exit_code) = if *cancel_rx.borrow() {
        tree_guard.kill_tree_now();
        (true, false, None)
    } else if let Some(c) = tree_guard.child_mut() {
        tokio::select! {
            _ = async { let _ = cancel_rx.wait_for(|&v| v).await; } => {
                tree_guard.kill_tree_now();
                (true, false, None)
            }
            _ = tokio::time::sleep_until(deadline) => {
                tree_guard.kill_tree_now();
                (false, true, None)
            }
            res = c.wait() => {
                tree_guard.disarm();
                let code = match res {
                    Ok(st) => st.code(),
                    Err(_) => Some(-1),
                };
                (false, false, code)
            }
        }
    } else {
        (false, false, None)
    };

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

}
