//! Tier 3.1: Embedded Programmatic Tool Calling — "Code Mode" (Rhai sandbox).
//!
//! Exposes a strictly read-only host API jailed to the active workspace so an agent
//! can run multi-step search/AST/outline/LSP/git-blame filtering & aggregation in a
//! single turn without flooding the LLM context window with intermediate results.

use crate::state::AppState;
use crate::workspace::ResolvedWorkspace;
use serde_json::Value;

/// Hard cap on internal host API calls per `code_exec` invocation.
pub const MAX_HOST_CALLS: usize = 25;
/// Default wall-clock execution timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;
/// Hard cap on wall-clock execution timeout in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 10;
/// Hard cap on serialized JSON return payload size (8 KB).
pub const MAX_OUTPUT_BYTES: usize = 8 * 1024;

#[cfg(feature = "code-mode")]
mod engine {
    use super::*;
    use crate::ast_rewrite::structural_search;
    use crate::os_sandbox::is_sensitive_env_key;
    use crate::security::resolve_jailed_path;
    use crate::semantic::extract_ast_symbols;
    use crate::tools::{check_sensitive_guard_parts, protected_internal_files};
    use ignore::WalkBuilder;
    use rhai::{Array, Dynamic, Engine, EvalAltResult, Map, Scope};
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const MAX_RHAI_OPERATIONS: u64 = 50_000;
    const MAX_RHAI_CALL_LEVELS: usize = 16;
    const MAX_RHAI_STRING_SIZE: usize = 64 * 1024;
    const MAX_RHAI_ARRAY_SIZE: usize = 2_048;
    const MAX_RHAI_MAP_SIZE: usize = 1_024;
    const MAX_SEARCH_MATCHES: usize = 100;
    const MAX_SLICE_LINES: usize = 200;
    const MAX_SLICE_BYTES: usize = 32 * 1024;
    const MAX_BLAME_LINES: usize = 200;
    const MAX_REPO_MAP_TOKENS: usize = 1_500;
    const MAX_PROBE_SEARCH_RESULTS: usize = 20;
    const PROBE_SEARCH_MAX_BLOCK_LINES: usize = 40;

    type LspRefRequest = (
        String,
        i64,
        i64,
        std::sync::mpsc::Sender<Result<String, String>>,
    );

    fn bump_host_calls(counter: &AtomicUsize) -> Result<usize, Box<EvalAltResult>> {
        let prev = counter.fetch_add(1, Ordering::SeqCst);
        if prev >= MAX_HOST_CALLS {
            return Err(format!(
                "Batas maksimum {MAX_HOST_CALLS} panggilan host API per skrip code_exec terlampaui."
            )
            .into());
        }
        Ok(prev + 1)
    }

