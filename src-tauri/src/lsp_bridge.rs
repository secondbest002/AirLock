use crate::os_sandbox::{attach_child_containment, ProcessContainmentGuard};
use crate::process_util::{configure_child_process_group, kill_pid_tree, terminate_and_reap_child};
use crate::security::{compress_output, resolve_jailed_path};
use crate::state::{AppState, AuditEntry};
use crate::system_profile::SystemProfile;
use crate::tools::{check_sensitive_guard_for_workspace, sha256_hex};
use crate::workspace::{clean_path_string, ResolvedWorkspace};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter,
};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex, RwLock};
use tokio::task::AbortHandle;

const MAX_LSP_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

fn eco_initialization_options(lang_id: &str, cmd_name: &str) -> Option<Value> {
    let lower_cmd = cmd_name.to_ascii_lowercase();
    if lang_id.eq_ignore_ascii_case("rust") || lower_cmd.contains("rust-analyzer") {
        Some(json!({
            "numThreads": 1,
            "cachePriming": { "enable": false },
            "cargo": { "buildScripts": { "enable": false } }
        }))
    } else if matches!(
        lang_id.to_ascii_lowercase().as_str(),
        "typescript" | "javascript" | "typescriptreact" | "javascriptreact"
    ) || lower_cmd.contains("typescript-language-server")
    {
        Some(json!({
            "maxTsServerMemory": 512
        }))
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LspServerSummary {
    pub key: String,
    pub lang_id: String,
    pub workspace_alias: String,
    pub workspace_path: String,
    pub command: String,
    pub status: String,
    pub idle_secs: u64,
    pub open_docs_count: usize,
    pub diagnostics_count: usize,
}

struct LspClient {
    key: String,
    lang_id: String,
    workspace_alias: String,
    workspace_path: String,
    command: String,
    pid: Option<u32>,
    child: Mutex<Child>,
    stdin: Arc<Mutex<BufWriter<ChildStdin>>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    diagnostics: Arc<RwLock<HashMap<String, Vec<Value>>>>,
    indexing: Arc<AtomicBool>,
    open_docs: Arc<Mutex<HashMap<String, (i32, String)>>>,
    last_used: RwLock<Instant>,
    reader_abort: AbortHandle,
    _containment: Option<ProcessContainmentGuard>,
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.reader_abort.abort();
        if let Some(pid) = self.pid {
            kill_pid_tree(pid);
        }
        if let Ok(mut ch) = self.child.try_lock() {
            let _ = ch.start_kill();
            let _ = ch.try_wait();
        }
    }
}

pub struct LspManager {
    servers: RwLock<HashMap<String, Arc<LspClient>>>,
    spawn_lock: Mutex<()>,
}

impl Default for LspManager {
    fn default() -> Self {
        Self {
            servers: RwLock::new(HashMap::new()),
            spawn_lock: Mutex::new(()),
        }
    }
}

pub async fn write_lsp_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &Value,
) -> Result<(), String> {
    let body = serde_json::to_string(msg)
        .map_err(|e| format!("Gagal serialisasi pesan LSP: {e}"))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("Gagal menulis header LSP: {e}"))?;
    writer
        .write_all(body.as_bytes())
        .await
        .map_err(|e| format!("Gagal menulis body LSP: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("Gagal flush stdin LSP: {e}"))?;
    Ok(())
}

pub async fn read_lsp_message<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("Gagal membaca header LSP: {e}"))?;
        if n == 0 {
            if !saw_header {
                return Ok(None);
            }
            return Err("Proses LSP menutup stream di tengah header.".to_string());
        }

        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if !saw_header {
                continue;
            }
            break;
        }
        saw_header = true;
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let len = val
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("Header Content-Length LSP tidak valid: '{}'", val.trim()))?;
                if len == 0 || len > MAX_LSP_MESSAGE_BYTES {
                    return Err(format!("Content-Length LSP di luar batas aman: {len}"));
                }
                content_length = Some(len);
            }
        }
    }

    let len = content_length
        .ok_or_else(|| "Header LSP tidak menyertakan Content-Length.".to_string())?;
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| format!("Gagal membaca body LSP ({len} bytes): {e}"))?;

    let parsed: Value = serde_json::from_slice(&buf)
        .map_err(|e| format!("Payload JSON LSP tidak valid: {e}"))?;
    Ok(Some(parsed))
}

pub fn path_to_lsp_uri(path: &Path) -> Result<String, String> {
    let clean = clean_path_string(path);
    let url = url::Url::from_file_path(Path::new(&clean))
        .map_err(|_| format!("Gagal mengonversi path ke file URI: {clean}"))?;
    Ok(url.to_string())
}

fn normalize_uri_key(uri: &str) -> String {
    if let Ok(parsed) = url::Url::parse(uri) {
        if parsed.scheme() == "file" {
            if let Ok(p) = parsed.to_file_path() {
                let clean = clean_path_string(&p).replace('\\', "/");
                return if cfg!(target_os = "windows") {
                    clean.to_ascii_lowercase()
                } else {
                    clean
                };
            }
        }
    }
    uri.trim().to_string()
}

pub fn lsp_uri_to_jailed_path(
    canon_root: &Path,
    uri: &str,
) -> Result<Option<(PathBuf, String)>, String> {
    let parsed = url::Url::parse(uri.trim())
        .map_err(|e| format!("URI LSP tidak valid '{}': {e}", uri))?;
    if parsed.scheme() != "file" {
        return Ok(None);
    }
    let Ok(raw_path) = parsed.to_file_path() else {
        return Ok(None);
    };

    let canon_ws = std::fs::canonicalize(canon_root).unwrap_or_else(|_| canon_root.to_path_buf());
    let candidate = match std::fs::canonicalize(&raw_path) {
        Ok(c) => c,
        Err(_) => raw_path,
    };

    let clean_ws = clean_path_string(&canon_ws).replace('\\', "/");
    let clean_cand = clean_path_string(&candidate).replace('\\', "/");

    let rel_str_opt = if let Ok(rel) = candidate.strip_prefix(&canon_ws) {
        Some(rel.to_string_lossy().replace('\\', "/"))
    } else if cfg!(target_os = "windows") {
        let ws_lower = clean_ws.trim_end_matches('/').to_ascii_lowercase();
        let cand_lower = clean_cand.to_ascii_lowercase();
        if cand_lower == ws_lower {
            Some(".".to_string())
        } else if let Some(rest) = cand_lower.strip_prefix(&(ws_lower + "/")) {
            let prefix_len = clean_ws.trim_end_matches('/').len() + 1;
            let _ = rest;
            Some(clean_cand[prefix_len..].to_string())
        } else {
            None
        }
    } else {
        None
    };

    let Some(rel_str) = rel_str_opt else {
        return Ok(None);
    };

    if rel_str.is_empty() || rel_str == "." {
        return Ok(None);
    }

    let jailed = resolve_jailed_path(&canon_ws, &rel_str)?;
    Ok(Some((jailed, rel_str)))
}

fn detect_lsp_for_ext(ext: &str) -> Option<(&'static str, &'static str, Vec<&'static str>)> {
    match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "rs" => Some(("rust", "rust-analyzer", vec![])),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
            Some(("typescript", "typescript-language-server", vec!["--stdio"]))
        }
        "py" | "pyi" => Some(("python", "pyright-langserver", vec!["--stdio"])),
        "go" => Some(("go", "gopls", vec![])),
        _ => None,
    }
}

fn detect_workspace_default_lang(root: &Path) -> &'static str {
    if root.join("Cargo.toml").exists() {
        "rust"
    } else if root.join("tsconfig.json").exists() || root.join("package.json").exists() {
        "typescript"
    } else if root.join("go.mod").exists() {
        "go"
    } else {
        "python"
    }
}

fn find_executable_in_path(cmd_name: &str) -> Option<PathBuf> {
    let trimmed = cmd_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.components().count() > 1 || direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }

    let path_var = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(target_os = "windows") {
        let pathext = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let mut out = vec![String::new()];
        for ext in pathext.split(';') {
            let clean = ext.trim();
            if !clean.is_empty() {
                out.push(clean.to_string());
            }
        }
        out
    } else {
        vec![String::new()]
    };

    for dir in std::env::split_paths(&path_var) {
        for ext in &exts {
            let candidate = if ext.is_empty() || trimmed.to_ascii_lowercase().ends_with(&ext.to_ascii_lowercase()) {
                dir.join(trimmed)
            } else {
                dir.join(format!("{trimmed}{ext}"))
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

impl LspClient {
    async fn send_notification(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        let mut stdin = self.stdin.lock().await;
        write_lsp_message(&mut *stdin, &msg).await
    }

    async fn send_request(
        &self,
        method: &str,
        params: Value,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        *self.last_used.write().await = Instant::now();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel::<Value>();
        {
            let mut pending = self.pending.lock().await;
            pending.insert(id, tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = write_lsp_message(&mut *stdin, &payload).await {
                self.pending.lock().await.remove(&id);
                return Err(err);
            }
        }

        match tokio::time::timeout(Duration::from_secs(timeout_secs.max(1)), rx).await {
            Ok(Ok(val)) => {
                *self.last_used.write().await = Instant::now();
                Ok(val)
            }
            Ok(Err(_)) => Err(format!("LSP '{}' menutup koneksi sebelum merespons '{method}'.", self.command)),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                if self.indexing.load(Ordering::Relaxed) {
                    Err(format!(
                        "LSP '{}' sedang indexing workspace; coba panggil kembali dalam beberapa detik.",
                        self.command
                    ))
                } else {
                    Err(format!(
                        "Timeout ({timeout_secs}s) menunggu respons LSP '{}' untuk '{method}'.",
                        self.command
                    ))
                }
            }
        }
    }

    async fn sync_document(
        &self,
        state: &AppState,
        ws: &ResolvedWorkspace,
        rel_path: &str,
    ) -> Result<(PathBuf, String), String> {
        let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
        check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
        let text = fs::read_to_string(&target)
            .map_err(|e| format!("Gagal membaca file '{rel_path}': {e}"))?;
        let uri = path_to_lsp_uri(&target)?;
        let hash = sha256_hex(text.as_bytes());
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let doc_lang = match ext.as_str() {
            "rs" => "rust",
            "ts" | "mts" | "cts" => "typescript",
            "tsx" => "typescriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            "jsx" => "javascriptreact",
            "py" | "pyi" => "python",
            "go" => "go",
            _ => self.lang_id.as_str(),
        };

        let mut docs = self.open_docs.lock().await;
        match docs.get_mut(&uri) {
            None => {
                docs.insert(uri.clone(), (1, hash));
                drop(docs);
                self.send_notification(
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": doc_lang,
                            "version": 1,
                            "text": text
                        }
                    }),
                )
                .await?;
            }
            Some((version, old_hash)) if *old_hash != hash => {
                *version += 1;
                *old_hash = hash;
                let next_ver = *version;
                drop(docs);
                self.send_notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "version": next_ver
                        },
                        "contentChanges": [{ "text": text }]
                    }),
                )
                .await?;
            }
            _ => {}
        }

        *self.last_used.write().await = Instant::now();
        Ok((target, uri))
    }

    async fn shutdown(&self) {
        let _ = self.send_request("shutdown", Value::Null, 1).await;
        let _ = self.send_notification("exit", Value::Null).await;
        self.reader_abort.abort();
        let mut child = self.child.lock().await;
        terminate_and_reap_child(&mut child).await;
    }

    async fn to_summary(&self) -> LspServerSummary {
        let idle_secs = self.last_used.read().await.elapsed().as_secs();
        let open_docs_count = self.open_docs.lock().await.len();
        let diagnostics_count: usize = self
            .diagnostics
            .read()
            .await
            .values()
            .map(|v| v.len())
            .sum();
        let status = if self.indexing.load(Ordering::Relaxed) {
            "indexing".to_string()
        } else {
            "ready".to_string()
        };
        LspServerSummary {
            key: self.key.clone(),
            lang_id: self.lang_id.clone(),
            workspace_alias: self.workspace_alias.clone(),
            workspace_path: self.workspace_path.clone(),
            command: self.command.clone(),
            status,
            idle_secs,
            open_docs_count,
            diagnostics_count,
        }
    }
}

