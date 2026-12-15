use crate::memory_store::{
    EpisodeRecord, MemoryStore, TraceSpanRecord, TRACE_INPUT_SUMMARY_MAX_CHARS,
};
use crate::process_util::{
    build_shell_command, configure_child_process_group, kill_pid_tree, terminate_and_reap_child,
};
use crate::security::{ansi_regex, compress_output, validate_command_with_policy};
use crate::state::AppState;
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::tauri_compat::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{oneshot, watch, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Killed,
    TimedOut,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobSummary {
    pub job_id: String,
    pub command: String,
    pub label: Option<String>,
    #[serde(default)]
    pub workspace_alias: Option<String>,
    #[serde(default)]
    pub mcp_task_id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub started_at: String,
    pub elapsed_secs: u64,
    #[serde(default)]
    pub timeout_secs: u64,
    pub line_count: usize,
    #[serde(default)]
    pub idle_secs: u64,
    #[serde(default)]
    pub last_line: Option<String>,
    #[serde(default)]
    pub stall_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobLogsDelta {
    pub summary: JobSummary,
    pub lines: Vec<String>,
    pub from_line: usize,
    pub next_from_line: usize,
    pub truncated_earlier: bool,
}

pub struct ManagedJob {
    pub job_id: String,
    pub command: String,
    pub label: Option<String>,
    pub workspace_alias: Option<String>,
    pub mcp_task_id: Option<String>,
    pub source: Option<String>,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub started_at: String,
    pub started_instant: Instant,
    pub last_output_instant: Instant,
    pub timeout_secs: u64,
    pub finished_elapsed_secs: Option<u64>,
    pub lines: Vec<String>,
    pub total_lines_seen: usize,
    pub pid: Option<u32>,
    pub kill_tx: Option<oneshot::Sender<()>>,
    pub done_rx: watch::Receiver<bool>,
}

fn truncate_preview_line(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    let mut out = String::new();
    let mut chars = trimmed.chars();
    for _ in 0..max_chars {
        match chars.next() {
            Some(c) => out.push(c),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

pub(crate) fn detect_stall_or_lock_hint(lines: &[String], idle_secs: u64) -> Option<String> {
    let tail_joined = lines
        .iter()
        .rev()
        .take(6)
        .map(|s| s.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");

    const LOCK_PATTERNS: &[&str] = &[
        "blocking waiting for file lock",
        "waiting for lock",
        "could not get lock",
        "being used by another process",
        "ebusy:",
    ];
    if LOCK_PATTERNS.iter().any(|p| tail_joined.contains(p)) {
        return Some(
            "Terdeteksi file/build lock contention (kemungkinan proses lain atau `tauri dev` sedang memakai folder target/)."
                .to_string(),
        );
    }

    const PROMPT_PATTERNS: &[&str] = &[
        "enter passphrase",
        "password for",
        "username for",
        "press any key",
        "[y/n]",
        "(y/n)",
        "are you sure you want to continue",
    ];
    if PROMPT_PATTERNS.iter().any(|p| tail_joined.contains(p)) {
        return Some(
            "Terdeteksi indikasi prompt interaktif meskipun stdin ditutup; pertimbangkan stop_command_job dan jalankan dengan flag non-interaktif."
                .to_string(),
        );
    }

    if idle_secs >= 25 {
        return Some(format!(
            "Tidak ada output baru selama {idle_secs}s (kemungkinan kompilasi berat, lock contention, atau proses macet)."
        ));
    }

    None
}

impl ManagedJob {
    fn to_summary(&self) -> JobSummary {
        let elapsed_secs = self
            .finished_elapsed_secs
            .unwrap_or_else(|| self.started_instant.elapsed().as_secs());
        let idle_secs = if self.status == JobStatus::Running {
            self.last_output_instant.elapsed().as_secs()
        } else {
            0
        };
        let last_line = self
            .lines
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| truncate_preview_line(l, 140));
        let stall_hint = if self.status == JobStatus::Running {
            detect_stall_or_lock_hint(&self.lines, idle_secs)
        } else {
            None
        };
        JobSummary {
            job_id: self.job_id.clone(),
            command: self.command.clone(),
            label: self.label.clone(),
            workspace_alias: self.workspace_alias.clone(),
            mcp_task_id: self.mcp_task_id.clone(),
            source: self.source.clone(),
            status: self.status,
            exit_code: self.exit_code,
            started_at: self.started_at.clone(),
            elapsed_secs,
            timeout_secs: self.timeout_secs,
            line_count: self.total_lines_seen,
            idle_secs,
            last_line,
            stall_hint,
        }
    }
}

pub struct JobManager {
    pub jobs: Arc<RwLock<HashMap<String, ManagedJob>>>,
}

impl Default for JobManager {
    fn default() -> Self {
        Self {
            jobs: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

fn clean_log_line(raw: &str, ansi_re: &Regex) -> Option<String> {
    let stripped = ansi_re.replace_all(raw, "");
    let final_seg = stripped.rsplit('\r').next().unwrap_or("");
    let trimmed = final_seg.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn emit_job_update(app_handle: &Option<AppHandle>, summary: &JobSummary) {
    if let Some(app) = app_handle {
        let _ = app.emit("job-updated", summary);
    }
}

fn spawn_pipe_reader<R>(
    pipe: Option<R>,
    jobs_map: Arc<RwLock<HashMap<String, ManagedJob>>>,
    job_id: String,
    ansi_re: &'static Regex,
    prefix: &'static str,
) -> Option<tokio::task::JoinHandle<()>>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let stream = pipe?;
    Some(tokio::spawn(async move {
        let mut reader = BufReader::new(stream).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if let Some(cleaned) = clean_log_line(&line, ansi_re) {
                let entry = if prefix.is_empty() {
                    cleaned
                } else {
                    format!("{prefix}{cleaned}")
                };
                append_job_log_line(&jobs_map, &job_id, entry).await;
            }
        }
    }))
}

async fn append_job_log_line(
    jobs_map: &Arc<RwLock<HashMap<String, ManagedJob>>>,
    job_id: &str,
    entry: String,
) {
    let mut guard = jobs_map.write().await;
    if let Some(job) = guard.get_mut(job_id) {
        job.last_output_instant = Instant::now();
        job.total_lines_seen += 1;
        job.lines.push(entry);
        if job.lines.len() > 2000 {
            let excess = job.lines.len() - 2000;
            job.lines.drain(0..excess);
        }
    }
}

fn spawn_job_tick_emitter(
    app_handle: &Option<AppHandle>,
    jobs_map: Arc<RwLock<HashMap<String, ManagedJob>>>,
    job_id: String,
    mut done_tick: watch::Receiver<bool>,
) {
    let Some(app_for_tick) = app_handle.clone() else {
        return;
    };
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let sum_opt = {
                        let guard = jobs_map.read().await;
                        guard
                            .get(&job_id)
                            .filter(|j| j.status == JobStatus::Running)
                            .map(ManagedJob::to_summary)
                    };
                    if let Some(sum) = sum_opt {
                        let _ = app_for_tick.emit("job-updated", &sum);
                    } else {
                        break;
                    }
                }
                res = done_tick.changed() => {
                    if res.is_err() || *done_tick.borrow() {
                        break;
                    }
                }
            }
        }
    });
}

async fn drain_pipe_readers(
    h_out: Option<tokio::task::JoinHandle<()>>,
    h_err: Option<tokio::task::JoinHandle<()>>,
) {
    for h in [h_out, h_err].into_iter().flatten() {
        let _ = tokio::time::timeout(Duration::from_millis(150), h).await;
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub async fn start_job(
    state: &AppState,
    root: &Path,
    command: &str,
    label: Option<String>,
    timeout_secs: u64,
) -> Result<JobSummary, String> {
    let (summary, _rx) =
        start_job_with_handle(state, root, command, label, timeout_secs, None).await?;
    Ok(summary)
}

async fn resolve_handoff_job_ctx(
    state: &AppState,
    workspace_alias: Option<&str>,
    source: Option<&str>,
) -> Option<(Arc<crate::handoff::HandoffCoordinator>, crate::workspace::ResolvedWorkspace)> {
    if !source.is_some_and(crate::handoff::is_webmcp_source) {
        return None;
    }
    if !state.config.read().await.webmcp_auto_handoff_dir {
        return None;
    }
    let ws = crate::workspace::resolve_workspace(state, workspace_alias, None)
        .await
        .ok()?;
    if ws.effective_guardrail == "read_only" {
        return None;
    }
    crate::handoff::prime_job_handoff_context(state, &ws).await;
    Some((state.handoff_manager.inner.clone(), ws))
}

async fn resolve_job_workspace_id(state: &AppState, workspace_alias: Option<&str>) -> String {
    if let Ok(ws) = crate::workspace::resolve_workspace(state, workspace_alias, None).await {
        if !ws.id.trim().is_empty() {
            return ws.id;
        }
    }
    if let Some(alias) = workspace_alias.map(str::trim).filter(|s| !s.is_empty()) {
        return alias.trim_start_matches('@').to_string();
    }
    let def = state.default_workspace_id.read().await.clone();
    if !def.trim().is_empty() {
        def
    } else {
        "default".to_string()
    }
}

fn normalize_trace_input(command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.chars().count() <= TRACE_INPUT_SUMMARY_MAX_CHARS {
        return trimmed.to_string();
    }
    let keep = TRACE_INPUT_SUMMARY_MAX_CHARS.saturating_sub(3);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push_str("...");
    out
}

#[allow(clippy::too_many_arguments)]
fn capture_job_outcome_in_store(
    store: &MemoryStore,
    workspace_id: &str,
    job_id: &str,
    command: &str,
    final_status: JobStatus,
    exit_code: Option<i32>,
    duration_ms: i64,
    output_lines: &[String],
) -> Result<(), String> {
    let trace_status = match final_status {
        JobStatus::Completed => "ok",
        JobStatus::Failed | JobStatus::TimedOut => "error",
        JobStatus::Running | JobStatus::Killed => return Ok(()),
    };

    let input_summary = normalize_trace_input(command);
    let raw_output = output_lines.join("\n");
    let (compressed_tail, _) = if raw_output.trim().is_empty() {
        (String::new(), 0)
    } else {
        compress_output(&raw_output, "", 20)
    };

    if final_status == JobStatus::Completed && exit_code == Some(0) {
        if let Ok(recent_spans) = store.query_traces(workspace_id, 50, None) {
            if let Some(prev_same_cmd) = recent_spans
                .iter()
                .find(|span| span.tool_name == "run_command" && span.input_summary == input_summary)
            {
                if prev_same_cmd.status == "error" {
                    let trigger_text = if prev_same_cmd.output_summary.trim().is_empty() {
                        format!("Command failed previously: {}", command.trim())
                    } else {
                        format!(
                            "Command failed previously: {}\n{}",
                            command.trim(),
                            prev_same_cmd.output_summary.trim()
                        )
                    };
                    let resolution_text = if compressed_tail.trim().is_empty() {
                        format!("Command succeeded: {}", command.trim())
                    } else {
                        format!(
                            "Command succeeded: {}\n{}",
                            command.trim(),
                            compressed_tail.trim()
                        )
                    };
                    let _ = store.record_episode(EpisodeRecord {
                        id: String::new(),
                        workspace_id: workspace_id.to_string(),
                        kind: "error_fix_pass".to_string(),
                        trigger_text,
                        resolution_text,
                        linked_files: Vec::new(),
                        evidence_exit_code: exit_code,
                        created_at: String::new(),
                        consolidated: false,
                    });
                }
            }
        }
    }

    store.record_trace_span(TraceSpanRecord {
        id: String::new(),
        session_id: job_id.to_string(),
        workspace_id: workspace_id.to_string(),
        parent_span_id: None,
        tool_name: "run_command".to_string(),
        status: trace_status.to_string(),
        duration_ms: duration_ms.max(0),
        tokens_est: 0,
        input_summary,
        output_summary: compressed_tail,
        created_at: String::new(),
    })?;

    Ok(())
}

fn spawn_best_effort_job_capture(
    workspace_id: String,
    job_id: String,
    command: String,
    final_status: JobStatus,
    exit_code: Option<i32>,
    duration_ms: i64,
    output_lines: Vec<String>,
) {
    if !matches!(
        final_status,
        JobStatus::Completed | JobStatus::Failed | JobStatus::TimedOut
    ) {
        return;
    }

    tokio::task::spawn_blocking(move || {
        if let Ok(store) = MemoryStore::open_default() {
            let _ = capture_job_outcome_in_store(
                &store,
                &workspace_id,
                &job_id,
                &command,
                final_status,
                exit_code,
                duration_ms,
                &output_lines,
            );
        }
    });
}

pub async fn start_job_with_handle(
    state: &AppState,
    root: &Path,
    command: &str,
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    start_job_for_source(
        state,
        root,
        command,
        label,
        timeout_secs,
        workspace_alias,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn register_and_watch_managed_job(
    state: &AppState,
    mut child: tokio::process::Child,
    command: String,
    label: Option<String>,
    workspace_alias: Option<String>,
    source: Option<String>,
    effective_timeout: u64,
    capture_workspace_id: Option<String>,
    handoff_ctx: Option<(
        Arc<crate::handoff::HandoffCoordinator>,
        crate::workspace::ResolvedWorkspace,
    )>,
    verification_ctx: Option<(
        crate::verification_ledger::VerificationTracker,
        crate::verification_ledger::VerificationRunSnapshot,
    )>,
) -> (JobSummary, watch::Receiver<bool>) {
    let pid = child.id();
    let containment_guard = crate::os_sandbox::attach_child_containment(
        pid,
        Some(crate::system_profile::SystemProfile::current().max_job_memory_mb()),
        Some(64),
    );
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let token = AppState::generate_token();
    let job_id = format!("job-{}", &token[..8]);
    let started_at = AppState::now_timestamp();
    let (kill_tx, kill_rx) = oneshot::channel::<()>();
    let (done_tx, done_rx) = watch::channel(false);
    let mcp_task_id = crate::mcp_tasks::current_task_id();

    let started_instant = Instant::now();
    let managed = ManagedJob {
        job_id: job_id.clone(),
        command,
        label,
        workspace_alias,
        mcp_task_id,
        source,
        status: JobStatus::Running,
        exit_code: None,
        started_at,
        started_instant,
        last_output_instant: started_instant,
        timeout_secs: effective_timeout,
        finished_elapsed_secs: None,
        lines: Vec::new(),
        total_lines_seen: 0,
        pid,
        kill_tx: Some(kill_tx),
        done_rx: done_rx.clone(),
    };

    let summary = managed.to_summary();
    let jobs_map = state.jobs.jobs.clone();
    {
        let mut guard = jobs_map.write().await;
        guard.insert(job_id.clone(), managed);
    }

    let app_handle = state.app_handle.read().await.clone();
    emit_job_update(&app_handle, &summary);
    spawn_job_tick_emitter(&app_handle, jobs_map.clone(), job_id.clone(), done_rx.clone());

    let ansi_re = ansi_regex();
    let h_out = spawn_pipe_reader(stdout_pipe, jobs_map.clone(), job_id.clone(), ansi_re, "");
    let h_err = spawn_pipe_reader(stderr_pipe, jobs_map.clone(), job_id.clone(), ansi_re, "[stderr] ");

    let jid_watch = job_id.clone();
    tokio::spawn(async move {
        let _containment_guard = containment_guard;
        let sleep_fut = tokio::time::sleep(Duration::from_secs(effective_timeout));
        tokio::pin!(sleep_fut);

        let (final_status, exit_code) = tokio::select! {
            wait_res = child.wait() => {
                match wait_res {
                    Ok(st) => {
                        let code = st.code().unwrap_or(-1);
                        let status = if st.success() { JobStatus::Completed } else { JobStatus::Failed };
                        (status, Some(code))
                    }
                    Err(_) => (JobStatus::Failed, Some(-1)),
                }
            }
            _ = kill_rx => {
                terminate_and_reap_child(&mut child).await;
                (JobStatus::Killed, None)
            }
            _ = &mut sleep_fut => {
                terminate_and_reap_child(&mut child).await;
                (JobStatus::TimedOut, None)
            }
        };

        drain_pipe_readers(h_out, h_err).await;

        let (updated_summary, capture_snapshot) = {
            let mut guard = jobs_map.write().await;
            if let Some(job) = guard.get_mut(&jid_watch) {
                job.status = final_status;
                job.exit_code = exit_code;
                let elapsed = job.started_instant.elapsed();
                job.finished_elapsed_secs = Some(elapsed.as_secs());
                job.kill_tx = None;
                let duration_ms = elapsed.as_millis().min(i64::MAX as u128) as i64;
                let tail_start = job.lines.len().saturating_sub(40);
                let tail_lines = job.lines[tail_start..].to_vec();
                let cmd_owned = job.command.clone();
                (
                    Some(job.to_summary()),
                    Some((cmd_owned, duration_ms, tail_lines)),
                )
            } else {
                (None, None)
            }
        };
        if let Some(sum) = updated_summary {
            emit_job_update(&app_handle, &sum);
        }
        if let Some((tracker, snap)) = verification_ctx {
            if matches!(
                final_status,
                JobStatus::Completed | JobStatus::Failed | JobStatus::TimedOut
            ) {
                let excerpt = capture_snapshot
                    .as_ref()
                    .map(|(_, _, lines)| lines.join("\n"))
                    .unwrap_or_default();
                tracker
                    .record_run_outcome_async(snap, exit_code, excerpt)
                    .await;
            }
        }
        if let Some(ws_id) = capture_workspace_id {
            if let Some((cmd_owned, duration_ms, tail_lines)) = capture_snapshot {
                spawn_best_effort_job_capture(
                    ws_id,
                    jid_watch.clone(),
                    cmd_owned,
                    final_status,
                    exit_code,
                    duration_ms,
                    tail_lines,
                );
            }
        }
        if let Some((coord, ws)) = handoff_ctx {
            crate::handoff::sync_after_job_finished(coord, jobs_map, ws, jid_watch).await;
        }
        let _ = done_tx.send(true);
    });

    (summary, done_rx)
}

pub async fn get_job_status(state: &AppState, job_id: &str) -> Option<JobStatus> {
    state
        .jobs
        .jobs
        .read()
        .await
        .get(job_id)
        .map(|j| j.status)
}

pub async fn start_direct_command_job(
    state: &AppState,
    mut cmd: tokio::process::Command,
    display_command: String,
    label: Option<String>,
    timeout_secs: u64,
    source: Option<String>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    let effective_timeout = timeout_secs.clamp(5, 1800);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    configure_child_process_group(&mut cmd);

    let child = cmd
        .spawn()
        .map_err(|e| format!("Gagal memulai background job '{display_command}': {e}"))?;

    Ok(register_and_watch_managed_job(
        state,
        child,
        display_command,
        label,
        None,
        source,
        effective_timeout,
        None,
        None,
        None,
    )
    .await)
}

pub async fn start_job_for_source(
    state: &AppState,
    root: &Path,
    command: &str,
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
    source: Option<String>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    start_job_for_source_with_verify(
        state,
        root,
        command,
        label,
        timeout_secs,
        workspace_alias,
        source,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn start_job_for_source_with_verify(
    state: &AppState,
    root: &Path,
    command: &str,
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
    source: Option<String>,
    explicit_verify_paths: Option<&[String]>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    let (cmd_policy, cmd_allowlist) = state.command_policy_and_allowlist().await;
    validate_command_with_policy(command, &cmd_policy, &cmd_allowlist)?;
    crate::os_sandbox::validate_command_escape_targets(command)?;
    let effective_timeout = timeout_secs.clamp(5, 1800);

    let handoff_ctx =
        resolve_handoff_job_ctx(state, workspace_alias.as_deref(), source.as_deref()).await;
    let capture_workspace_id = match handoff_ctx.as_ref() {
        Some((_, ws)) => ws.id.clone(),
        None => resolve_job_workspace_id(state, workspace_alias.as_deref()).await,
    };

    let verification_ctx = state
        .verification_tracker
        .snapshot_for_command_async(
            root.to_path_buf(),
            capture_workspace_id.clone(),
            command.to_string(),
            explicit_verify_paths.map(|p| p.to_vec()),
            explicit_verify_paths.is_some(),
        )
        .await
        .map(|snap| (state.verification_tracker.clone(), snap));

    let mut cmd = build_shell_command(root, command);

    let child = cmd
        .spawn()
        .map_err(|e| format!("Gagal memulai background job '{command}': {e}"))?;

    Ok(register_and_watch_managed_job(
        state,
        child,
        command.to_string(),
        label,
        workspace_alias,
        source,
        effective_timeout,
        Some(capture_workspace_id),
        handoff_ctx,
        verification_ctx,
    )
    .await)
}

/// Runs a sequential pipeline of up to 5 validated commands inside one `ManagedJob`.
/// Stops immediately on the first non-zero exit code, kill signal, or overall timeout.
#[allow(dead_code)]
pub async fn start_pipeline_job_with_handle(
    state: &AppState,
    root: &Path,
    commands: &[String],
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    start_pipeline_job_for_source(
        state,
        root,
        commands,
        label,
        timeout_secs,
        workspace_alias,
        None,
    )
    .await
}

pub async fn start_pipeline_job_for_source(
    state: &AppState,
    root: &Path,
    commands: &[String],
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
    source: Option<String>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    start_pipeline_job_for_source_with_verify(
        state,
        root,
        commands,
        label,
        timeout_secs,
        workspace_alias,
        source,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn start_pipeline_job_for_source_with_verify(
    state: &AppState,
    root: &Path,
    commands: &[String],
    label: Option<String>,
    timeout_secs: u64,
    workspace_alias: Option<String>,
    source: Option<String>,
    explicit_verify_paths: Option<&[String]>,
) -> Result<(JobSummary, watch::Receiver<bool>), String> {
    if commands.is_empty() {
        return Err("Pipeline 'commands' tidak boleh kosong.".to_string());
    }
    if commands.len() > 5 {
        return Err(format!(
            "Pipeline maksimal 5 command sekaligus (diterima {}).",
            commands.len()
        ));
    }

    let (cmd_policy, cmd_allowlist) = state.command_policy_and_allowlist().await;
    let mut validated_steps = Vec::with_capacity(commands.len());
    for cmd in commands {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return Err("Setiap step dalam pipeline 'commands' tidak boleh kosong.".to_string());
        }
        validate_command_with_policy(trimmed, &cmd_policy, &cmd_allowlist)?;
        crate::os_sandbox::validate_command_escape_targets(trimmed)?;
        validated_steps.push(trimmed.to_string());
    }

    if validated_steps.len() == 1 {
        return start_job_for_source_with_verify(
            state,
            root,
            &validated_steps[0],
            label,
            timeout_secs,
            workspace_alias,
            source,
            explicit_verify_paths,
        )
        .await;
    }

    let handoff_ctx =
        resolve_handoff_job_ctx(state, workspace_alias.as_deref(), source.as_deref()).await;
    let capture_workspace_id = match handoff_ctx.as_ref() {
        Some((_, ws)) => ws.id.clone(),
        None => resolve_job_workspace_id(state, workspace_alias.as_deref()).await,
    };

    let full_cmd = validated_steps.join(" && ");
    let verification_ctx = state
        .verification_tracker
        .snapshot_for_command_async(
            root.to_path_buf(),
            capture_workspace_id.clone(),
            full_cmd.clone(),
            explicit_verify_paths.map(|p| p.to_vec()),
            explicit_verify_paths.is_some(),
        )
        .await
        .map(|snap| (state.verification_tracker.clone(), snap));

    let effective_timeout = timeout_secs.clamp(5, 1800);
    let token = AppState::generate_token();
    let job_id = format!("job-{}", &token[..8]);
    let started_at = AppState::now_timestamp();
    let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
    let (done_tx, done_rx) = watch::channel(false);
    let mcp_task_id = crate::mcp_tasks::current_task_id();
    let started_instant = Instant::now();

    let managed = ManagedJob {
        job_id: job_id.clone(),
        command: full_cmd,
        label,
        workspace_alias,
        mcp_task_id,
        source,
        status: JobStatus::Running,
        exit_code: None,
        started_at,
        started_instant,
        last_output_instant: started_instant,
        timeout_secs: effective_timeout,
        finished_elapsed_secs: None,
        lines: Vec::new(),
        total_lines_seen: 0,
        pid: None,
        kill_tx: Some(kill_tx),
        done_rx: done_rx.clone(),
    };

    let summary = managed.to_summary();
    let jobs_map = state.jobs.jobs.clone();
    {
        let mut guard = jobs_map.write().await;
        guard.insert(job_id.clone(), managed);
    }

    let app_handle = state.app_handle.read().await.clone();
    emit_job_update(&app_handle, &summary);
    spawn_job_tick_emitter(&app_handle, jobs_map.clone(), job_id.clone(), done_rx.clone());

    let root_owned = root.to_path_buf();
    let jid_watch = job_id.clone();
    let ansi_re = ansi_regex();
    let total_steps = validated_steps.len();

    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(effective_timeout);
        let mut final_status = JobStatus::Completed;
        let mut final_exit_code = Some(0);

        for (idx, cmd_str) in validated_steps.iter().enumerate() {
            if kill_rx.try_recv().is_ok() {
                final_status = JobStatus::Killed;
                final_exit_code = None;
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                append_job_log_line(
                    &jobs_map,
                    &jid_watch,
                    format!("[TIMEOUT setelah {}s sebelum step {}/{}]", effective_timeout, idx + 1, total_steps),
                )
                .await;
                final_status = JobStatus::TimedOut;
                final_exit_code = None;
                break;
            }

            append_job_log_line(
                &jobs_map,
                &jid_watch,
                format!("[STEP {}/{}] $ {}", idx + 1, total_steps, cmd_str),
            )
            .await;

            let mut cmd = build_shell_command(&root_owned, cmd_str);
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    append_job_log_line(
                        &jobs_map,
                        &jid_watch,
                        format!("[STEP {}/{} spawn error: {}]", idx + 1, total_steps, e),
                    )
                    .await;
                    final_status = JobStatus::Failed;
                    final_exit_code = Some(-1);
                    break;
                }
            };

            let step_pid = child.id();
            let _step_containment = crate::os_sandbox::attach_child_containment(
                step_pid,
                Some(crate::system_profile::SystemProfile::current().max_job_memory_mb()),
                Some(64),
            );
            {
                let mut guard = jobs_map.write().await;
                if let Some(job) = guard.get_mut(&jid_watch) {
                    job.pid = step_pid;
                }
            }

            let h_out = spawn_pipe_reader(child.stdout.take(), jobs_map.clone(), jid_watch.clone(), ansi_re, "");
            let h_err = spawn_pipe_reader(child.stderr.take(), jobs_map.clone(), jid_watch.clone(), ansi_re, "[stderr] ");

            enum StepOutcome {
                Exited(std::io::Result<std::process::ExitStatus>),
                Killed,
                TimedOut,
            }

            let outcome = tokio::select! {
                res = child.wait() => StepOutcome::Exited(res),
                _ = &mut kill_rx => {
                    terminate_and_reap_child(&mut child).await;
                    StepOutcome::Killed
                }
                _ = tokio::time::sleep_until(deadline) => {
                    terminate_and_reap_child(&mut child).await;
                    StepOutcome::TimedOut
                }
            };

            drain_pipe_readers(h_out, h_err).await;
            {
                let mut guard = jobs_map.write().await;
                if let Some(job) = guard.get_mut(&jid_watch) {
                    job.pid = None;
                }
            }

            match outcome {
                StepOutcome::Exited(Ok(st)) => {
                    let code = st.code().unwrap_or(-1);
                    append_job_log_line(
                        &jobs_map,
                        &jid_watch,
                        format!("[STEP {}/{} exit={}]", idx + 1, total_steps, code),
                    )
                    .await;
                    if !st.success() {
                        final_status = JobStatus::Failed;
                        final_exit_code = Some(code);
                        break;
                    }
                    final_exit_code = Some(code);
                }
                StepOutcome::Exited(Err(e)) => {
                    append_job_log_line(
                        &jobs_map,
                        &jid_watch,
                        format!("[STEP {}/{} wait error: {}]", idx + 1, total_steps, e),
                    )
                    .await;
                    final_status = JobStatus::Failed;
                    final_exit_code = Some(-1);
                    break;
                }
                StepOutcome::Killed => {
                    append_job_log_line(
                        &jobs_map,
                        &jid_watch,
                        format!("[STEP {}/{} KILLED]", idx + 1, total_steps),
                    )
                    .await;
                    final_status = JobStatus::Killed;
                    final_exit_code = None;
                    break;
                }
                StepOutcome::TimedOut => {
                    append_job_log_line(
                        &jobs_map,
                        &jid_watch,
                        format!("[STEP {}/{} TIMED OUT after {}s]", idx + 1, total_steps, effective_timeout),
                    )
                    .await;
                    final_status = JobStatus::TimedOut;
                    final_exit_code = None;
                    break;
                }
            }
        }

        let (updated_summary, capture_snapshot) = {
            let mut guard = jobs_map.write().await;
            if let Some(job) = guard.get_mut(&jid_watch) {
                job.pid = None;
                job.status = final_status;
                job.exit_code = final_exit_code;
                let elapsed = job.started_instant.elapsed();
                job.finished_elapsed_secs = Some(elapsed.as_secs());
                job.kill_tx = None;
                let duration_ms = elapsed.as_millis().min(i64::MAX as u128) as i64;
                let tail_start = job.lines.len().saturating_sub(40);
                let tail_lines = job.lines[tail_start..].to_vec();
                let cmd_owned = job.command.clone();
                (
                    Some(job.to_summary()),
                    Some((cmd_owned, duration_ms, tail_lines)),
                )
            } else {
                (None, None)
            }
        };
        if let Some(sum) = updated_summary {
            emit_job_update(&app_handle, &sum);
        }
        if let Some((tracker, snap)) = verification_ctx {
            if matches!(
                final_status,
                JobStatus::Completed | JobStatus::Failed | JobStatus::TimedOut
            ) {
                let excerpt = capture_snapshot
                    .as_ref()
                    .map(|(_, _, lines)| lines.join("\n"))
                    .unwrap_or_default();
                tracker
                    .record_run_outcome_async(snap, final_exit_code, excerpt)
                    .await;
            }
        }
        if let Some((cmd_owned, duration_ms, tail_lines)) = capture_snapshot {
            spawn_best_effort_job_capture(
                capture_workspace_id,
                jid_watch.clone(),
                cmd_owned,
                final_status,
                final_exit_code,
                duration_ms,
                tail_lines,
            );
        }
        if let Some((coord, ws)) = handoff_ctx {
            crate::handoff::sync_after_job_finished(coord, jobs_map, ws, jid_watch).await;
        }
        let _ = done_tx.send(true);
    });

    Ok((summary, done_rx))
}

fn format_job_output_with_filter(
    command: &str,
    raw_output: &str,
    max_lines: usize,
    full_log_rel_path: Option<&str>,
) -> String {
    let filtered = crate::command_filters::compress_command_output(
        command,
        raw_output,
        full_log_rel_path,
    );
    let candidate = if filtered.filter_applied {
        filtered.text.as_str()
    } else {
        raw_output
    };
    let (compressed, _) = compress_output(candidate, "", max_lines);
    compressed
}

pub async fn get_job_snapshot_output(
    state: &AppState,
    job_id: &str,
    max_lines: usize,
) -> Option<(JobStatus, Option<i32>, u64, String, usize)> {
    let effective_max = max_lines.clamp(12, 250);
    let guard = state.jobs.jobs.read().await;
    let job = guard.get(job_id)?;
    let raw = job.lines.join("\n");
    let compressed = format_job_output_with_filter(&job.command, &raw, effective_max, None);
    let elapsed_secs = job
        .finished_elapsed_secs
        .unwrap_or_else(|| job.started_instant.elapsed().as_secs());
    Some((
        job.status,
        job.exit_code,
        elapsed_secs,
        compressed,
        job.total_lines_seen,
    ))
}

pub async fn get_job_workspace_alias(state: &AppState, job_id: &str) -> Option<String> {
    let guard = state.jobs.jobs.read().await;
    guard
        .get(job_id)
        .and_then(|j| j.workspace_alias.clone())
}

pub async fn subscribe_job_by_mcp_task(
    state: &AppState,
    task_id: &str,
) -> Option<(String, watch::Receiver<bool>)> {
    let guard = state.jobs.jobs.read().await;
    guard
        .values()
        .find(|j| j.mcp_task_id.as_deref() == Some(task_id))
        .map(|j| (j.job_id.clone(), j.done_rx.clone()))
}

pub async fn find_job_id_by_mcp_task(state: &AppState, task_id: &str) -> Option<String> {
    let guard = state.jobs.jobs.read().await;
    guard
        .values()
        .find(|j| j.mcp_task_id.as_deref() == Some(task_id))
        .map(|j| j.job_id.clone())
}

#[cfg_attr(not(test), allow(dead_code))]
pub async fn poll_job(
    state: &AppState,
    job_id: &str,
    from_line: usize,
    max_lines: usize,
) -> Result<String, String> {
    poll_job_with_wait(state, job_id, from_line, max_lines, 0).await
}

pub async fn poll_job_with_wait(
    state: &AppState,
    job_id: &str,
    from_line: usize,
    max_lines: usize,
    wait_secs: u64,
) -> Result<String, String> {
    let effective_wait = wait_secs.min(26);
    if effective_wait > 0 {
        let wait_target = {
            let guard = state.jobs.jobs.read().await;
            let job = guard
                .get(job_id)
                .ok_or_else(|| format!("Background job '{job_id}' tidak ditemukan."))?;
            if job.status == JobStatus::Running {
                Some(job.done_rx.clone())
            } else {
                None
            }
        };
        if let Some(mut done_rx) = wait_target {
            let _ = tokio::time::timeout(
                Duration::from_secs(effective_wait),
                done_rx.wait_for(|&d| d),
            )
            .await;
        }
    }

    let effective_max = max_lines.clamp(12, 250);
    let (summary, slice_text, next_from_line) = {
        let guard = state.jobs.jobs.read().await;
        let job = guard
            .get(job_id)
            .ok_or_else(|| format!("Background job '{job_id}' tidak ditemukan."))?;

        let evicted = job.total_lines_seen.saturating_sub(job.lines.len());
        let local_start = from_line.saturating_sub(evicted).min(job.lines.len());
        let raw_slice = job.lines[local_start..].join("\n");
        let compressed =
            format_job_output_with_filter(&job.command, &raw_slice, effective_max, None);
        (job.to_summary(), compressed, job.total_lines_seen)
    };

    let status_str = match summary.status {
        JobStatus::Running => "running",
        JobStatus::Completed => "completed",
        JobStatus::Failed => "failed",
        JobStatus::Killed => "killed",
        JobStatus::TimedOut => "timed_out",
    };

    let ws_line = summary
        .workspace_alias
        .as_deref()
        .map(|a| format!("\nWORKSPACE: @{a}"))
        .unwrap_or_default();
    let stall_line = summary
        .stall_hint
        .as_deref()
        .map(|w| format!("\nSTALL_WARNING: {w}"))
        .unwrap_or_default();
    let display_wait = if effective_wait > 0 { effective_wait } else { 22 };
    let next_hint = if summary.status == JobStatus::Running {
        format!(
            "\nHINT: Still running. Call poll_command_job(job_id=\"{}\", from_line={next_from_line}) directly (waits up to {display_wait}s automatically; do NOT run sleep) or stop_command_job to cancel.",
            summary.job_id
        )
    } else {
        String::new()
    };

    Ok(format!(
        "JOB_ID: {}{ws_line}\nCOMMAND: {}\nSTATUS: {}\nEXIT_CODE: {}\nELAPSED: {}s / {}s\nIDLE_SECS: {}s\nNEXT_FROM_LINE: {}{}{}\nOUTPUT:\n{}",
        summary.job_id,
        summary.command,
        status_str,
        summary
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string()),
        summary.elapsed_secs,
        summary.timeout_secs,
        summary.idle_secs,
        next_from_line,
        stall_line,
        next_hint,
        slice_text
    ))
}

pub async fn stop_job(state: &AppState, job_id: &str) -> Result<JobSummary, String> {
    let (pid_opt, kill_tx, summary_opt) = {
        let mut guard = state.jobs.jobs.write().await;
        let job = guard
            .get_mut(job_id)
            .ok_or_else(|| format!("Background job '{job_id}' tidak ditemukan."))?;
        let pid = job.pid;
        let tx = job.kill_tx.take();
        if job.status == JobStatus::Running {
            job.status = JobStatus::Killed;
            job.finished_elapsed_secs = Some(job.started_instant.elapsed().as_secs());
        }
        (pid, tx, Some(job.to_summary()))
    };

    if let Some(tx) = kill_tx {
        let _ = tx.send(());
    }
    if let Some(pid) = pid_opt {
        kill_pid_tree(pid);
    }

    let summary = summary_opt.expect("job summary present");
    let app_handle = state.app_handle.read().await.clone();
    emit_job_update(&app_handle, &summary);
    Ok(summary)
}

pub async fn list_jobs(state: &AppState) -> Vec<JobSummary> {
    let guard = state.jobs.jobs.read().await;
    let mut items: Vec<JobSummary> = guard.values().map(ManagedJob::to_summary).collect();
    items.sort_by(|a, b| b.started_at.cmp(&a.started_at).then_with(|| a.job_id.cmp(&b.job_id)));
    items
}

pub async fn get_job_logs(state: &AppState, job_id: &str) -> Result<String, String> {
    let guard = state.jobs.jobs.read().await;
    let job = guard
        .get(job_id)
        .ok_or_else(|| format!("Background job '{job_id}' tidak ditemukan."))?;
    if job.lines.is_empty() {
        Ok("(belum ada output log)".to_string())
    } else {
        Ok(job.lines.join("\n"))
    }
}

pub async fn get_job_logs_delta(
    state: &AppState,
    job_id: &str,
    from_line: usize,
) -> Result<JobLogsDelta, String> {
    let guard = state.jobs.jobs.read().await;
    let job = guard
        .get(job_id)
        .ok_or_else(|| format!("Background job '{job_id}' tidak ditemukan."))?;
    let evicted = job.total_lines_seen.saturating_sub(job.lines.len());
    let truncated_earlier = from_line < evicted;
    let effective_from = from_line.max(evicted);
    let local_start = effective_from.saturating_sub(evicted).min(job.lines.len());
    Ok(JobLogsDelta {
        summary: job.to_summary(),
        lines: job.lines[local_start..].to_vec(),
        from_line: effective_from,
        next_from_line: job.total_lines_seen,
        truncated_earlier,
    })
}

pub async fn clear_finished_jobs(state: &AppState) {
    let mut guard = state.jobs.jobs.write().await;
    guard.retain(|_, j| j.status == JobStatus::Running);
}

pub async fn stop_all_jobs(state: &AppState) {
    let running_ids: Vec<String> = {
        let guard = state.jobs.jobs.read().await;
        guard
            .iter()
            .filter(|(_, j)| j.status == JobStatus::Running)
            .map(|(k, _)| k.clone())
            .collect()
    };
    for id in running_ids {
        let _ = stop_job(state, &id).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn test_async_job_start_poll_and_complete() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_async_job_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let summary = start_job(
            &state,
            &temp_dir,
            "echo hello_async_job",
            Some("Echo Test".to_string()),
            30,
        )
        .await
        .unwrap();
        assert_eq!(summary.status, JobStatus::Running);

        let mut completed = false;
        let mut last_poll = String::new();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            last_poll = poll_job(&state, &summary.job_id, 0, 80).await.unwrap();
            if last_poll.contains("STATUS: completed") {
                completed = true;
                break;
            }
        }

        assert!(completed, "Job did not complete cleanly: {last_poll}");
        assert!(last_poll.contains("EXIT_CODE: 0"));
        assert!(last_poll.contains("hello_async_job"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_auto_promote_fast_command_returns_sync() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_job_fast_sync_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let (summary, mut done_rx) = start_job_with_handle(
            &state,
            &temp_dir,
            "echo fast_sync_ok",
            Some("Fast Command".to_string()),
            60,
            Some("api".to_string()),
        )
        .await
        .unwrap();

        assert_eq!(summary.workspace_alias.as_deref(), Some("api"));
        let wait_res = tokio::time::timeout(Duration::from_secs(5), done_rx.wait_for(|&d| d)).await;
        assert!(wait_res.is_ok(), "Fast command should notify done_rx quickly");

        let snap = get_job_snapshot_output(&state, &summary.job_id, 60)
            .await
            .unwrap();
        assert_eq!(snap.0, JobStatus::Completed);
        assert_eq!(snap.1, Some(0));
        assert!(snap.3.contains("fast_sync_ok"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_auto_promote_slow_command_hands_off_to_job_manager() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_job_slow_promote_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let slow_cmd = if cfg!(target_os = "windows") {
            "ping -n 5 127.0.0.1"
        } else {
            "sleep 4"
        };

        let (summary, mut done_rx) = start_job_with_handle(
            &state,
            &temp_dir,
            slow_cmd,
            Some("Slow Build".to_string()),
            60,
            Some("web".to_string()),
        )
        .await
        .unwrap();

        // Waiting 300ms must time out without killing the job
        let wait_res =
            tokio::time::timeout(Duration::from_millis(300), done_rx.wait_for(|&d| d)).await;
        assert!(wait_res.is_err(), "Slow command should exceed short promote window");

        let snap = get_job_snapshot_output(&state, &summary.job_id, 20)
            .await
            .unwrap();
        assert_eq!(snap.0, JobStatus::Running);
        assert_eq!(
            get_job_workspace_alias(&state, &summary.job_id).await.as_deref(),
            Some("web")
        );

        let stopped = stop_job(&state, &summary.job_id).await.unwrap();
        assert_eq!(stopped.status, JobStatus::Killed);
        stop_all_jobs(&state).await;

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_job_summary_preview_and_logs_delta() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_job_delta_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let cmd = if cfg!(target_os = "windows") {
            "echo line_one & echo line_two"
        } else {
            "echo line_one; echo line_two"
        };
        let summary = start_job(&state, &temp_dir, cmd, Some("Delta Test".to_string()), 120)
            .await
            .unwrap();
        assert_eq!(summary.timeout_secs, 120);

        let mut completed = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let list = list_jobs(&state).await;
            if let Some(item) = list.iter().find(|j| j.job_id == summary.job_id) {
                if item.status == JobStatus::Completed {
                    completed = true;
                    assert_eq!(item.timeout_secs, 120);
                    assert_eq!(item.idle_secs, 0);
                    assert!(
                        item.last_line
                            .as_deref()
                            .unwrap_or_default()
                            .contains("line_two"),
                        "Expected last_line preview to include line_two, got {:?}",
                        item.last_line
                    );
                    break;
                }
            }
        }
        assert!(completed, "Job did not finish in time");

        let d1 = get_job_logs_delta(&state, &summary.job_id, 0).await.unwrap();
        assert!(!d1.truncated_earlier);
        assert!(d1.next_from_line >= 2);
        assert!(d1.lines.iter().any(|l| l.contains("line_one")));
        assert!(d1.lines.iter().any(|l| l.contains("line_two")));

        let d2 = get_job_logs_delta(&state, &summary.job_id, d1.next_from_line)
            .await
            .unwrap();
        assert!(d2.lines.is_empty());
        assert_eq!(d2.next_from_line, d1.next_from_line);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_poll_job_with_wait_and_non_interactive_env() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_job_wait_env_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let env_cmd = if cfg!(target_os = "windows") {
            "echo CI=%CI% GIT=%GIT_TERMINAL_PROMPT% PY=%PYTHONUNBUFFERED%"
        } else {
            "echo CI=$CI GIT=$GIT_TERMINAL_PROMPT PY=$PYTHONUNBUFFERED"
        };
        let summary = start_job(&state, &temp_dir, env_cmd, Some("Env Check".to_string()), 60)
            .await
            .unwrap();

        let started = Instant::now();
        let polled = poll_job_with_wait(&state, &summary.job_id, 0, 80, 12)
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "Long-poll should wake immediately when job completes"
        );
        assert!(polled.contains("STATUS: completed"), "got:\n{polled}");
        assert!(polled.contains("CI=true"), "got:\n{polled}");
        assert!(polled.contains("GIT=0"), "got:\n{polled}");
        assert!(polled.contains("PY=1"), "got:\n{polled}");
        assert!(polled.contains("IDLE_SECS: 0s"), "got:\n{polled}");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_detect_stall_or_lock_hint() {
        let lock_lines = vec![
            "    Blocking waiting for file lock on build directory".to_string(),
        ];
        let lock_hint = detect_stall_or_lock_hint(&lock_lines, 3).unwrap();
        assert!(lock_hint.contains("lock contention"));

        let prompt_lines = vec!["Enter passphrase for key '/home/user/.ssh/id_ed25519':".to_string()];
        let prompt_hint = detect_stall_or_lock_hint(&prompt_lines, 1).unwrap();
        assert!(prompt_hint.contains("prompt interaktif"));

        let quiet_lines = vec!["Compiling serde v1.0.229".to_string()];
        assert!(detect_stall_or_lock_hint(&quiet_lines, 10).is_none());
        let idle_hint = detect_stall_or_lock_hint(&quiet_lines, 30).unwrap();
        assert!(idle_hint.contains("30s"));
    }

    #[test]
    fn test_capture_job_outcome_records_trace_and_error_fix_pass_episode() {
        let store = MemoryStore::open_in_memory().unwrap();
        let ws = "ws-jobs-test";
        let cmd = "cargo test --lib jobs";

        // 1. Failing run records error trace span and no episode.
        capture_job_outcome_in_store(
            &store,
            ws,
            "job-1",
            cmd,
            JobStatus::Failed,
            Some(101),
            420,
            &["error[E0308]: mismatched types".to_string()],
        )
        .unwrap();

        let spans_after_fail = store.query_traces(ws, 10, None).unwrap();
        assert_eq!(spans_after_fail.len(), 1);
        assert_eq!(spans_after_fail[0].tool_name, "run_command");
        assert_eq!(spans_after_fail[0].status, "error");
        assert_eq!(spans_after_fail[0].duration_ms, 420);
        assert_eq!(spans_after_fail[0].input_summary, cmd);
        assert!(spans_after_fail[0].output_summary.contains("mismatched types"));
        assert!(store.list_unconsolidated_episodes(ws, 10).unwrap().is_empty());

        // 2. Subsequent passing run records ok trace span AND error_fix_pass episode.
        capture_job_outcome_in_store(
            &store,
            ws,
            "job-2",
            cmd,
            JobStatus::Completed,
            Some(0),
            310,
            &["test result: ok. 5 passed".to_string()],
        )
        .unwrap();

        let spans_after_pass = store.query_traces(ws, 10, None).unwrap();
        assert_eq!(spans_after_pass.len(), 2);
        assert_eq!(spans_after_pass[0].status, "ok");

        let episodes = store.list_unconsolidated_episodes(ws, 10).unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].kind, "error_fix_pass");
        assert_eq!(episodes[0].evidence_exit_code, Some(0));
        assert!(episodes[0].trigger_text.contains("mismatched types"));
        assert!(episodes[0].resolution_text.contains("5 passed"));

        // 3. Consecutive passing run does not duplicate error_fix_pass episode.
        capture_job_outcome_in_store(
            &store,
            ws,
            "job-3",
            cmd,
            JobStatus::Completed,
            Some(0),
            200,
            &["test result: ok. 5 passed".to_string()],
        )
        .unwrap();
        assert_eq!(store.list_unconsolidated_episodes(ws, 10).unwrap().len(), 1);

        // 4. TimedOut records error span; Killed is ignored.
        capture_job_outcome_in_store(
            &store,
            ws,
            "job-4",
            "npm test",
            JobStatus::TimedOut,
            None,
            5000,
            &["timed out".to_string()],
        )
        .unwrap();
        capture_job_outcome_in_store(
            &store,
            ws,
            "job-5",
            "npm test",
            JobStatus::Killed,
            None,
            100,
            &[],
        )
        .unwrap();
        let all_spans = store.query_traces(ws, 10, None).unwrap();
        assert_eq!(all_spans.len(), 4);
        assert_eq!(all_spans[0].status, "error");
        assert_eq!(all_spans[0].input_summary, "npm test");
    }

    #[test]
    fn test_format_job_output_with_filter_integrates_command_filters_and_fails_open() {
        let mut cargo_raw = String::from("running 6 tests\n");
        for i in 0..5 {
            cargo_raw.push_str(&format!("test suite::pass_{i} ... ok\n"));
        }
        cargo_raw.push_str("test suite::boom ... FAILED\n\nfailures:\n---- suite::boom stdout ----\npanicked at assertion failed\n\ntest result: FAILED. 5 passed; 1 failed; 0 ignored\n");

        let compressed = format_job_output_with_filter(
            "cargo test --lib",
            &cargo_raw,
            80,
            Some(".airlock/logs/job-42.log"),
        );
        assert!(compressed.contains("5 passed, 1 failed, 0 ignored"));
        assert!(!compressed.contains("test suite::pass_0 ... ok"));
        assert!(compressed.contains("panicked at assertion failed"));
        assert!(compressed.contains("[FULL_LOG: .airlock/logs/job-42.log]"));

        let generic =
            format_job_output_with_filter("echo hello_async_job", "hello_async_job", 80, None);
        assert_eq!(generic, "hello_async_job");
    }
}
