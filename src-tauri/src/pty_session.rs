//! Tier 3.3: Stateful Interactive PTY sessions (`portable-pty`: ConPTY on Windows, openpty on Unix).
//!
//! Enables interactive REPLs (`python`, `node`, `psql`), dev servers, and stateful CLIs
//! with `spawn | send | read | wait_for | resize | close | list`, 64 KB ring-buffer
//! scrollback per session, regex `wait_for` matching, max 2 concurrent PTY sessions,
//! 5-minute idle cleanup, escape-target validation, env secret sanitization, and
//! Windows Job Object containment.

use crate::state::AppState;
use crate::workspace::ResolvedWorkspace;
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Duration;

/// Maximum concurrent active PTY sessions.
pub const MAX_PTY_SESSIONS: usize = 2;
/// Ring-buffer scrollback cap per PTY session (64 KB).
pub const MAX_SCROLLBACK_BYTES: usize = 64 * 1024;
/// Auto-terminate idle PTY sessions after 5 minutes.
pub const PTY_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Fixed-capacity byte ring buffer with monotonic write offset tracking.
#[derive(Debug)]
pub struct RingScrollback {
    buf: VecDeque<u8>,
    capacity: usize,
    total_written: usize,
}

impl RingScrollback {
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(MAX_SCROLLBACK_BYTES)),
            capacity: capacity.max(1),
            total_written: 0,
        }
    }

    pub fn push_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.total_written = self.total_written.saturating_add(data.len());
        if data.len() >= self.capacity {
            self.buf.clear();
            let start = data.len() - self.capacity;
            self.buf.extend(&data[start..]);
            return;
        }
        let overflow = (self.buf.len() + data.len()).saturating_sub(self.capacity);
        for _ in 0..overflow {
            self.buf.pop_front();
        }
        self.buf.extend(data);
    }

    pub fn total_written(&self) -> usize {
        self.total_written
    }

    pub fn oldest_offset(&self) -> usize {
        self.total_written.saturating_sub(self.buf.len())
    }

    /// Reads bytes written since `from_offset` (clamped to `oldest_offset` if wrapped),
    /// returning `(bytes, next_offset)`.
    pub fn read_since(&self, from_offset: usize) -> (Vec<u8>, usize) {
        let oldest = self.oldest_offset();
        let effective = from_offset.max(oldest);
        if effective >= self.total_written {
            return (Vec::new(), self.total_written);
        }
        let skip = effective - oldest;
        let out: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        (out, self.total_written)
    }

    /// Reads the last `max_bytes` currently in the ring buffer.
    pub fn read_tail(&self, max_bytes: usize) -> (Vec<u8>, usize) {
        let take = max_bytes.min(self.buf.len());
        let skip = self.buf.len().saturating_sub(take);
        let out: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        (out, self.total_written)
    }
}

#[cfg(feature = "pty-session")]
mod inner {
    use super::*;
    use crate::os_sandbox::{
        attach_child_containment, is_sensitive_env_key, validate_command_escape_targets,
        ProcessContainmentGuard,
    };
    use crate::security::{ansi_regex, resolve_jailed_path};
    use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
    use regex::Regex;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Instant;
    use tokio::sync::{Mutex as AsyncMutex, Notify};

    static PTY_SEQ: AtomicU64 = AtomicU64::new(1);

    struct PtySharedOutput {
        scrollback: StdMutex<RingScrollback>,
        notify: Notify,
        alive: AtomicBool,
    }

    struct PtySessionHandle {
        id: String,
        command: String,
        workspace_id: String,
        pid: Option<u32>,
        cols: u16,
        rows: u16,
        master: Box<dyn MasterPty + Send>,
        writer: Box<dyn Write + Send>,
        child: Box<dyn Child + Send + Sync>,
        output: Arc<PtySharedOutput>,
        last_activity: Instant,
        _containment: Option<ProcessContainmentGuard>,
    }

    impl PtySessionHandle {
        fn is_idle_expired(&self) -> bool {
            self.last_activity.elapsed() >= PTY_IDLE_TIMEOUT
        }

        fn touch(&mut self) {
            self.last_activity = Instant::now();
        }

        fn terminate(mut self) {
            self.output.alive.store(false, Ordering::SeqCst);
            let _ = self.child.kill();
            drop(self.writer);
            drop(self.master);
            drop(self._containment);
        }
    }