impl LspManager {
    async fn resolve_command_and_args(
        &self,
        state: &AppState,
        lang_id: &str,
        default_cmd: &str,
        default_args: &[&str],
    ) -> Result<(String, Vec<String>), String> {
        let override_opt = {
            let cfg = state.config.read().await;
            cfg.lsp_servers.get(lang_id).cloned()
        };
        if let Some(ov) = override_opt {
            let cmd = ov.command.trim().to_string();
            if !cmd.is_empty() {
                if find_executable_in_path(&cmd).is_some() {
                    return Ok((cmd, ov.args));
                }
                return Err(format!(
                    "LSP '{}' (override untuk '{lang_id}') tidak ditemukan di PATH. Periksa AppConfig.lsp_servers atau gunakan run_command_compressed.",
                    cmd
                ));
            }
        }

        if find_executable_in_path(default_cmd).is_some() {
            return Ok((
                default_cmd.to_string(),
                default_args.iter().map(|s| (*s).to_string()).collect(),
            ));
        }

        if lang_id == "python" && find_executable_in_path("basedpyright-langserver").is_some() {
            return Ok((
                "basedpyright-langserver".to_string(),
                vec!["--stdio".to_string()],
            ));
        }

        Err(format!(
            "LSP '{}' tidak ditemukan di PATH. Instal server LSP untuk '{}' atau gunakan run_command_compressed untuk verifikasi.",
            default_cmd, lang_id
        ))
    }

    async fn get_or_spawn(
        &self,
        state: &AppState,
        ws: &ResolvedWorkspace,
        lang_id: &str,
        default_cmd: &str,
        default_args: &[&str],
    ) -> Result<Arc<LspClient>, String> {
        let ws_key = if cfg!(target_os = "windows") {
            ws.clean_path.to_ascii_lowercase()
        } else {
            ws.clean_path.clone()
        };
        let key = format!("{ws_key}::{lang_id}");

        {
            let servers = self.servers.read().await;
            if let Some(existing) = servers.get(&key) {
                let mut child = existing.child.lock().await;
                let exited = matches!(child.try_wait(), Ok(Some(_)));
                drop(child);
                if !exited {
                    *existing.last_used.write().await = Instant::now();
                    return Ok(Arc::clone(existing));
                }
            }
        }

        let _spawn_guard = self.spawn_lock.lock().await;
        // Double-check after acquiring spawn_lock
        {
            let servers = self.servers.read().await;
            if let Some(existing) = servers.get(&key) {
                let mut child = existing.child.lock().await;
                let exited = matches!(child.try_wait(), Ok(Some(_)));
                drop(child);
                if !exited {
                    *existing.last_used.write().await = Instant::now();
                    return Ok(Arc::clone(existing));
                }
            }
        }

        let (cmd_name, args) = self
            .resolve_command_and_args(state, lang_id, default_cmd, default_args)
            .await?;

        let profile = SystemProfile::current();
        let max_active_lsp = profile.max_active_lsp_servers();

        // Purge exited servers before computing active_count / LRU eviction
        // so healthy warm servers aren't needlessly evicted in Eco mode.
        let exited_keys: Vec<String> = {
            let servers = self.servers.read().await;
            let mut dead = Vec::new();
            for (k, cli) in servers.iter() {
                let mut child = cli.child.lock().await;
                let exited = matches!(child.try_wait(), Ok(Some(_)));
                drop(child);
                if exited {
                    dead.push(k.clone());
                }
            }
            dead
        };
        if !exited_keys.is_empty() {
            let mut servers = self.servers.write().await;
            for k in exited_keys {
                servers.remove(&k);
            }
        }

        // Evict LRU servers to enforce SystemProfile::max_active_lsp_servers() (1 in Eco, 2 in Standard)
        loop {
            let oldest_to_evict = {
                let servers = self.servers.read().await;
                let active_count = servers.len() - usize::from(servers.contains_key(&key));
                if active_count < max_active_lsp {
                    None
                } else {
                    let mut oldest: Option<(String, Instant)> = None;
                    for (k, cli) in servers.iter() {
                        if k == &key {
                            continue;
                        }
                        let ts = *cli.last_used.read().await;
                        if oldest.as_ref().map(|(_, t)| ts < *t).unwrap_or(true) {
                            oldest = Some((k.clone(), ts));
                        }
                    }
                    oldest.map(|(k, _)| k)
                }
            };
            let Some(evict_key) = oldest_to_evict else {
                break;
            };
            let removed = {
                let mut servers = self.servers.write().await;
                servers.remove(&evict_key)
            };
            if let Some(srv) = removed {
                srv.shutdown().await;
            }
        }

        let resolved_exe = find_executable_in_path(&cmd_name);
        let is_windows_script = cfg!(target_os = "windows")
            && resolved_exe
                .as_ref()
                .and_then(|p| p.extension())
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
                .unwrap_or(false);

        let mut cmd = if is_windows_script {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&cmd_name).args(&args);
            c
        } else {
            let mut c = Command::new(&cmd_name);
            c.args(&args);
            c
        };

        cmd.current_dir(&ws.clean_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_child_process_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "LSP '{}' tidak ditemukan di PATH. Instal server LSP untuk '{}' atau gunakan run_command_compressed.",
                    cmd_name, lang_id
                )
            } else {
                format!("Gagal menjalankan LSP '{}': {e}", cmd_name)
            }
        })?;

        let pid = child.id();
        let containment =
            attach_child_containment(pid, Some(profile.max_job_memory_mb()), Some(32));
        let child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("Gagal membuka stdin LSP '{cmd_name}'."))?;
        let child_stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("Gagal membuka stdout LSP '{cmd_name}'."))?;

        let stdin_arc = Arc::new(Mutex::new(BufWriter::new(child_stdin)));
        let pending_arc: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diag_arc: Arc<RwLock<HashMap<String, Vec<Value>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let indexing_arc = Arc::new(AtomicBool::new(false));

        let reader_stdin = Arc::clone(&stdin_arc);
        let reader_pending = Arc::clone(&pending_arc);
        let reader_diag = Arc::clone(&diag_arc);
        let reader_indexing = Arc::clone(&indexing_arc);

        let reader_handle = tokio::spawn(async move {
            let mut buf_reader = BufReader::new(child_stdout);
            while let Ok(Some(msg)) = read_lsp_message(&mut buf_reader).await {
                let method_opt = msg.get("method").and_then(|v| v.as_str()).map(str::to_string);
                let id_opt = msg.get("id").cloned();

                match (method_opt, id_opt) {
                    (None, Some(id_val)) => {
                        if let Some(id_num) = id_val.as_u64() {
                            if let Some(tx) = reader_pending.lock().await.remove(&id_num) {
                                let _ = tx.send(msg);
                            }
                        }
                    }
                    (Some(method), Some(req_id)) => {
                        let reply = match method.as_str() {
                            "workspace/configuration" => {
                                let count = msg["params"]["items"]
                                    .as_array()
                                    .map(|a| a.len())
                                    .unwrap_or(0);
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": vec![Value::Null; count]
                                })
                            }
                            "window/workDoneProgress/create" | "client/registerCapability" => {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": Value::Null
                                })
                            }
                            "workspace/applyEdit" => {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": { "applied": false, "failureReason": "Airlock LSP bridge is read-only." }
                                })
                            }
                            _ => json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": { "code": -32601, "message": format!("Method not handled: {method}") }
                            }),
                        };
                        let mut st = reader_stdin.lock().await;
                        let _ = write_lsp_message(&mut *st, &reply).await;
                    }
                    (Some(method), None) => {
                        if method == "textDocument/publishDiagnostics" {
                            if let Some(uri) = msg["params"]["uri"].as_str() {
                                let norm = normalize_uri_key(uri);
                                let diags = msg["params"]["diagnostics"]
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_default();
                                let mut map = reader_diag.write().await;
                                if diags.is_empty() {
                                    map.remove(&norm);
                                } else {
                                    map.insert(norm, diags);
                                }
                            }
                        } else if method == "$/progress" {
                            if let Some(kind) = msg["params"]["value"]["kind"].as_str() {
                                if kind == "begin" {
                                    reader_indexing.store(true, Ordering::Relaxed);
                                } else if kind == "end" {
                                    reader_indexing.store(false, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    (None, None) => {}
                }
            }
        });

        let client = Arc::new(LspClient {
            key: key.clone(),
            lang_id: lang_id.to_string(),
            workspace_alias: ws.alias.clone(),
            workspace_path: ws.clean_path.clone(),
            command: cmd_name.clone(),
            pid,
            child: Mutex::new(child),
            stdin: stdin_arc,
            next_id: AtomicU64::new(1),
            pending: pending_arc,
            diagnostics: diag_arc,
            indexing: indexing_arc,
            open_docs: Arc::new(Mutex::new(HashMap::new())),
            last_used: RwLock::new(Instant::now()),
            reader_abort: reader_handle.abort_handle(),
            _containment: containment,
        });

        let root_uri = path_to_lsp_uri(&ws.canon_root)?;
        let mut init_params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": ws.alias }],
            "capabilities": {
                "window": { "workDoneProgress": true },
                "textDocument": {
                    "synchronization": { "didSave": false, "willSave": false },
                    "publishDiagnostics": { "relatedInformation": true },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "diagnostic": {}
                }
            },
            "clientInfo": { "name": "airlock", "version": "0.1.0" }
        });
        if profile.is_eco() {
            if let Some(eco_opts) = eco_initialization_options(lang_id, &cmd_name) {
                init_params["initializationOptions"] = eco_opts;
            }
        }

        if let Err(err) = client.send_request("initialize", init_params, 12).await {
            client.shutdown().await;
            return Err(err);
        }
        client.send_notification("initialized", json!({})).await?;

        let mut servers = self.servers.write().await;
        if let Some(old) = servers.insert(key, Arc::clone(&client)) {
            drop(servers);
            old.shutdown().await;
        }
        Ok(client)
    }

    pub async fn reap_idle_servers(&self, max_idle: Duration) {
        let stale_keys = {
            let servers = self.servers.read().await;
            let mut out = Vec::new();
            for (k, srv) in servers.iter() {
                if srv.last_used.read().await.elapsed() >= max_idle {
                    out.push(k.clone());
                }
            }
            out
        };
        for key in stale_keys {
            let removed = {
                let mut servers = self.servers.write().await;
                servers.remove(&key)
            };
            if let Some(srv) = removed {
                srv.shutdown().await;
            }
        }
    }

    pub async fn stop_server(&self, key: Option<&str>) -> usize {
        let to_stop: Vec<Arc<LspClient>> = {
            let mut servers = self.servers.write().await;
            match key.map(str::trim).filter(|s| !s.is_empty()) {
                Some(k) => servers.remove(k).into_iter().collect(),
                None => servers.drain().map(|(_, v)| v).collect(),
            }
        };
        let count = to_stop.len();
        for srv in to_stop {
            srv.shutdown().await;
        }
        count
    }

    pub async fn shutdown_all(&self) {
        let _ = self.stop_server(None).await;
    }

    pub async fn list_summaries(&self) -> Vec<LspServerSummary> {
        let list: Vec<Arc<LspClient>> = {
            let servers = self.servers.read().await;
            servers.values().cloned().collect()
        };
        let mut out = Vec::with_capacity(list.len());
        for srv in list {
            out.push(srv.to_summary().await);
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }
}