    fn normalize_rel_path(root: &Path, abs: &Path) -> String {
        abs.strip_prefix(root)
            .unwrap_or(abs)
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn host_search(
        ws_root: &Path,
        query: &str,
        rel_path: &str,
    ) -> Result<Array, Box<EvalAltResult>> {
        let q = query.trim();
        if q.is_empty() {
            return Err("search(query, path): query tidak boleh kosong.".into());
        }
        let target = if rel_path.trim().is_empty() || rel_path.trim() == "." {
            ws_root.to_path_buf()
        } else {
            resolve_jailed_path(ws_root, rel_path).map_err(Box::<EvalAltResult>::from)?
        };

        let needle = q.to_ascii_lowercase();
        let mut results = Array::new();

        if target.is_file() {
            collect_file_search_matches(ws_root, &target, &needle, &mut results);
            return Ok(results);
        }

        let walker = WalkBuilder::new(&target)
            .hidden(false)
            .git_ignore(true)
            .max_depth(Some(12))
            .build();

        for entry in walker.flatten() {
            if results.len() >= MAX_SEARCH_MATCHES {
                break;
            }
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let norm = normalize_rel_path(ws_root, p);
            if norm.starts_with(".git/")
                || norm.contains("/.git/")
                || norm.starts_with("target/")
                || norm.contains("/target/")
                || norm.starts_with("node_modules/")
                || norm.contains("/node_modules/")
            {
                continue;
            }
            collect_file_search_matches(ws_root, p, &needle, &mut results);
        }

        Ok(results)
    }

    fn collect_file_search_matches(
        ws_root: &Path,
        file_path: &Path,
        needle_lower: &str,
        out: &mut Array,
    ) {
        let Ok(meta) = fs::metadata(file_path) else {
            return;
        };
        if meta.len() > 512 * 1024 {
            return;
        }
        let Ok(content) = fs::read_to_string(file_path) else {
            return;
        };
        let rel = normalize_rel_path(ws_root, file_path);
        for (idx, line) in content.lines().enumerate() {
            if out.len() >= MAX_SEARCH_MATCHES {
                break;
            }
            if line.to_ascii_lowercase().contains(needle_lower) {
                let mut m = Map::new();
                m.insert("path".into(), Dynamic::from(rel.clone()));
                m.insert("line".into(), Dynamic::from((idx + 1) as i64));
                let snippet: String = line.chars().take(240).collect();
                m.insert("text".into(), Dynamic::from(snippet));
                out.push(Dynamic::from_map(m));
            }
        }
    }

    fn host_ast_search(
        ws_root: &Path,
        pattern: &str,
        rel_path: &str,
    ) -> Result<Array, Box<EvalAltResult>> {
        let pat = pattern.trim();
        if pat.is_empty() {
            return Err("ast_search(pattern, path): pattern tidak boleh kosong.".into());
        }
        let target = if rel_path.trim().is_empty() || rel_path.trim() == "." {
            ws_root.to_path_buf()
        } else {
            resolve_jailed_path(ws_root, rel_path).map_err(Box::<EvalAltResult>::from)?
        };

        let (search_dir, single_file_filter) = if target.is_file() {
            let parent = target
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| ws_root.to_path_buf());
            let fname = target
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string);
            (parent, fname)
        } else {
            (target, None)
        };

        let matches = structural_search(&search_dir, pat, None, MAX_SEARCH_MATCHES)
            .map_err(Box::<EvalAltResult>::from)?;

        let mut out = Array::new();
        for item in matches {
            if let Some(ref only_file) = single_file_filter {
                let item_name = Path::new(&item.rel_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if item_name != only_file.as_str() {
                    continue;
                }
            }
            let abs = search_dir.join(&item.rel_path);
            let rel = normalize_rel_path(ws_root, &abs);
            let mut m = Map::new();
            m.insert("path".into(), Dynamic::from(rel));
            m.insert("line".into(), Dynamic::from(item.line as i64));
            m.insert("end_line".into(), Dynamic::from(item.end_line as i64));
            m.insert("matched_text".into(), Dynamic::from(item.matched_text));
            let mut caps = Map::new();
            for (k, v) in item.captures {
                caps.insert(k.into(), Dynamic::from(v));
            }
            m.insert("captures".into(), Dynamic::from_map(caps));
            out.push(Dynamic::from_map(m));
        }

        Ok(out)
    }

    fn host_read_slice(
        ws_root: &Path,
        protected_files: &[PathBuf],
        allow_sensitive: bool,
        sensitive_patterns: &[String],
        rel_path: &str,
        start: i64,
        end: i64,
    ) -> Result<String, Box<EvalAltResult>> {
        let abs = resolve_jailed_path(ws_root, rel_path).map_err(Box::<EvalAltResult>::from)?;
        let norm_rel = normalize_rel_path(ws_root, &abs);
        check_sensitive_guard_parts(
            protected_files,
            ws_root,
            allow_sensitive,
            sensitive_patterns,
            &abs,
            &norm_rel,
        )
        .map_err(Box::<EvalAltResult>::from)?;
        let content = fs::read_to_string(&abs)
            .map_err(|e| Box::<EvalAltResult>::from(format!("Gagal membaca file '{rel_path}': {e}")))?;

        let start_idx = start.max(1) as usize;
        let requested_end = if end < start {
            start_idx + MAX_SLICE_LINES - 1
        } else {
            end.max(1) as usize
        };
        let clamped_end = requested_end.min(start_idx + MAX_SLICE_LINES - 1);

        let mut out = String::new();
        for (idx, line) in content.lines().enumerate() {
            let ln = idx + 1;
            if ln < start_idx {
                continue;
            }
            if ln > clamped_end {
                break;
            }
            if out.len() + line.len() + 16 > MAX_SLICE_BYTES {
                break;
            }
            out.push_str(&format!("{ln} | {line}\n"));
        }
        Ok(out)
    }

