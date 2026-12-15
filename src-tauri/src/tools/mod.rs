mod fs_tools;
mod guardrail;
mod revert;
mod schemas;
mod shell;
#[cfg(test)]
mod tests;

use crate::state::{AppState, AuditEntry};
use crate::tools_extra;
use crate::workspace::{resolve_workspace, ResolvedWorkspace};
use serde_json::Value;

pub use guardrail::{
    enforce_guardrail_gate, enforce_guardrail_gate_for_workspace, resolve_tool_approval,
};
pub use revert::{
    create_restore_point, get_restore_point_diff, list_restore_points, restore_workspace_to_point,
    revert_audit_entry, revert_audit_group, RestorePointDiff,
};
pub use schemas::{
    builtin_tools_catalog, is_tool_read_only, mcp_tools_list, mcp_tools_list_for_profile,
    BuiltinToolSummary,
};

pub(crate) use fs_tools::overview_text_for_resource;
pub(crate) use guardrail::{
    check_internal_file_block, check_sensitive_guard_for_workspace, check_sensitive_guard_parts,
    current_turn_group_id, normalize_guardrail_mode, protected_internal_files, sha256_hex,
};
pub(crate) use schemas::is_known_builtin_tool;
#[allow(unused_imports)]
pub(crate) use shell::run_shell_raw;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        #[serde(skip_serializing, default)]
        cached_path: Option<String>,
        #[serde(skip_serializing, default)]
        byte_len: usize,
    },
    ResourceLink {
        uri: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    pub extra_content: Vec<ToolContentBlock>,
    pub structured: Option<Value>,
}

impl ToolOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            extra_content: Vec::new(),
            structured: None,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        let msg = text.into();
        let structured = Some(classify_error_structured(&msg));
        Self {
            text: msg,
            is_error: true,
            extra_content: Vec::new(),
            structured,
        }
    }

    pub fn multimodal(
        text: impl Into<String>,
        extra_content: Vec<ToolContentBlock>,
        is_error: bool,
    ) -> Self {
        let msg = text.into();
        let structured = if is_error {
            Some(classify_error_structured(&msg))
        } else {
            None
        };
        Self {
            text: msg,
            is_error,
            extra_content,
            structured,
        }
    }

    pub fn with_structured(mut self, structured: Value) -> Self {
        self.structured = Some(structured);
        self
    }

    pub fn to_mcp_content_json(&self) -> Vec<Value> {
        let mut items = Vec::with_capacity(1 + self.extra_content.len());
        if !self.text.is_empty() || self.extra_content.is_empty() {
            items.push(serde_json::json!({
                "type": "text",
                "text": self.text
            }));
        }
        for block in &self.extra_content {
            if let Ok(val) = serde_json::to_value(block) {
                items.push(val);
            }
        }
        items
    }

    /// Serializes this tool output into an MCP `2026-07-28` `tools/call` result object,
    /// emitting both `content` and (when available) `structuredContent`.
    pub fn to_mcp_result_json(&self) -> Value {
        let mut obj = serde_json::json!({
            "content": self.to_mcp_content_json(),
            "isError": self.is_error
        });
        if let Some(ref structured) = self.structured {
            obj["structuredContent"] = structured.clone();
        }
        obj
    }
}

pub(crate) fn classify_error_structured(message: &str) -> Value {
    let lower = message.to_ascii_lowercase();
    let (code, hint, retryable) = if lower.contains("timeout") || lower.contains("timed out") {
        (
            "TIMEOUT",
            "Persempit scope atau gunakan run_command(action='start') + poll untuk operasi panjang.",
            true,
        )
    } else if lower.contains("jail") || lower.contains("keluar dari workspace") || lower.contains("escape") {
        (
            "PATH_JAIL_VIOLATION",
            "Pastikan semua path berada relatif di dalam root workspace yang aktif.",
            false,
        )
    } else if lower.contains("ditolak") || lower.contains("hitl") || lower.contains("denied") {
        (
            "APPROVAL_DENIED",
            "Operasi memerlukan persetujuan eksplisit pengguna atau diblokir oleh kebijakan aktif.",
            false,
        )
    } else if lower.contains("policy") || lower.contains("tidak diizinkan") || lower.contains("diblokir") || lower.contains("scope pack") {
        (
            "POLICY_DENIED",
            "Periksa surface/pack/OAuth policy yang aktif pada endpoint MCP ini.",
            false,
        )
    } else if lower.contains("tidak ditemukan") || lower.contains("not found") || lower.contains("no such file") {
        (
            "NOT_FOUND",
            "Verifikasi path atau simbol dengan batch_inspect sebelum mencoba lagi.",
            false,
        )
    } else if lower.contains("wajib diisi") || lower.contains("tidak valid") || lower.contains("invalid") {
        (
            "INVALID_PARAMS",
            "Periksa parameter input sesuai inputSchema tool.",
            false,
        )
    } else {
        (
            "TOOL_ERROR",
            "Periksa pesan error di atas untuk langkah perbaikan.",
            false,
        )
    };

    serde_json::json!({
        "ok": false,
        "error": {
            "code": code,
            "message": message,
            "hint": hint,
            "retryable": retryable
        }
    })
}

fn parse_prefixed_line<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(prefix).map(str::trim))
        .filter(|s| !s.is_empty())
}