fn severity_label(code: u64) -> &'static str {
    match code {
        1 => "error",
        2 => "warning",
        3 => "info",
        4 => "hint",
        _ => "diag",
    }
}

fn severity_matches(code: u64, filter: &str) -> bool {
    match filter {
        "error" => code == 1,
        "warning" => code == 1 || code == 2,
        _ => true,
    }
}

fn format_lsp_diagnostic_line(diag: &Value) -> String {
    let line = diag["range"]["start"]["line"].as_u64().unwrap_or(0) + 1;
    let col = diag["range"]["start"]["character"].as_u64().unwrap_or(0) + 1;
    let sev = severity_label(diag["severity"].as_u64().unwrap_or(1));
    let msg = diag["message"]
        .as_str()
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .trim();
    format!("L{line:>4}:{col} [{sev}] {msg}")
}

fn lsp_timeout_for_source(source: &str) -> u64 {
    if source == "WebMCP" {
        12
    } else {
        25
    }
}

async fn record_lsp_audit(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    tool_name: &str,
    target_path: Option<String>,
    summary: String,
    output_len: usize,
) {
    let tokens_saved = if output_len > 0 { 120 } else { 20 };
    state
        .record_audit(
            AuditEntry {
                id: AppState::next_audit_id(),
                timestamp: AppState::now_timestamp(),
                source: source.to_string(),
                tool_name: tool_name.to_string(),
                target_path,
                summary,
                diff_text: None,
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
            1,
        )
        .await;
}

pub async fn exec_lsp_diagnostics(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let path_opt = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let severity = args
        .get("severity")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "all".to_string());
    let timeout_secs = lsp_timeout_for_source(source);

    let (client, target_rel, target_uri_opt) = if let Some(rel) = path_opt {
        let target = resolve_jailed_path(&ws.canon_root, rel)?;
        check_sensitive_guard_for_workspace(state, ws, &target, rel).await?;
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext).ok_or_else(|| {
            format!("Bahasa untuk file '{rel}' belum didukung LspBridge (didukung: rs, ts, tsx, js, jsx, py, go).")
        })?;
        let cli = state
            .lsp_manager
            .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
            .await?;
        let (_, uri) = cli.sync_document(state, ws, rel).await?;
        (cli, Some(rel.to_string()), Some(uri))
    } else {
        let lang_id = detect_workspace_default_lang(&ws.canon_root);
        let (_, default_cmd, default_args) = detect_lsp_for_ext(match lang_id {
            "rust" => "rs",
            "typescript" => "ts",
            "go" => "go",
            _ => "py",
        })
        .expect("default language supported");
        let cli = state
            .lsp_manager
            .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
            .await?;
        (cli, None, None)
    };

    let mut lines_out = Vec::new();
    if let (Some(rel), Some(uri)) = (&target_rel, &target_uri_opt) {
        let mut items: Vec<Value> = Vec::new();
        if let Ok(pull_resp) = client
            .send_request(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri } }),
                timeout_secs.min(8),
            )
            .await
        {
            if let Some(arr) = pull_resp["result"]["items"].as_array() {
                items = arr.clone();
            }
        }
        if items.is_empty() {
            let key_uri = normalize_uri_key(uri);
            let mut cached = client.diagnostics.read().await.get(&key_uri).cloned().unwrap_or_default();
            if cached.is_empty() {
                tokio::time::sleep(Duration::from_millis(350)).await;
                cached = client.diagnostics.read().await.get(&key_uri).cloned().unwrap_or_default();
            }
            items = cached;
        }
        for d in items {
            let sev_code = d["severity"].as_u64().unwrap_or(1);
            if severity_matches(sev_code, &severity) {
                lines_out.push(format_lsp_diagnostic_line(&d));
            }
        }
        let header = if lines_out.is_empty() {
            format!(
                "LSP DIAGNOSTICS ({} · {} · severity={}): tidak ada error/warning terdeteksi.",
                client.command, rel, severity
            )
        } else {
            format!(
                "LSP DIAGNOSTICS ({} · {} · {} item):\n{}",
                client.command,
                rel,
                lines_out.len(),
                lines_out.join("\n")
            )
        };
        let (compressed, _) = compress_output(&header, "", 120);
        record_lsp_audit(
            state,
            source,
            ws,
            "lsp_diagnostics",
            Some(rel.clone()),
            format!("LSP diagnostics on {rel} ({} items)", lines_out.len()),
            compressed.len(),
        )
        .await;
        return Ok(compressed);
    }

    tokio::time::sleep(Duration::from_millis(250)).await;
    let diag_snapshot: HashMap<String, Vec<Value>> = client.diagnostics.read().await.clone();
    let ws_prefix = ws.clean_path.replace('\\', "/").trim_end_matches('/').to_string();
    let mut entries: Vec<(u8, String, u64, u64, String)> = Vec::new();
    for (uri_key, diags) in diag_snapshot {
        let rel_display = if cfg!(target_os = "windows") {
            let lower_p = ws_prefix.to_ascii_lowercase();
            uri_key
                .strip_prefix(&(lower_p + "/"))
                .unwrap_or(&uri_key)
                .to_string()
        } else {
            uri_key
                .strip_prefix(&(ws_prefix.clone() + "/"))
                .unwrap_or(&uri_key)
                .to_string()
        };
        for d in diags {
            let sev_code = d["severity"].as_u64().unwrap_or(1);
            if severity_matches(sev_code, &severity) {
                let sev_rank = match sev_code {
                    1 => 0,
                    2 => 1,
                    3 => 2,
                    4 => 3,
                    _ => 4,
                };
                let line = d["range"]["start"]["line"].as_u64().unwrap_or(0);
                let col = d["range"]["start"]["character"].as_u64().unwrap_or(0);
                let formatted = format!("{rel_display}: {}", format_lsp_diagnostic_line(&d));
                entries.push((sev_rank, rel_display.clone(), line, col, formatted));
            }
        }
    }
    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    lines_out.extend(entries.into_iter().map(|e| e.4));

    let summary_text = if lines_out.is_empty() {
        format!(
            "LSP DIAGNOSTICS ({} · workspace @{} · status={}): belum ada diagnostik terpublikasi (pass parameter 'path' untuk file spesifik).",
            client.command,
            ws.alias,
            if client.indexing.load(Ordering::Relaxed) { "indexing" } else { "ready" }
        )
    } else {
        format!(
            "LSP DIAGNOSTICS ({} · workspace @{} · {} item):\n{}",
            client.command,
            ws.alias,
            lines_out.len(),
            lines_out.join("\n")
        )
    };
    let (compressed, _) = compress_output(&summary_text, "", 120);
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_diagnostics",
        None,
        format!("Workspace LSP diagnostics (@{})", ws.alias),
        compressed.len(),
    )
    .await;
    Ok(compressed)
}

fn parse_pos_args(args: &Value) -> Result<(&str, u64, u64), String> {
    let rel_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Argumen 'path' wajib diisi.")?;
    let line_1 = args
        .get("line")
        .and_then(|v| v.as_u64())
        .filter(|&n| n >= 1)
        .ok_or("Argumen 'line' (1-based >= 1) wajib diisi.")?;
    let char_1 = args
        .get("character")
        .and_then(|v| v.as_u64())
        .filter(|&n| n >= 1)
        .ok_or("Argumen 'character' (1-based >= 1) wajib diisi.")?;
    Ok((rel_path, line_1, char_1))
}

fn extract_locations(val: &Value) -> Vec<(String, usize, usize)> {
    let mut raw_list = Vec::new();
    match val {
        Value::Array(arr) => raw_list.extend(arr.iter()),
        Value::Object(_) => raw_list.push(val),
        _ => {}
    }

    let mut out = Vec::new();
    for item in raw_list {
        if let Some(uri) = item.get("targetUri").and_then(|v| v.as_str()) {
            let line = item["targetSelectionRange"]["start"]["line"]
                .as_u64()
                .or_else(|| item["targetRange"]["start"]["line"].as_u64())
                .unwrap_or(0) as usize
                + 1;
            let col = item["targetSelectionRange"]["start"]["character"]
                .as_u64()
                .or_else(|| item["targetRange"]["start"]["character"].as_u64())
                .unwrap_or(0) as usize
                + 1;
            out.push((uri.to_string(), line, col));
        } else if let Some(uri) = item.get("uri").and_then(|v| v.as_str()) {
            let line = item["range"]["start"]["line"].as_u64().unwrap_or(0) as usize + 1;
            let col = item["range"]["start"]["character"].as_u64().unwrap_or(0) as usize + 1;
            out.push((uri.to_string(), line, col));
        }
    }
    out
}

fn preview_lines_around(path: &Path, center_line: usize, radius: usize) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let idx = center_line.saturating_sub(1).min(lines.len().saturating_sub(1));
    let start = idx.saturating_sub(radius);
    let end = (idx + radius).min(lines.len().saturating_sub(1));
    let mut formatted = Vec::new();
    for (i, line) in lines.iter().enumerate().take(end + 1).skip(start) {
        formatted.push(format!("{:>4} | {}", i + 1, line));
    }
    Some(formatted.join("\n"))
}

