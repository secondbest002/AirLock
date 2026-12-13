use crate::config::WebMcpExecutionMode;
use crate::state::AppState;
use crate::tools::ToolOutput;
use crate::workspace::ResolvedWorkspace;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::time::{Duration, Instant};

const MAX_HARNESS_SESSIONS: usize = 16;
const HARNESS_SESSION_TTL: Duration = Duration::from_secs(60 * 60);
const EFFICIENCY_CONTEXT_ROT_CALL_THRESHOLD: u32 = 10;
const EFFICIENCY_CONTEXT_ROT_BYTE_THRESHOLD: usize = 35_000;
const CONTEXT_ROT_CALL_THRESHOLD: u32 = 12;
const CONTEXT_ROT_BYTE_THRESHOLD: usize = 45_000;
const TASK_CONTEXT_ROT_CALL_THRESHOLD: u32 = 30;
const TASK_CONTEXT_ROT_BYTE_THRESHOLD: usize = 120_000;
const HARDCORE_CONTEXT_ROT_CALL_THRESHOLD: u32 = 45;
const HARDCORE_CONTEXT_ROT_BYTE_THRESHOLD: usize = 180_000;
const PER_FILE_EDIT_LOOP_THRESHOLD: u32 = 3;
const EFFICIENCY_ESCALATION_FILE_THRESHOLD: usize = 3;
const MAX_HINTS_PER_CALL: usize = 2;
const MAX_TOTAL_HINT_CHARS: usize = 340;
const MAX_WORKSPACE_RULES_INJECT_CHARS: usize = 600;

#[derive(Debug, Clone, Default)]
struct WorkspaceHarnessState {
    anchor_emitted: bool,
    instructions_injected: bool,
    profile_injected: bool,
    checkpoint_nudge_emitted: bool,
    calls_since_checkpoint: u32,
    bytes_since_checkpoint: usize,
}

#[derive(Debug, Clone)]
struct SessionHarnessState {
    last_used: Instant,
    seq: u64,
    workspaces: HashMap<String, WorkspaceHarnessState>,
    last_read_key: Option<String>,
    consecutive_read_count: u32,
    last_error_key: Option<String>,
    consecutive_error_count: u32,
    file_edit_counts: HashMap<String, u32>,
    unverified_edits: u32,
    touched_files_since_verify: HashSet<String>,
    loaded_skills: HashSet<String>,
    suggested_skills: HashSet<String>,
}

impl SessionHarnessState {
    fn new(now: Instant, seq: u64) -> Self {
        Self {
            last_used: now,
            seq,
            workspaces: HashMap::new(),
            last_read_key: None,
            consecutive_read_count: 0,
            last_error_key: None,
            consecutive_error_count: 0,
            file_edit_counts: HashMap::new(),
            unverified_edits: 0,
            touched_files_since_verify: HashSet::new(),
            loaded_skills: HashSet::new(),
            suggested_skills: HashSet::new(),
        }
    }
}

/// Stateful per-`mcp-session-id` execution harness that counters context rot,
/// repetitive read loops, and retry loops for external WebMCP models.
#[derive(Default)]
pub struct WebMcpHarnessManager {
    inner: RwLock<HarnessStore>,
}

#[derive(Default)]
struct HarnessStore {
    next_seq: u64,
    sessions: HashMap<String, SessionHarnessState>,
}

fn single_line_clip(raw: &str, max_chars: usize) -> String {
    let cleaned = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let count = cleaned.chars().count();
    if count <= max_chars {
        cleaned
    } else if max_chars > 3 {
        let head: String = cleaned.chars().take(max_chars - 3).collect();
        format!("{head}...")
    } else {
        cleaned.chars().take(max_chars).collect()
    }
}

fn arg_str_norm(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn extract_nonzero_exit_code(text: &str) -> Option<i32> {
    for line in text.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("EXIT CODE:")
            .or_else(|| trimmed.strip_prefix("EXIT_CODE:"));
        if let Some(after) = rest {
            if let Ok(code) = after.split_whitespace().next()?.parse::<i32>() {
                if code != 0 {
                    return Some(code);
                }
            }
        }
    }
    None
}

fn canonical_read_signature(
    tool_name: &str,
    ws_id: &str,
    args: &Value,
) -> Option<(String, String)> {
    match tool_name {
        "read_file_range" | "code_outline" | "read_symbol" => {
            let path = arg_str_norm(args, "path");
            if path.is_empty() {
                return None;
            }
            let symbol = arg_str_norm(args, "symbol");
            let range = format!(
                "{}:{}",
                args.get("start_line").and_then(|v| v.as_i64()).unwrap_or(0),
                args.get("end_line").and_then(|v| v.as_i64()).unwrap_or(0)
            );
            let label = if symbol.is_empty() {
                path.clone()
            } else {
                format!("{path}#{symbol}")
            };
            Some((format!("{tool_name}|{ws_id}|{path}|{symbol}|{range}"), label))
        }
        "smart_search" => {
            let query = arg_str_norm(args, "query");
            let path = arg_str_norm(args, "path");
            if query.is_empty() && path.is_empty() {
                return None;
            }
            let label = if query.is_empty() { path.clone() } else { query.clone() };
            Some((format!("{tool_name}|{ws_id}|{path}|{query}"), label))
        }
        "project_overview" | "find_files" => {
            let path = arg_str_norm(args, "path");
            let pattern = arg_str_norm(args, "pattern");
            let label = if !pattern.is_empty() {
                pattern.clone()
            } else if !path.is_empty() {
                path.clone()
            } else {
                "workspace".to_string()
            };
            Some((format!("{tool_name}|{ws_id}|{path}|{pattern}"), label))
        }
        "batch_inspect" => {
            let sig = serde_json::to_string(args).unwrap_or_default();
            Some((format!("batch_inspect|{ws_id}|{sig}"), "batch_inspect".to_string()))
        }
        _ => None,
    }
}

fn clears_read_loop(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "surgical_edit"
            | "multi_surgical_edit"
            | "patch_and_verify"
            | "write_file_jailed"
            | "file_ops"
            | "run_command"
            | "run_command_compressed"
            | "start_command_job"
            | "session_checkpoint"
    )
}