pub(crate) fn build_structured_content_for_tool(
    tool_name: &str,
    args: &Value,
    text: &str,
) -> Option<Value> {
    match tool_name {
        "run_command" | "run_command_compressed" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("run");
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .or_else(|| {
                    args.get("commands")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" && ")
                        })
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| parse_prefixed_line(text, "COMMAND:").map(str::to_string));

            let exit_code = parse_prefixed_line(text, "EXIT CODE:")
                .or_else(|| parse_prefixed_line(text, "EXIT_CODE:"))
                .and_then(|s| s.parse::<i32>().ok());
            let job_id = parse_prefixed_line(text, "JOB_ID:")
                .or_else(|| parse_prefixed_line(text, "JOB_STARTED:"))
                .map(str::to_string);
            let status = parse_prefixed_line(text, "STATUS:")
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| {
                    if job_id.is_some() && exit_code.is_none() {
                        "running".to_string()
                    } else if exit_code == Some(0) {
                        "completed".to_string()
                    } else if exit_code.is_some() {
                        "failed".to_string()
                    } else {
                        "ok".to_string()
                    }
                });

            let test_report = command
                .as_deref()
                .and_then(|cmd| crate::command_filters::parse_structured_test_report(cmd, text));

            let mut payload = serde_json::json!({
                "ok": exit_code.map(|c| c == 0).unwrap_or(status != "failed" && status != "timed_out"),
                "action": action,
                "status": status,
                "exit_code": exit_code,
                "job_id": job_id,
                "command": command,
            });
            if let Some(report) = test_report {
                if let Ok(val) = serde_json::to_value(report) {
                    payload["test_report"] = val;
                }
            }
            Some(payload)
        }
        "batch_inspect" => {
            let mut sections: Vec<&'static str> = Vec::new();
            for (marker, name) in [
                ("=== WORKSPACE RULES", "instructions"),
                ("=== PROJECT OVERVIEW", "overview"),
                ("=== FIND FILES", "find_patterns"),
                ("=== CODE OUTLINES", "outlines"),
                ("=== SEARCHES", "searches"),
                ("=== AST SEARCHES", "ast_searches"),
                ("=== FILE SLICES", "read_slices"),
                ("=== SYMBOL READS", "symbol_reads"),
            ] {
                if text.contains(marker) {
                    sections.push(name);
                }
            }
            Some(serde_json::json!({
                "ok": true,
                "sections": sections,
                "char_count": text.chars().count()
            }))
        }
        "multi_surgical_edit" => {
            let dry_run = args
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let group_id = parse_prefixed_line(text, "GROUP_ID:").map(str::to_string);
            let files_requested = args
                .get("files")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let ast_rules_requested = args
                .get("ast_rewrites")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Some(serde_json::json!({
                "ok": true,
                "dry_run": dry_run,
                "group_id": group_id,
                "files_requested": files_requested,
                "ast_rules_requested": ast_rules_requested
            }))
        }
        "lsp_query" => {
            let op = args
                .get("op")
                .and_then(|v| v.as_str())
                .unwrap_or("diagnostics");
            let path = args.get("path").and_then(|v| v.as_str());
            let dry_run = args.get("dry_run").and_then(|v| v.as_bool());
            Some(serde_json::json!({
                "ok": true,
                "op": op,
                "path": path,
                "dry_run": dry_run,
                "line_count": text.lines().count()
            }))
        }
        "git_ops" => {
            let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("status");
            Some(serde_json::json!({
                "ok": true,
                "op": op,
                "line_count": text.lines().count()
            }))
        }
        "session_checkpoint" => {
            let op = args.get("op").and_then(|v| v.as_str()).unwrap_or("load");
            let stage = parse_prefixed_line(text, "STAGE:").map(str::to_string);
            let status = parse_prefixed_line(text, "STATUS:").map(str::to_string);
            let git_head = parse_prefixed_line(text, "SAVED_GIT_HEAD:").map(str::to_string);
            Some(serde_json::json!({
                "ok": true,
                "op": op,
                "stage": stage,
                "status": status,
                "git_head": git_head
            }))
        }
        _ => None,
    }
}

async fn record_tool_error(
    state: &AppState,
    source: &str,
    tool_name: &str,
    args: &Value,
    ws: Option<&ResolvedWorkspace>,
    err: &str,
) {
    state
        .record_audit(
            AuditEntry {
                id: AppState::next_audit_id(),
                timestamp: AppState::now_timestamp(),
                source: source.to_string(),
                tool_name: tool_name.to_string(),
                target_path: args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                summary: format!("Error: {err}"),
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
                workspace_id: ws.map(|w| w.id.clone()),
                workspace_alias: ws.map(|w| w.alias.clone()),
                workspace_root: ws.map(|w| w.clean_path.clone()),
                pack_id: None,
            },
            0,
        )
        .await;
}

pub async fn execute_tool(
    state: &AppState,
    source: &str,
    tool_name: &str,
    args: Value,
) -> ToolOutput {
    execute_tool_with_context(state, source, tool_name, args, None).await
}

pub async fn execute_tool_with_context(
    state: &AppState,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
) -> ToolOutput {
    execute_tool_core(
        state,
        None,
        source,
        tool_name,
        args,
        pinned_ws,
        None,
        crate::config::WebMcpExecutionMode::Chat,
        None,
    )
    .await
}

pub async fn execute_tool_with_run_context(
    state: std::sync::Arc<AppState>,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    _run_ctx: Option<&()>,
) -> ToolOutput {
    execute_tool_core(
        state.as_ref(),
        Some(state.clone()),
        source,
        tool_name,
        args,
        pinned_ws,
        None,
        crate::config::WebMcpExecutionMode::Chat,
        None,
    )
    .await
}