pub async fn exec_lsp_definition(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext).ok_or_else(|| {
        format!("Ekstensi file '{rel_path}' belum didukung LspBridge.")
    })?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let resp = client
        .send_request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 }
            }),
            lsp_timeout_for_source(source),
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!("LSP definition error: {err}"));
    }

    let locs = extract_locations(&resp["result"]);
    if locs.is_empty() {
        return Ok(format!(
            "LSP DEFINITION: tidak ada definisi ditemukan pada {rel_path}:L{line_1}:{char_1}."
        ));
    }

    let mut sections = Vec::new();
    for (loc_uri, loc_line, loc_col) in locs.into_iter().take(6) {
        match lsp_uri_to_jailed_path(&ws.canon_root, &loc_uri)? {
            Some((jailed, rel_loc)) => {
                if check_sensitive_guard_for_workspace(state, ws, &jailed, &rel_loc)
                    .await
                    .is_err()
                {
                    sections.push(format!("[sensitive-blocked] {rel_loc}:L{loc_line}:{loc_col}"));
                    continue;
                }
                let snippet = preview_lines_around(&jailed, loc_line, 2)
                    .unwrap_or_else(|| "(tidak bisa membaca cuplikan)".to_string());
                sections.push(format!("@{}/{rel_loc}:L{loc_line}:{loc_col}\n{snippet}", ws.alias));
            }
            None => {
                let short_name = loc_uri.rsplit('/').next().unwrap_or(&loc_uri);
                sections.push(format!("[external] {short_name}:L{loc_line}:{loc_col}"));
            }
        }
    }

    let out = format!(
        "LSP DEFINITION ({} · {rel_path}:L{line_1}:{char_1}):\n{}",
        client.command,
        sections.join("\n---\n")
    );
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_definition",
        Some(rel_path.to_string()),
        format!("LSP definition at {rel_path}:L{line_1}:{char_1}"),
        out.len(),
    )
    .await;
    Ok(out)
}

pub async fn exec_lsp_references(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let default_max = if source == "WebMCP" { 25 } else { 30 };
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(default_max)
        .clamp(1, 100) as usize;
    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext).ok_or_else(|| {
        format!("Ekstensi file '{rel_path}' belum didukung LspBridge.")
    })?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let resp = client
        .send_request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 },
                "context": { "includeDeclaration": true }
            }),
            lsp_timeout_for_source(source),
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!("LSP references error: {err}"));
    }

    let locs = extract_locations(&resp["result"]);
    if locs.is_empty() {
        return Ok(format!(
            "LSP REFERENCES: tidak ada referensi ditemukan untuk {rel_path}:L{line_1}:{char_1}."
        ));
    }

    let total = locs.len();
    let mut rows = Vec::new();
    for (loc_uri, loc_line, loc_col) in locs.into_iter().take(max_results) {
        match lsp_uri_to_jailed_path(&ws.canon_root, &loc_uri)? {
            Some((jailed, rel_loc)) => {
                if check_sensitive_guard_for_workspace(state, ws, &jailed, &rel_loc)
                    .await
                    .is_err()
                {
                    rows.push(format!("[sensitive-blocked] {rel_loc}:L{loc_line}:{loc_col}"));
                    continue;
                }
                let line_txt = fs::read_to_string(&jailed)
                    .ok()
                    .and_then(|c| c.lines().nth(loc_line.saturating_sub(1)).map(|l| l.trim().to_string()))
                    .unwrap_or_default();
                let clean_line: String = line_txt.chars().take(120).collect();
                rows.push(format!("{rel_loc}:L{loc_line}:{loc_col} | {clean_line}"));
            }
            None => {
                let short_name = loc_uri.rsplit('/').next().unwrap_or(&loc_uri);
                rows.push(format!("[external] {short_name}:L{loc_line}:{loc_col}"));
            }
        }
    }

    let suffix = if total > max_results {
        format!("\n... (+{} referensi lain, naikkan max_results hingga 100)", total - max_results)
    } else {
        String::new()
    };
    let out = format!(
        "LSP REFERENCES ({} · {rel_path}:L{line_1}:{char_1} · {} ditampilkan dari {total}):\n{}{}",
        client.command,
        rows.len(),
        rows.join("\n"),
        suffix
    );
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_references",
        Some(rel_path.to_string()),
        format!("LSP references ({total} hits) for {rel_path}:L{line_1}"),
        out.len(),
    )
    .await;
    Ok(out)
}

fn extract_hover_text(contents: &Value) -> String {
    if let Some(s) = contents.as_str() {
        return s.to_string();
    }
    if let Some(val) = contents.get("value").and_then(|v| v.as_str()) {
        return val.to_string();
    }
    if let Some(arr) = contents.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .or_else(|| item.get("value").and_then(|v| v.as_str()).map(str::to_string))
            })
            .collect();
        return parts.join("\n---\n");
    }
    String::new()
}

pub async fn exec_lsp_hover(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext).ok_or_else(|| {
        format!("Ekstensi file '{rel_path}' belum didukung LspBridge.")
    })?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let resp = client
        .send_request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 }
            }),
            lsp_timeout_for_source(source),
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!("LSP hover error: {err}"));
    }

    let hover_txt = extract_hover_text(&resp["result"]["contents"]).trim().to_string();
    if hover_txt.is_empty() {
        return Ok(format!(
            "LSP HOVER: tidak ada info tipe/dokumentasi pada {rel_path}:L{line_1}:{char_1}."
        ));
    }
    let out = format!(
        "LSP HOVER ({} · {rel_path}:L{line_1}:{char_1}):\n{hover_txt}",
        client.command
    );
    let (compressed, _) = compress_output(&out, "", 80);
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_hover",
        Some(rel_path.to_string()),
        format!("LSP hover at {rel_path}:L{line_1}:{char_1}"),
        compressed.len(),
    )
    .await;
    Ok(compressed)
}

/// Warm-only post-edit diagnostic check. Queries ONLY already-running LSP servers
/// in `LspManager.servers` (never triggers a cold spawn) within `timeout`.
pub async fn quick_diagnostics_for_files(
    state: &AppState,
    ws: &ResolvedWorkspace,
    rel_paths: &[String],
    timeout: Duration,
) -> Option<String> {
    let mut unique_paths = Vec::new();
    for p in rel_paths {
        let trimmed = p.trim();
        if !trimmed.is_empty() && !unique_paths.iter().any(|u| u == trimmed) {
            unique_paths.push(trimmed.to_string());
        }
    }
    if unique_paths.is_empty() {
        return None;
    }

    let ws_key = if cfg!(target_os = "windows") {
        ws.clean_path.to_ascii_lowercase()
    } else {
        ws.clean_path.clone()
    };

    let mut supported_targets: Vec<(String, &'static str)> = Vec::new();
    for rel in &unique_paths {
        let ext = Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if let Some((lang_id, _, _)) = detect_lsp_for_ext(ext) {
            supported_targets.push((rel.clone(), lang_id));
        }
    }
    if supported_targets.is_empty() {
        return None;
    }

    let mut warm_targets: Vec<(String, Arc<LspClient>)> = Vec::new();
    let mut cold_langs: Vec<&'static str> = Vec::new();
    {
        let servers = state.lsp_manager.servers.read().await;
        for (rel, lang_id) in supported_targets {
            let key = format!("{ws_key}::{lang_id}");
            if let Some(existing) = servers.get(&key) {
                let mut child = existing.child.lock().await;
                let exited = matches!(child.try_wait(), Ok(Some(_)));
                drop(child);
                if !exited {
                    warm_targets.push((rel, Arc::clone(existing)));
                    continue;
                }
            }
            if !cold_langs.contains(&lang_id) {
                cold_langs.push(lang_id);
            }
        }
    }

    if warm_targets.is_empty() {
        return Some(
            "(LSP post-check skipped: language server cold — jalankan lsp_query op='diagnostics' jika dibutuhkan)".to_string(),
        );
    }

    let checked_count = warm_targets.len();
    let deadline = Instant::now() + timeout;
    let query_res = tokio::time::timeout(timeout, async move {
        let mut lines_out: Vec<String> = Vec::new();
        for (rel, client) in warm_targets {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            *client.last_used.write().await = Instant::now();
            let Ok((_, uri)) = client.sync_document(state, ws, &rel).await else {
                continue;
            };
            let mut items: Vec<Value> = Vec::new();
            let req_secs = remaining.as_secs().clamp(1, 2);
            if let Ok(pull_resp) = client
                .send_request(
                    "textDocument/diagnostic",
                    json!({ "textDocument": { "uri": uri } }),
                    req_secs,
                )
                .await
            {
                if let Some(arr) = pull_resp["result"]["items"].as_array() {
                    items = arr.clone();
                }
            }
            if items.is_empty() {
                let key_uri = normalize_uri_key(&uri);
                let mut cached = client
                    .diagnostics
                    .read()
                    .await
                    .get(&key_uri)
                    .cloned()
                    .unwrap_or_default();
                if cached.is_empty() {
                    let wait_ms = deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(180));
                    if !wait_ms.is_zero() {
                        tokio::time::sleep(wait_ms).await;
                    }
                    cached = client
                        .diagnostics
                        .read()
                        .await
                        .get(&key_uri)
                        .cloned()
                        .unwrap_or_default();
                }
                items = cached;
            }
            for d in items {
                let sev_code = d["severity"].as_u64().unwrap_or(1);
                if sev_code <= 2 {
                    lines_out.push(format!("{rel}: {}", format_lsp_diagnostic_line(&d)));
                }
            }
        }
        lines_out
    })
    .await;

    let cold_note = if cold_langs.is_empty() {
        String::new()
    } else {
        format!(" [cold skipped: {}]", cold_langs.join(", "))
    };

    match query_res {
        Ok(lines_out) => {
            if lines_out.is_empty() {
                Some(format!(
                    "LSP_POST_CHECK: (warm · {checked_count} file{cold_note}) 0 error/warning."
                ))
            } else {
                let shown: Vec<String> = lines_out.iter().take(20).cloned().collect();
                let extra = lines_out.len().saturating_sub(shown.len());
                let suffix = if extra > 0 {
                    format!("\n... (+{extra} diagnostic lagi)")
                } else {
                    String::new()
                };
                Some(format!(
                    "LSP_POST_CHECK: (warm · {} item{}):\n{}{}",
                    lines_out.len(),
                    cold_note,
                    shown.join("\n"),
                    suffix
                ))
            }
        }
        Err(_) => Some(format!(
            "LSP_POST_CHECK: timed out after {}ms{cold_note} — jalankan lsp_query op='diagnostics' jika dibutuhkan",
            timeout.as_millis()
        )),
    }
}

