use crate::jobs;
use crate::process_util::{build_shell_command, ChildTreeGuard};
use crate::security::{compress_output, validate_command_with_policy};
use crate::tools::guardrail::sha256_hex;
use crate::state::{AppState, AuditEntry};
use crate::workspace::ResolvedWorkspace;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;

fn is_test_or_build_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    lower.contains("cargo test")
        || lower.contains("cargo check")
        || lower.contains("cargo clippy")
        || lower.contains("vitest")
        || lower.contains("jest")
        || lower.contains("npm test")
        || lower.contains("npm run test")
        || lower.contains("pytest")
}

fn is_noisy_passing_line(trimmed: &str) -> bool {
    (trimmed.starts_with("test ") && trimmed.ends_with(" ... ok"))
        || trimmed.starts_with("Compiling ")
        || trimmed.starts_with("Downloading ")
        || trimmed.starts_with("Downloaded ")
        || trimmed.starts_with("Fresh ")
        || trimmed.starts_with("Checking ")
        || trimmed.starts_with("✓ ")
        || trimmed.starts_with("PASS ")
}

/// RTK-style semantic command/test output summarizer:
/// collapses repeated lines, strips passing-test/compiler progress noise on test/build commands,
/// and applies deterministic head+tail truncation.
pub(crate) fn summarize_command_output_rtk(
    command: &str,
    raw_output: &str,
    max_lines: usize,
) -> (String, usize) {
    let raw_bytes = raw_output.len();
    let is_tb = is_test_or_build_command(command);
    let mut deduped: Vec<String> = Vec::new();
    let mut stripped_pass_count: usize = 0;

    let mut prev_line: Option<&str> = None;
    let mut repeat_count: usize = 0;

    let flush_repeats = |out: &mut Vec<String>, prev: Option<&str>, count: usize| {
        if let Some(p) = prev {
            out.push(p.to_string());
            if count > 1 {
                out.push(format!("  [repeated {}x]", count - 1));
            }
        }
    };

    for line in raw_output.lines() {
        let trimmed = line.trim();
        if is_tb && is_noisy_passing_line(trimmed) {
            stripped_pass_count += 1;
            continue;
        }
        if prev_line == Some(line) {
            repeat_count += 1;
        } else {
            flush_repeats(&mut deduped, prev_line, repeat_count);
            prev_line = Some(line);
            repeat_count = 1;
        }
    }
    flush_repeats(&mut deduped, prev_line, repeat_count);

    let effective_max = max_lines.max(12);
    let mut final_lines: Vec<String> = if deduped.len() > effective_max {
        let head_n = (effective_max * 2) / 5;
        let tail_n = effective_max.saturating_sub(head_n).saturating_sub(1);
        let omitted = deduped.len().saturating_sub(head_n + tail_n);
        let mut combined = Vec::with_capacity(effective_max + 2);
        combined.extend_from_slice(&deduped[..head_n]);
        combined.push(format!("... [{omitted} lines omitted by RTK summarizer] ..."));
        combined.extend_from_slice(&deduped[deduped.len().saturating_sub(tail_n)..]);
        combined
    } else {
        deduped
    };

    if stripped_pass_count > 0 {
        final_lines.push(format!(
            "[RTK: filtered {stripped_pass_count} passing/progress lines]"
        ));
    }

    let summarized = final_lines.join("\n");
    let saved = raw_bytes.saturating_sub(summarized.len());
    (summarized, saved)
}

/// Writes full raw output to `<workspace>/.airlock/cache/cmd_<sha12>.log` when significantly
/// compressed, returning a deterministic 1-line Tee Recovery pointer for `batch_inspect`.
fn write_tee_recovery_log(ws_root: &Path, raw: &str, summarized_len: usize) -> Option<String> {
    if raw.len() <= summarized_len.saturating_add(240) {
        return None;
    }
    let hash = sha256_hex(raw.as_bytes());
    let sha12 = &hash[..12.min(hash.len())];
    let cache_dir = ws_root.join(".airlock").join("cache");
    std::fs::create_dir_all(&cache_dir).ok()?;
    let rel_path = format!(".airlock/cache/cmd_{sha12}.log");
    let full_path = cache_dir.join(format!("cmd_{sha12}.log"));
    std::fs::write(&full_path, raw).ok()?;
    let saved_pct = ((raw.len().saturating_sub(summarized_len)) * 100) / raw.len().max(1);
    Some(format!(
        "[TEE_RECOVERY: raw_bytes={} saved={}% — full log saved at '{rel_path}'; inspect via batch_inspect(read_slices=[{{path: '{rel_path}', start_line: 1, end_line: 120}}])]",
        raw.len(),
        saved_pct
    ))
}