    fn host_outline(
        ws_root: &Path,
        protected_files: &[PathBuf],
        allow_sensitive: bool,
        sensitive_patterns: &[String],
        rel_path: &str,
    ) -> Result<Array, Box<EvalAltResult>> {
        let abs = resolve_jailed_path(ws_root, rel_path).map_err(Box::<EvalAltResult>::from)?;
        let norm_rel = normalize_rel_path(ws_root, &abs);
        check_sensitive_guard_parts(
            protected_files,
            ws_root,
            allow_sensitive,
            sensitive_patterns,
            &abs,
            &norm_rel,
        )
        .map_err(Box::<EvalAltResult>::from)?;
        let content = fs::read_to_string(&abs)
            .map_err(|e| Box::<EvalAltResult>::from(format!("Gagal membaca file '{rel_path}': {e}")))?;
        let ext = abs.extension().and_then(|e| e.to_str()).unwrap_or("");
        let symbols = extract_ast_symbols(ext, &content).unwrap_or_default();

        let mut out = Array::new();
        for sym in symbols {
            let mut m = Map::new();
            m.insert("name".into(), Dynamic::from(sym.name));
            m.insert("qualified_name".into(), Dynamic::from(sym.qualified_name));
            m.insert("kind".into(), Dynamic::from(sym.kind));
            m.insert("signature".into(), Dynamic::from(sym.signature));
            m.insert("line".into(), Dynamic::from(sym.start_line as i64));
            m.insert("end_line".into(), Dynamic::from(sym.end_line as i64));
            out.push(Dynamic::from_map(m));
        }
        Ok(out)
    }