fn is_test_file_path(rel_path: &str) -> bool {
    let lower = rel_path.replace('\\', "/").to_ascii_lowercase();
    lower.contains("/tests/")
        || lower.starts_with("tests/")
        || lower.contains("/__tests__/")
        || lower.starts_with("__tests__/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("tests.rs")
        || lower.ends_with("_test.go")
        || lower.ends_with("_test.py")
        || lower.contains(".test.")
        || lower.contains(".spec.")
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_word_columns(line: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let bytes = line.as_bytes();
    let mut cols = Vec::new();
    let mut offset = 0;
    while let Some(pos) = line[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let left_ok = start == 0 || !is_ident_char(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_char(bytes[end]);
        if left_ok && right_ok {
            cols.push(start + 1);
        }
        offset = start + needle.len();
    }
    cols
}

fn extract_identifier_at(line: &str, col_1: usize) -> Option<String> {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut idx = col_1.saturating_sub(1).min(bytes.len().saturating_sub(1));
    if !is_ident_char(bytes[idx]) && idx > 0 && is_ident_char(bytes[idx - 1]) {
        idx -= 1;
    }
    if !is_ident_char(bytes[idx]) {
        return None;
    }
    let mut start = idx;
    while start > 0 && is_ident_char(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_ident_char(bytes[end]) {
        end += 1;
    }
    Some(line[start..end].to_string())
}

fn enclosing_symbol_for_line(
    ext: &str,
    content: &str,
    line_1: usize,
) -> Option<String> {
    let syms = crate::semantic::extract_ast_symbols(ext, content)?;
    syms.into_iter()
        .filter(|s| s.start_line <= line_1 && line_1 <= s.end_line)
        .min_by_key(|s| s.end_line.saturating_sub(s.start_line))
        .map(|s| s.name)
}

pub async fn exec_lsp_symbol_impact(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let rel_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Parameter 'path' wajib diisi untuk lsp_query op='impact'.")?;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(40)
        .clamp(1, 100) as usize;

    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let content = fs::read_to_string(&target)
        .map_err(|e| format!("Gagal membaca '{rel_path}': {e}"))?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let lines: Vec<&str> = content.lines().collect();

    let requested_symbol = args
        .get("symbol")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let opt_line = args.get("line").and_then(|v| v.as_u64()).filter(|&n| n >= 1);
    let opt_char = args.get("character").and_then(|v| v.as_u64()).filter(|&n| n >= 1);

    let (symbol_name, def_line, def_col, def_signature) = if let (Some(l), Some(c)) = (opt_line, opt_char) {
        let line_idx = (l as usize).saturating_sub(1);
        let line_str = lines.get(line_idx).copied().unwrap_or("");
        let sym = requested_symbol
            .or_else(|| extract_identifier_at(line_str, c as usize))
            .ok_or_else(|| format!("Tidak dapat menemukan simbol pada {rel_path}:L{l}:{c}."))?;
        (sym, l as usize, c as usize, line_str.trim().to_string())
    } else if let Some(sym_query) = requested_symbol {
        let short_name = sym_query.rsplit("::").next().unwrap_or(&sym_query);
        let ast_match = crate::semantic::extract_ast_symbols(ext, &content).and_then(|syms| {
            syms.into_iter().find(|s| {
                s.name == sym_query
                    || s.name == short_name
                    || s.name.ends_with(&format!("::{short_name}"))
            })
        });
        if let Some(m) = ast_match {
            let line_str = lines.get(m.start_line.saturating_sub(1)).copied().unwrap_or("");
            let col = find_word_columns(line_str, short_name).into_iter().next().unwrap_or(1);
            (short_name.to_string(), m.start_line, col, m.signature)
        } else {
            let mut found = None;
            for (idx, line_str) in lines.iter().enumerate() {
                if let Some(col) = find_word_columns(line_str, short_name).into_iter().next() {
                    found = Some((short_name.to_string(), idx + 1, col, line_str.trim().to_string()));
                    break;
                }
            }
            found.ok_or_else(|| format!("Simbol '{sym_query}' tidak ditemukan di '{rel_path}'."))?
        }
    } else {
        return Err("Berikan parameter 'symbol' atau ('line' dan 'character') untuk op='impact'.".to_string());
    };

    // Prefer live LSP references; fall back to .gitignore-respecting workspace identifier scan.
    let mut raw_hits: Vec<(String, usize, usize)> = Vec::new();
    let mut backend = "workspace-scan";
    if let Some((lang_id, default_cmd, default_args)) = detect_lsp_for_ext(ext) {
        if let Ok(client) = state
            .lsp_manager
            .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
            .await
        {
            if let Ok((_, uri)) = client.sync_document(state, ws, rel_path).await {
                if let Ok(resp) = client
                    .send_request(
                        "textDocument/references",
                        json!({
                            "textDocument": { "uri": uri },
                            "position": { "line": def_line.saturating_sub(1), "character": def_col.saturating_sub(1) },
                            "context": { "includeDeclaration": false }
                        }),
                        lsp_timeout_for_source(source),
                    )
                    .await
                {
                    if resp.get("error").is_none() {
                        backend = "lsp";
                        for (loc_uri, loc_line, loc_col) in extract_locations(&resp["result"]) {
                            if let Ok(Some((jailed, rel_loc))) =
                                lsp_uri_to_jailed_path(&ws.canon_root, &loc_uri)
                            {
                                if check_sensitive_guard_for_workspace(state, ws, &jailed, &rel_loc)
                                    .await
                                    .is_ok()
                                {
                                    raw_hits.push((rel_loc, loc_line, loc_col));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if backend == "workspace-scan" {
        let norm_def_rel = rel_path.replace('\\', "/");
        let walker = ignore::WalkBuilder::new(&ws.canon_root)
            .hidden(true)
            .git_ignore(true)
            .max_depth(Some(8))
            .build();
        for dent in walker.flatten() {
            if !dent.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                continue;
            }
            let p = dent.path();
            if p.metadata().map(|m| m.len() > 512 * 1024).unwrap_or(true) {
                continue;
            }
            let Ok(rel_os) = p.strip_prefix(&ws.canon_root) else {
                continue;
            };
            let rel_loc = rel_os.to_string_lossy().replace('\\', "/");
            if check_sensitive_guard_for_workspace(state, ws, p, &rel_loc)
                .await
                .is_err()
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(p) else {
                continue;
            };
            for (idx, line_str) in text.lines().enumerate() {
                let line_1 = idx + 1;
                if rel_loc == norm_def_rel && line_1 == def_line {
                    continue;
                }
                for col in find_word_columns(line_str, &symbol_name) {
                    raw_hits.push((rel_loc.clone(), line_1, col));
                }
            }
        }
    }

    let total_refs = raw_hits.len();
    let mut impl_groups: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut test_groups: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut file_cache: HashMap<String, String> = HashMap::new();
    let mut seen: std::collections::HashSet<(String, usize)> = std::collections::HashSet::new();

    for (rel_loc, loc_line, loc_col) in raw_hits.into_iter().take(max_results) {
        if !seen.insert((rel_loc.clone(), loc_line)) {
            continue;
        }
        let file_text = file_cache.entry(rel_loc.clone()).or_insert_with(|| {
            fs::read_to_string(ws.canon_root.join(&rel_loc)).unwrap_or_default()
        });
        let loc_ext = Path::new(&rel_loc)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let enclosing = enclosing_symbol_for_line(loc_ext, file_text, loc_line);
        let entry_label = match enclosing {
            Some(encl) => format!("L{loc_line}:{loc_col} (in `{encl}`)"),
            None => format!("L{loc_line}:{loc_col}"),
        };
        if is_test_file_path(&rel_loc) {
            test_groups.entry(rel_loc).or_default().push(entry_label);
        } else {
            impl_groups.entry(rel_loc).or_default().push(entry_label);
        }
    }

    let impl_file_count = impl_groups.len();
    let test_file_count = test_groups.len();
    let total_files = impl_file_count + test_file_count;

    let mut out = format!(
        "SYMBOL_IMPACT: `{symbol_name}` ({rel_path}:L{def_line}:{def_col}) [backend: {backend}]\nDEFINITION: {def_signature}\nBLAST_RADIUS: {total_refs} reference(s) across {total_files} file(s) ({impl_file_count} impl, {test_file_count} test)"
    );

    if !impl_groups.is_empty() {
        out.push_str("\n\n## Implementation Callers");
        for (file, locs) in impl_groups {
            out.push_str(&format!("\n- {file}: {}", locs.join(", ")));
        }
    }
    if !test_groups.is_empty() {
        out.push_str("\n\n## Test Callers");
        for (file, locs) in test_groups {
            out.push_str(&format!("\n- {file}: {}", locs.join(", ")));
        }
    }
    if total_refs == 0 {
        out.push_str("\n(No external callers found in workspace.)");
    }

    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_query",
        Some(rel_path.to_string()),
        format!("symbol_impact `{symbol_name}` ({total_refs} refs, {total_files} files)"),
        out.len(),
    )
    .await;

    Ok(out)
}

pub async fn exec_lsp_workspace_symbol(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let query = args
        .get("query")
        .or_else(|| args.get("symbol"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Parameter 'query' (atau 'symbol') wajib diisi untuk lsp_query op='workspace_symbol'.")?;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(30)
        .clamp(1, 80) as usize;
    let q_lower = query.to_ascii_lowercase();

    let mut matches: Vec<(u8, String, usize, String, String, String)> = Vec::new();
    let walker = ignore::WalkBuilder::new(&ws.canon_root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for dent in walker.flatten() {
        if !dent.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let p = dent.path();
        if p.metadata().map(|m| m.len() > 512 * 1024).unwrap_or(true) {
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.is_empty() {
            continue;
        }
        let Ok(rel_os) = p.strip_prefix(&ws.canon_root) else {
            continue;
        };
        let rel_loc = rel_os.to_string_lossy().replace('\\', "/");
        if rel_loc.starts_with(".git/") || rel_loc.starts_with(".airlock/") {
            continue;
        }
        if check_sensitive_guard_for_workspace(state, ws, p, &rel_loc)
            .await
            .is_err()
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(p) else {
            continue;
        };
        let Some(syms) = crate::semantic::extract_ast_symbols(ext, &text) else {
            continue;
        };
        for sym in syms {
            let name_l = sym.name.to_ascii_lowercase();
            let qual_l = sym.qualified_name.to_ascii_lowercase();
            let rank = if name_l == q_lower || qual_l == q_lower {
                0
            } else if name_l.starts_with(&q_lower) || qual_l.starts_with(&q_lower) {
                1
            } else if name_l.contains(&q_lower) || qual_l.contains(&q_lower) {
                2
            } else {
                continue;
            };
            matches.push((
                rank,
                rel_loc.clone(),
                sym.start_line,
                sym.kind,
                sym.qualified_name,
                sym.signature,
            ));
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    let total = matches.len();
    let shown: Vec<String> = matches
        .into_iter()
        .take(max_results)
        .map(|(_, rel, line, kind, qual, sig)| {
            let short_sig: String = sig.chars().take(90).collect();
            format!("- {rel}:L{line} [{kind}] `{qual}` — {short_sig}")
        })
        .collect();

    let out = if shown.is_empty() {
        format!(
            "WORKSPACE_SYMBOLS: '{query}' (0 matches)\nHINT: coba kata kunci lebih pendek atau gunakan batch_inspect(searches=[...])."
        )
    } else {
        format!(
            "WORKSPACE_SYMBOLS: '{query}' ({} shown of {total} match(es))\n{}",
            shown.len(),
            shown.join("\n")
        )
    };

    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_query",
        None,
        format!("workspace_symbol '{query}' ({total} matches)"),
        out.len(),
    )
    .await;

    Ok(out)
}

pub async fn exec_lsp_query(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let op = args
        .get("op")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "diagnostics".to_string());

    match op.as_str() {
        "diagnostics" | "diag" => exec_lsp_diagnostics(state, source, ws, args).await,
        "definition" | "def" => exec_lsp_definition(state, source, ws, args).await,
        "references" | "refs" => exec_lsp_references(state, source, ws, args).await,
        "hover" => exec_lsp_hover(state, source, ws, args).await,
        "impact" | "symbol_impact" => exec_lsp_symbol_impact(state, source, ws, args).await,
        "workspace_symbol" | "symbols" | "symbol_search" => {
            exec_lsp_workspace_symbol(state, source, ws, args).await
        }
        "implementation" | "impl" | "implementations" => {
            exec_lsp_implementation(state, source, ws, args).await
        }
        "call_hierarchy" | "calls" => exec_lsp_call_hierarchy(state, source, ws, args).await,
        "rename" => exec_lsp_rename(state, source, ws, args).await,
        "code_action" | "code_actions" | "quickfix" => {
            exec_lsp_code_action(state, source, ws, args).await
        }
        "simulate_edit" | "simulate" | "preview_edit" => {
            exec_lsp_simulate_edit(state, source, ws, args).await
        }
        _ => Err(format!(
            "Parameter 'op' tidak valid ('{op}'). Pilih: diagnostics, definition, references, hover, impact, workspace_symbol, implementation, call_hierarchy, rename, code_action, atau simulate_edit."
        )),
    }
}

fn lsp_line_col_to_byte_offset(text: &str, line_0: usize, char_0: usize) -> usize {
    let mut cur_line = 0usize;
    let mut line_start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if cur_line == line_0 {
            line_start = idx;
            break;
        }
        if b == b'\n' {
            cur_line += 1;
            line_start = idx + 1;
        }
    }
    if cur_line < line_0 {
        return text.len();
    }
    let slice = &text[line_start..];
    let line_end = slice.find('\n').unwrap_or(slice.len());
    let line_str = slice[..line_end]
        .strip_suffix('\r')
        .unwrap_or(&slice[..line_end]);
    let mut utf16_units = 0usize;
    for (byte_idx, ch) in line_str.char_indices() {
        if utf16_units >= char_0 {
            return line_start + byte_idx;
        }
        utf16_units += ch.len_utf16();
    }
    line_start + line_str.len()
}

pub(crate) fn apply_lsp_text_edits(original: &str, edits: &[Value]) -> Result<String, String> {
    let mut spans: Vec<(usize, usize, String)> = Vec::with_capacity(edits.len());
    for edit in edits {
        let start_line = edit["range"]["start"]["line"]
            .as_u64()
            .ok_or("LSP TextEdit tidak memiliki range.start.line")? as usize;
        let start_char = edit["range"]["start"]["character"]
            .as_u64()
            .ok_or("LSP TextEdit tidak memiliki range.start.character")? as usize;
        let end_line = edit["range"]["end"]["line"]
            .as_u64()
            .ok_or("LSP TextEdit tidak memiliki range.end.line")? as usize;
        let end_char = edit["range"]["end"]["character"]
            .as_u64()
            .ok_or("LSP TextEdit tidak memiliki range.end.character")? as usize;
        let new_text = edit["newText"].as_str().unwrap_or("").to_string();
        let start_byte = lsp_line_col_to_byte_offset(original, start_line, start_char);
        let end_byte = lsp_line_col_to_byte_offset(original, end_line, end_char);
        if start_byte > end_byte || end_byte > original.len() {
            return Err(format!(
                "LSP TextEdit range tidak valid (start={start_byte}, end={end_byte}, len={}).",
                original.len()
            ));
        }
        spans.push((start_byte, end_byte, new_text));
    }
    spans.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut out = original.to_string();
    for (s, e, replacement) in spans {
        out.replace_range(s..e, &replacement);
    }
    Ok(out)
}

pub(crate) fn collect_workspace_edit_changes(workspace_edit: &Value) -> Vec<(String, Vec<Value>)> {
    let mut per_uri: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    if let Some(changes) = workspace_edit.get("changes").and_then(|v| v.as_object()) {
        for (uri, edits_val) in changes {
            if let Some(arr) = edits_val.as_array() {
                per_uri.entry(uri.clone()).or_default().extend(arr.clone());
            }
        }
    }
    if let Some(doc_changes) = workspace_edit
        .get("documentChanges")
        .and_then(|v| v.as_array())
    {
        for item in doc_changes {
            if let (Some(uri), Some(edits)) = (
                item.get("textDocument")
                    .and_then(|d| d.get("uri"))
                    .and_then(|u| u.as_str()),
                item.get("edits").and_then(|e| e.as_array()),
            ) {
                per_uri
                    .entry(uri.to_string())
                    .or_default()
                    .extend(edits.clone());
            }
        }
    }
    per_uri.into_iter().collect()
}

async fn apply_workspace_edit_transactional(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    op_label: &str,
    workspace_edit: &Value,
    dry_run: bool,
) -> Result<String, String> {
    let file_edits = collect_workspace_edit_changes(workspace_edit);
    if file_edits.is_empty() {
        return Ok(format!(
            "LSP {op_label}: tidak ada perubahan file yang dihasilkan oleh language server."
        ));
    }

    let sandbox_policy = crate::os_sandbox::SandboxPolicy::for_workspace(
        crate::os_sandbox::SandboxMode::Standard,
        Some(ws.canon_root.clone()),
    );

    struct PlannedLspEdit {
        rel_path: String,
        target: PathBuf,
        original: String,
        updated: String,
        diff_text: String,
        edit_count: usize,
    }

    let mut planned = Vec::with_capacity(file_edits.len());
    let mut total_edits = 0usize;

    for (uri, edits) in file_edits {
        let Some((jailed, rel_path)) = lsp_uri_to_jailed_path(&ws.canon_root, &uri)? else {
            return Err(format!(
                "LSP {op_label} mencoba mengubah file di luar workspace jail: {uri}"
            ));
        };
        check_sensitive_guard_for_workspace(state, ws, &jailed, &rel_path).await?;
        let esc = sandbox_policy.check_escape_target(&rel_path);
        if esc.blocked {
            return Err(format!(
                "LSP {op_label} diblokir pada target terproteksi '{rel_path}' (aturan: {}).",
                esc.matched_rule.unwrap_or_else(|| "escape_target".to_string())
            ));
        }
        let original = fs::read_to_string(&jailed)
            .map_err(|e| format!("Gagal membaca '{rel_path}': {e}"))?;
        let updated = apply_lsp_text_edits(&original, &edits)?;
        if updated == original {
            continue;
        }
        let diff_text = similar::TextDiff::from_lines(&original, &updated)
            .unified_diff()
            .context_radius(2)
            .header(&format!("a/{rel_path}"), &format!("b/{rel_path}"))
            .to_string();
        total_edits += edits.len();
        planned.push(PlannedLspEdit {
            rel_path,
            target: jailed,
            original,
            updated,
            diff_text,
            edit_count: edits.len(),
        });
    }

    if planned.is_empty() {
        return Ok(format!(
            "LSP {op_label}: perubahan identik dengan isi file saat ini (0 diff)."
        ));
    }

    if dry_run {
        let diffs: Vec<String> = planned.iter().map(|p| p.diff_text.clone()).collect();
        return Ok(format!(
            "LSP {op_label} DRY-RUN (@{} · {} file, {} edit · zero disk writes):\n\n{}\n\nHINT: jalankan ulang dengan dry_run=false untuk menerapkan perubahan secara transaksional.",
            ws.alias,
            planned.len(),
            total_edits,
            diffs.join("\n")
        ));
    }

    let group_id = format!("lsp-{}", &AppState::generate_token()[..8]);
    let mut diffs = Vec::with_capacity(planned.len());
    let mut written_backups: Vec<(PathBuf, String)> = Vec::with_capacity(planned.len());
    let files_count = planned.len();

    for item in planned {
        if let Err(e) = fs::write(&item.target, &item.updated) {
            for (prev_path, prev_orig) in written_backups.into_iter().rev() {
                let _ = fs::write(&prev_path, &prev_orig);
            }
            return Err(format!(
                "Gagal menulis hasil LSP {op_label} ke '{}': {e}",
                item.rel_path
            ));
        }
        written_backups.push((item.target.clone(), item.original.clone()));
        let blob_hash = state.snapshot_store.save_blob(&item.original);
        let post_hash = sha256_hex(item.updated.as_bytes());
        diffs.push(item.diff_text.clone());
        state
            .record_audit(
                AuditEntry {
                    id: AppState::next_audit_id(),
                    timestamp: AppState::now_timestamp(),
                    source: source.to_string(),
                    tool_name: "lsp_query".to_string(),
                    target_path: Some(item.rel_path),
                    summary: format!(
                        "LSP {op_label} ({} edit) [group: {group_id}]",
                        item.edit_count
                    ),
                    diff_text: Some(item.diff_text),
                    can_revert: true,
                    reverted: false,
                    tokens_saved: (item.original.len() / 4).saturating_sub(24),
                    original_content: Some(item.original),
                    original_blob_hash: blob_hash,
                    file_existed_before: true,
                    post_edit_hash: Some(post_hash),
                    group_id: Some(group_id.clone()),
                    move_from_path: None,
                    workspace_id: Some(ws.id.clone()),
                    workspace_alias: Some(ws.alias.clone()),
                    workspace_root: Some(ws.clean_path.clone()),
                    pack_id: None,
                },
                0,
            )
            .await;
    }

    Ok(format!(
        "LSP {op_label} APPLIED (@{} · {files_count} file, {total_edits} edit · GROUP_ID: {group_id}):\n\n{}",
        ws.alias,
        diffs.join("\n")
    ))
}

pub async fn exec_lsp_implementation(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(20)
        .clamp(1, 50) as usize;
    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext)
        .ok_or_else(|| format!("Ekstensi file '{rel_path}' belum didukung LspBridge."))?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let resp = client
        .send_request(
            "textDocument/implementation",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 }
            }),
            lsp_timeout_for_source(source),
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!(
            "ERR CAPABILITY_UNSUPPORTED: LSP implementation error: {err} | HINT: gunakan lsp_query(op='references') sebagai fallback."
        ));
    }

    let locs = extract_locations(&resp["result"]);
    if locs.is_empty() {
        return Ok(format!(
            "LSP IMPLEMENTATION: tidak ada implementasi ditemukan pada {rel_path}:L{line_1}:{char_1}."
        ));
    }

    let mut sections = Vec::new();
    for (loc_uri, loc_line, loc_col) in locs.into_iter().take(max_results) {
        match lsp_uri_to_jailed_path(&ws.canon_root, &loc_uri)? {
            Some((jailed, rel_loc)) => {
                if check_sensitive_guard_for_workspace(state, ws, &jailed, &rel_loc)
                    .await
                    .is_err()
                {
                    sections.push(format!("[sensitive-blocked] {rel_loc}:L{loc_line}:{loc_col}"));
                    continue;
                }
                let snippet = preview_lines_around(&jailed, loc_line, 1)
                    .unwrap_or_else(|| "(tidak bisa membaca cuplikan)".to_string());
                sections.push(format!("@{}/{rel_loc}:L{loc_line}:{loc_col}\n{snippet}", ws.alias));
            }
            None => {
                let short_name = loc_uri.rsplit('/').next().unwrap_or(&loc_uri);
                sections.push(format!("[external] {short_name}:L{loc_line}:{loc_col}"));
            }
        }
    }

    let out = format!(
        "LSP IMPLEMENTATION ({} · {rel_path}:L{line_1}:{char_1} · {} lokasi):\n{}",
        client.command,
        sections.len(),
        sections.join("\n---\n")
    );
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_query",
        Some(rel_path.to_string()),
        format!("LSP implementation at {rel_path}:L{line_1}:{char_1}"),
        out.len(),
    )
    .await;
    Ok(out)
}

pub async fn exec_lsp_call_hierarchy(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "incoming" | "outgoing" | "both"))
        .unwrap_or_else(|| "both".to_string());
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(20)
        .clamp(1, 50) as usize;

    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext)
        .ok_or_else(|| format!("Ekstensi file '{rel_path}' belum didukung LspBridge."))?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let timeout = lsp_timeout_for_source(source);

    let prep_resp = client
        .send_request(
            "textDocument/prepareCallHierarchy",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 }
            }),
            timeout,
        )
        .await?;

    if let Some(err) = prep_resp.get("error") {
        return Err(format!(
            "ERR CAPABILITY_UNSUPPORTED: LSP prepareCallHierarchy error: {err} | HINT: gunakan lsp_query(op='impact') sebagai fallback."
        ));
    }

    let Some(root_item) = prep_resp["result"]
        .as_array()
        .and_then(|arr| arr.first())
        .cloned()
    else {
        return Ok(format!(
            "LSP CALL HIERARCHY: tidak ada simbol callable pada {rel_path}:L{line_1}:{char_1}."
        ));
    };

    let root_name = root_item["name"].as_str().unwrap_or("<symbol>");
    let mut lines = vec![format!(
        "LSP CALL HIERARCHY ({} · `{root_name}` @ {rel_path}:L{line_1}:{char_1} · direction={direction}):",
        client.command
    )];

    if direction == "incoming" || direction == "both" {
        let in_resp = client
            .send_request("callHierarchy/incomingCalls", json!({ "item": root_item }), timeout)
            .await?;
        let incoming = in_resp["result"].as_array().cloned().unwrap_or_default();
        lines.push(format!("\nINCOMING CALLERS ({}):", incoming.len()));
        for call in incoming.into_iter().take(max_results) {
            let from = &call["from"];
            let name = from["name"].as_str().unwrap_or("?");
            let from_uri = from["uri"].as_str().unwrap_or("");
            let line = from["selectionRange"]["start"]["line"]
                .as_u64()
                .map(|l| l + 1)
                .unwrap_or(1);
            let display_loc = match lsp_uri_to_jailed_path(&ws.canon_root, from_uri) {
                Ok(Some((_, rel))) => format!("{rel}:L{line}"),
                _ => format!("[external]:L{line}"),
            };
            lines.push(format!("  <- `{name}` ({display_loc})"));
        }
    }

    if direction == "outgoing" || direction == "both" {
        let out_resp = client
            .send_request("callHierarchy/outgoingCalls", json!({ "item": root_item }), timeout)
            .await?;
        let outgoing = out_resp["result"].as_array().cloned().unwrap_or_default();
        lines.push(format!("\nOUTGOING CALLEES ({}):", outgoing.len()));
        for call in outgoing.into_iter().take(max_results) {
            let to = &call["to"];
            let name = to["name"].as_str().unwrap_or("?");
            let to_uri = to["uri"].as_str().unwrap_or("");
            let line = to["selectionRange"]["start"]["line"]
                .as_u64()
                .map(|l| l + 1)
                .unwrap_or(1);
            let display_loc = match lsp_uri_to_jailed_path(&ws.canon_root, to_uri) {
                Ok(Some((_, rel))) => format!("{rel}:L{line}"),
                _ => format!("[external]:L{line}"),
            };
            lines.push(format!("  -> `{name}` ({display_loc})"));
        }
    }

    let out = lines.join("\n");
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_query",
        Some(rel_path.to_string()),
        format!("LSP call_hierarchy `{root_name}` ({direction})"),
        out.len(),
    )
    .await;
    Ok(out)
}