fn detect_blueprint_target(tool_name: &str, args: &Value) -> Option<String> {
    match tool_name {
        "multi_surgical_edit" => args
            .get("files")
            .and_then(|v| v.as_array())
            .and_then(|files| {
                files.iter().find_map(|item| {
                    let path = item.get("path").and_then(|v| v.as_str())?.trim();
                    if crate::checkpoints::is_blueprint_doc_path(path) {
                        Some(path.replace('\\', "/"))
                    } else {
                        None
                    }
                })
            }),
        "write_file_jailed" | "surgical_edit" | "patch_and_verify" => {
            let path = arg_str_norm(args, "path");
            if crate::checkpoints::is_blueprint_doc_path(&path) {
                Some(path.replace('\\', "/"))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn extract_edited_paths(tool_name: &str, args: &Value) -> Vec<String> {
    match tool_name {
        "multi_surgical_edit" => args
            .get("files")
            .and_then(|v| v.as_array())
            .map(|files| {
                files
                    .iter()
                    .filter_map(|item| {
                        item.get("path")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().replace('\\', "/"))
                            .filter(|s| !s.is_empty())
                    })
                    .collect()
            })
            .unwrap_or_default(),
        "surgical_edit" | "patch_and_verify" | "write_file_jailed" | "write_file" => {
            let path = arg_str_norm(args, "path");
            if path.is_empty() {
                Vec::new()
            } else {
                vec![path.replace('\\', "/")]
            }
        }
        _ => Vec::new(),
    }
}

fn edit_included_verify_command(tool_name: &str, args: &Value) -> bool {
    if tool_name != "multi_surgical_edit" && tool_name != "patch_and_verify" {
        return false;
    }
    let has_single = args
        .get("verify_command")
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_pipeline = args
        .get("verify_commands")
        .and_then(|v| v.as_array())
        .map(|arr| !arr.is_empty())
        .unwrap_or(false);
    has_single || has_pipeline
}

fn is_verification_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "run_command" | "run_command_compressed" | "start_command_job" | "lsp_query"
    )
}

fn canonical_error_signature(tool_name: &str, ws_id: &str, args: &Value, err_text: &str) -> String {
    let target = match tool_name {
        "run_command" | "run_command_compressed" | "start_command_job" => {
            let cmd = arg_str_norm(args, "command");
            if !cmd.is_empty() {
                cmd
            } else {
                args.get("commands")
                    .and_then(|v| serde_json::to_string(v).ok())
                    .unwrap_or_default()
            }
        }
        _ => {
            let p = arg_str_norm(args, "path");
            if !p.is_empty() {
                p
            } else {
                arg_str_norm(args, "action")
            }
        }
    };
    let head_err = single_line_clip(err_text.lines().next().unwrap_or(""), 80);
    format!("{tool_name}|{ws_id}|{target}|{head_err}")
}

fn evict_stale_or_lru(store: &mut HarnessStore, now: Instant) {
    store
        .sessions
        .retain(|_, st| now.saturating_duration_since(st.last_used) <= HARNESS_SESSION_TTL);

    while store.sessions.len() > MAX_HARNESS_SESSIONS {
        if let Some(oldest_key) = store
            .sessions
            .iter()
            .min_by_key(|(_, st)| st.seq)
            .map(|(k, _)| k.clone())
        {
            store.sessions.remove(&oldest_key);
        } else {
            break;
        }
    }
}

fn collect_path_hints_from_args(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = args.get("path").and_then(|v| v.as_str()) {
        out.push(p.to_ascii_lowercase());
    }
    for key in ["outline_paths"] {
        if let Some(arr) = args.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(p) = item.as_str() {
                    out.push(p.to_ascii_lowercase());
                }
            }
        }
    }
    for key in ["read_slices", "symbol_reads", "files"] {
        if let Some(arr) = args.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                    out.push(p.to_ascii_lowercase());
                }
            }
        }
    }
    out
}

fn compute_contextual_skill_hint(
    tool_pack: Option<&str>,
    tool_name: &str,
    args: &Value,
    consecutive_error_count: u32,
    loaded_skills: &HashSet<String>,
    suggested_skills: &mut HashSet<String>,
) -> Option<String> {
    if matches!(tool_name, "list_skills" | "load_skill" | "read_skill_resource") {
        return None;
    }
    let pack = tool_pack
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "code".to_string());
    let paths = collect_path_hints_from_args(args);
    let mut matched: Vec<&'static str> = Vec::new();

    if pack == "notebook" {
        if tool_name.contains("notebook_bib")
            || paths.iter().any(|p| p.ends_with(".bib") || p.ends_with(".csl"))
        {
            matched.push("bibliography-csl-export");
        } else if tool_name.contains("notebook_matrix") {
            matched.push("literature-matrix-gap");
        } else if tool_name.contains("notebook_ledger") {
            matched.push("claim-evidence-ledger");
        } else if args.get("view").and_then(|v| v.as_str()) == Some("render_page") {
            matched.push("pdf-visual-inspector");
        } else if paths.iter().any(|p| {
            p.contains("drafts/bab")
                || p.contains("bab1")
                || p.contains("bab2")
                || p.contains("bab3")
                || p.contains("bab4")
                || p.contains("bab5")
        }) {
            matched.push("thesis-chapter-drafter");
        } else if tool_name.contains("notebook") || paths.iter().any(|p| p.ends_with(".pdf")) {
            matched.push("research-notebook-qa");
        }
    } else {
        if paths.iter().any(|p| p.contains(".github/workflows/")) {
            matched.push("greenci");
        }
        if paths.iter().any(|p| {
            p.ends_with(".css")
                || p.ends_with(".tsx")
                || p.ends_with(".jsx")
                || p.ends_with(".html")
                || p.contains("src/views/")
        }) {
            matched.push("modern-web-guidance");
        }
        if tool_name.starts_with("scrapling__") {
            matched.push("scrapling");
        }
        if tool_name.starts_with("agent_reach__") {
            matched.push("agent-reach");
        }
        if tool_name.starts_with("codebase_memory__") {
            matched.push("codebase-memory");
        }
        if consecutive_error_count >= 2 {
            matched.push("investigate-first");
        }
    }

    let fresh: Vec<&'static str> = matched
        .into_iter()
        .filter(|sk| !loaded_skills.contains(*sk) && !suggested_skills.contains(*sk))
        .take(2)
        .collect();
    if fresh.is_empty() {
        return None;
    }
    for sk in &fresh {
        suggested_skills.insert((*sk).to_string());
    }
    let joined = fresh.join(", ");
    Some(format!(
        "[SKILL_HINT: Context matches skill(s): {joined}. Call load_skill(\"{}\") if not loaded.]",
        fresh[0]
    ))
}