    fn host_git_blame(
        ws_root: &Path,
        protected_files: &[PathBuf],
        allow_sensitive: bool,
        sensitive_patterns: &[String],
        rel_path: &str,
    ) -> Result<Array, Box<EvalAltResult>> {
        let abs = resolve_jailed_path(ws_root, rel_path).map_err(Box::<EvalAltResult>::from)?;
        let norm_rel = normalize_rel_path(ws_root, &abs);
        check_sensitive_guard_parts(
            protected_files,
            ws_root,
            allow_sensitive,
            sensitive_patterns,
            &abs,
            &norm_rel,
        )
        .map_err(Box::<EvalAltResult>::from)?;

        let mut cmd = Command::new("git");
        cmd.current_dir(ws_root)
            .args(["blame", "--line-porcelain", "--", &norm_rel]);
        for (k, _) in std::env::vars_os() {
            let ks = k.to_string_lossy();
            if is_sensitive_env_key(&ks) {
                cmd.env_remove(&k);
            }
        }
        let output = cmd
            .output()
            .map_err(|e| Box::<EvalAltResult>::from(format!("Gagal menjalankan git blame: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("git blame gagal: {}", stderr.trim()).into());
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut out = Array::new();
        let mut cur_commit = String::new();
        let mut cur_author = String::new();
        let mut cur_line: i64 = 0;

        for raw_line in stdout.lines() {
            if out.len() >= MAX_BLAME_LINES {
                break;
            }
            if let Some(code_text) = raw_line.strip_prefix('\t') {
                let mut m = Map::new();
                let short_commit: String = cur_commit.chars().take(12).collect();
                m.insert("commit".into(), Dynamic::from(short_commit));
                m.insert("author".into(), Dynamic::from(cur_author.clone()));
                m.insert("line".into(), Dynamic::from(cur_line));
                m.insert("text".into(), Dynamic::from(code_text.to_string()));
                out.push(Dynamic::from_map(m));
            } else if let Some(author) = raw_line.strip_prefix("author ") {
                cur_author = author.trim().to_string();
            } else {
                let mut parts = raw_line.split_whitespace();
                if let (Some(hash), Some(_orig_ln), Some(final_ln)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                        cur_commit = hash.to_string();
                        cur_line = final_ln.parse::<i64>().unwrap_or(cur_line + 1);
                    }
                }
            }
        }

        Ok(out)
    }

    fn parse_lsp_refs_text(raw: &str) -> Array {
        let mut out = Array::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("LSP ") || trimmed.starts_with("Tidak ") {
                continue;
            }
            // Typical formatted location: `path:line:col — preview` or `- path:line:col`
            let cleaned = trimmed.trim_start_matches('-').trim();
            let (loc_part, preview) = cleaned
                .split_once(" — ")
                .or_else(|| cleaned.split_once(" | "))
                .unwrap_or((cleaned, ""));
            let mut segs = loc_part.rsplitn(3, ':');
            let col = segs.next().and_then(|s| s.trim().parse::<i64>().ok());
            let ln = segs.next().and_then(|s| s.trim().parse::<i64>().ok());
            let path = segs.next().map(|s| s.trim().to_string());
            if let (Some(p), Some(l), Some(c)) = (path, ln, col) {
                let mut m = Map::new();
                m.insert("path".into(), Dynamic::from(p));
                m.insert("line".into(), Dynamic::from(l));
                m.insert("character".into(), Dynamic::from(c));
                m.insert("preview".into(), Dynamic::from(preview.trim().to_string()));
                out.push(Dynamic::from_map(m));
            }
        }
        out
    }

    fn host_repo_map(ws_root: &Path, max_tokens: i64) -> Result<Map, Box<EvalAltResult>> {
        let clamped_tokens = (max_tokens.max(1) as usize).min(MAX_REPO_MAP_TOKENS);
        let report = crate::repo_map::build_repo_map(ws_root, clamped_tokens)
            .map_err(Box::<EvalAltResult>::from)?;
        let mut m = Map::new();
        m.insert("rendered".into(), Dynamic::from(report.rendered));
        m.insert(
            "total_files_scanned".into(),
            Dynamic::from(report.total_files_scanned as i64),
        );
        m.insert(
            "included_files".into(),
            Dynamic::from(report.included_files as i64),
        );
        m.insert("est_tokens".into(), Dynamic::from(report.est_tokens as i64));
        m.insert("max_tokens".into(), Dynamic::from(report.max_tokens as i64));
        m.insert("truncated".into(), Dynamic::from(report.truncated));
        Ok(m)
    }

    fn host_probe_search(
        ws_root: &Path,
        query: &str,
        max_results: i64,
    ) -> Result<Array, Box<EvalAltResult>> {
        let q = query.trim();
        if q.is_empty() {
            return Err("probe_search(query, max_results): query tidak boleh kosong.".into());
        }
        let clamped_results = (max_results.max(1) as usize).min(MAX_PROBE_SEARCH_RESULTS);
        let hits = crate::probe_search::probe_search(
            ws_root,
            q,
            clamped_results,
            PROBE_SEARCH_MAX_BLOCK_LINES,
            None,
            true,
        )
        .map_err(Box::<EvalAltResult>::from)?;

        let mut out = Array::new();
        for hit in hits {
            let mut m = Map::new();
            m.insert("path".into(), Dynamic::from(hit.rel_path));
            m.insert("score".into(), Dynamic::from(hit.score));
            m.insert(
                "start_line".into(),
                Dynamic::from(hit.block.start_line as i64),
            );
            m.insert("end_line".into(), Dynamic::from(hit.block.end_line as i64));
            let matched_arr: Array = hit
                .matched_lines
                .into_iter()
                .map(|ln| Dynamic::from(ln as i64))
                .collect();
            m.insert("matched_lines".into(), Dynamic::from_array(matched_arr));
            m.insert("snippet".into(), Dynamic::from(hit.block.text));
            out.push(Dynamic::from_map(m));
        }
        Ok(out)
    }

    pub async fn run_code_exec(
        state: &AppState,
        source: &str,
        ws: &ResolvedWorkspace,
        args: &Value,
    ) -> Result<String, String> {
        let script = args
            .get("script")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Parameter 'script' wajib diisi untuk code_exec.".to_string())?
            .to_string();

        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS);
        let timeout = Duration::from_secs(timeout_secs);

        let ws_root: PathBuf = ws.canon_root.clone();
        let protected_files = Arc::new(protected_internal_files(state));
        let allow_sensitive = ws.effective_allow_sensitive;
        let sensitive_patterns = Arc::new(ws.effective_sensitive_patterns.clone());
        let calls_counter = Arc::new(AtomicUsize::new(0));
        let calls_counter_eval = Arc::clone(&calls_counter);
        let (lsp_tx, mut lsp_rx) = tokio::sync::mpsc::channel::<LspRefRequest>(8);
        let started = Instant::now();

        let mut eval_handle = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let mut engine = Engine::new();
            engine.set_max_operations(MAX_RHAI_OPERATIONS);
            engine.set_max_call_levels(MAX_RHAI_CALL_LEVELS);
            engine.set_max_string_size(MAX_RHAI_STRING_SIZE);
            engine.set_max_array_size(MAX_RHAI_ARRAY_SIZE);
            engine.set_max_map_size(MAX_RHAI_MAP_SIZE);

            let deadline_start = Instant::now();
            engine.on_progress(move |_ops| {
                if deadline_start.elapsed() > timeout {
                    Some(Dynamic::from(format!(
                        "Batas waktu eksekusi code_exec ({timeout_secs}s) terlampaui."
                    )))
                } else {
                    None
                }
            });

            // search(query, path)
            {
                let root = ws_root.clone();
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "search",
                    move |query: &str, path: &str| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_search(&root, query, path)
                    },
                );
            }

            // ast_search(pattern, path)
            {
                let root = ws_root.clone();
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "ast_search",
                    move |pattern: &str, path: &str| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_ast_search(&root, pattern, path)
                    },
                );
            }

            // read_slice(path, start, end)
            {
                let root = ws_root.clone();
                let prot = Arc::clone(&protected_files);
                let pats = Arc::clone(&sensitive_patterns);
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "read_slice",
                    move |path: &str, start: i64, end: i64| -> Result<String, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_read_slice(&root, &prot, allow_sensitive, &pats, path, start, end)
                    },
                );
            }

            // outline(path)
            {
                let root = ws_root.clone();
                let prot = Arc::clone(&protected_files);
                let pats = Arc::clone(&sensitive_patterns);
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "outline",
                    move |path: &str| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_outline(&root, &prot, allow_sensitive, &pats, path)
                    },
                );
            }

            // lsp_refs(path, line, col)
            {
                let ctr = Arc::clone(&calls_counter_eval);
                let tx = lsp_tx.clone();
                engine.register_fn(
                    "lsp_refs",
                    move |path: &str, line: i64, col: i64| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                        tx.blocking_send((path.to_string(), line, col, reply_tx))
                            .map_err(|_| {
                                Box::<EvalAltResult>::from("Channel LSP bridge ditutup.")
                            })?;
                        let raw = reply_rx
                            .recv_timeout(Duration::from_secs(5))
                            .map_err(|_| {
                                Box::<EvalAltResult>::from("Timeout menunggu hasil lsp_refs.")
                            })?
                            .map_err(Box::<EvalAltResult>::from)?;
                        Ok(parse_lsp_refs_text(&raw))
                    },
                );
            }

            // git_blame(path)
            {
                let root = ws_root.clone();
                let prot = Arc::clone(&protected_files);
                let pats = Arc::clone(&sensitive_patterns);
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "git_blame",
                    move |path: &str| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_git_blame(&root, &prot, allow_sensitive, &pats, path)
                    },
                );
            }

            // repo_map(max_tokens)
            {
                let root = ws_root.clone();
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "repo_map",
                    move |max_tokens: i64| -> Result<Map, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_repo_map(&root, max_tokens)
                    },
                );
            }

            // probe_search(query, max_results)
            {
                let root = ws_root.clone();
                let ctr = Arc::clone(&calls_counter_eval);
                engine.register_fn(
                    "probe_search",
                    move |query: &str, max_results: i64| -> Result<Array, Box<EvalAltResult>> {
                        bump_host_calls(&ctr)?;
                        host_probe_search(&root, query, max_results)
                    },
                );
            }

            let mut scope = Scope::new();
            let dynamic = engine
                .eval_with_scope::<Dynamic>(&mut scope, &script)
                .map_err(|e| format!("Kesalahan eksekusi Rhai: {e}"))?;
            let json_val: Value = rhai::serde::from_dynamic(&dynamic)
                .map_err(|e| format!("Gagal serialisasi hasil code_exec ke JSON: {e}"))?;
            Ok(json_val)
        });

        let eval_result: Result<Value, String> = loop {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break Err(format!(
                    "Batas waktu eksekusi code_exec ({timeout_secs}s) terlampaui."
                ));
            }
            tokio::select! {
                joined = &mut eval_handle => {
                    break match joined {
                        Ok(res) => res,
                        Err(join_err) => Err(format!("Task code_exec gagal: {join_err}")),
                    };
                }
                req = lsp_rx.recv() => {
                    if let Some((path, line, col, reply_tx)) = req {
                        let req_args = json!({
                            "path": path,
                            "line": line,
                            "character": col,
                        });
                        let res = crate::lsp_bridge::exec_lsp_references(state, source, ws, &req_args).await;
                        let _ = reply_tx.send(res);
                    }
                }
                _ = tokio::time::sleep(remaining) => {
                    break Err(format!(
                        "Batas waktu eksekusi code_exec ({timeout_secs}s) terlampaui."
                    ));
                }
            }
        };

        let result_val = eval_result?;
        let payload = json!({
            "ok": true,
            "calls_used": calls_counter.load(Ordering::SeqCst),
            "max_calls": MAX_HOST_CALLS,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "result": result_val,
        });

        let serialized = serde_json::to_string_pretty(&payload)
            .map_err(|e| format!("Gagal serialisasi respons code_exec: {e}"))?;
        if serialized.len() > MAX_OUTPUT_BYTES {
            return Err(format!(
                "Payload hasil code_exec melebihi batas {} bytes (aktual: {} bytes). Saring atau agregasi hasil di dalam skrip Rhai sebelum mengembalikan nilai.",
                MAX_OUTPUT_BYTES,
                serialized.len()
            ));
        }

        Ok(serialized)
    }
}