pub async fn exec_lsp_rename(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let new_name = args
        .get("new_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Parameter 'new_name' wajib diisi untuk op='rename'.")?;
    let dry_run = args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);

    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext)
        .ok_or_else(|| format!("Ekstensi file '{rel_path}' belum didukung LspBridge."))?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let timeout = lsp_timeout_for_source(source);

    let resp = client
        .send_request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line_1 - 1, "character": char_1 - 1 },
                "newName": new_name
            }),
            timeout,
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!(
            "ERR CAPABILITY_UNSUPPORTED: LSP rename error: {err} | HINT: pastikan kursor berada di identifier valid atau gunakan multi_surgical_edit."
        ));
    }

    apply_workspace_edit_transactional(
        state,
        source,
        ws,
        &format!("RENAME -> `{new_name}`"),
        &resp["result"],
        dry_run,
    )
    .await
}

pub async fn exec_lsp_code_action(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let (rel_path, line_1, char_1) = parse_pos_args(args)?;
    let end_line_1 = args
        .get("end_line")
        .and_then(|v| v.as_u64())
        .unwrap_or(line_1)
        .max(line_1);
    let end_char_1 = args
        .get("end_character")
        .and_then(|v| v.as_u64())
        .unwrap_or(char_1);
    let kind_filter = args
        .get("kind")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let dry_run = args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
    let apply_index = args.get("apply_index").and_then(|v| v.as_u64()).map(|i| i as usize);

    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext)
        .ok_or_else(|| format!("Ekstensi file '{rel_path}' belum didukung LspBridge."))?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let timeout = lsp_timeout_for_source(source);

    let key_uri = normalize_uri_key(&uri);
    let file_diags = client
        .diagnostics
        .read()
        .await
        .get(&key_uri)
        .cloned()
        .unwrap_or_default();
    let overlapping_diags: Vec<Value> = file_diags
        .into_iter()
        .filter(|d| {
            let dl = d["range"]["start"]["line"].as_u64().unwrap_or(u64::MAX);
            dl >= line_1 - 1 && dl < end_line_1
        })
        .collect();

    let mut context = json!({ "diagnostics": overlapping_diags });
    if let Some(k) = kind_filter {
        context["only"] = json!([k]);
    }

    let resp = client
        .send_request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": line_1 - 1, "character": char_1 - 1 },
                    "end": { "line": end_line_1 - 1, "character": end_char_1.saturating_sub(1) }
                },
                "context": context
            }),
            timeout,
        )
        .await?;

    if let Some(err) = resp.get("error") {
        return Err(format!("LSP codeAction error: {err}"));
    }

    let actions = resp["result"].as_array().cloned().unwrap_or_default();
    if actions.is_empty() {
        return Ok(format!(
            "LSP CODE ACTIONS ({rel_path}:L{line_1}:{char_1}): tidak ada quickfix/refactor tersedia."
        ));
    }

    if let Some(idx) = apply_index {
        let action = actions.get(idx).ok_or_else(|| {
            format!(
                "apply_index={idx} di luar jangkauan (tersedia 0..{}).",
                actions.len().saturating_sub(1)
            )
        })?;
        let title = action["title"].as_str().unwrap_or("code_action");
        let Some(edit) = action.get("edit").filter(|v| !v.is_null()) else {
            return Err(format!(
                "Code action [{idx}] '{title}' tidak memiliki WorkspaceEdit langsung (memerlukan server command)."
            ));
        };
        return apply_workspace_edit_transactional(
            state,
            source,
            ws,
            &format!("CODE_ACTION `{title}`"),
            edit,
            dry_run,
        )
        .await;
    }

    let mut lines = vec![format!(
        "LSP CODE ACTIONS ({} · {rel_path}:L{line_1}:{char_1} · {} aksi):",
        client.command,
        actions.len()
    )];
    for (idx, act) in actions.iter().take(20).enumerate() {
        let title = act["title"].as_str().unwrap_or("<untitled>");
        let kind = act["kind"].as_str().unwrap_or("action");
        let has_edit = act.get("edit").map(|v| !v.is_null()).unwrap_or(false);
        lines.push(format!(
            "  [{idx}] ({kind}) {title}{}",
            if has_edit { " [workspace-edit]" } else { " [command-only]" }
        ));
    }
    lines.push("HINT: panggil ulang dengan apply_index=<N> dan dry_run=true/false untuk preview/terapkan.".to_string());
    Ok(lines.join("\n"))
}