const MAX_SHELL_STREAM_BYTES: usize = 4 * 1024 * 1024;

async fn read_pipe_capped<R: tokio::io::AsyncRead + Unpin>(
    mut pipe: R,
    max_bytes: usize,
) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut dropped_bytes: usize = 0;

    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let remaining = max_bytes - buf.len();
                    let take = n.min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    dropped_bytes = dropped_bytes.saturating_add(n.saturating_sub(take));
                } else {
                    dropped_bytes = dropped_bytes.saturating_add(n);
                }
            }
            Err(_) => break,
        }
    }

    if dropped_bytes > 0 {
        let cap_mb = (max_bytes / (1024 * 1024)).max(1);
        let notice = format!(
            "\n... [output truncated at {} MB cap; {} additional bytes discarded] ...\n",
            cap_mb, dropped_bytes
        );
        buf.extend_from_slice(notice.as_bytes());
    }
    buf
}

pub(crate) async fn run_shell_raw(
    root: &Path,
    command: &str,
    timeout_secs: u64,
) -> Result<(i32, String, String), String> {
    let mut cmd = build_shell_command(root, command);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan perintah '{command}': {e}"))?;

    let _containment = crate::os_sandbox::attach_child_containment(
        child.id(),
        Some(crate::system_profile::SystemProfile::current().max_job_memory_mb()),
        Some(64),
    );

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move {
        match stdout_pipe {
            Some(pipe) => read_pipe_capped(pipe, MAX_SHELL_STREAM_BYTES).await,
            None => Vec::new(),
        }
    });

    let stderr_task = tokio::spawn(async move {
        match stderr_pipe {
            Some(pipe) => read_pipe_capped(pipe, MAX_SHELL_STREAM_BYTES).await,
            None => Vec::new(),
        }
    });

    let mut guard = ChildTreeGuard::new(child);
    let wait_res = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        guard.child_mut().expect("child present").wait(),
    )
    .await;

    match wait_res {
        Ok(Ok(status)) => {
            guard.disarm();
            let out_bytes = tokio::time::timeout(Duration::from_secs(2), stdout_task)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let err_bytes = tokio::time::timeout(Duration::from_secs(2), stderr_task)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();

            let exit_code = status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out_bytes).to_string();
            let stderr = String::from_utf8_lossy(&err_bytes).to_string();
            Ok((exit_code, stdout, stderr))
        }
        Ok(Err(e)) => {
            guard.kill_tree_now();
            Err(format!("Gagal menunggu output perintah: {e}"))
        }
        Err(_) => {
            guard.kill_tree_now();
            Err(format!("Perintah timeout setelah {timeout_secs} detik."))
        }
    }
}

pub(crate) async fn exec_run_command(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    run_command_with_tool_name(state, source, ws, args, "run_command_compressed", false).await
}