impl WebMcpHarnessManager {
    pub async fn after_tool_call(
        &self,
        state: &AppState,
        session_id: Option<&str>,
        ws: Option<&ResolvedWorkspace>,
        tool_name: &str,
        args: &Value,
        out: &mut ToolOutput,
    ) {
        self.after_tool_call_with_context(
            state,
            session_id,
            ws,
            tool_name,
            args,
            WebMcpExecutionMode::Chat,
            None,
            out,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn after_tool_call_with_mode(
        &self,
        state: &AppState,
        session_id: Option<&str>,
        ws: Option<&ResolvedWorkspace>,
        tool_name: &str,
        args: &Value,
        mode: WebMcpExecutionMode,
        out: &mut ToolOutput,
    ) {
        self.after_tool_call_with_context(state, session_id, ws, tool_name, args, mode, None, out)
            .await;
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn after_tool_call_with_context(
        &self,
        state: &AppState,
        session_id: Option<&str>,
        ws: Option<&ResolvedWorkspace>,
        tool_name: &str,
        args: &Value,
        mode: WebMcpExecutionMode,
        tool_pack: Option<&str>,
        out: &mut ToolOutput,
    ) {
        let enabled = state.config.read().await.webmcp_session_harness;
        if !enabled {
            return;
        }

        let ws_key = ws
            .map(|w| w.id.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("_global");
        let pack_key = tool_pack
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("code");
        let effective_sid = match session_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => format!("webmcp_stateless:{pack_key}:{ws_key}"),
        };
        let sid = effective_sid.as_str();
        let is_failure = out.is_error || extract_nonzero_exit_code(&out.text).is_some();

        // Check outside the write lock whether we need a one-shot checkpoint anchor, workspace rules, or compact profile.
        let (need_anchor, need_instructions, need_profile) = if let Some(w) = ws {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            let ws_snap = guard.sessions.get(sid).and_then(|s| s.workspaces.get(ws_key));
            let need_anc =
                tool_name != "session_checkpoint" && ws_snap.map(|x| !x.anchor_emitted).unwrap_or(true);
            let explicit_instr = args
                .get("include_instructions")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let need_ins = tool_name == "batch_inspect"
                && !is_failure
                && !explicit_instr
                && !w.id.is_empty()
                && ws_snap.map(|x| !x.instructions_injected).unwrap_or(true);
            let need_prof = tool_name == "batch_inspect"
                && !is_failure
                && !w.id.is_empty()
                && ws_snap.map(|x| !x.profile_injected).unwrap_or(true);
            (need_anc, need_ins, need_prof)
        } else {
            (false, false, false)
        };
        let checkpoint_anchor = if need_anchor {
            ws.and_then(|w| crate::checkpoints::peek_checkpoint_next_step(state, &w.id))
        } else {
            None
        };
        let workspace_rules_banner = if need_instructions {
            ws.and_then(|w| {
                crate::workspace::load_combined_rules_snippet(
                    state.data_dir.as_deref(),
                    &w.canon_root,
                )
                .map(|raw| {
                    let trimmed = raw.trim();
                    let clipped = if trimmed.chars().count() > MAX_WORKSPACE_RULES_INJECT_CHARS {
                        let head: String = trimmed
                            .chars()
                            .take(MAX_WORKSPACE_RULES_INJECT_CHARS.saturating_sub(3))
                            .collect();
                        format!("{head}...")
                    } else {
                        trimmed.to_string()
                    };
                    format!("=== WORKSPACE RULES (@{}) ===\n{}", w.alias, clipped)
                })
            })
        } else {
            None
        };
        let profile_banner = if need_profile {
            ws.and_then(|w| {
                let db_path = state
                    .data_dir
                    .as_ref()
                    .map(|d| d.join("memory.db"))
                    .unwrap_or_else(crate::memory_store::MemoryStore::default_db_path);
                if !db_path.is_file() {
                    return None;
                }
                let store = crate::memory_store::MemoryStore::open(&db_path).ok()?;
                let compact = store
                    .render_compact_profile(&w.id, crate::memory_store::HARD_PROFILE_MAX_CHARS)
                    .ok()??;
                Some(format!("=== OWNER & PROJECT PROFILE ===\n{}", compact))
            })
        } else {
            None
        };

        let now = Instant::now();
        let ws_id = ws.map(|w| w.id.as_str()).unwrap_or("");

        let (hints, inject_rules_prefix) = {
            let mut store = self.inner.write().unwrap_or_else(|e| e.into_inner());
            store.next_seq = store.next_seq.saturating_add(1);
            let seq = store.next_seq;
            if !store.sessions.contains_key(sid) {
                store
                    .sessions
                    .insert(sid.to_string(), SessionHarnessState::new(now, seq));
                evict_stale_or_lru(&mut store, now);
            }

            let sess = store
                .sessions
                .get_mut(sid)
                .expect("session inserted just above");
            sess.last_used = now;
            sess.seq = seq;

            // Saving or loading a session checkpoint anchors this workspace and resets its drift counters.
            if tool_name == "session_checkpoint" && !out.is_error {
                let op = args
                    .get("op")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "load".to_string());
                if op == "save" || op == "load" {
                    let ws_state = sess.workspaces.entry(ws_key.to_string()).or_default();
                    ws_state.calls_since_checkpoint = 0;
                    ws_state.bytes_since_checkpoint = 0;
                    ws_state.checkpoint_nudge_emitted = false;
                    ws_state.anchor_emitted = true;
                    sess.file_edit_counts.clear();
                    sess.unverified_edits = 0;
                    sess.touched_files_since_verify.clear();
                    sess.last_read_key = None;
                    sess.consecutive_read_count = 0;
                    sess.last_error_key = None;
                    sess.consecutive_error_count = 0;
                }
                return;
            }

            let rules_prefix = {
                let ws_state = sess.workspaces.entry(ws_key.to_string()).or_default();
                ws_state.calls_since_checkpoint =
                    ws_state.calls_since_checkpoint.saturating_add(1);
                ws_state.bytes_since_checkpoint =
                    ws_state.bytes_since_checkpoint.saturating_add(out.text.len());
                if tool_name == "batch_inspect" && !is_failure && ws.is_some() {
                    let explicit_instr = args
                        .get("include_instructions")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let rules = if explicit_instr {
                        ws_state.instructions_injected = true;
                        None
                    } else if !ws_state.instructions_injected {
                        ws_state.instructions_injected = true;
                        workspace_rules_banner
                    } else {
                        None
                    };
                    let profile = if !ws_state.profile_injected {
                        ws_state.profile_injected = true;
                        profile_banner
                    } else {
                        None
                    };
                    match (rules, profile) {
                        (Some(r), Some(p)) => Some(format!("{r}\n\n{p}")),
                        (Some(r), None) => Some(r),
                        (None, Some(p)) => Some(p),
                        (None, None) => None,
                    }
                } else {
                    None
                }
            };

            // Update read-loop tracker
            let read_nudge: Option<String> = if clears_read_loop(tool_name) {
                sess.last_read_key = None;
                sess.consecutive_read_count = 0;
                None
            } else if !is_failure {
                if let Some((sig, label)) = canonical_read_signature(tool_name, ws_id, args) {
                    if sess.last_read_key.as_deref() == Some(sig.as_str()) {
                        sess.consecutive_read_count =
                            sess.consecutive_read_count.saturating_add(1);
                    } else {
                        sess.last_read_key = Some(sig);
                        sess.consecutive_read_count = 1;
                    }
                    if sess.consecutive_read_count >= 2 {
                        let clipped = single_line_clip(&label, 48);
                        Some(format!(
                            "[HARNESS_HINT: Inspected '{clipped}' {}x with no edit. Use batch_inspect, symbol edits, or advance.]",
                            sess.consecutive_read_count
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            // Update error-loop tracker
            let error_nudge: Option<String> = if is_failure {
                let sig = canonical_error_signature(tool_name, ws_id, args, &out.text);
                if sess.last_error_key.as_deref() == Some(sig.as_str()) {
                    sess.consecutive_error_count = sess.consecutive_error_count.saturating_add(1);
                } else {
                    sess.last_error_key = Some(sig);
                    sess.consecutive_error_count = 1;
                }
                if sess.consecutive_error_count >= 2 {
                    Some(format!(
                        "[HARNESS_HINT: Repeated failure ({}x) on '{}'. Inspect lsp_query/logs or change approach before retrying.]",
                        sess.consecutive_error_count, tool_name
                    ))
                } else {
                    None
                }
            } else {
                sess.last_error_key = None;
                sess.consecutive_error_count = 0;
                None
            };

            // Track per-file edit counts (doom-loop detector) and unverified edit gate state
            let edited_paths = extract_edited_paths(tool_name, args);
            let mut edit_loop_nudge: Option<String> = None;
            let mut verify_gate_nudge: Option<String> = None;
            let mut escalate_nudge: Option<String> = None;

            if !edited_paths.is_empty() {
                let mut worst_file: Option<(String, u32)> = None;
                for p in &edited_paths {
                    let count = sess
                        .file_edit_counts
                        .entry(p.clone())
                        .and_modify(|c| *c = c.saturating_add(1))
                        .or_insert(1);
                    if *count >= PER_FILE_EDIT_LOOP_THRESHOLD
                        && worst_file.as_ref().map(|(_, n)| *count > *n).unwrap_or(true)
                    {
                        worst_file = Some((p.clone(), *count));
                    }
                    if !is_failure {
                        sess.touched_files_since_verify.insert(p.clone());
                    }
                }
                if let Some((path, count)) = worst_file {
                    let clipped_path = single_line_clip(&path, 42);
                    edit_loop_nudge = Some(match mode {
                        WebMcpExecutionMode::Hardcore => format!(
                            "[HARNESS_GATE: Edited '{clipped_path}' {count}x in Hardcore Mode. Stop patching — inspect root cause via lsp_query/tests or rollback snapshot before next edit.]"
                        ),
                        _ => format!(
                            "[HARNESS_HINT: Edited '{clipped_path}' {count}x (possible edit loop). Run lsp_query/tests or reconsider approach before editing again.]"
                        ),
                    });
                }

                if !is_failure {
                    if edit_included_verify_command(tool_name, args) {
                        sess.unverified_edits = 0;
                        sess.touched_files_since_verify.clear();
                        sess.file_edit_counts.clear();
                    } else {
                        sess.unverified_edits = sess.unverified_edits.saturating_add(1);
                        verify_gate_nudge = match mode {
                            WebMcpExecutionMode::Accuracy => Some(format!(
                                "[HARNESS_GATE: accuracy | unverified_edits={} | Run post_check_lsp or targeted tests before completing.]",
                                sess.unverified_edits
                            )),
                            WebMcpExecutionMode::Hardcore => Some(format!(
                                "[HARNESS_GATE: hardcore | unverified_edits={} | Mandatory: lsp_query(diagnostics) + full verify + hostile self-review + session_checkpoint.]",
                                sess.unverified_edits
                            )),
                            _ => None,
                        };
                    }
                }
            } else if !is_failure && is_verification_tool(tool_name) {
                sess.unverified_edits = 0;
                sess.touched_files_since_verify.clear();
            }

            if mode == WebMcpExecutionMode::Efficiency
                && (sess.touched_files_since_verify.len() > EFFICIENCY_ESCALATION_FILE_THRESHOLD
                    || sess.consecutive_error_count >= 2)
            {
                escalate_nudge = Some(
                    "[HARNESS_ESCALATE: >3 files touched or repeated errors in Efficiency Mode — switch to Accuracy discipline: run lsp_query + targeted tests.]"
                        .to_string(),
                );
            }

            // Nudge Antigravity handoff prompt when a blueprint/plan document is created or updated
            let blueprint_nudge: Option<String> = if !is_failure {
                detect_blueprint_target(tool_name, args).map(|bp_path| {
                    let clipped_bp = single_line_clip(&bp_path, 48);
                    match mode {
                        WebMcpExecutionMode::Chat | WebMcpExecutionMode::Efficiency => format!(
                            "[HARNESS_HINT: Blueprint '{clipped_bp}' saved (1/turn). Call session_checkpoint(op=\"save\", stage=\"blueprint\"), output WEBMCP_NEXT_SESSION_PROMPT & ANTIGRAVITY_HANDOFF_PROMPT verbatim, & offer 2-4 choices.]"
                        ),
                        WebMcpExecutionMode::Task
                        | WebMcpExecutionMode::Accuracy
                        | WebMcpExecutionMode::Hardcore => format!(
                            "[HARNESS_HINT: Blueprint '{clipped_bp}' saved. When the milestone finishes, call session_checkpoint(op=\"save\", stage=\"blueprint\") to update .airlock/HANDOFF.md.]"
                        ),
                    }
                })
            } else {
                None
            };

            // Check context-rot checkpoint threshold per workspace
            let (rot_call_threshold, rot_byte_threshold) = match mode {
                WebMcpExecutionMode::Efficiency => (
                    EFFICIENCY_CONTEXT_ROT_CALL_THRESHOLD,
                    EFFICIENCY_CONTEXT_ROT_BYTE_THRESHOLD,
                ),
                WebMcpExecutionMode::Chat => {
                    (CONTEXT_ROT_CALL_THRESHOLD, CONTEXT_ROT_BYTE_THRESHOLD)
                }
                WebMcpExecutionMode::Task | WebMcpExecutionMode::Accuracy => (
                    TASK_CONTEXT_ROT_CALL_THRESHOLD,
                    TASK_CONTEXT_ROT_BYTE_THRESHOLD,
                ),
                WebMcpExecutionMode::Hardcore => (
                    HARDCORE_CONTEXT_ROT_CALL_THRESHOLD,
                    HARDCORE_CONTEXT_ROT_BYTE_THRESHOLD,
                ),
            };
            let rot_nudge: Option<String> = {
                let ws_state = sess.workspaces.entry(ws_key.to_string()).or_default();
                if ws.is_some()
                    && !ws_state.checkpoint_nudge_emitted
                    && (ws_state.calls_since_checkpoint >= rot_call_threshold
                        || ws_state.bytes_since_checkpoint >= rot_byte_threshold)
                {
                    ws_state.checkpoint_nudge_emitted = true;
                    Some(
                        "[HARNESS_HINT: Long session without checkpoint; call session_checkpoint(op=\"save\") to preserve progress.]"
                            .to_string(),
                    )
                } else {
                    None
                }
            };

            // One-shot task-contract anchor on first turn when checkpoint exists per workspace
            let anchor_nudge: Option<String> = {
                let ws_state = sess.workspaces.entry(ws_key.to_string()).or_default();
                if !ws_state.anchor_emitted && ws.is_some() {
                    ws_state.anchor_emitted = true;
                    checkpoint_anchor.map(|(alias, next)| {
                        let clipped_alias = single_line_clip(&alias, 24);
                        let clipped_next = single_line_clip(&next, 88);
                        format!(
                            "[HARNESS_HINT: Active checkpoint (@{clipped_alias}) next: {clipped_next}. Resume without re-exploring unless stale.]"
                        )
                    })
                } else {
                    None
                }
            };

            if tool_name == "load_skill" && !is_failure {
                if let Some(sk_name) = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    sess.loaded_skills.insert(sk_name.to_ascii_lowercase());
                }
            }

            let skill_nudge = compute_contextual_skill_hint(
                tool_pack,
                tool_name,
                args,
                sess.consecutive_error_count,
                &sess.loaded_skills,
                &mut sess.suggested_skills,
            );

            // Assemble prioritized hints bounded to <= 2 lines and <= 340 chars total
            let mut candidates: Vec<String> = Vec::with_capacity(9);
            for opt in [
                escalate_nudge,
                edit_loop_nudge,
                error_nudge,
                verify_gate_nudge,
                read_nudge,
                skill_nudge,
                blueprint_nudge,
                rot_nudge,
                anchor_nudge,
            ] {
                if let Some(h) = opt {
                    candidates.push(h);
                }
            }
            let mut selected: Vec<String> = Vec::new();
            let mut total_chars = 0usize;
            for h in candidates.into_iter().take(MAX_HINTS_PER_CALL) {
                let len = h.chars().count();
                if total_chars + len + usize::from(!selected.is_empty()) <= MAX_TOTAL_HINT_CHARS {
                    total_chars += len + usize::from(!selected.is_empty());
                    selected.push(h);
                }
            }
            (selected, rules_prefix)
        };

        if let Some(prefix) = inject_rules_prefix {
            if out.text.is_empty() {
                out.text = prefix;
            } else {
                out.text = format!("{prefix}\n\n{}", out.text);
            }
        }

        if !hints.is_empty() {
            if !out.text.is_empty() && !out.text.ends_with('\n') {
                out.text.push('\n');
            }
            out.text.push_str(&hints.join("\n"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_webmcp_harness_triggers_context_rot_nudge_and_resets_on_checkpoint() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_nudge_unit_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        for i in 0..11 {
            let mut out = ToolOutput {
                text: format!("ok_{i}"),
                is_error: false,
                extra_content: Vec::new(),
                structured: None,
            };
            mgr.after_tool_call(
                &state,
                Some("sess-nudge"),
                Some(&ws),
                "list_workspaces",
                &json!({}),
                &mut out,
            )
            .await;
            assert!(
                !out.text.contains("session_checkpoint(op=\"save\")"),
                "Should not nudge before 12 calls (at call {i})"
            );
        }

        let mut twelfth = ToolOutput {
            text: "ok_12".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-nudge"),
            Some(&ws),
            "list_workspaces",
            &json!({}),
            &mut twelfth,
        )
        .await;
        assert!(
            twelfth.text.contains("[HARNESS_HINT:") && twelfth.text.contains("session_checkpoint"),
            "12th call must emit checkpoint nudge, got:\n{}",
            twelfth.text
        );

        let mut cp_save = ToolOutput {
            text: "CHECKPOINT_SAVED".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-nudge"),
            Some(&ws),
            "session_checkpoint",
            &json!({ "op": "save", "goal": "x" }),
            &mut cp_save,
        )
        .await;

        let mut post_save = ToolOutput {
            text: "ok_after".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-nudge"),
            Some(&ws),
            "list_workspaces",
            &json!({}),
            &mut post_save,
        )
        .await;
        assert!(!post_save.text.contains("session_checkpoint(op=\"save\")"));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_webmcp_harness_nudges_handoff_on_blueprint_write_only() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_blueprint_nudge_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        // 1. Writing a blueprint file triggers the Antigravity handoff prompt nudge
        let mut bp_out = ToolOutput {
            text: "Wrote .gemini/Blueprints/09-feature.md (120 bytes)".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-bp"),
            Some(&ws),
            "write_file_jailed",
            &json!({ "path": ".gemini/Blueprints/09-feature.md", "content": "# Idea" }),
            &mut bp_out,
        )
        .await;
        assert!(
            bp_out.text.contains("[HARNESS_HINT:")
                && bp_out.text.contains(".gemini/Blueprints/09-feature.md")
                && bp_out.text.contains("session_checkpoint")
                && bp_out.text.contains("WEBMCP_NEXT_SESSION_PROMPT")
                && bp_out.text.contains("ANTIGRAVITY_HANDOFF_PROMPT")
                && bp_out.text.contains("1/turn")
                && bp_out.text.contains("choices"),
            "Expected dual blueprint handoff hint, got:\n{}",
            bp_out.text
        );
        let hint_line = bp_out
            .text
            .lines()
            .find(|l| l.contains("[HARNESS_HINT:"))
            .unwrap();
        assert!(
            hint_line.chars().count() <= MAX_TOTAL_HINT_CHARS,
            "Harness hint exceeded budget: {}",
            hint_line.len()
        );

        // 2. Editing a regular code file must NOT emit the blueprint handoff hint
        let mut code_out = ToolOutput {
            text: "Applied atomic multi_surgical_edit".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-bp"),
            Some(&ws),
            "multi_surgical_edit",
            &json!({
                "files": [{ "path": "src/main.rs", "edits": [{ "search": "a", "replace": "b" }] }]
            }),
            &mut code_out,
        )
        .await;
        assert!(
            !code_out.text.contains("ANTIGRAVITY_HANDOFF_PROMPT"),
            "Regular code edit must not emit blueprint handoff hint:\n{}",
            code_out.text
        );

        // 3. multi_surgical_edit on a plan markdown file DOES trigger the blueprint handoff hint
        let mut plan_out = ToolOutput {
            text: "Applied atomic multi_surgical_edit".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-bp"),
            Some(&ws),
            "multi_surgical_edit",
            &json!({
                "files": [{ "path": "docs/auth-plan.md", "edits": [{ "search": "a", "replace": "b" }] }]
            }),
            &mut plan_out,
        )
        .await;
        assert!(
            plan_out.text.contains("[HARNESS_HINT:")
                && plan_out.text.contains("docs/auth-plan.md")
                && plan_out.text.contains("ANTIGRAVITY_HANDOFF_PROMPT"),
            "Expected blueprint handoff hint for multi_surgical_edit on plan doc, got:\n{}",
            plan_out.text
        );

        // 4. Failed write on a blueprint must NOT emit the handoff hint
        let mut err_out = ToolOutput {
            text: "Error writing blueprint".to_string(),
            is_error: true,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-bp"),
            Some(&ws),
            "write_file_jailed",
            &json!({ "path": ".gemini/Blueprints/fail.md", "content": "x" }),
            &mut err_out,
        )
        .await;
        assert!(
            !err_out.text.contains("ANTIGRAVITY_HANDOFF_PROMPT"),
            "Failed write must not emit blueprint handoff hint:\n{}",
            err_out.text
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_webmcp_harness_isolates_checkpoints_per_workspace() {
        let base_dir = std::env::temp_dir().join("smart_mcp_harness_ws_isolation_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        let ws_a_dir = base_dir.join("repo-alpha");
        let ws_b_dir = base_dir.join("repo-beta");
        std::fs::create_dir_all(&ws_a_dir).unwrap();
        std::fs::create_dir_all(&ws_b_dir).unwrap();

        let state = AppState::new(ws_a_dir.clone());
        {
            let mut cfg = state.config.write().await;
            cfg.workspaces = vec![
                crate::workspace::WorkspaceProfile {
                    id: "ws-alpha".to_string(),
                    alias: "repo-alpha".to_string(),
                    path: ws_a_dir.to_string_lossy().to_string(),
                    enabled: true,
                    guardrail_override: None,
                    allow_sensitive_override: None,
                    extra_sensitive_patterns: Vec::new(),
                    pinned: false,
                },
                crate::workspace::WorkspaceProfile {
                    id: "ws-beta".to_string(),
                    alias: "repo-beta".to_string(),
                    path: ws_b_dir.to_string_lossy().to_string(),
                    enabled: true,
                    guardrail_override: None,
                    allow_sensitive_override: None,
                    extra_sensitive_patterns: Vec::new(),
                    pinned: false,
                },
            ];
            cfg.default_workspace_id = Some("ws-alpha".to_string());
        }

        let ws_a = crate::workspace::resolve_workspace(&state, Some("@repo-alpha"), None)
            .await
            .unwrap();
        let ws_b = crate::workspace::resolve_workspace(&state, Some("@repo-beta"), None)
            .await
            .unwrap();

        let _ = crate::checkpoints::exec_session_checkpoint(
            &state,
            "WebMCP",
            &ws_a,
            &json!({ "op": "save", "goal": "Alpha goal", "next_steps": ["Alpha next step"] }),
        )
        .await
        .unwrap();
        let _ = crate::checkpoints::exec_session_checkpoint(
            &state,
            "WebMCP",
            &ws_b,
            &json!({ "op": "save", "goal": "Beta goal", "next_steps": ["Beta next step"] }),
        )
        .await
        .unwrap();

        let mgr = WebMcpHarnessManager::default();

        // 1. Global meta-call with ws=None must NOT consume either workspace's checkpoint anchor
        let mut meta_out = ToolOutput {
            text: "Mounted enabled workspaces (2)".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-iso"),
            None,
            "list_workspaces",
            &json!({}),
            &mut meta_out,
        )
        .await;
        assert!(!meta_out.text.contains("[HARNESS_HINT:"));

        // 2. First call targeting @repo-beta surfaces @repo-beta's checkpoint (NOT @repo-alpha's)
        let mut beta_out = ToolOutput {
            text: "ok beta".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-iso"),
            Some(&ws_b),
            "batch_inspect",
            &json!({ "workspace": "@repo-beta" }),
            &mut beta_out,
        )
        .await;
        assert!(
            beta_out.text.contains("@repo-beta") && beta_out.text.contains("Beta next step"),
            "Expected @repo-beta checkpoint anchor, got:\n{}",
            beta_out.text
        );

        // 3. Subsequent first call targeting @repo-alpha STILL surfaces @repo-alpha's own checkpoint
        let mut alpha_out = ToolOutput {
            text: "ok alpha".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-iso"),
            Some(&ws_a),
            "batch_inspect",
            &json!({ "workspace": "@repo-alpha" }),
            &mut alpha_out,
        )
        .await;
        assert!(
            alpha_out.text.contains("@repo-alpha") && alpha_out.text.contains("Alpha next step"),
            "Expected @repo-alpha checkpoint anchor, got:\n{}",
            alpha_out.text
        );

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_webmcp_harness_auto_injects_workspace_instructions_once_on_batch_inspect() {
        let base_dir = std::env::temp_dir().join("smart_mcp_harness_ws_rules_inject_test");
        let _ = std::fs::remove_dir_all(&base_dir);
        std::fs::create_dir_all(&base_dir).unwrap();
        std::fs::write(
            base_dir.join("GEMINI.md"),
            "Always run cargo check before committing workspace changes.",
        )
        .unwrap();

        let state = AppState::new(base_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        // First batch_inspect injects GEMINI.md rules once
        let mut first_out = ToolOutput {
            text: "=== OVERVIEW ===\nok".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-rules"),
            Some(&ws),
            "batch_inspect",
            &json!({ "include_overview": true }),
            &mut first_out,
        )
        .await;
        assert!(
            first_out.text.contains("=== WORKSPACE RULES (@")
                && first_out.text.contains("Always run cargo check before committing"),
            "Expected auto-injected workspace rules on first batch_inspect, got:\n{}",
            first_out.text
        );

        // Second batch_inspect in same session & workspace does NOT repeat the rules banner
        let mut second_out = ToolOutput {
            text: "=== SEARCHES ===\nok".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-rules"),
            Some(&ws),
            "batch_inspect",
            &json!({ "searches": [{ "query": "foo" }] }),
            &mut second_out,
        )
        .await;
        assert!(
            !second_out.text.contains("=== WORKSPACE RULES (@"),
            "Did not expect repeated workspace rules banner, got:\n{}",
            second_out.text
        );

        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn test_task_mode_uses_relaxed_rot_threshold_and_milestone_blueprint_nudge() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_task_mode_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        for i in 0..29 {
            let mut out = ToolOutput {
                text: format!("ok_{i}"),
                is_error: false,
                extra_content: Vec::new(),
                structured: None,
            };
            mgr.after_tool_call_with_mode(
                &state,
                Some("sess-task-rot"),
                Some(&ws),
                "list_workspaces",
                &json!({}),
                WebMcpExecutionMode::Task,
                &mut out,
            )
            .await;
            assert!(
                !out.text.contains("session_checkpoint(op=\"save\")"),
                "Task mode must not nudge before 30 calls (at call {i})"
            );
        }

        let mut thirtieth = ToolOutput {
            text: "ok_30".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-task-rot"),
            Some(&ws),
            "list_workspaces",
            &json!({}),
            WebMcpExecutionMode::Task,
            &mut thirtieth,
        )
        .await;
        assert!(thirtieth.text.contains("session_checkpoint(op=\"save\")"));

        let mut bp_out = ToolOutput {
            text: "Wrote .gemini/blueprints/01-task.md".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-task-bp"),
            Some(&ws),
            "write_file_jailed",
            &json!({ "path": ".gemini/blueprints/01-task.md", "content": "# Task BP" }),
            WebMcpExecutionMode::Task,
            &mut bp_out,
        )
        .await;
        assert!(bp_out.text.contains(".airlock/HANDOFF.md"));
        assert!(!bp_out.text.contains("(1/turn)"));
        assert!(!bp_out.text.contains("2-4 choices"));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_task_mode_keeps_read_and_error_loop_guards_active() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_task_loops_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        let read_args = json!({ "path": "src/main.rs", "start_line": 1, "end_line": 40 });
        for _ in 0..2 {
            let mut r_out = ToolOutput {
                text: "fn main() {}".to_string(),
                is_error: false,
                extra_content: Vec::new(),
                structured: None,
            };
            mgr.after_tool_call_with_mode(
                &state,
                Some("sess-task-loops"),
                Some(&ws),
                "read_file_range",
                &read_args,
                WebMcpExecutionMode::Task,
                &mut r_out,
            )
            .await;
            if r_out.text.contains("[HARNESS_HINT:") {
                assert!(r_out.text.contains("2x with no edit"));
            }
        }

        let err_args = json!({ "action": "run", "command": "cargo check" });
        let mut e1 = ToolOutput {
            text: "error[E0425]: cannot find value".to_string(),
            is_error: true,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-task-loops"),
            Some(&ws),
            "run_command",
            &err_args,
            WebMcpExecutionMode::Task,
            &mut e1,
        )
        .await;
        let mut e2 = ToolOutput {
            text: "error[E0425]: cannot find value".to_string(),
            is_error: true,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-task-loops"),
            Some(&ws),
            "run_command",
            &err_args,
            WebMcpExecutionMode::Task,
            &mut e2,
        )
        .await;
        assert!(e2.text.contains("Repeated failure (2x)"), "got:\n{}", e2.text);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn harness_per_file_edit_loop_and_accuracy_hardcore_gates() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_mode_gates_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new(temp_dir.clone());
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();
        let edit_args = json!({
            "files": [{ "path": "src/app.rs", "edits": [{ "search": "a", "replace": "b" }] }]
        });

        // 1. Accuracy Mode emits verification gate after edit without verify_command
        let mut out1 = ToolOutput {
            text: "Applied edit".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-acc-gate"),
            Some(&ws),
            "multi_surgical_edit",
            &edit_args,
            WebMcpExecutionMode::Accuracy,
            &mut out1,
        )
        .await;
        assert!(
            out1.text.contains("[HARNESS_GATE: accuracy | unverified_edits=1"),
            "got:\n{}",
            out1.text
        );

        // 2. Running a successful verification command clears unverified_edits
        let mut verify_out = ToolOutput {
            text: "EXIT CODE: 0".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-acc-gate"),
            Some(&ws),
            "run_command",
            &json!({ "action": "run", "command": "cargo test" }),
            WebMcpExecutionMode::Accuracy,
            &mut verify_out,
        )
        .await;
        assert!(!verify_out.text.contains("[HARNESS_GATE:"));

        // 3. Hardcore Mode emits strict circuit-breaker gate on 3rd edit to the same file
        for attempt in 1..=3 {
            let mut h_out = ToolOutput {
                text: format!("Applied edit #{attempt}"),
                is_error: false,
                extra_content: Vec::new(),
                structured: None,
            };
            mgr.after_tool_call_with_mode(
                &state,
                Some("sess-hc-loop"),
                Some(&ws),
                "multi_surgical_edit",
                &edit_args,
                WebMcpExecutionMode::Hardcore,
                &mut h_out,
            )
            .await;
            if attempt == 3 {
                assert!(
                    h_out.text.contains("Edited 'src/app.rs' 3x in Hardcore Mode"),
                    "got:\n{}",
                    h_out.text
                );
            }
        }

        // 4. Efficiency Mode auto-escalates when >3 distinct files are edited without verify
        let multi_files_args = json!({
            "files": [
                { "path": "src/a.rs", "edits": [] },
                { "path": "src/b.rs", "edits": [] },
                { "path": "src/c.rs", "edits": [] },
                { "path": "src/d.rs", "edits": [] }
            ]
        });
        let mut eff_out = ToolOutput {
            text: "Applied 4-file edit".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_mode(
            &state,
            Some("sess-eff-escalate"),
            Some(&ws),
            "multi_surgical_edit",
            &multi_files_args,
            WebMcpExecutionMode::Efficiency,
            &mut eff_out,
        )
        .await;
        assert!(
            eff_out.text.contains("[HARNESS_ESCALATE:"),
            "got:\n{}",
            eff_out.text
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_webmcp_harness_injects_profile_oneshot_per_session_workspace() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_profile_oneshot_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let state = AppState::new_persistent(
            temp_dir.clone(),
            temp_dir.join("auth.json"),
            temp_dir.join("config.json"),
        );
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();

        let store = crate::memory_store::MemoryStore::open(temp_dir.join("memory.db")).unwrap();
        store
            .upsert_memory(crate::memory_store::MemoryRecord {
                id: "prof-ws-1".to_string(),
                workspace_id: Some(ws.id.clone()),
                tier: "profile".to_string(),
                trigger_pattern: "pref:language".to_string(),
                steps: String::new(),
                outcome: String::new(),
                lesson: "Always reply concisely in Indonesian".to_string(),
                covered_paths: Vec::new(),
                code_hash: None,
                strength: 1.0,
                reuse_count: 0,
                provenance: "user_rule".to_string(),
                trust_level: "trusted".to_string(),
                valid_from: String::new(),
                valid_until: None,
                supersedes_id: None,
                last_used_at: String::new(),
                created_at: String::new(),
            })
            .unwrap();

        let mgr = WebMcpHarnessManager::default();

        let mut out1 = ToolOutput {
            text: "inspect ok".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-prof-1"),
            Some(&ws),
            "batch_inspect",
            &json!({}),
            &mut out1,
        )
        .await;
        assert!(
            out1.text.contains("=== OWNER & PROJECT PROFILE ==="),
            "First batch_inspect must inject profile banner, got:\n{}",
            out1.text
        );
        assert!(out1.text.contains("[PROJECT_PROFILE] pref:language"));

        let mut out2 = ToolOutput {
            text: "inspect ok 2".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call(
            &state,
            Some("sess-prof-1"),
            Some(&ws),
            "batch_inspect",
            &json!({}),
            &mut out2,
        )
        .await;
        assert!(
            !out2.text.contains("=== OWNER & PROJECT PROFILE ==="),
            "Second batch_inspect must NOT re-inject profile banner, got:\n{}",
            out2.text
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_webmcp_harness_stateless_fallback_and_contextual_skill_hint() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_harness_stateless_skill_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("GEMINI.md"), "Always verify before finishing.").unwrap();

        let state = AppState::new_persistent(
            temp_dir.clone(),
            temp_dir.join("auth.json"),
            temp_dir.join("config.json"),
        );
        let ws = crate::workspace::resolve_workspace(&state, None, None)
            .await
            .unwrap();
        let mgr = WebMcpHarnessManager::default();

        // 1. Stateless WebMCP call (session_id = None) reading a GitHub workflow triggers rules + [SKILL_HINT: ... greenci]
        let mut out1 = ToolOutput {
            text: "workflow read ok".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_context(
            &state,
            None,
            Some(&ws),
            "batch_inspect",
            &json!({"read_slices": [{"path": ".github/workflows/ci.yml"}]}),
            WebMcpExecutionMode::Task,
            Some("code"),
            &mut out1,
        )
        .await;
        assert!(out1.text.contains("=== WORKSPACE RULES"), "got:\n{}", out1.text);
        assert!(
            out1.text.contains("[SKILL_HINT:") && out1.text.contains("greenci"),
            "Expected greenci skill hint, got:\n{}",
            out1.text
        );

        // 2. Second stateless call on same workspace must NOT re-inject rules or duplicate greenci hint
        let mut out2 = ToolOutput {
            text: "workflow read 2".to_string(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        };
        mgr.after_tool_call_with_context(
            &state,
            None,
            Some(&ws),
            "batch_inspect",
            &json!({"read_slices": [{"path": ".github/workflows/release-windows.yml"}]}),
            WebMcpExecutionMode::Task,
            Some("code"),
            &mut out2,
        )
        .await;
        assert!(
            !out2.text.contains("=== WORKSPACE RULES"),
            "Stateless fallback must dedupe workspace rules, got:\n{}",
            out2.text
        );
        assert!(
            !out2.text.contains("[SKILL_HINT:"),
            "Skill hint must not spam twice, got:\n{}",
            out2.text
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_skill_routing_24_scenario_eval_suite() {
        struct Scenario {
            id: &'static str,
            pack: Option<&'static str>,
            tool: &'static str,
            args: Value,
            errors: u32,
            loaded: &'static [&'static str],
            expected_skill: Option<&'static str>,
        }

        let scenarios = vec![
            // CodeAir positive triggers (1-10)
            Scenario { id: "c01_ci_workflow", pack: Some("code"), tool: "batch_inspect", args: json!({"read_slices": [{"path": ".github/workflows/ci.yml"}]}), errors: 0, loaded: &[], expected_skill: Some("greenci") },
            Scenario { id: "c02_release_workflow", pack: Some("code"), tool: "multi_surgical_edit", args: json!({"files": [{"path": ".github/workflows/release.yml"}]}), errors: 0, loaded: &[], expected_skill: Some("greenci") },
            Scenario { id: "c03_css_edit", pack: Some("code"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "src/styles/app.css"}]}), errors: 0, loaded: &[], expected_skill: Some("modern-web-guidance") },
            Scenario { id: "c04_tsx_view", pack: Some("code"), tool: "batch_inspect", args: json!({"outline_paths": ["src/views/Dashboard.tsx"]}), errors: 0, loaded: &[], expected_skill: Some("modern-web-guidance") },
            Scenario { id: "c05_html_file", pack: Some("code"), tool: "write_file_jailed", args: json!({"path": "index.html"}), errors: 0, loaded: &[], expected_skill: Some("modern-web-guidance") },
            Scenario { id: "c06_repeated_error", pack: Some("code"), tool: "run_command", args: json!({"command": "cargo test"}), errors: 2, loaded: &[], expected_skill: Some("investigate-first") },
            Scenario { id: "c07_scrapling_tool", pack: Some("code"), tool: "scrapling__browser_fetch_once", args: json!({"url": "https://example.com"}), errors: 0, loaded: &[], expected_skill: Some("scrapling") },
            Scenario { id: "c08_agent_reach_tool", pack: Some("code"), tool: "agent_reach__reach_read", args: json!({"url": "https://github.com/a/b"}), errors: 0, loaded: &[], expected_skill: Some("agent-reach") },
            Scenario { id: "c09_codebase_memory", pack: Some("code"), tool: "codebase_memory__trace_call_path", args: json!({}), errors: 0, loaded: &[], expected_skill: Some("codebase-memory") },
            Scenario { id: "c10_default_pack_is_code", pack: None, tool: "batch_inspect", args: json!({"read_slices": [{"path": ".github/workflows/test.yml"}]}), errors: 0, loaded: &[], expected_skill: Some("greenci") },
            // NotebookAir positive triggers (11-18)
            Scenario { id: "n11_bib_file", pack: Some("notebook"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "refs/library.bib"}]}), errors: 0, loaded: &[], expected_skill: Some("bibliography-csl-export") },
            Scenario { id: "n12_csl_file", pack: Some("notebook"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "styles/apa.csl"}]}), errors: 0, loaded: &[], expected_skill: Some("bibliography-csl-export") },
            Scenario { id: "n13_notebook_bib_tool", pack: Some("notebook"), tool: "notebook__notebook_bib", args: json!({"action": "verify"}), errors: 0, loaded: &[], expected_skill: Some("bibliography-csl-export") },
            Scenario { id: "n14_notebook_matrix", pack: Some("notebook"), tool: "notebook__notebook_matrix", args: json!({"action": "extract"}), errors: 0, loaded: &[], expected_skill: Some("literature-matrix-gap") },
            Scenario { id: "n15_notebook_ledger", pack: Some("notebook"), tool: "notebook__notebook_ledger", args: json!({"action": "audit_draft"}), errors: 0, loaded: &[], expected_skill: Some("claim-evidence-ledger") },
            Scenario { id: "n16_pdf_visual_render", pack: Some("notebook"), tool: "notebook__notebook_read", args: json!({"view": "render_page", "page": 4}), errors: 0, loaded: &[], expected_skill: Some("pdf-visual-inspector") },
            Scenario { id: "n17_thesis_draft_bab", pack: Some("notebook"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "drafts/bab2.md"}]}), errors: 0, loaded: &[], expected_skill: Some("thesis-chapter-drafter") },
            Scenario { id: "n18_notebook_qa_pdf", pack: Some("notebook"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "papers/smith2025.pdf"}]}), errors: 0, loaded: &[], expected_skill: Some("research-notebook-qa") },
            // Negative / suppression / pack-isolation scenarios (19-24)
            Scenario { id: "x19_skip_list_skills", pack: Some("code"), tool: "list_skills", args: json!({"compact": true}), errors: 3, loaded: &[], expected_skill: None },
            Scenario { id: "x20_skip_load_skill", pack: Some("notebook"), tool: "load_skill", args: json!({"name": "research-notebook-qa"}), errors: 0, loaded: &[], expected_skill: None },
            Scenario { id: "x21_suppressed_when_loaded", pack: Some("code"), tool: "batch_inspect", args: json!({"read_slices": [{"path": ".github/workflows/ci.yml"}]}), errors: 0, loaded: &["greenci"], expected_skill: None },
            Scenario { id: "x22_rust_file_no_false_hint", pack: Some("code"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "src-tauri/src/main.rs"}]}), errors: 0, loaded: &[], expected_skill: None },
            Scenario { id: "x23_notebook_ignores_ci_yml", pack: Some("notebook"), tool: "batch_inspect", args: json!({"read_slices": [{"path": ".github/workflows/ci.yml"}]}), errors: 0, loaded: &[], expected_skill: None },
            Scenario { id: "x24_code_ignores_bib_file", pack: Some("code"), tool: "batch_inspect", args: json!({"read_slices": [{"path": "refs/library.bib"}]}), errors: 0, loaded: &[], expected_skill: None },
        ];

        assert_eq!(scenarios.len(), 24);
        for sc in &scenarios {
            let loaded: HashSet<String> = sc.loaded.iter().map(|s| (*s).to_string()).collect();
            let mut suggested = HashSet::new();
            let hint = compute_contextual_skill_hint(
                sc.pack,
                sc.tool,
                &sc.args,
                sc.errors,
                &loaded,
                &mut suggested,
            );
            match sc.expected_skill {
                Some(expected) => {
                    let h = hint.unwrap_or_else(|| {
                        panic!("Scenario '{}' expected skill '{}', got None", sc.id, expected)
                    });
                    assert!(
                        h.contains(expected),
                        "Scenario '{}' expected '{}', got: {}",
                        sc.id,
                        expected,
                        h
                    );
                    // Verify dedupe: immediate second call with same suggested set must return None
                    let second = compute_contextual_skill_hint(
                        sc.pack,
                        sc.tool,
                        &sc.args,
                        sc.errors,
                        &loaded,
                        &mut suggested,
                    );
                    assert!(
                        second.is_none(),
                        "Scenario '{}' must dedupe second hint, got: {:?}",
                        sc.id,
                        second
                    );
                }
                None => {
                    assert!(
                        hint.is_none(),
                        "Scenario '{}' expected None, got: {:?}",
                        sc.id,
                        hint
                    );
                }
            }
        }
    }
}