pub(crate) fn compute_diagnostic_diff(
    baseline: &[String],
    simulated: &[String],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let base_set: std::collections::HashSet<&str> = baseline.iter().map(String::as_str).collect();
    let sim_set: std::collections::HashSet<&str> = simulated.iter().map(String::as_str).collect();
    let introduced: Vec<String> = simulated
        .iter()
        .filter(|d| !base_set.contains(d.as_str()))
        .cloned()
        .collect();
    let resolved: Vec<String> = baseline
        .iter()
        .filter(|d| !sim_set.contains(d.as_str()))
        .cloned()
        .collect();
    let remaining: Vec<String> = simulated
        .iter()
        .filter(|d| base_set.contains(d.as_str()))
        .cloned()
        .collect();
    (introduced, resolved, remaining)
}

async fn fetch_uri_diagnostics(client: &LspClient, uri: &str, timeout_secs: u64) -> Vec<String> {
    let mut items: Vec<Value> = Vec::new();
    if let Ok(pull_resp) = client
        .send_request(
            "textDocument/diagnostic",
            json!({ "textDocument": { "uri": uri } }),
            timeout_secs.min(4),
        )
        .await
    {
        if let Some(arr) = pull_resp["result"]["items"].as_array() {
            items = arr.clone();
        }
    }
    if items.is_empty() {
        let key_uri = normalize_uri_key(uri);
        tokio::time::sleep(Duration::from_millis(350)).await;
        items = client
            .diagnostics
            .read()
            .await
            .get(&key_uri)
            .cloned()
            .unwrap_or_default();
    }
    items.iter().map(format_lsp_diagnostic_line).collect()
}