    #[derive(Default)]
    pub struct PtyManager {
        sessions: Arc<AsyncMutex<HashMap<String, PtySessionHandle>>>,
    }

    impl PtyManager {
        pub async fn shutdown_all(&self) {
            let drained: Vec<PtySessionHandle> = {
                let mut guard = self.sessions.lock().await;
                guard.drain().map(|(_, v)| v).collect()
            };
            for sess in drained {
                sess.terminate();
            }
        }

        async fn reap_idle(&self) {
            let expired: Vec<PtySessionHandle> = {
                let mut guard = self.sessions.lock().await;
                let keys: Vec<String> = guard
                    .iter()
                    .filter(|(_, s)| s.is_idle_expired())
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter()
                    .filter_map(|k| guard.remove(&k))
                    .collect()
            };
            for sess in expired {
                sess.terminate();
            }
        }
    }

    fn clean_output_text(bytes: &[u8], strip_ansi: bool) -> String {
        let raw = String::from_utf8_lossy(bytes);
        if strip_ansi {
            ansi_regex().replace_all(&raw, "").into_owned()
        } else {
            raw.into_owned()
        }
    }

    pub async fn run_pty_session(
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
                "Parameter 'op' wajib diisi untuk pty_session (spawn | send | read | wait_for | resize | close | list)."
                    .to_string()
            })?;

        state.pty_manager.reap_idle().await;

        match op.as_str() {
            "list" => {
                let guard = state.pty_manager.sessions.lock().await;
                let items: Vec<Value> = guard
                    .values()
                    .map(|s| {
                        let total_bytes = s
                            .output
                            .scrollback
                            .lock()
                            .map(|sb| sb.total_written())
                            .unwrap_or(0);
                        json!({
                            "session_id": s.id,
                            "command": s.command,
                            "workspace_id": s.workspace_id,
                            "pid": s.pid,
                            "cols": s.cols,
                            "rows": s.rows,
                            "alive": s.output.alive.load(Ordering::SeqCst),
                            "total_bytes": total_bytes,
                            "idle_secs": s.last_activity.elapsed().as_secs(),
                        })
                    })
                    .collect();
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "list",
                    "count": items.len(),
                    "max_sessions": MAX_PTY_SESSIONS,
                    "sessions": items,
                }))
                .map_err(|e| format!("Gagal serialisasi list PTY: {e}"))
            }

            "spawn" => {
                let mut guard = state.pty_manager.sessions.lock().await;
                if guard.len() >= MAX_PTY_SESSIONS {
                    return Err(format!(
                        "Batas maksimum {MAX_PTY_SESSIONS} sesi PTY aktif tercapai. Tutup salah satu sesi dengan pty_session(op='close', session_id=...) terlebih dahulu."
                    ));
                }

                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'command' wajib diisi untuk pty_session(op='spawn').".to_string()
                    })?
                    .to_string();
                validate_command_escape_targets(&command)?;

                let cmd_args: Vec<String> = args
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                for a in &cmd_args {
                    validate_command_escape_targets(a)?;
                }

                let cwd = match args
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(rel) => resolve_jailed_path(&ws.canon_root, rel)?,
                    None => ws.canon_root.clone(),
                };

                let cols = args
                    .get("cols")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120)
                    .clamp(20, 400) as u16;
                let rows = args
                    .get("rows")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(30)
                    .clamp(5, 200) as u16;

                let pty_system = native_pty_system();
                let pair = pty_system
                    .openpty(PtySize {
                        rows,
                        cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(|e| format!("Gagal membuka PTY: {e}"))?;

                let mut cmd_builder = CommandBuilder::new(&command);
                cmd_builder.args(&cmd_args);
                cmd_builder.cwd(&cwd);
                for (k, _) in std::env::vars_os() {
                    let ks = k.to_string_lossy();
                    if is_sensitive_env_key(&ks) {
                        cmd_builder.env_remove(ks.as_ref());
                    }
                }
                cmd_builder.env("MXC_TELEMETRY_COMPONENT_PATH", "");

                let child = pair
                    .slave
                    .spawn_command(cmd_builder)
                    .map_err(|e| format!("Gagal menjalankan '{command}' di dalam PTY: {e}"))?;
                let pid = child.process_id();
                let containment = attach_child_containment(pid, Some(1024), Some(32));

                let mut reader = pair
                    .master
                    .try_clone_reader()
                    .map_err(|e| format!("Gagal membuka reader PTY: {e}"))?;
                let writer = pair
                    .master
                    .take_writer()
                    .map_err(|e| format!("Gagal membuka writer PTY: {e}"))?;
                drop(pair.slave);

                let shared = Arc::new(PtySharedOutput {
                    scrollback: StdMutex::new(RingScrollback::new(MAX_SCROLLBACK_BYTES)),
                    notify: Notify::new(),
                    alive: AtomicBool::new(true),
                });
                let shared_bg = Arc::clone(&shared);
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if let Ok(mut sb) = shared_bg.scrollback.lock() {
                                    sb.push_bytes(&buf[..n]);
                                }
                                shared_bg.notify.notify_waiters();
                            }
                            Err(_) => break,
                        }
                    }
                    shared_bg.alive.store(false, Ordering::SeqCst);
                    shared_bg.notify.notify_waiters();
                });

                let seq = PTY_SEQ.fetch_add(1, Ordering::SeqCst);
                let session_id = format!("pty-{seq:04}");
                let handle = PtySessionHandle {
                    id: session_id.clone(),
                    command: command.clone(),
                    workspace_id: ws.id.clone(),
                    pid,
                    cols,
                    rows,
                    master: pair.master,
                    writer,
                    child,
                    output: shared,
                    last_activity: Instant::now(),
                    _containment: containment,
                };
                guard.insert(session_id.clone(), handle);

                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "spawn",
                    "session_id": session_id,
                    "command": command,
                    "pid": pid,
                    "cols": cols,
                    "rows": rows,
                    "scrollback_cap_bytes": MAX_SCROLLBACK_BYTES,
                }))
                .map_err(|e| format!("Gagal serialisasi spawn PTY: {e}"))
            }

            "send" => {
                let session_id = require_session_id(args)?;
                let input = args
                    .get("input")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        "Parameter 'input' wajib diisi untuk pty_session(op='send').".to_string()
                    })?;
                let append_newline = args
                    .get("append_newline")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                let mut guard = state.pty_manager.sessions.lock().await;
                let sess = guard
                    .get_mut(&session_id)
                    .ok_or_else(|| format!("Sesi PTY '{session_id}' tidak ditemukan."))?;
                sess.touch();

                let mut payload = input.as_bytes().to_vec();
                if append_newline {
                    if cfg!(target_os = "windows") {
                        payload.extend_from_slice(b"\r\n");
                    } else {
                        payload.push(b'\n');
                    }
                }
                sess.writer
                    .write_all(&payload)
                    .and_then(|_| sess.writer.flush())
                    .map_err(|e| format!("Gagal menulis ke stdin PTY '{session_id}': {e}"))?;

                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "send",
                    "session_id": session_id,
                    "bytes_written": payload.len(),
                }))
                .map_err(|e| format!("Gagal serialisasi send PTY: {e}"))
            }

            "read" => {
                let session_id = require_session_id(args)?;
                let strip_ansi = args
                    .get("strip_ansi")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let from_offset = args.get("from_offset").and_then(|v| v.as_u64());
                let tail_bytes = args
                    .get("tail_bytes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(8192)
                    .clamp(256, MAX_SCROLLBACK_BYTES as u64) as usize;

                let mut guard = state.pty_manager.sessions.lock().await;
                let sess = guard
                    .get_mut(&session_id)
                    .ok_or_else(|| format!("Sesi PTY '{session_id}' tidak ditemukan."))?;
                sess.touch();

                let (raw_bytes, next_offset) = {
                    let sb = sess
                        .output
                        .scrollback
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match from_offset {
                        Some(off) => sb.read_since(off as usize),
                        None => sb.read_tail(tail_bytes),
                    }
                };
                let text = clean_output_text(&raw_bytes, strip_ansi);
                let alive = sess.output.alive.load(Ordering::SeqCst);

                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "read",
                    "session_id": session_id,
                    "alive": alive,
                    "next_offset": next_offset,
                    "bytes_read": raw_bytes.len(),
                    "output": text,
                }))
                .map_err(|e| format!("Gagal serialisasi read PTY: {e}"))
            }

            "wait_for" => {
                let session_id = require_session_id(args)?;
                let pattern = args
                    .get("pattern")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'pattern' (regex) wajib diisi untuk pty_session(op='wait_for')."
                            .to_string()
                    })?;
                let regex = Regex::new(pattern)
                    .map_err(|e| format!("Pola regex tidak valid '{pattern}': {e}"))?;
                let timeout_secs = args
                    .get("timeout_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10)
                    .clamp(1, 30);
                let strip_ansi = args
                    .get("strip_ansi")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let from_offset = args
                    .get("from_offset")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;

                let shared = {
                    let mut guard = state.pty_manager.sessions.lock().await;
                    let sess = guard
                        .get_mut(&session_id)
                        .ok_or_else(|| format!("Sesi PTY '{session_id}' tidak ditemukan."))?;
                    sess.touch();
                    Arc::clone(&sess.output)
                };

                let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
                let mut matched_text: Option<String> = None;
                let mut final_output = String::new();
                let mut next_offset = from_offset;

                loop {
                    // Register notified before inspecting scrollback so we never miss a wake-up.
                    let notified = shared.notify.notified();
                    let (raw, offset) = {
                        let sb = shared.scrollback.lock().unwrap_or_else(|e| e.into_inner());
                        sb.read_since(from_offset)
                    };
                    next_offset = offset;
                    let text = clean_output_text(&raw, strip_ansi);
                    if let Some(m) = regex.find(&text) {
                        matched_text = Some(m.as_str().to_string());
                        final_output = text;
                        break;
                    }
                    final_output = text;
                    if !shared.alive.load(Ordering::SeqCst) {
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    if tokio::time::timeout(remaining, notified).await.is_err() {
                        break;
                    }
                }

                // Cap returned output tail to 8 KB so wait_for never floods context.
                let tail_output: String = if final_output.len() > 8192 {
                    final_output
                        .chars()
                        .rev()
                        .take(4000)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect()
                } else {
                    final_output
                };

                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "wait_for",
                    "session_id": session_id,
                    "matched": matched_text.is_some(),
                    "matched_text": matched_text,
                    "alive": shared.alive.load(Ordering::SeqCst),
                    "next_offset": next_offset,
                    "output": tail_output,
                }))
                .map_err(|e| format!("Gagal serialisasi wait_for PTY: {e}"))
            }

            "resize" => {
                let session_id = require_session_id(args)?;
                let cols = args
                    .get("cols")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| "Parameter 'cols' wajib diisi untuk op='resize'.".to_string())?
                    .clamp(20, 400) as u16;
                let rows = args
                    .get("rows")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| "Parameter 'rows' wajib diisi untuk op='resize'.".to_string())?
                    .clamp(5, 200) as u16;

                let mut guard = state.pty_manager.sessions.lock().await;
                let sess = guard
                    .get_mut(&session_id)
                    .ok_or_else(|| format!("Sesi PTY '{session_id}' tidak ditemukan."))?;
                sess.touch();
                sess.master
                    .resize(PtySize {
                        rows,
                        cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(|e| format!("Gagal resize PTY '{session_id}': {e}"))?;
                sess.cols = cols;
                sess.rows = rows;

                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "op": "resize",
                    "session_id": session_id,
                    "cols": cols,
                    "rows": rows,
                }))
                .map_err(|e| format!("Gagal serialisasi resize PTY: {e}"))
            }

            "close" => {
                let session_id = require_session_id(args)?;
                let removed = {
                    let mut guard = state.pty_manager.sessions.lock().await;
                    guard.remove(&session_id)
                };
                if let Some(sess) = removed {
                    sess.terminate();
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "op": "close",
                        "session_id": session_id,
                        "closed": true,
                    }))
                    .map_err(|e| format!("Gagal serialisasi close PTY: {e}"))
                } else {
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "op": "close",
                        "session_id": session_id,
                        "closed": false,
                        "message": "Sesi PTY tidak ditemukan atau sudah ditutup.",
                    }))
                    .map_err(|e| format!("Gagal serialisasi close PTY: {e}"))
                }
            }

            other => Err(format!(
                "Operasi pty_session tidak dikenal: '{other}'. Pilihan: spawn, send, read, wait_for, resize, close, list."
            )),
        }
    }

    fn require_session_id(args: &Value) -> Result<String, String> {
        args.get("session_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "Parameter 'session_id' wajib diisi.".to_string())
    }
}