pub(crate) async fn exec_run_command_unified(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "run".to_string());

    match action.as_str() {
        "run" => run_command_with_tool_name(state, source, ws, args, "run_command", true).await,
        "start" => {
            let commands = parse_run_commands(args)?;
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(180);
            let (summary, _rx) = jobs::start_pipeline_job_for_source(
                state,
                &ws.canon_root,
                &commands,
                label,
                timeout_secs,
                Some(ws.alias.clone()),
                Some(source.to_string()),
            )
            .await?;

            state
                .record_audit(
                    AuditEntry {
                        id: AppState::next_audit_id(),
                        timestamp: AppState::now_timestamp(),
                        source: source.to_string(),
                        tool_name: "run_command".to_string(),
                        target_path: None,
                        summary: format!("Started job {}: {}", summary.job_id, summary.command),
                        diff_text: None,
                        can_revert: false,
                        reverted: false,
                        tokens_saved: 0,
                        original_content: None,
                        original_blob_hash: None,
                        file_existed_before: false,
                        post_edit_hash: None,
                        group_id: None,
                        move_from_path: None,
                        workspace_id: Some(ws.id.clone()),
                        workspace_alias: Some(ws.alias.clone()),
                        workspace_root: Some(ws.clean_path.clone()),
                        pack_id: None,
                    },
                    0,
                )
                .await;

            let poll_wait_secs = state.config.read().await.effective_webmcp_poll_wait_secs();
            Ok(format!(
                "JOB_STARTED: {}\nWORKSPACE: @{}\nCOMMAND: {}\nSTATUS: running\nGunakan run_command(action=\"poll\", job_id=\"{}\", from_line=0) — tool ini otomatis menunggu s.d. {} detik hingga selesai tanpa perlu perintah sleep.",
                summary.job_id, ws.alias, summary.command, summary.job_id, poll_wait_secs
            ))
        }
        _ => Err(format!(
            "Parameter 'action' tidak valid ('{action}'). Pilih: run, start, poll, atau stop."
        )),
    }
}

fn parse_run_commands(args: &Value) -> Result<Vec<String>, String> {
    let single = args
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let multi = match args.get("commands") {
        Some(v) if !v.is_null() => {
            let list: Vec<String> = serde_json::from_value(v.clone())
                .map_err(|e| format!("Format 'commands' tidak valid: {e}"))?;
            let cleaned: Vec<String> = list
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if cleaned.is_empty() {
                return Err("Array 'commands' tidak boleh kosong.".to_string());
            }
            if cleaned.len() > 5 {
                return Err(format!(
                    "Pipeline maksimal 5 command sekaligus (diterima {}).",
                    cleaned.len()
                ));
            }
            Some(cleaned)
        }
        _ => None,
    };

    match (single, multi) {
        (Some(_), Some(_)) => {
            Err("Isi salah satu: 'command' (tunggal) ATAU 'commands' (array 1..5), bukan keduanya.".to_string())
        }
        (Some(cmd), None) => Ok(vec![cmd]),
        (None, Some(cmds)) => Ok(cmds),
        (None, None) => Err("Argumen 'command' atau 'commands' wajib diisi.".to_string()),
    }
}