pub async fn exec_lsp_simulate_edit(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    let rel_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Parameter 'path' wajib diisi untuk op='simulate_edit'.")?;

    let target = resolve_jailed_path(&ws.canon_root, rel_path)?;
    check_sensitive_guard_for_workspace(state, ws, &target, rel_path).await?;
    let original = fs::read_to_string(&target)
        .map_err(|e| format!("Gagal membaca '{rel_path}': {e}"))?;

    let simulated = if let Some(raw) = args.get("simulated_content").and_then(|v| v.as_str()) {
        raw.to_string()
    } else if let Some(edits_arr) = args.get("edits").and_then(|v| v.as_array()) {
        if edits_arr.is_empty() {
            return Err("Parameter 'edits' tidak boleh kosong untuk op='simulate_edit'.".to_string());
        }
        let mut buf = original.clone();
        for (idx, edit) in edits_arr.iter().enumerate() {
            let search = edit
                .get("search")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("simulate_edit edit #{idx} memerlukan field 'search'."))?;
            let replace = edit
                .get("replace")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("simulate_edit edit #{idx} memerlukan field 'replace'."))?;
            let replace_all = edit
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !buf.contains(search) {
                return Err(format!(
                    "simulate_edit edit #{idx}: blok 'search' tidak ditemukan di '{rel_path}'."
                ));
            }
            buf = if replace_all {
                buf.replace(search, replace)
            } else {
                buf.replacen(search, replace, 1)
            };
        }
        buf
    } else {
        return Err(
            "op='simulate_edit' memerlukan parameter 'edits' ([{search, replace}]) atau 'simulated_content'."
                .to_string(),
        );
    };

    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (lang_id, default_cmd, default_args) = detect_lsp_for_ext(ext)
        .ok_or_else(|| format!("Ekstensi file '{rel_path}' belum didukung LspBridge."))?;

    let client = state
        .lsp_manager
        .get_or_spawn(state, ws, lang_id, default_cmd, &default_args)
        .await?;
    let (_, uri) = client.sync_document(state, ws, rel_path).await?;
    let timeout = lsp_timeout_for_source(source);

    let baseline_diags = fetch_uri_diagnostics(&client, &uri, timeout).await;

    // Push in-memory simulated version to warm LSP (zero disk writes)
    let sim_ver = {
        let mut docs = client.open_docs.lock().await;
        let entry = docs
            .entry(uri.clone())
            .or_insert_with(|| (1, sha256_hex(original.as_bytes())));
        entry.0 += 1;
        entry.0
    };
    let send_sim_res = client
        .send_notification(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": sim_ver },
                "contentChanges": [{ "text": simulated }]
            }),
        )
        .await;

    let sim_diags = if send_sim_res.is_ok() {
        fetch_uri_diagnostics(&client, &uri, timeout).await
    } else {
        Vec::new()
    };

    // Always restore original disk content in warm LSP state regardless of simulation outcome
    let restore_ver = {
        let mut docs = client.open_docs.lock().await;
        let entry = docs
            .entry(uri.clone())
            .or_insert_with(|| (sim_ver, sha256_hex(original.as_bytes())));
        entry.0 += 1;
        entry.1 = sha256_hex(original.as_bytes());
        entry.0
    };
    let _ = client
        .send_notification(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": restore_ver },
                "contentChanges": [{ "text": original }]
            }),
        )
        .await;

    send_sim_res?;

    let (introduced, resolved, remaining) = compute_diagnostic_diff(&baseline_diags, &sim_diags);
    let mut out = vec![format!(
        "LSP SIMULATE EDIT ({} · {rel_path} · zero disk writes):\n  baseline={} | simulated={} | introduced={} | resolved={} | remaining={}",
        client.command,
        baseline_diags.len(),
        sim_diags.len(),
        introduced.len(),
        resolved.len(),
        remaining.len()
    )];
    if !introduced.is_empty() {
        out.push(format!("\nINTRODUCED ({}):\n{}", introduced.len(), introduced.join("\n")));
    }
    if !resolved.is_empty() {
        out.push(format!("\nRESOLVED ({}):\n{}", resolved.len(), resolved.join("\n")));
    }
    if introduced.is_empty() {
        out.push("\nVERDICT: SAFE — simulasi tidak menimbulkan error diagnostik baru.".to_string());
    } else {
        out.push("\nVERDICT: WARNING — simulasi menimbulkan diagnostik baru sebelum ditulis ke disk.".to_string());
    }

    let rendered = out.join("\n");
    record_lsp_audit(
        state,
        source,
        ws,
        "lsp_query",
        Some(rel_path.to_string()),
        format!(
            "LSP simulate_edit {rel_path} (introduced={}, resolved={})",
            introduced.len(),
            resolved.len()
        ),
        rendered.len(),
    )
    .await;
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::normalize_clean_path;

    #[test]
    fn test_apply_lsp_text_edits_and_workspace_edit_collector() {
        let src = "fn old_name(x: i32) -> i32 {\n    old_name(x - 1)\n}\n";
        let ws_edit = json!({
            "changes": {
                "file:///repo/a.rs": [
                    {
                        "range": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 11 } },
                        "newText": "new_name"
                    },
                    {
                        "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 12 } },
                        "newText": "new_name"
                    }
                ]
            }
        });
        let collected = collect_workspace_edit_changes(&ws_edit);
        assert_eq!(collected.len(), 1);
        let updated = apply_lsp_text_edits(src, &collected[0].1).unwrap();
        assert_eq!(
            updated,
            "fn new_name(x: i32) -> i32 {\n    new_name(x - 1)\n}\n"
        );
    }

    #[test]
    fn test_compute_diagnostic_diff() {
        let base = vec!["L1: old error".to_string(), "L5: kept warn".to_string()];
        let sim = vec!["L5: kept warn".to_string(), "L9: new type error".to_string()];
        let (intro, resolved, kept) = compute_diagnostic_diff(&base, &sim);
        assert_eq!(intro, vec!["L9: new type error"]);
        assert_eq!(resolved, vec!["L1: old error"]);
        assert_eq!(kept, vec!["L5: kept warn"]);
    }

    #[tokio::test]
    async fn test_lsp_content_length_framing_with_utf8_multibyte() {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "textDocument/hover",
            "params": {
                "note": "Halo 🚀 Airlock — 日本語テスト ✓",
                "count": 42
            }
        });
        let raw_body = serde_json::to_string(&payload).unwrap();
        assert!(
            raw_body.len() > raw_body.chars().count(),
            "test string must contain multibyte UTF-8 characters"
        );

        let mut raw_buf = Vec::new();
        write_lsp_message(&mut raw_buf, &payload)
            .await
            .expect("write_lsp_message must succeed");
        let expected_header = format!("Content-Length: {}\r\n\r\n", raw_body.len());
        assert!(
            raw_buf.starts_with(expected_header.as_bytes()),
            "header Content-Length must count exact UTF-8 bytes"
        );

        let mut cursor_reader = BufReader::new(std::io::Cursor::new(raw_buf));
        let decoded = read_lsp_message(&mut cursor_reader)
            .await
            .expect("read_lsp_message must succeed")
            .expect("should return payload");
        assert_eq!(decoded, payload);
        assert!(
            read_lsp_message(&mut cursor_reader)
                .await
                .expect("EOF should return Ok(None)")
                .is_none()
        );

        let (mut writer_end, reader_end) = tokio::io::duplex(4096);
        let reply = json!({ "jsonrpc": "2.0", "id": 1, "result": { "ok": "αβγ🚀" } });
        write_lsp_message(&mut writer_end, &reply).await.unwrap();
        writer_end.shutdown().await.unwrap();
        drop(writer_end);

        let mut duplex_reader = BufReader::new(reader_end);
        let decoded_reply = read_lsp_message(&mut duplex_reader)
            .await
            .expect("duplex read_lsp_message must succeed")
            .expect("should return reply payload");
        assert_eq!(decoded_reply, reply);
        assert!(
            read_lsp_message(&mut duplex_reader)
                .await
                .expect("duplex EOF should return Ok(None)")
                .is_none()
        );
    }

    #[test]
    fn test_windows_file_uri_roundtrip_and_jail_boundary() {
        let base = std::env::temp_dir().join("smart_mcp_lsp_uri_jail_test");
        let _ = fs::remove_dir_all(&base);
        let ws_dir = base.join("workspace");
        let outside_dir = base.join("outside_secret");
        fs::create_dir_all(ws_dir.join("src")).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        let inside_file = ws_dir.join("src").join("main.rs");
        let outside_file = outside_dir.join("secret.rs");
        fs::write(&inside_file, "fn main() {}\n").unwrap();
        fs::write(&outside_file, "const SECRET: &str = \"x\";\n").unwrap();

        let (canon_root, _clean_root) = normalize_clean_path(&ws_dir).unwrap();
        let canon_inside = std::fs::canonicalize(&inside_file).unwrap();

        let inside_uri = path_to_lsp_uri(&canon_inside).expect("canonical path should convert to URI");
        assert!(
            !inside_uri.contains("?"),
            "LSP URI must strip \\\\?\\ prefix: {inside_uri}"
        );
        assert!(inside_uri.starts_with("file:///"));

        let resolved = lsp_uri_to_jailed_path(&canon_root, &inside_uri)
            .expect("in-workspace URI must validate cleanly")
            .expect("in-workspace URI must resolve to jailed path");
        assert_eq!(resolved.1, "src/main.rs");

        let outside_uri = path_to_lsp_uri(&outside_file).unwrap();
        let blocked = lsp_uri_to_jailed_path(&canon_root, &outside_uri)
            .expect("outside URI should cleanly return Ok(None) instead of reading external path");
        assert!(blocked.is_none());

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_lsp_workspace_symbol_finds_rust_symbols() {
        let dir = std::env::temp_dir().join("smart_mcp_ws_symbol_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src").join("engine.rs"),
            "pub struct HarnessEngine {}\npub fn compute_blast_radius(x: usize) -> usize { x }\n",
        )
        .unwrap();

        let state = AppState::new(dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let res = exec_lsp_query(
            &state,
            "WebMCP",
            &ws,
            &json!({ "op": "workspace_symbol", "query": "blast_radius" }),
        )
        .await
        .unwrap();
        assert!(res.contains("compute_blast_radius"), "got:\n{res}");
        assert!(res.contains("src/engine.rs:L2"), "got:\n{res}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_symbol_impact_fallback_groups_impl_and_test_callers() {
        let base = std::env::temp_dir().join("airlock_symbol_impact_test");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::create_dir_all(base.join("tests")).unwrap();
        fs::write(
            base.join("src/math.rs"),
            "pub fn compute_tax(v: i32) -> i32 {\n    v * 10 / 100\n}\n",
        )
        .unwrap();
        fs::write(
            base.join("src/app.rs"),
            "pub fn checkout() -> i32 {\n    crate::math::compute_tax(200)\n}\n",
        )
        .unwrap();
        fs::write(
            base.join("tests/math_test.rs"),
            "#[test]\nfn test_tax() {\n    assert_eq!(compute_tax(100), 10);\n}\n",
        )
        .unwrap();

        let state = AppState::new(base.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .expect("resolve ws");
        let report = exec_lsp_query(
            &state,
            "WebMCP",
            &ws,
            &json!({
                "op": "impact",
                "path": "src/math.rs",
                "symbol": "compute_tax"
            }),
        )
        .await
        .expect("symbol impact should succeed");

        assert!(report.contains("SYMBOL_IMPACT: `compute_tax`"));
        assert!(report.contains("1 impl, 1 test"), "Report was:\n{report}");
        assert!(report.contains("## Implementation Callers"));
        assert!(report.contains("src/app.rs"));
        assert!(report.contains("## Test Callers"));
        assert!(report.contains("tests/math_test.rs"));

        let _ = fs::remove_dir_all(&base);
    }
}