/// Executes a sandboxed read-only Rhai script against the workspace host API.
pub async fn exec_code_exec(
    state: &AppState,
    source: &str,
    ws: &ResolvedWorkspace,
    args: &Value,
) -> Result<String, String> {
    #[cfg(feature = "code-mode")]
    {
        engine::run_code_exec(state, source, ws, args).await
    }
    #[cfg(not(feature = "code-mode"))]
    {
        let _ = (state, source, ws, args);
        Err(
            "Fitur 'code-mode' (Rhai sandbox) belum diaktifkan pada build AirLock ini. Kompilasi dengan `--features code-mode` atau `--features tier3-all`."
                .to_string(),
        )
    }
}

#[cfg(all(test, feature = "code-mode"))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    fn make_test_workspace(name: &str) -> (PathBuf, AppState, ResolvedWorkspace) {
        let dir = std::env::temp_dir().join(format!(
            "airlock_code_mode_{}_{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/sample.rs"),
            "pub fn alpha(x: i32) -> i32 {\n    x + 1\n}\n\npub fn beta(y: i32) -> i32 {\n    alpha(y) * 2\n}\n",
        )
        .unwrap();
        let state = AppState::new(dir.clone());
        let canon = fs::canonicalize(&dir).unwrap();
        let ws = ResolvedWorkspace {
            id: "ws-code-mode-test".to_string(),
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
    async fn test_code_exec_search_and_read_slice_aggregation() {
        let (dir, state, ws) = make_test_workspace("agg");
        let script = r#"
            let hits = search("alpha", "src");
            let slice = read_slice("src/sample.rs", 1, 3);
            let syms = outline("src/sample.rs");
            #{
                hit_count: hits.len(),
                first_line: hits[0].line,
                has_alpha_fn: slice.contains("pub fn alpha"),
                symbol_count: syms.len()
            }
        "#;
        let out = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect("code_exec should succeed");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["calls_used"], json!(3));
        assert_eq!(parsed["result"]["hit_count"], json!(2));
        assert_eq!(parsed["result"]["first_line"], json!(1));
        assert_eq!(parsed["result"]["has_alpha_fn"], json!(true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_code_exec_enforces_max_host_calls_limit() {
        let (dir, state, ws) = make_test_workspace("max_calls");
        let script = r#"
            let total = 0;
            for i in 0..30 {
                let h = search("alpha", "src");
                total += h.len();
            }
            total
        "#;
        let err = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect_err("must enforce 25 host call limit");
        assert!(
            err.contains("25"),
            "error should mention max host calls limit: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_code_exec_enforces_max_operations_infinite_loop_guard() {
        let (dir, state, ws) = make_test_workspace("inf_loop");
        let script = "let x = 0; loop { x += 1; } x";
        let err = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect_err("must stop infinite loop");
        assert!(
            err.to_ascii_lowercase().contains("operations")
                || err.to_ascii_lowercase().contains("timeout")
                || err.to_ascii_lowercase().contains("kesalahan"),
            "unexpected error: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_code_exec_enforces_output_size_cap() {
        let (dir, state, ws) = make_test_workspace("output_cap");
        let script = r#"
            let s = "";
            for i in 0..300 {
                s += "0123456789abcdef0123456789abcdef";
            }
            s
        "#;
        let err = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect_err("must reject payload > 8KB");
        assert!(
            err.contains("8192"),
            "error should mention 8192 byte cap: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_code_exec_blocks_path_traversal() {
        let (dir, state, ws) = make_test_workspace("traversal");
        let script = r#"read_slice("../../etc/passwd", 1, 5)"#;
        let err = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect_err("must block path traversal");
        assert!(!err.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_code_exec_repo_map_and_probe_search() {
        let (dir, state, ws) = make_test_workspace("repo_probe");
        let script = r#"
            let rmap = repo_map(9999);
            let hits = probe_search("alpha", 50);
            #{
                max_tokens: rmap.max_tokens,
                has_sample: rmap.rendered.contains("sample.rs"),
                probe_count: hits.len(),
                first_path: hits[0].path
            }
        "#;
        let out = exec_code_exec(&state, "Test", &ws, &json!({ "script": script }))
            .await
            .expect("repo_map and probe_search should succeed");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["calls_used"], json!(2));
        assert_eq!(parsed["result"]["max_tokens"], json!(1500));
        assert_eq!(parsed["result"]["has_sample"], json!(true));
        assert!(parsed["result"]["probe_count"].as_u64().unwrap_or(0) >= 1);
        assert!(parsed["result"]["first_path"]
            .as_str()
            .unwrap_or("")
            .contains("sample.rs"));
        let _ = fs::remove_dir_all(&dir);
    }
}