async fn run_command_with_tool_name(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
    audit_tool_name: &str,
    is_unified: bool,
) -> Result<String, String> {
    let commands = parse_run_commands(args)?;
    let (cmd_policy, cmd_allowlist) = state.command_policy_and_allowlist().await;
    for cmd in &commands {
        validate_command_with_policy(cmd, &cmd_policy, &cmd_allowlist)?;
    }

    let max_lines = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .clamp(12, 200) as usize;

    let (default_promote_secs, poll_wait_secs, rpc_timeout_secs) = {
        let cfg = state.config.read().await;
        (
            cfg.effective_webmcp_auto_promote_secs(),
            cfg.effective_webmcp_poll_wait_secs(),
            cfg.effective_webmcp_rpc_timeout_secs(),
        )
    };
    let explicit_promote = args
        .get("auto_promote_secs")
        .and_then(|v| v.as_u64())
        .map(|s| s.clamp(1, 25));
    let promote_secs = explicit_promote.or_else(|| {
        if source == "WebMCP" || commands.len() > 1 {
            Some(default_promote_secs)
        } else {
            None
        }
    });

    if let Some(p_secs) = promote_secs {
        let bg_timeout = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(300)
            .clamp(15, 1800);
        let cmd_display = commands.join(" && ");
        let cmd_label: String = cmd_display.chars().take(48).collect();
        let (summary, mut done_rx) = jobs::start_pipeline_job_for_source(
            state,
            &ws.canon_root,
            &commands,
            Some(format!("Auto: {cmd_label}")),
            bg_timeout,
            Some(ws.alias.clone()),
            Some(source.to_string()),
        )
        .await?;

        let finished_in_time =
            tokio::time::timeout(Duration::from_secs(p_secs), done_rx.wait_for(|&d| d))
                .await
                .is_ok();

        if finished_in_time {
            let (code, compressed, saved_approx) =
                if let Some((_, exit_opt, _, out, _)) =
                    jobs::get_job_snapshot_output(state, &summary.job_id, max_lines.max(200)).await
                {
                    let c = exit_opt.unwrap_or(0);
                    let (mut rtk_out, saved_bytes) =
                        summarize_command_output_rtk(&cmd_display, &out, max_lines);
                    if let Some(tee) = write_tee_recovery_log(&ws.canon_root, &out, rtk_out.len()) {
                        rtk_out.push('\n');
                        rtk_out.push_str(&tee);
                    }
                    (c, rtk_out, saved_bytes / 4)
                } else {
                    (0, String::new(), 0)
                };

            state
                .record_audit(
                    AuditEntry {
                        id: AppState::next_audit_id(),
                        timestamp: AppState::now_timestamp(),
                        source: source.to_string(),
                        tool_name: audit_tool_name.to_string(),
                        target_path: None,
                        summary: format!("$ {cmd_display} (exit {code})"),
                        diff_text: Some(compressed.clone()),
                        can_revert: false,
                        reverted: false,
                        tokens_saved: saved_approx,
                        original_content: None,
                        original_blob_hash: None,
                        file_existed_before: false,
                        post_edit_hash: None,
                        group_id: None,
                        move_from_path: None,
                        workspace_id: Some(ws.id.clone()),
                        workspace_alias: Some(ws.alias.clone()),
                        workspace_root: Some(ws.clean_path.clone()),
                        pack_id: None,
                    },
                    0,
                )
                .await;

            return Ok(format!("EXIT CODE: {code}\n{compressed}"));
        }

        // Still running after promote_secs -> hand off safely to Background Job Manager
        let (elapsed, recent, total_lines) =
            if let Some((_, _, el, out, tot)) =
                jobs::get_job_snapshot_output(state, &summary.job_id, 20).await
            {
                (el, out, tot)
            } else {
                (p_secs, String::new(), 0)
            };

        state
            .record_audit(
                AuditEntry {
                    id: AppState::next_audit_id(),
                    timestamp: AppState::now_timestamp(),
                    source: source.to_string(),
                    tool_name: audit_tool_name.to_string(),
                    target_path: None,
                    summary: format!("$ {cmd_display} (auto-promoted -> {})", summary.job_id),
                    diff_text: Some(recent.clone()),
                    can_revert: false,
                    reverted: false,
                    tokens_saved: 0,
                    original_content: None,
                    original_blob_hash: None,
                    file_existed_before: false,
                    post_edit_hash: None,
                    group_id: None,
                    move_from_path: None,
                    workspace_id: Some(ws.id.clone()),
                    workspace_alias: Some(ws.alias.clone()),
                    workspace_root: Some(ws.clean_path.clone()),
                    pack_id: None,
                },
                0,
            )
            .await;

        let hint_line = if is_unified {
            format!(
                "Command exceeded {}s sync window and is continuing in background. Call run_command(action=\"poll\", job_id=\"{}\", from_line={}) (auto long-polls up to {}s; do NOT run sleep), or run_command(action=\"stop\", job_id=\"{}\") to cancel.",
                p_secs, summary.job_id, total_lines, poll_wait_secs, summary.job_id
            )
        } else {
            format!(
                "Command exceeded {}s sync window and is continuing in background. Call poll_command_job(job_id=\"{}\", from_line={}) (it automatically long-polls up to {}s; do NOT run sleep), or stop_command_job(job_id=\"{}\") to cancel.",
                p_secs, summary.job_id, total_lines, poll_wait_secs, summary.job_id
            )
        };

        return Ok(format!(
            "AUTO_PROMOTED_TO_BACKGROUND_JOB\nJOB_ID: {}\nWORKSPACE: @{}\nSTATUS: running\nELAPSED: {}s\nNEXT_FROM_LINE: {}\nHINT: {}\nRECENT OUTPUT:\n{}",
            summary.job_id,
            ws.alias,
            elapsed,
            total_lines,
            hint_line,
            if recent.is_empty() {
                "(waiting for output...)"
            } else {
                recent.as_str()
            }
        ));
    }

    let command = &commands[0];
    let max_timeout = if source == "WebMCP" {
        rpc_timeout_secs.saturating_sub(2).max(20)
    } else {
        60
    };
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(18)
        .clamp(1, max_timeout);

    let ver_snap = state
        .verification_tracker
        .snapshot_for_command_async(
            ws.canon_root.clone(),
            ws.id.clone(),
            command.to_string(),
            None,
            false,
        )
        .await;

    let (exit_code, stdout, stderr) = match run_shell_raw(&ws.canon_root, command, timeout_secs).await
    {
        Ok(res) => res,
        Err(err) => {
            if let Some(snap) = ver_snap {
                state
                    .verification_tracker
                    .record_run_outcome_async(snap, None, err.clone())
                    .await;
            }
            return Err(err);
        }
    };
    let combined_raw = if stderr.is_empty() {
        stdout.clone()
    } else if stdout.is_empty() {
        stderr.clone()
    } else {
        format!("{stdout}\n[stderr]\n{stderr}")
    };
    let (mut compressed, saved_bytes) = if is_test_or_build_command(command) {
        summarize_command_output_rtk(command, &combined_raw, max_lines)
    } else {
        compress_output(&stdout, &stderr, max_lines)
    };
    if let Some(snap) = ver_snap {
        state
            .verification_tracker
            .record_run_outcome_async(snap, Some(exit_code), compressed.clone())
            .await;
    }
    if let Some(tee) = write_tee_recovery_log(&ws.canon_root, &combined_raw, compressed.len()) {
        compressed.push('\n');
        compressed.push_str(&tee);
    }
    let tokens_saved = saved_bytes / 4;

    state
        .record_audit(
            AuditEntry {
                id: AppState::next_audit_id(),
                timestamp: AppState::now_timestamp(),
                source: source.to_string(),
                tool_name: audit_tool_name.to_string(),
                target_path: None,
                summary: format!("$ {command} (exit {exit_code})"),
                diff_text: Some(compressed.clone()),
                can_revert: false,
                reverted: false,
                tokens_saved,
                original_content: None,
                original_blob_hash: None,
                file_existed_before: false,
                post_edit_hash: None,
                group_id: None,
                move_from_path: None,
                workspace_id: Some(ws.id.clone()),
                workspace_alias: Some(ws.alias.clone()),
                workspace_root: Some(ws.clean_path.clone()),
                pack_id: None,
            },
            0,
        )
        .await;

    Ok(format!("EXIT CODE: {exit_code}\n{compressed}"))
}