#[allow(dead_code)]
pub async fn execute_tool_with_session_context(
    state: std::sync::Arc<AppState>,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    _run_ctx: Option<&()>,
    session_id: Option<&str>,
) -> ToolOutput {
    execute_tool_with_webmcp_context(
        state,
        source,
        tool_name,
        args,
        pinned_ws,
        None,
        session_id,
        crate::config::WebMcpExecutionMode::Chat,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_tool_with_webmcp_context(
    state: std::sync::Arc<AppState>,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    _run_ctx: Option<&()>,
    session_id: Option<&str>,
    execution_mode: crate::config::WebMcpExecutionMode,
) -> ToolOutput {
    execute_tool_with_webmcp_pack_context(
        state,
        source,
        tool_name,
        args,
        pinned_ws,
        None,
        session_id,
        execution_mode,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_tool_with_webmcp_pack_context(
    state: std::sync::Arc<AppState>,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    _run_ctx: Option<&()>,
    session_id: Option<&str>,
    execution_mode: crate::config::WebMcpExecutionMode,
    tool_pack: Option<&str>,
) -> ToolOutput {
    execute_tool_core(
        state.as_ref(),
        Some(state.clone()),
        source,
        tool_name,
        args,
        pinned_ws,
        session_id,
        execution_mode,
        tool_pack,
    )
    .await
}

fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn take_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn take_tail_chars(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        s.to_string()
    } else {
        s.chars().skip(total - max).collect()
    }
}

fn is_webmcp_control_line(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "JOB_ID:",
        "JOB_STARTED:",
        "RUN_ID:",
        "GROUP_ID:",
        "EXIT CODE:",
        "EXIT_CODE:",
        "STATUS:",
        "NEXT_FROM_LINE:",
        "AUTO_PROMOTED",
        "DELEGATION_RUNNING",
        "STALL_WARNING:",
        "LSP_POST_CHECK:",
        "WORKSPACE:",
        "ELAPSED:",
        "LIVE_DRIFT_SINCE_CHECKPOINT:",
        "CHECKPOINT_STAGE:",
        "WEBMCP_NEXT_SESSION_PROMPT:",
        "ANTIGRAVITY_HANDOFF_PROMPT:",
        "[HARNESS_HINT:",
        "[HARNESS_GATE:",
        "[HARNESS_ESCALATE:",
        "[SKILL_HINT:",
        "[WebMCP Image Guard:",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn is_webmcp_priority_error_line(line: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "error[",
        "error:",
        "FAILED",
        "panicked at",
        "TS2",
        "Traceback",
        "SyntaxError",
    ];
    PATTERNS.iter().any(|p| line.contains(p))
}

pub(crate) fn compress_for_webmcp_budget(tool_name: &str, text: &str, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars || max_chars == 0 {
        return text.to_string();
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut claimed = vec![false; lines.len()];

    let mut control_lines: Vec<String> = Vec::new();
    let mut control_chars = 0usize;
    let control_budget = (max_chars / 3).max(200).min(max_chars);
    for (idx, line) in lines.iter().enumerate() {
        if is_webmcp_control_line(line.trim()) {
            let line_chars = line.chars().count();
            if control_lines.len() < 16 && control_chars + line_chars < control_budget {
                claimed[idx] = true;
                control_chars += line_chars + 1;
                control_lines.push((*line).to_string());
            }
        }
    }

    let mut error_lines: Vec<String> = Vec::new();
    let mut error_chars = 0usize;
    let error_budget = (max_chars.saturating_sub(control_chars) * 40) / 100;
    if !matches!(tool_name, "read_file_range" | "read_symbol" | "code_outline") {
        for (idx, line) in lines.iter().enumerate() {
            if claimed[idx] {
                continue;
            }
            if is_webmcp_priority_error_line(line) {
                let clipped = if line.chars().count() > 300 {
                    format!("{}...", take_chars(line, 297))
                } else {
                    (*line).to_string()
                };
                let c_len = clipped.chars().count() + 1;
                if error_lines.len() < 25 && error_chars + c_len <= error_budget {
                    claimed[idx] = true;
                    error_chars += c_len;
                    error_lines.push(clipped);
                }
            }
        }
    }

    let control_block = control_lines.join("\n");
    let error_block = if error_lines.is_empty() {
        String::new()
    } else {
        format!("[WebMCP Priority Errors]\n{}", error_lines.join("\n"))
    };

    let marker_overhead = 175usize;
    let fixed_chars = control_block.chars().count() + error_block.chars().count() + marker_overhead;
    let remaining_budget = max_chars.saturating_sub(fixed_chars);
    let head_budget = (remaining_budget * 55) / 100;
    let tail_budget = remaining_budget.saturating_sub(head_budget);

    let mut head_lines: Vec<String> = Vec::new();
    let mut head_chars = 0usize;
    let mut last_head_idx: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        if claimed[idx] {
            continue;
        }
        let line_chars = line.chars().count();
        if head_chars + line_chars < head_budget {
            head_lines.push((*line).to_string());
            head_chars += line_chars + 1;
            claimed[idx] = true;
            last_head_idx = Some(idx);
        } else {
            if head_lines.is_empty() && head_budget > 20 {
                head_lines.push(take_chars(line, head_budget));
                head_chars = head_budget;
            }
            break;
        }
    }

    let mut tail_lines: Vec<String> = Vec::new();
    let mut tail_chars = 0usize;
    for (idx, line) in lines.iter().enumerate().rev() {
        if let Some(lh) = last_head_idx {
            if idx <= lh {
                break;
            }
        }
        if claimed[idx] {
            continue;
        }
        let line_chars = line.chars().count();
        if tail_chars + line_chars < tail_budget {
            tail_lines.push((*line).to_string());
            tail_chars += line_chars + 1;
            claimed[idx] = true;
        } else {
            if tail_lines.is_empty() && tail_budget > 20 {
                tail_lines.push(take_tail_chars(line, tail_budget));
                tail_chars = tail_budget;
            }
            break;
        }
    }
    tail_lines.reverse();

    let kept_content_chars =
        control_block.chars().count() + error_chars + head_chars + tail_chars;
    let omitted_chars = total_chars.saturating_sub(kept_content_chars).max(1);
    let marker = if tool_name == "list_skills" {
        format!(
            "... [WebMCP Output Guard: {} chars omitted to protect browser context. Pass compact=true, query=\"...\", or scope=\"workspace|plugin|global\" to list_skills.] ...",
            format_thousands(omitted_chars)
        )
    } else {
        format!(
            "... [WebMCP Output Guard: {} chars omitted to protect browser context. Narrow 'path'/'start_line' or call with targeted slice/from_line.] ...",
            format_thousands(omitted_chars)
        )
    };

    let mut sections: Vec<String> = Vec::new();
    if !control_block.is_empty() {
        sections.push(control_block);
    }
    if !head_lines.is_empty() {
        sections.push(head_lines.join("\n"));
    }
    if !error_block.is_empty() {
        sections.push(error_block);
    }
    sections.push(marker);
    if !tail_lines.is_empty() {
        sections.push(tail_lines.join("\n"));
    }

    let assembled = sections.join("\n");
    if assembled.chars().count() <= max_chars {
        assembled
    } else {
        take_chars(&assembled, max_chars)
    }
}

fn mime_to_image_ext(mime_type: &str) -> &'static str {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

pub(crate) async fn apply_webmcp_output_guard(
    state: &AppState,
    source: &str,
    tool_name: &str,
    execution_mode: crate::config::WebMcpExecutionMode,
    mut out: ToolOutput,
) -> ToolOutput {
    if source != "WebMCP" {
        return out;
    }

    let (max_chars, allow_images) = {
        let cfg = state.config.read().await;
        (
            cfg.effective_webmcp_max_output_chars_for_mode(execution_mode),
            cfg.webmcp_allow_image_content,
        )
    };

    let mut total_tokens_saved = 0usize;

    // 1. Compress only `out.text` (never touch base64 image data or ResourceLink URIs).
    let orig_chars = out.text.chars().count();
    if orig_chars > max_chars {
        let compressed = compress_for_webmcp_budget(tool_name, &out.text, max_chars);
        let new_chars = compressed.chars().count();
        total_tokens_saved =
            total_tokens_saved.saturating_add(orig_chars.saturating_sub(new_chars) / 4);
        out.text = compressed;
    }

    // 2. Strip Image blocks on WebMCP when `webmcp_allow_image_content` is false,
    // caching decoded images to `<workspace>/.airlock/cache/img_<sha12>.<ext>`.
    if !allow_images && !out.extra_content.is_empty() {
        let has_images = out
            .extra_content
            .iter()
            .any(|b| matches!(b, ToolContentBlock::Image { .. }));
        if has_images {
            let cache_ws = resolve_workspace(state, None, None).await.ok();
            let mut kept_blocks = Vec::with_capacity(out.extra_content.len());
            let mut stripped_count = 0usize;
            let mut stripped_bytes = 0usize;
            let mut cached_rel_paths: Vec<String> = Vec::new();

            for block in out.extra_content.drain(..) {
                match block {
                    ToolContentBlock::Image {
                        data,
                        mime_type,
                        cached_path,
                        byte_len,
                    } => {
                        stripped_count += 1;
                        total_tokens_saved = total_tokens_saved.saturating_add(data.len() / 4);

                        if let Some(existing) = cached_path.filter(|s| !s.trim().is_empty()) {
                            stripped_bytes = stripped_bytes
                                .saturating_add(byte_len.max((data.len() * 3) / 4));
                            cached_rel_paths.push(existing);
                        } else if let Ok(decoded) = base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            data.trim(),
                        ) {
                            stripped_bytes = stripped_bytes.saturating_add(decoded.len());
                            if let Some(ref ws) = cache_ws {
                                let hash = sha256_hex(&decoded);
                                let sha12 = &hash[..12.min(hash.len())];
                                let ext = mime_to_image_ext(&mime_type);
                                let rel_path = format!(".airlock/cache/img_{sha12}.{ext}");
                                let cache_dir = ws.canon_root.join(".airlock").join("cache");
                                if std::fs::create_dir_all(&cache_dir).is_ok() {
                                    let full_path = cache_dir.join(format!("img_{sha12}.{ext}"));
                                    if std::fs::write(&full_path, &decoded).is_ok() {
                                        cached_rel_paths.push(rel_path);
                                    }
                                }
                            }
                        } else {
                            stripped_bytes = stripped_bytes
                                .saturating_add(byte_len.max((data.len() * 3) / 4));
                        }
                    }
                    other => kept_blocks.push(other),
                }
            }

            out.extra_content = kept_blocks;

            if stripped_count > 0 {
                let kb = stripped_bytes.div_ceil(1024);
                let hint = if !cached_rel_paths.is_empty() {
                    format!(
                        "[WebMCP Image Guard: stripped {stripped_count} image(s) (~{kb} KB) to protect browser context. Cached at: {}. Inspect the cached image file(s) locally or enable webmcp_allow_image_content.]",
                        cached_rel_paths.join(", ")
                    )
                } else {
                    format!(
                        "[WebMCP Image Guard: stripped {stripped_count} image(s) (~{kb} KB) to protect browser context. Mount a workspace to cache images under .airlock/cache/ or enable webmcp_allow_image_content.]"
                    )
                };
                if out.text.is_empty() {
                    out.text = hint;
                } else {
                    out.text.push('\n');
                    out.text.push_str(&hint);
                }
            }
        }
    }

    if total_tokens_saved > 0 {
        state.metrics.write().await.tokens_saved_total += total_tokens_saved;
        let mut logs = state.audit_logs.write().await;
        if let Some(entry) = logs
            .iter_mut()
            .rev()
            .take(8)
            .find(|e| e.source == source && e.tool_name == tool_name)
        {
            entry.tokens_saved = entry.tokens_saved.saturating_add(total_tokens_saved);
            state.snapshot_store.save_audit_entries(&logs);
        }
    }
    out
}

fn should_sync_webmcp_tool(
    effective_source: &str,
    tool_name: &str,
    args: &Value,
    out: &ToolOutput,
) -> Option<crate::handoff::HandoffTrigger> {
    if !crate::handoff::is_webmcp_source(effective_source) {
        return None;
    }
    if out.is_error {
        let blocked_or_invalid = out.text.starts_with("Diblokir oleh ")
            || out.text.starts_with("Akses ditolak")
            || out.text.starts_with("Command Policy")
            || out.text.starts_with("Argumen ")
            || out.text.starts_with("Format ")
            || out.text.starts_with("Tool tidak dikenal")
            || out.text.starts_with("Workspace ")
            || out.text.starts_with("Koneksi ini di-pin")
            || out.text.starts_with("Mode Plan-First");
        if blocked_or_invalid {
            return None;
        }
    }

    match tool_name {
        "surgical_edit" | "write_file_jailed" | "file_ops" => {
            if out.is_error {
                None
            } else {
                Some(crate::handoff::HandoffTrigger::ToolMutation(
                    tool_name.to_string(),
                ))
            }
        }
        "multi_surgical_edit" | "patch_and_verify" => {
            if !out.is_error
                || out.text.contains("PATCH DIFF")
                || out.text.contains("Applied atomic")
            {
                Some(crate::handoff::HandoffTrigger::ToolMutation(
                    tool_name.to_string(),
                ))
            } else {
                None
            }
        }
        "run_command_compressed" | "start_command_job" => Some(
            crate::handoff::HandoffTrigger::CommandFinished(tool_name.to_string()),
        ),
        "run_command" => {
            let act = schemas::normalized_arg_str(args, "action", "run");
            match act.as_str() {
                "run" | "start" => Some(crate::handoff::HandoffTrigger::CommandFinished(
                    tool_name.to_string(),
                )),
                "poll"
                    if !out.is_error
                        && (out.text.contains("STATUS: completed")
                            || out.text.contains("STATUS: failed")
                            || out.text.contains("STATUS: killed")
                            || out.text.contains("STATUS: timed_out")) =>
                {
                    Some(crate::handoff::HandoffTrigger::CommandFinished(
                        tool_name.to_string(),
                    ))
                }
                _ => None,
            }
        }
        "poll_command_job" => {
            if !out.is_error
                && (out.text.contains("STATUS: completed")
                    || out.text.contains("STATUS: failed")
                    || out.text.contains("STATUS: killed")
                    || out.text.contains("STATUS: timed_out"))
            {
                Some(crate::handoff::HandoffTrigger::CommandFinished(
                    tool_name.to_string(),
                ))
            } else {
                None
            }
        }
        "git_ops" => {
            let op = schemas::normalized_arg_str(args, "op", "");
            if !out.is_error && matches!(op.as_str(), "add" | "commit") {
                Some(crate::handoff::HandoffTrigger::ToolMutation(format!(
                    "git_{op}"
                )))
            } else {
                None
            }
        }
        "upsert_artifact" | "request_plan_approval" => {
            if out.is_error {
                None
            } else {
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("plan")
                    .to_string();
                Some(crate::handoff::HandoffTrigger::ArtifactUpdated(kind))
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_tool_core(
    state: &AppState,
    _state_arc: Option<std::sync::Arc<AppState>>,
    source: &str,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    session_id: Option<&str>,
    execution_mode: crate::config::WebMcpExecutionMode,
    tool_pack: Option<&str>,
) -> ToolOutput {
    let effective_source: &str = source;
    let is_webmcp_origin = crate::handoff::is_webmcp_source(effective_source);
    let track_harness = is_webmcp_origin
        || source == "WebMCP"
        || source == "Stdio"
        || matches!(
            execution_mode,
            crate::config::WebMcpExecutionMode::Accuracy
                | crate::config::WebMcpExecutionMode::Hardcore
        );
    let args_snapshot = if track_harness {
        Some(args.clone())
    } else {
        None
    };

    let mut out = execute_tool_core_inner(
        state,
        effective_source,
        session_id,
        tool_name,
        args,
        pinned_ws,
        execution_mode,
        tool_pack,
    )
    .await;

    if is_webmcp_origin {
        if let Some(ref args_ref) = args_snapshot {
            if let Some(trigger) =
                should_sync_webmcp_tool(effective_source, tool_name, args_ref, &out)
            {
                let mut req_ws = args_ref
                    .get("workspace")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                if req_ws.is_none()
                    && matches!(tool_name, "poll_command_job" | "run_command")
                {
                    if let Some(jid) = args_ref.get("job_id").and_then(|v| v.as_str()) {
                        req_ws = crate::jobs::get_job_workspace_alias(state, jid).await;
                    }
                }
                if let Ok(ws) =
                    resolve_workspace(state, req_ws.as_deref(), pinned_ws).await
                {
                    let _ = crate::handoff::sync_from_state(state, &ws, trigger, false).await;
                }
            }
        }
    }

    if source == "WebMCP"
        || source == "Stdio"
        || matches!(
            execution_mode,
            crate::config::WebMcpExecutionMode::Accuracy
                | crate::config::WebMcpExecutionMode::Hardcore
        )
    {
        if let Some(ref args_ref) = args_snapshot {
            let req_ws = args_ref.get("workspace").and_then(|v| v.as_str());
            let is_multi_ws = state
                .config
                .read()
                .await
                .workspaces
                .iter()
                .filter(|w| w.enabled)
                .count()
                > 1;
            let is_global_meta_without_ws = is_multi_ws
                && matches!(
                    tool_name,
                    "list_workspaces"
                        | "core_handoff_propose"
                        | "core_handoff_list"
                        | "discover_tools"
                        | "list_skills"
                        | "load_skill"
                        | "read_skill_resource"
                )
                && req_ws.map(str::trim).filter(|s| !s.is_empty()).is_none()
                && pinned_ws.map(str::trim).filter(|s| !s.is_empty()).is_none();
            let ws_opt = if is_global_meta_without_ws {
                None
            } else {
                resolve_workspace(state, req_ws, pinned_ws).await.ok()
            };
            state
                .webmcp_harness
                .after_tool_call_for_source(
                    state,
                    source,
                    session_id,
                    ws_opt.as_ref(),
                    tool_name,
                    args_ref,
                    execution_mode,
                    tool_pack,
                    &mut out,
                )
                .await;
        }
    }
    apply_webmcp_output_guard(state, source, tool_name, execution_mode, out).await
}

#[allow(clippy::too_many_arguments)]
async fn execute_tool_core_inner(
    state: &AppState,
    source: &str,
    session_id: Option<&str>,
    tool_name: &str,
    args: Value,
    pinned_ws: Option<&str>,
    execution_mode: crate::config::WebMcpExecutionMode,
    tool_pack: Option<&str>,
) -> ToolOutput {
    if !is_known_builtin_tool(tool_name) {
        let err = format!("Tool tidak dikenal: {tool_name}");
        record_tool_error(state, source, tool_name, &args, None, &err).await;
        return ToolOutput::error(err);
    }

    let is_ro = is_tool_read_only(tool_name, &args);

    if tool_name == "list_workspaces" {
        return match fs_tools::exec_list_workspaces(state, source, pinned_ws, tool_pack).await {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(state, source, tool_name, &args, None, &err).await;
                ToolOutput::error(err)
            }
        };
    }

    if tool_name == "core_handoff_propose" {
        return match crate::handoff_bus::exec_core_handoff_propose(state, source, tool_pack, &args)
            .await
        {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(state, source, tool_name, &args, None, &err).await;
                ToolOutput::error(err)
            }
        };
    }

    if tool_name == "core_handoff_list" {
        return match crate::handoff_bus::exec_core_handoff_list(state, tool_pack, &args).await {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(state, source, tool_name, &args, None, &err).await;
                ToolOutput::error(err)
            }
        };
    }

    if tool_name == "discover_tools" {
        return match exec_discover_tools(state, &args, tool_pack).await {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(state, source, tool_name, &args, None, &err).await;
                ToolOutput::error(err)
            }
        };
    }

    if matches!(
        tool_name,
        "list_skills" | "load_skill" | "read_skill_resource"
    ) {
        let pin_ws_opt = match pinned_ws.map(str::trim).filter(|s| !s.is_empty()) {
            Some(pin) => match resolve_workspace(state, None, Some(pin)).await {
                Ok(w) => Some(w),
                Err(err) => {
                    record_tool_error(state, source, tool_name, &args, None, &err).await;
                    return ToolOutput::error(err);
                }
            },
            None => None,
        };
        let gate_res = guardrail::enforce_guardrail_gate_for_workspace(
            state,
            source,
            tool_name,
            &args,
            true,
            pin_ws_opt.as_ref(),
        )
        .await;
        let result = match gate_res {
            Err(err) => Err(err),
            Ok(()) => match tool_name {
                "list_skills" => {
                    fs_tools::exec_list_skills(state, source, pinned_ws, &args, tool_pack).await
                }
                "load_skill" => {
                    fs_tools::exec_load_skill(state, source, pinned_ws, &args).await
                }
                "read_skill_resource" => {
                    fs_tools::exec_read_skill_resource(state, source, pinned_ws, &args).await
                }
                _ => unreachable!(),
            },
        };
        return match result {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(
                    state,
                    source,
                    tool_name,
                    &args,
                    pin_ws_opt.as_ref(),
                    &err,
                )
                .await;
                ToolOutput::error(err)
            }
        };
    }

    let unified_action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let is_unified_job_control =
        tool_name == "run_command" && matches!(unified_action.as_deref(), Some("poll" | "stop"));

    if tool_name == "poll_command_job"
        || tool_name == "stop_command_job"
        || is_unified_job_control
    {
        let pin_ws_opt = match pinned_ws.map(str::trim).filter(|s| !s.is_empty()) {
            Some(pin) => match resolve_workspace(state, None, Some(pin)).await {
                Ok(w) => Some(w),
                Err(err) => {
                    record_tool_error(state, source, tool_name, &args, None, &err).await;
                    return ToolOutput::error(err);
                }
            },
            None => None,
        };
        let gate_res = guardrail::enforce_guardrail_gate_with_run_status(
            state,
            source,
            tool_name,
            &args,
            is_ro,
            pin_ws_opt.as_ref(),
            None,
        )
        .await;
        let result = match gate_res {
            Err(err) => Err(err),
            Ok(()) => match tool_name {
                "poll_command_job" => {
                    tools_extra::exec_poll_command_job(state, source, &args, pinned_ws).await
                }
                "stop_command_job" => {
                    tools_extra::exec_stop_command_job(state, source, &args, pinned_ws).await
                }
                "run_command" if unified_action.as_deref() == Some("poll") => {
                    tools_extra::exec_poll_command_job(state, source, &args, pinned_ws).await
                }
                "run_command" => {
                    tools_extra::exec_stop_command_job(state, source, &args, pinned_ws).await
                }
                _ => unreachable!(),
            },
        };
        return match result {
            Ok(text) => ToolOutput::text(text),
            Err(err) => {
                record_tool_error(
                    state,
                    source,
                    tool_name,
                    &args,
                    pin_ws_opt.as_ref(),
                    &err,
                )
                .await;
                ToolOutput::error(err)
            }
        };
    }

    let req_ws = args.get("workspace").and_then(|v| v.as_str());
    let ws = match resolve_workspace(state, req_ws, pinned_ws).await {
        Ok(w) => w,
        Err(err) => {
            record_tool_error(state, source, tool_name, &args, None, &err).await;
            return ToolOutput::error(err);
        }
    };

    let result = match guardrail::enforce_guardrail_gate_with_run_status(
        state,
        source,
        tool_name,
        &args,
        is_ro,
        Some(&ws),
        None,
    )
    .await
    {
        Err(err) => Err(err),
        Ok(()) => {
            if let Err(err) = state
                .webmcp_harness
                .before_tool_call(
                    state,
                    source,
                    session_id,
                    Some(&ws),
                    tool_name,
                    &args,
                    execution_mode,
                    tool_pack,
                )
                .await
            {
                Err(err)
            } else {
                // Command tools and verify-capable edits manage locking narrowly or run async background jobs;
                // holding workspace_write_lock across 18s auto-promote waits would starve concurrent sessions into 32s timeouts.
                let _ws_write_guard = if !is_ro
                    && !matches!(
                        tool_name,
                        "upsert_artifact"
                            | "request_plan_approval"
                            | "run_command"
                            | "run_command_compressed"
                            | "start_command_job"
                            | "multi_surgical_edit"
                            | "patch_and_verify"
                            | "dap_debug"
                            | "pty_session"
                    )
                {
                    Some(
                        state
                            .workspace_write_lock(&ws.id)
                            .await
                            .lock_owned()
                            .await,
                    )
                } else {
                    None
                };
                match tool_name {
                    "project_overview" => {
                        fs_tools::exec_project_overview(state, source, &ws, &args).await
                    }
                    "smart_search" => fs_tools::exec_smart_search(state, source, &ws, &args).await,
                    "read_file_range" => {
                        fs_tools::exec_read_file_range(state, source, &ws, req_ws, pinned_ws, &args)
                            .await
                    }
                    "batch_inspect" => {
                        fs_tools::exec_batch_inspect_with_mode(
                            state,
                            source,
                            &ws,
                            req_ws,
                            pinned_ws,
                            &args,
                            execution_mode,
                        )
                        .await
                    }
                    "surgical_edit" => fs_tools::exec_surgical_edit(state, source, &ws, &args).await,
                    "multi_surgical_edit" => {
                        fs_tools::exec_multi_surgical_edit(state, source, &ws, &args).await
                    }
                    "patch_and_verify" => {
                        fs_tools::exec_patch_and_verify(state, source, &ws, &args).await
                    }
                    "run_command_compressed" => shell::exec_run_command(state, source, &ws, &args).await,
                    "run_command" => shell::exec_run_command_unified(state, source, &ws, &args).await,
                    "write_file_jailed" => fs_tools::exec_write_file(state, source, &ws, &args).await,
                    "find_files" => tools_extra::exec_find_files(state, source, &ws, &args).await,
                    "code_outline" => tools_extra::exec_code_outline(state, source, &ws, &args).await,
                    "read_symbol" => tools_extra::exec_read_symbol(state, source, &ws, &args).await,
                    "lsp_diagnostics" => {
                        crate::lsp_bridge::exec_lsp_diagnostics(state, source, &ws, &args).await
                    }
                    "lsp_definition" => {
                        crate::lsp_bridge::exec_lsp_definition(state, source, &ws, &args).await
                    }
                    "lsp_references" => {
                        crate::lsp_bridge::exec_lsp_references(state, source, &ws, &args).await
                    }
                    "lsp_hover" => crate::lsp_bridge::exec_lsp_hover(state, source, &ws, &args).await,
                    "lsp_query" => {
                        crate::lsp_bridge::exec_lsp_query(state, source, &ws, &args).await
                    }
                    "session_checkpoint" => {
                        crate::checkpoints::exec_session_checkpoint_with_mode(
                            state,
                            source,
                            &ws,
                            &args,
                            execution_mode,
                        )
                        .await
                    }
                    "memory_ops" => exec_memory_ops(state, &ws, &args).await,
                    "git_ops" => {
                        tools_extra::exec_git_ops_with_mode(state, source, &ws, &args, execution_mode)
                            .await
                    }
                    "file_ops" => tools_extra::exec_file_ops(state, source, &ws, &args).await,
                    "start_command_job" => {
                        tools_extra::exec_start_command_job(state, source, &ws, &args).await
                    }
                    "upsert_artifact" => {
                        fs_tools::exec_upsert_artifact(state, source, &ws, &args).await
                    }
                    "request_plan_approval" => {
                        fs_tools::exec_request_plan_approval(state, source, &ws, &args).await
                    }
                    "code_exec" => crate::code_mode::exec_code_exec(state, source, &ws, &args).await,
                    "dap_debug" => crate::dap_bridge::exec_dap_debug(state, source, &ws, &args).await,
                    "pty_session" => {
                        crate::pty_session::exec_pty_session(state, source, &ws, &args).await
                    }
                    other => Err(format!("Tool tidak dikenal: {other}")),
                }
            }
        }
    };

    match result {
        Ok(text) => {
            let structured = build_structured_content_for_tool(tool_name, &args, &text);
            let mut out = ToolOutput::text(text);
            if let Some(s) = structured {
                out = out.with_structured(s);
            }
            out
        }
        Err(err) => {
            record_tool_error(state, source, tool_name, &args, Some(&ws), &err).await;
            ToolOutput::error(err)
        }
    }
}

async fn exec_memory_ops(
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
            "Parameter 'op' wajib diisi untuk memory_ops (search | record | reinforce | deprecate | reflect | ledger_status | ledger_waive | query_traces | profile_get | profile_set)."
                .to_string()
        })?;

    let ws_id = ws.id.clone();
    let ws_alias = ws.alias.clone();
    let ws_root = ws.canon_root.clone();
    let args_cloned = args.clone();
    let tracker = state.verification_tracker.clone();

    tokio::task::spawn_blocking(move || -> Result<String, String> {
        match op.as_str() {
            "search" => {
                let query = args_cloned
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let limit = args_cloned
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(1, 20) as usize)
                    .unwrap_or(crate::memory_store::DEFAULT_RECALL_MAX_ITEMS);
                let max_chars = args_cloned
                    .get("max_chars")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(64, crate::memory_store::HARD_RECALL_MAX_CHARS as u64) as usize)
                    .unwrap_or(crate::memory_store::HARD_RECALL_MAX_CHARS);

                let store = crate::memory_store::MemoryStore::shared_default()?;
                if query.is_empty() {
                    let items: Vec<crate::memory_store::MemoryRecord> = store
                        .list_memories(Some(&ws_id), false)?
                        .into_iter()
                        .filter(|m| m.trust_level != "quarantined")
                        .take(limit)
                        .collect();
                    let payload = serde_json::json!({
                        "op": "search",
                        "workspace": ws_alias,
                        "query": "",
                        "count": items.len(),
                        "items": items,
                    });
                    return serde_json::to_string_pretty(&payload)
                        .map_err(|e| format!("Gagal serialisasi hasil memory_ops search: {e}"));
                }

                let recall = store.recall_memories(&ws_id, query, limit, max_chars)?;
                let payload = serde_json::json!({
                    "op": "search",
                    "workspace": ws_alias,
                    "query": query,
                    "count": recall.items.len(),
                    "total_chars": recall.total_chars,
                    "rendered": recall.rendered,
                    "items": recall.items,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops search: {e}"))
            }
            "record" => {
                let trigger_pattern = args_cloned
                    .get("trigger_pattern")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'trigger_pattern' wajib diisi untuk op='record'.".to_string()
                    })?
                    .to_string();
                let steps = args_cloned
                    .get("steps")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'steps' wajib diisi untuk op='record'.".to_string())?
                    .to_string();
                let lesson = args_cloned
                    .get("lesson")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'lesson' wajib diisi untuk op='record'.".to_string())?
                    .to_string();
                let outcome = args_cloned
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let covered_paths: Vec<String> = args_cloned
                    .get("covered_paths")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let saved = store.upsert_memory(crate::memory_store::MemoryRecord {
                    id: String::new(),
                    workspace_id: Some(ws_id),
                    tier: "recipe".to_string(),
                    trigger_pattern,
                    steps,
                    outcome,
                    lesson,
                    covered_paths,
                    code_hash: None,
                    strength: 1.0,
                    reuse_count: 0,
                    provenance: "agent_inferred".to_string(),
                    trust_level: "candidate".to_string(),
                    valid_from: String::new(),
                    valid_until: None,
                    supersedes_id: None,
                    last_used_at: String::new(),
                    created_at: String::new(),
                })?;
                let payload = serde_json::json!({
                    "op": "record",
                    "workspace": ws_alias,
                    "memory": saved,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops record: {e}"))
            }
            "reinforce" => {
                let id = args_cloned
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'id' wajib diisi untuk op='reinforce'.".to_string())?;
                let delta = args_cloned
                    .get("delta")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(crate::memory_store::REINFORCE_DEFAULT_DELTA);

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let updated = store.reinforce_memory(id, delta)?;
                let payload = serde_json::json!({
                    "op": "reinforce",
                    "workspace": ws_alias,
                    "memory": updated,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops reinforce: {e}"))
            }
            "deprecate" => {
                let id = args_cloned
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'id' wajib diisi untuk op='deprecate'.".to_string())?;

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let updated = store.deprecate_memory(id)?;
                let payload = serde_json::json!({
                    "op": "deprecate",
                    "workspace": ws_alias,
                    "memory": updated,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops deprecate: {e}"))
            }
            "reflect" => {
                let limit = args_cloned
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(1, 50) as usize)
                    .unwrap_or(20);
                let store = crate::memory_store::MemoryStore::shared_default()?;

                if let Some(raw_json) = args_cloned
                    .get("reflection_json")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let parsed =
                        crate::memory_store::parse_reflection_output(raw_json, Some(&ws_id))?;
                    let mut saved = Vec::with_capacity(parsed.len());
                    for mem in parsed {
                        saved.push(store.upsert_memory(mem)?);
                    }
                    let pending_eps = store.list_unconsolidated_episodes(&ws_id, limit)?;
                    let ep_ids: Vec<String> = pending_eps.into_iter().map(|e| e.id).collect();
                    let consolidated = store.mark_episodes_consolidated(&ep_ids)?;
                    let payload = serde_json::json!({
                        "op": "reflect",
                        "mode": "ingest",
                        "workspace": ws_alias,
                        "saved_count": saved.len(),
                        "consolidated_episodes": consolidated,
                        "memories": saved,
                    });
                    return serde_json::to_string_pretty(&payload)
                        .map_err(|e| format!("Gagal serialisasi hasil memory_ops reflect: {e}"));
                }

                let episodes = store.list_unconsolidated_episodes(&ws_id, limit)?;
                if episodes.is_empty() {
                    let payload = serde_json::json!({
                        "op": "reflect",
                        "mode": "prompt",
                        "workspace": ws_alias,
                        "episode_count": 0,
                        "message": "Tidak ada episode baru yang belum dikonsolidasi untuk workspace ini.",
                    });
                    return serde_json::to_string_pretty(&payload)
                        .map_err(|e| format!("Gagal serialisasi hasil memory_ops reflect: {e}"));
                }

                let prompt = crate::memory_store::build_reflection_prompt(&episodes);
                let payload = serde_json::json!({
                    "op": "reflect",
                    "mode": "prompt",
                    "workspace": ws_alias,
                    "episode_count": episodes.len(),
                    "tool_less_prompt": prompt,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops reflect: {e}"))
            }
            "ledger_status" => {
                let mut ledger = crate::verification_ledger::VerificationLedger::load_for_workspace(
                    &ws_root, &ws_id,
                )?;
                let newly_staled = ledger.refresh_stale_entries(&ws_root);
                let summary = ledger.summarize();
                let dirty_code_files = tracker.dirty_code_paths(&ws_root, &ws_id);
                let payload = serde_json::json!({
                    "op": "ledger_status",
                    "workspace": ws_alias,
                    "workspace_id": ws_id,
                    "newly_staled": newly_staled,
                    "dirty_code_files": dirty_code_files,
                    "summary": summary,
                    "entries": ledger.entries(),
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops ledger_status: {e}"))
            }
            "ledger_waive" => {
                let id = args_cloned
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Parameter 'id' wajib diisi untuk op='ledger_waive'.".to_string())?;
                let reason = args_cloned
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'reason' wajib diisi untuk op='ledger_waive'.".to_string()
                    })?;
                let covered_paths: Vec<String> = args_cloned
                    .get("covered_paths")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let entry =
                    tracker.waive_check_entry(&ws_root, &ws_id, id, reason, &covered_paths)?;
                let payload = serde_json::json!({
                    "op": "ledger_waive",
                    "workspace": ws_alias,
                    "waived_by": "hitl_user",
                    "entry": entry,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops ledger_waive: {e}"))
            }
            "query_traces" => {
                let limit = args_cloned
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(1, 200) as usize)
                    .unwrap_or(20);
                let status_filter = args_cloned
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let traces = store.query_traces(&ws_id, limit, status_filter)?;
                let payload = serde_json::json!({
                    "op": "query_traces",
                    "workspace": ws_alias,
                    "count": traces.len(),
                    "status_filter": status_filter,
                    "traces": traces,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops query_traces: {e}"))
            }
            "profile_get" => {
                let max_chars = args_cloned
                    .get("max_chars")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(64, 1200) as usize)
                    .unwrap_or(350);

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let compact = store.render_compact_profile(&ws_id, max_chars)?;
                let entries: Vec<crate::memory_store::MemoryRecord> = store
                    .list_memories(Some(&ws_id), false)?
                    .into_iter()
                    .filter(|m| m.tier == "profile" && m.trust_level != "quarantined")
                    .collect();
                let payload = serde_json::json!({
                    "op": "profile_get",
                    "workspace": ws_alias,
                    "compact": compact,
                    "count": entries.len(),
                    "entries": entries,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops profile_get: {e}"))
            }
            "profile_set" => {
                let key = args_cloned
                    .get("key")
                    .or_else(|| args_cloned.get("trigger_pattern"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'key' (atau 'trigger_pattern') wajib diisi untuk memory_ops op='profile_set'."
                            .to_string()
                    })?
                    .to_string();
                let value_raw = args_cloned
                    .get("value")
                    .or_else(|| args_cloned.get("lesson"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Parameter 'value' (atau 'lesson') wajib diisi untuk memory_ops op='profile_set'."
                            .to_string()
                    })?;
                let value: String = value_raw
                    .replace(['\r', '\n'], " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(80)
                    .collect();
                let scope = args_cloned
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "project".to_string());
                let target_ws_id = match scope.as_str() {
                    "global" => None,
                    "project" | "workspace" => Some(ws_id.clone()),
                    other => {
                        return Err(format!(
                            "Parameter 'scope' tidak valid: '{other}'. Gunakan: global | project"
                        ));
                    }
                };
                let provenance = args_cloned
                    .get("provenance")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "agent_inferred".to_string());
                let trust_level = match provenance.as_str() {
                    "user_rule" => "trusted".to_string(),
                    "agent_inferred" => "candidate".to_string(),
                    other => {
                        return Err(format!(
                            "Parameter 'provenance' tidak valid untuk profile_set: '{other}'. Gunakan: user_rule | agent_inferred"
                        ));
                    }
                };

                let store = crate::memory_store::MemoryStore::shared_default()?;
                let saved = store.upsert_memory(crate::memory_store::MemoryRecord {
                    id: String::new(),
                    workspace_id: target_ws_id,
                    tier: "profile".to_string(),
                    trigger_pattern: key,
                    steps: String::new(),
                    outcome: String::new(),
                    lesson: value,
                    covered_paths: Vec::new(),
                    code_hash: None,
                    strength: 1.0,
                    reuse_count: 0,
                    provenance,
                    trust_level,
                    valid_from: String::new(),
                    valid_until: None,
                    supersedes_id: None,
                    last_used_at: String::new(),
                    created_at: String::new(),
                })?;
                let payload = serde_json::json!({
                    "op": "profile_set",
                    "workspace": ws_alias,
                    "scope": scope,
                    "memory": saved,
                });
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("Gagal serialisasi hasil memory_ops profile_set: {e}"))
            }
            other => Err(format!(
                "Operasi memory_ops tidak dikenal: '{other}'. Gunakan: search | record | reinforce | deprecate | reflect | ledger_status | ledger_waive | query_traces | profile_get | profile_set"
            )),
        }
    })
    .await
    .map_err(|e| format!("Task memory_ops gagal dieksekusi: {e}"))?
}

async fn exec_discover_tools(
    state: &AppState,
    args: &Value,
    tool_pack: Option<&str>,
) -> Result<String, String> {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let scope = args
        .get("scope")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "all".to_string());
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(8)
        .clamp(1, 20) as usize;

    let tokens: Vec<String> = query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect();

    let pack_policy = crate::plugins::resolve_pack_policy(state, tool_pack).await;
    let mut catalog: Vec<(&'static str, Value)> = Vec::new();
    if scope == "all" || scope == "downstream" {
        let downstream_cfg: Vec<_> = state
            .resolved_downstream_mcps()
            .await
            .into_iter()
            .filter(|c| pack_policy.allows_downstream(c))
            .collect();
        for tool in state.mcp_hub.list_aggregated_tools(&downstream_cfg).await {
            catalog.push(("downstream", tool));
        }
    }
    if scope == "all" || scope == "builtin" {
        if let Value::Array(builtins) = schemas::mcp_tools_list() {
            for tool in builtins {
                let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if pack_policy.allows_builtin(name) {
                    catalog.push(("builtin", tool));
                }
            }
        }
    }

    let mut scored: Vec<(usize, String)> = Vec::new();
    for (src_kind, tool) in catalog {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let desc = tool
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let props_keys: Vec<String> = tool
            .get("inputSchema")
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object())
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let req_keys: Vec<String> = tool
            .get("inputSchema")
            .and_then(|s| s.get("required"))
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let score = if tokens.is_empty() {
            1
        } else {
            let name_l = name.to_ascii_lowercase();
            let desc_l = desc.to_ascii_lowercase();
            let props_l = props_keys.join(" ").to_ascii_lowercase();
            let mut s = 0usize;
            for tok in &tokens {
                if name_l.contains(tok) {
                    s += 4;
                }
                if props_l.contains(tok) {
                    s += 2;
                }
                if desc_l.contains(tok) {
                    s += 1;
                }
            }
            s
        };
        if score == 0 {
            continue;
        }

        let ro = tool
            .get("annotations")
            .and_then(|a| a.get("readOnlyHint"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let param_summary = props_keys
            .iter()
            .take(8)
            .map(|k| {
                if req_keys.iter().any(|r| r == k) {
                    format!("{k}*")
                } else {
                    k.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let short_desc: String = desc.chars().take(120).collect();
        let line = format!(
            "- `{name}` [{src_kind}{}] — {short_desc} | params: [{}]",
            if ro { ", read-only" } else { "" },
            param_summary
        );
        scored.push((score, line));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = scored.len();
    let shown: Vec<String> = scored
        .into_iter()
        .take(max_results)
        .map(|(_, line)| line)
        .collect();

    if shown.is_empty() {
        Ok(format!(
            "DISCOVER_TOOLS: query='{query}' scope='{scope}' (0 matches)."
        ))
    } else {
        Ok(format!(
            "DISCOVER_TOOLS: query='{query}' scope='{scope}' ({} shown of {total} match(es))\n{}",
            shown.len(),
            shown.join("\n")
        ))
    }
}

#[cfg(test)]
mod discover_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_discover_tools_finds_worktree_and_lsp_tools() {
        let dir = std::env::temp_dir().join("smart_mcp_discover_tools_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(dir.clone());

        let out = exec_discover_tools(
            &state,
            &json!({ "query": "worktree git", "scope": "builtin" }),
            None,
        )
        .await
        .unwrap();
        assert!(out.contains("`git_ops`"), "got:\n{out}");

        let out_lsp = exec_discover_tools(
            &state,
            &json!({ "query": "workspace_symbol", "scope": "builtin" }),
            None,
        )
        .await
        .unwrap();
        assert!(out_lsp.contains("`lsp_query`"), "got:\n{out_lsp}");

        let out_t3 = exec_discover_tools(
            &state,
            &json!({ "query": "code mode rhai dap debug pty", "scope": "builtin", "max_results": 10 }),
            Some("code"),
        )
        .await
        .unwrap();
        assert!(out_t3.contains("`code_exec`"), "got:\n{out_t3}");
        assert!(out_t3.contains("`dap_debug`"), "got:\n{out_t3}");
        assert!(out_t3.contains("`pty_session`"), "got:\n{out_t3}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_discover_tools_respects_pack_policy() {
        let dir = std::env::temp_dir().join("smart_mcp_discover_pack_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(dir.clone());

        {
            let mut cfg = state.config.write().await;
            cfg.downstream_mcps.push(crate::config::DownstreamMcpConfig {
                id: "srv-notebook".to_string(),
                name: "NotebookAir".to_string(),
                namespace: "notebook".to_string(),
                transport: "http".to_string(),
                url: "http://127.0.0.1:9".to_string(),
                bearer_token: String::new(),
                command: String::new(),
                args: Vec::new(),
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                plugin_id: None,
                pack_id: Some("notebook".to_string()),
                enabled: true,
                tools_include: Vec::new(),
                tools_exclude: Vec::new(),
                eager_tools: Vec::new(),
                idle_timeout_secs: 0,
                lazy: false,
            });
            cfg.downstream_mcps.push(crate::config::DownstreamMcpConfig {
                id: "srv-github".to_string(),
                name: "GitHub".to_string(),
                namespace: "github".to_string(),
                transport: "http".to_string(),
                url: "http://127.0.0.1:9".to_string(),
                bearer_token: String::new(),
                command: String::new(),
                args: Vec::new(),
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                plugin_id: None,
                pack_id: None,
                enabled: true,
                tools_include: Vec::new(),
                tools_exclude: Vec::new(),
                eager_tools: Vec::new(),
                idle_timeout_secs: 0,
                lazy: false,
            });
        }
        {
            let mut rt_map = state.mcp_hub.runtimes.write().await;
            let nb_rt = rt_map.entry("srv-notebook".to_string()).or_default();
            nb_rt.status = "connected".to_string();
            nb_rt.tools = vec![json!({ "name": "notebook_search", "description": "Search papers" })];

            let gh_rt = rt_map.entry("srv-github".to_string()).or_default();
            gh_rt.status = "connected".to_string();
            gh_rt.tools = vec![json!({ "name": "list_issues", "description": "List GitHub issues" })];
        }

        let nb_out = exec_discover_tools(
            &state,
            &json!({ "query": "", "scope": "all", "max_results": 20 }),
            Some("notebook"),
        )
        .await
        .unwrap();
        assert!(nb_out.contains("`notebook__notebook_search`"), "got:\n{nb_out}");
        assert!(nb_out.contains("`memory_ops`"), "got:\n{nb_out}");
        assert!(!nb_out.contains("`git_ops`"), "got:\n{nb_out}");
        assert!(!nb_out.contains("`lsp_query`"), "got:\n{nb_out}");
        assert!(!nb_out.contains("`github__list_issues`"), "got:\n{nb_out}");

        let code_out = exec_discover_tools(
            &state,
            &json!({ "query": "", "scope": "downstream", "max_results": 20 }),
            Some("code"),
        )
        .await
        .unwrap();
        assert!(code_out.contains("`github__list_issues`"), "got:\n{code_out}");
        assert!(!code_out.contains("`notebook__notebook_search`"), "got:\n{code_out}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