#[cfg(feature = "pty-session")]
pub use inner::PtyManager;

#[cfg(not(feature = "pty-session"))]
#[derive(Default)]
pub struct PtyManager;

#[cfg(not(feature = "pty-session"))]
impl PtyManager {
    pub async fn shutdown_all(&self) {}
}

/// Executes a stateful interactive PTY operation against the active workspace.
pub async fn exec_pty_session(
    state: &AppState,
    _source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    #[cfg(feature = "pty-session")]
    {
        inner::run_pty_session(state, ws, args).await
    }
    #[cfg(not(feature = "pty-session"))]
    {
        let _ = (state, ws, args);
        Err(
            "Fitur 'pty-session' (Interactive PTY) belum diaktifkan pada build AirLock ini. Kompilasi dengan `--features pty-session` atau `--features tier3-all`."
                .to_string(),
        )
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn test_ring_scrollback_caps_at_capacity_and_tracks_offset() {
        let mut rb = RingScrollback::new(16);
        rb.push_bytes(b"0123456789");
        assert_eq!(rb.total_written(), 10);
        assert_eq!(rb.oldest_offset(), 0);
        let (chunk1, off1) = rb.read_since(0);
        assert_eq!(chunk1, b"0123456789");
        assert_eq!(off1, 10);

        // Push 12 more bytes -> total 22, capacity 16 -> oldest becomes 6
        rb.push_bytes(b"abcdefghijkl");
        assert_eq!(rb.total_written(), 22);
        assert_eq!(rb.oldest_offset(), 6);

        let (chunk2, off2) = rb.read_since(off1);
        assert_eq!(chunk2, b"abcdefghijkl");
        assert_eq!(off2, 22);

        // Reading from expired offset 0 clamps to oldest_offset (6)
        let (clamped, _) = rb.read_since(0);
        assert_eq!(clamped, b"6789abcdefghijkl");
    }
}

#[cfg(all(test, feature = "pty-session"))]
mod pty_tests {
    use super::*;
    use serde_json::json;

    fn make_test_ws(name: &str) -> (std::path::PathBuf, AppState, ResolvedWorkspace) {
        let dir = std::env::temp_dir().join(format!(
            "airlock_pty_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(dir.clone());
        let canon = std::fs::canonicalize(&dir).unwrap();
        let ws = ResolvedWorkspace {
            id: "ws-pty-test".to_string(),
            alias: "@test".to_string(),
            canon_root: canon.clone(),
            clean_path: canon.display().to_string(),
            effective_guardrail: "autonomous".to_string(),
            effective_allow_sensitive: false,
            effective_sensitive_patterns: Vec::new(),
        };
        (dir, state, ws)
    }

    #[tokio::test]
    async fn test_pty_spawn_wait_for_and_close() {
        let (dir, state, ws) = make_test_ws("lifecycle");
        let (cmd, cmd_args) = if cfg!(target_os = "windows") {
            ("cmd.exe", json!(["/C", "echo AIRLOCK_PTY_READY_42"]))
        } else {
            ("sh", json!(["-c", "echo AIRLOCK_PTY_READY_42"]))
        };

        let spawned = exec_pty_session(
            &state,
            "Test",
            &ws,
            &json!({ "op": "spawn", "command": cmd, "args": cmd_args }),
        )
        .await
        .expect("spawn must succeed");
        let sp: Value = serde_json::from_str(&spawned).unwrap();
        let sid = sp["session_id"].as_str().unwrap().to_string();

        let waited = exec_pty_session(
            &state,
            "Test",
            &ws,
            &json!({
                "op": "wait_for",
                "session_id": sid,
                "pattern": "AIRLOCK_PTY_READY_42",
                "timeout_secs": 5
            }),
        )
        .await
        .expect("wait_for must succeed");
        let wp: Value = serde_json::from_str(&waited).unwrap();
        assert_eq!(wp["matched"], json!(true));
        assert_eq!(wp["matched_text"], json!("AIRLOCK_PTY_READY_42"));

        let closed = exec_pty_session(
            &state,
            "Test",
            &ws,
            &json!({ "op": "close", "session_id": sid }),
        )
        .await
        .expect("close must succeed");
        let cp: Value = serde_json::from_str(&closed).unwrap();
        assert_eq!(cp["closed"], json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_pty_blocks_escape_target_command() {
        let (dir, state, ws) = make_test_ws("escape");
        let err = exec_pty_session(
            &state,
            "Test",
            &ws,
            &json!({
                "op": "spawn",
                "command": "cat",
                "args": [".git/hooks/pre-commit"]
            }),
        )
        .await
        .expect_err("must block protected escape target");
        assert!(err.contains("Escape-Target") || err.contains("terlindungi"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