#[cfg(test)]
mod rtk_tests {
    use super::*;

    #[test]
    fn test_rtk_summarizer_filters_passing_tests_dedups_and_writes_tee() {
        let mut raw = String::new();
        raw.push_str("   Compiling tauri-mcp-hub v0.3.5\n");
        for i in 1..=25 {
            raw.push_str(&format!("test suite::case_{i} ... ok\n"));
        }
        raw.push_str("test suite::failing_case ... FAILED\n");
        for _ in 0..4 {
            raw.push_str("assertion failed: left == right\n");
        }
        raw.push_str("test result: FAILED. 25 passed; 1 failed; 0 ignored\n");

        let (summary, saved) = summarize_command_output_rtk("cargo test", &raw, 30);
        assert!(saved > 0);
        assert!(!summary.contains("test suite::case_1 ... ok"));
        assert!(summary.contains("test suite::failing_case ... FAILED"));
        assert!(summary.contains("[repeated 3x]"));
        assert!(summary.contains("test result: FAILED. 25 passed; 1 failed"));
        assert!(summary.contains("[RTK: filtered 26 passing/progress lines]"));

        let dir = std::env::temp_dir().join("smart_mcp_rtk_tee_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tee = write_tee_recovery_log(&dir, &raw, summary.len()).unwrap();
        assert!(tee.contains("[TEE_RECOVERY:"));
        assert!(tee.contains(".airlock/cache/cmd_"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
