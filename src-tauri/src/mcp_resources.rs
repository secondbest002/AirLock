use crate::jobs;
use crate::security::{compress_output, resolve_jailed_path};
use crate::state::AppState;
use crate::tools::{check_sensitive_guard_for_workspace, overview_text_for_resource};
use crate::workspace::{build_workspace_summaries, resolve_workspace, ResolvedWorkspace};
use serde_json::{json, Value};
use std::fs;

pub fn resources_list() -> Value {
    json!([
        {
            "uri": "workspace://list",
            "name": "Mounted Workspaces",
            "description": "JSON list of mounted enabled workspaces with aliases and guardrail settings.",
            "mimeType": "application/json"
        },
        {
            "uri": "workspace://overview",
            "name": "Workspace Overview",
            "description": "Jailed directory tree and git working tree status for the active workspace.",
            "mimeType": "text/plain"
        },
        {
            "uri": "workspace://repo-map",
            "name": "Workspace Repo Map",
            "description": "Bounded .gitignore-aware repository map with exported symbols and pre-flight token estimates.",
            "mimeType": "text/plain"
        },
        {
            "uri": "workspace://git/diff",
            "name": "Git Working Tree Diff",
            "description": "Compressed git status and unstaged working tree diff.",
            "mimeType": "text/plain"
        },
        {
            "uri": "workspace://audit/recent",
            "name": "Recent Audit Trail",
            "description": "Last 30 tool executions and rollback metadata from the current hub.",
            "mimeType": "application/json"
        },
        {
            "uri": "workspace://jobs/active",
            "name": "Background Command Jobs",
            "description": "Current and recent async background jobs managed by the hub.",
            "mimeType": "application/json"
        },
        {
            "uri": "airlock://workspace/checkpoint",
            "name": "Session Checkpoint",
            "description": "Latest persistent server-side session checkpoint and live git drift for the active workspace.",
            "mimeType": "text/plain"
        },
        {
            "uri": "airlock://workspace/handoff",
            "name": "Workspace Handoff Summary",
            "description": "Concise WebMCP-to-Antigravity handoff summary (.airlock/HANDOFF.md or live read-only preview).",
            "mimeType": "text/markdown"
        },
        {
            "uri": "airlock://instructions",
            "name": "Global & Workspace Rules",
            "description": "Combined global GEMINI.md/CLAUDE.md/AGENTS.md and active workspace rules.",
            "mimeType": "text/markdown"
        },
        {
            "uri": "airlock://memory/relevant",
            "name": "Relevant Procedural Memory",
            "description": "Top-K active procedural memories for the active workspace with provenance tags (<= 600 chars).",
            "mimeType": "text/plain"
        },
        {
            "uri": "airlock://profile",
            "name": "Owner & Project Profile",
            "description": "Compact owner and active workspace preference profile (<= 350 chars).",
            "mimeType": "text/plain"
        },
        {
            "uri": "airlock://verification/ledger",
            "name": "Verification Ledger Status",
            "description": "JSON verification ledger status and entries for the active workspace.",
            "mimeType": "application/json"
        },
        {
            "uri": "airlock://traces/recent",
            "name": "Recent Tool Trace Spans",
            "description": "Latest 20 compact SQL trace spans from MemoryStore for the active workspace.",
            "mimeType": "application/json"
        }
    ])
}

pub fn resource_templates_list() -> Value {
    json!([
        {
            "uriTemplate": "workspace://file/{rel_path}",
            "name": "Jailed Workspace File",
            "description": "Reads a UTF-8 file strictly inside the active jailed workspace (enforces Sensitive File Guard).",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "workspace://{alias}/overview",
            "name": "Mounted Workspace Overview",
            "description": "Jailed directory tree for a specific mounted workspace @alias.",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "workspace://{alias}/repo-map",
            "name": "Mounted Workspace Repo Map",
            "description": "Bounded .gitignore-aware repository map with exported symbols and token estimates for @alias.",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "workspace://{alias}/git/diff",
            "name": "Mounted Workspace Git Diff",
            "description": "Unstaged git diff for a specific mounted workspace @alias.",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "workspace://{alias}/file/{rel_path}",
            "name": "Mounted Workspace File",
            "description": "Reads a UTF-8 file inside a specific mounted workspace @alias (enforces Sensitive File Guard).",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "workspace://{alias}/instructions",
            "name": "Mounted Workspace Rules",
            "description": "Combined global and @alias workspace rules (GEMINI.md/CLAUDE.md/AGENTS.md).",
            "mimeType": "text/markdown"
        },
        {
            "uriTemplate": "workspace://{alias}/handoff",
            "name": "Mounted Workspace Handoff Summary",
            "description": "WebMCP-to-Antigravity handoff summary for a specific mounted workspace @alias.",
            "mimeType": "text/markdown"
        },
        {
            "uriTemplate": "skill://{name}",
            "name": "Agent Skill Instructions (SKILL.md)",
            "description": "Reads the full SKILL.md instructions for an enabled skill.",
            "mimeType": "text/markdown"
        },
        {
            "uriTemplate": "skill://{name}/{rel_path}",
            "name": "Agent Skill Reference Resource",
            "description": "Reads a jailed reference or asset file inside an enabled skill folder.",
            "mimeType": "text/plain"
        }
    ])
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

async fn read_ws_git_diff(ws: &ResolvedWorkspace) -> Result<String, String> {
    let (code, stdout, stderr) =
        crate::process_util::run_git_command_bounded(&ws.canon_root, &["diff"], true, 8)
            .await?;
    let (compressed, _) = compress_output(&stdout, &stderr, 120);
    Ok(format!("EXIT CODE: {code}\n{compressed}"))
}

async fn read_ws_file(
    state: &AppState,
    ws: &ResolvedWorkspace,
    raw_rel: &str,
) -> Result<String, String> {
    let rel = percent_decode(raw_rel);
    let target = resolve_jailed_path(&ws.canon_root, &rel)?;
    check_sensitive_guard_for_workspace(state, ws, &target, &rel).await?;
    let meta = fs::metadata(&target)
        .map_err(|e| format!("Gagal membaca metadata '{rel}': {e}"))?;
    if meta.len() > 512_000 {
        return Err(format!(
            "File '{rel}' melebihi batas 512 KB untuk resource read. Gunakan read_file_range."
        ));
    }
    fs::read_to_string(&target).map_err(|e| format!("Gagal membaca file '{rel}': {e}"))
}

#[allow(dead_code)]
pub async fn read_resource(state: &AppState, uri: &str) -> Result<Value, String> {
    read_resource_with_context(state, uri, None).await
}

pub async fn read_resource_with_context(
    state: &AppState,
    uri: &str,
    pinned_ws: Option<&str>,
) -> Result<Value, String> {
    let trimmed = uri.trim();
    match trimmed {
        "workspace://list" => {
            let text = if let Some(pin) = pinned_ws.map(str::trim).filter(|s| !s.is_empty()) {
                let ws = resolve_workspace(state, None, Some(pin)).await?;
                serde_json::to_string_pretty(&json!([{
                    "id": ws.id,
                    "alias": ws.alias,
                    "path": ws.clean_path,
                    "is_default": true,
                    "effective_guardrail": ws.effective_guardrail,
                    "pinned_connection": true
                }]))
                .unwrap_or_else(|_| "[]".to_string())
            } else {
                let (raw, cfg_def) = {
                    let cfg = state.config.read().await;
                    (cfg.workspaces.clone(), cfg.default_workspace_id.clone())
                };
                let state_def = state.default_workspace_id.read().await.clone();
                let def_id = if !state_def.is_empty() {
                    state_def
                } else {
                    cfg_def.unwrap_or_default()
                };
                let global_guard = state.guardrail_mode.read().await.clone();
                let enabled: Vec<_> = build_workspace_summaries(&raw, &def_id, &global_guard)
                    .into_iter()
                    .filter(|w| w.enabled)
                    .collect();
                serde_json::to_string_pretty(&enabled).unwrap_or_else(|_| "[]".to_string())
            };
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "application/json",
                    "text": text
                }]
            }))
        }
        "workspace://overview" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let text = overview_text_for_resource(&ws.canon_root).await?;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": text
                }]
            }))
        }
        "workspace://repo-map" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let root = ws.canon_root.clone();
            let report = tokio::task::spawn_blocking(move || {
                crate::repo_map::build_repo_map(
                    &root,
                    crate::repo_map::DEFAULT_REPO_MAP_MAX_TOKENS,
                )
            })
            .await
            .map_err(|e| format!("Gagal membuat repo-map: {e}"))??;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": report.rendered
                }]
            }))
        }
        "workspace://git/diff" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let text = read_ws_git_diff(&ws).await?;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": text
                }]
            }))
        }
        "workspace://audit/recent" => {
            let logs = state.audit_logs.read().await;
            let start = logs.len().saturating_sub(30);
            let text = serde_json::to_string_pretty(&logs[start..])
                .unwrap_or_else(|_| "[]".to_string());
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "application/json",
                    "text": text
                }]
            }))
        }
        "workspace://jobs/active" => {
            let mut jobs_list = jobs::list_jobs(state).await;
            if let Some(pin) = pinned_ws.map(str::trim).filter(|s| !s.is_empty()) {
                let ws = resolve_workspace(state, None, Some(pin)).await?;
                jobs_list.retain(|j| {
                    j.workspace_alias
                        .as_deref()
                        .map(|a| a.eq_ignore_ascii_case(&ws.alias))
                        .unwrap_or(false)
                });
            }
            let text = serde_json::to_string_pretty(&jobs_list)
                .unwrap_or_else(|_| "[]".to_string());
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "application/json",
                    "text": text
                }]
            }))
        }
        "airlock://workspace/checkpoint" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let text = match crate::checkpoints::format_checkpoint_with_drift(state, &ws).await? {
                Some(txt) => txt,
                None => format!(
                    "Belum ada session_checkpoint tersimpan untuk @{}. Panggil session_checkpoint(op=\"save\", goal=...) untuk membuatnya.",
                    ws.alias
                ),
            };
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": text
                }]
            }))
        }
        "airlock://workspace/handoff" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let text = crate::handoff::render_handoff_preview_readonly(state, &ws).await;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/markdown",
                    "text": text
                }]
            }))
        }
        "airlock://instructions" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let text = crate::workspace::load_combined_rules_snippet(
                state.data_dir.as_deref(),
                &ws.canon_root,
            )
            .unwrap_or_else(|| {
                format!(
                    "Belum ada file rules global atau workspace (`GEMINI.md`, `CLAUDE.md`, `AGENTS.md`) untuk @{}.",
                    ws.alias
                )
            });
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/markdown",
                    "text": text
                }]
            }))
        }
        "airlock://memory/relevant" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let ws_id = ws.id.clone();
            let ws_alias = ws.alias.clone();
            let text = tokio::task::spawn_blocking(move || -> String {
                let Ok(store) = crate::memory_store::MemoryStore::open_default() else {
                    return format!("Belum ada memori prosedural aktif untuk @{ws_alias}.");
                };
                let Ok(memories) = store.list_memories(Some(&ws_id), false) else {
                    return format!("Belum ada memori prosedural aktif untuk @{ws_alias}.");
                };

                let mut rendered = String::new();
                for (count, mem) in memories
                    .into_iter()
                    .filter(|m| m.trust_level != "quarantined" && m.tier != "profile")
                    .take(crate::memory_store::DEFAULT_RECALL_MAX_ITEMS)
                    .enumerate()
                {
                    let tag = if mem.provenance == "verified_run" || mem.trust_level == "trusted" {
                        "[VERIFIED_MEMORY]"
                    } else {
                        "[CANDIDATE_MEMORY]"
                    };
                    let trigger = mem
                        .trigger_pattern
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let lesson = mem
                        .lesson
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let raw_line = format!("{tag} {trigger} => {lesson}");
                    let sep_len = if rendered.is_empty() { 0 } else { 1 };
                    let used = rendered.chars().count();
                    if used + sep_len >= crate::memory_store::HARD_RECALL_MAX_CHARS {
                        break;
                    }
                    let remaining = crate::memory_store::HARD_RECALL_MAX_CHARS - used - sep_len;
                    let line = if raw_line.chars().count() <= remaining {
                        raw_line
                    } else if count == 0 || remaining >= 48 {
                        let cut = remaining.saturating_sub(3);
                        let prefix: String = raw_line.chars().take(cut).collect();
                        format!("{prefix}...")
                    } else {
                        break;
                    };
                    if sep_len > 0 {
                        rendered.push('\n');
                    }
                    rendered.push_str(&line);
                }

                if rendered.is_empty() {
                    format!("Belum ada memori prosedural aktif untuk @{ws_alias}.")
                } else {
                    rendered
                }
            })
            .await
            .map_err(|e| format!("Gagal membaca resource memori: {e}"))?;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": text
                }]
            }))
        }
        "airlock://profile" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let ws_id = ws.id.clone();
            let ws_alias = ws.alias.clone();
            let db_path = state
                .data_dir
                .as_ref()
                .map(|d| d.join("memory.db"))
                .unwrap_or_else(crate::memory_store::MemoryStore::default_db_path);
            let text = tokio::task::spawn_blocking(move || -> String {
                if !db_path.is_file() {
                    return format!("Belum ada profil owner atau project aktif untuk @{ws_alias}.");
                }
                let Ok(store) = crate::memory_store::MemoryStore::open(&db_path) else {
                    return format!("Belum ada profil owner atau project aktif untuk @{ws_alias}.");
                };
                match store.render_compact_profile(
                    &ws_id,
                    crate::memory_store::HARD_PROFILE_MAX_CHARS,
                ) {
                    Ok(Some(compact)) => compact,
                    _ => format!("Belum ada profil owner atau project aktif untuk @{ws_alias}."),
                }
            })
            .await
            .map_err(|e| format!("Gagal membaca resource profil: {e}"))?;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "text/plain",
                    "text": text
                }]
            }))
        }
        "airlock://verification/ledger" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let ws_root = ws.canon_root.clone();
            let ws_id = ws.id.clone();
            let ws_alias = ws.alias.clone();
            let text = tokio::task::spawn_blocking(move || -> Result<String, String> {
                let mut ledger =
                    crate::verification_ledger::VerificationLedger::load_for_workspace(
                        &ws_root, &ws_id,
                    )?;
                let newly_staled = ledger.refresh_stale_entries(&ws_root);
                let summary = ledger.summarize();
                serde_json::to_string_pretty(&json!({
                    "workspace": ws_alias,
                    "workspace_id": ws_id,
                    "newly_staled": newly_staled,
                    "summary": summary,
                    "entries": ledger.entries(),
                }))
                .map_err(|e| format!("Gagal serialisasi verification ledger: {e}"))
            })
            .await
            .map_err(|e| format!("Gagal membaca resource verification ledger: {e}"))??;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "application/json",
                    "text": text
                }]
            }))
        }
        "airlock://traces/recent" => {
            let ws = resolve_workspace(state, None, pinned_ws).await?;
            let ws_id = ws.id.clone();
            let ws_alias = ws.alias.clone();
            let text = tokio::task::spawn_blocking(move || -> Result<String, String> {
                let traces = match crate::memory_store::MemoryStore::open_default() {
                    Ok(store) => store.query_traces(&ws_id, 20, None)?,
                    Err(_) => Vec::new(),
                };
                serde_json::to_string_pretty(&json!({
                    "workspace": ws_alias,
                    "workspace_id": ws_id,
                    "count": traces.len(),
                    "traces": traces,
                }))
                .map_err(|e| format!("Gagal serialisasi recent traces: {e}"))
            })
            .await
            .map_err(|e| format!("Gagal membaca resource recent traces: {e}"))??;
            Ok(json!({
                "contents": [{
                    "uri": trimmed,
                    "mimeType": "application/json",
                    "text": text
                }]
            }))
        }
        other => {
            if let Some(raw_rel) = other.strip_prefix("workspace://file/") {
                let ws = resolve_workspace(state, None, pinned_ws).await?;
                let text = read_ws_file(state, &ws, raw_rel).await?;
                Ok(json!({
                    "contents": [{
                        "uri": other,
                        "mimeType": "text/plain",
                        "text": text
                    }]
                }))
            } else if let Some(after_scheme) = other.strip_prefix("workspace://") {
                let Some((raw_alias, rest)) = after_scheme.split_once('/') else {
                    return Err(format!("Resource URI tidak dikenal: {other}"));
                };
                if raw_alias.is_empty() || matches!(raw_alias, "audit" | "jobs" | "file") {
                    return Err(format!("Resource URI tidak dikenal: {other}"));
                }
                let ws = resolve_workspace(state, Some(raw_alias), pinned_ws).await?;
                if rest == "overview" {
                    let text = overview_text_for_resource(&ws.canon_root).await?;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }))
                } else if rest == "repo-map" {
                    let root = ws.canon_root.clone();
                    let report = tokio::task::spawn_blocking(move || {
                        crate::repo_map::build_repo_map(
                            &root,
                            crate::repo_map::DEFAULT_REPO_MAP_MAX_TOKENS,
                        )
                    })
                    .await
                    .map_err(|e| format!("Gagal membuat repo-map: {e}"))??;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/plain",
                            "text": report.rendered
                        }]
                    }))
                } else if rest == "git/diff" {
                    let text = read_ws_git_diff(&ws).await?;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }))
                } else if rest == "handoff" {
                    let text = crate::handoff::render_handoff_preview_readonly(state, &ws).await;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/markdown",
                            "text": text
                        }]
                    }))
                } else if rest == "instructions" {
                    let text = crate::workspace::load_combined_rules_snippet(
                        state.data_dir.as_deref(),
                        &ws.canon_root,
                    )
                    .unwrap_or_else(|| {
                        format!(
                            "Belum ada file rules global atau workspace (`GEMINI.md`, `CLAUDE.md`, `AGENTS.md`) untuk @{}.",
                            ws.alias
                        )
                    });
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/markdown",
                            "text": text
                        }]
                    }))
                } else if let Some(raw_rel) = rest.strip_prefix("file/") {
                    let text = read_ws_file(state, &ws, raw_rel).await?;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }))
                } else {
                    Err(format!("Resource URI tidak dikenal: {other}"))
                }
            } else if let Some(after_skill) = other.strip_prefix("skill://") {
                let (raw_name, rel_opt) = match after_skill.split_once('/') {
                    Some((n, r)) if !r.trim().is_empty() => (n.trim(), Some(r.trim())),
                    Some((n, _)) => (n.trim(), None),
                    None => (after_skill.trim(), None),
                };
                if raw_name.is_empty() {
                    return Err(format!("Resource URI skill tidak valid: {other}"));
                }
                let skills = state.skills_for_context(pinned_ws).await;
                let skill = skills
                    .into_iter()
                    .find(|s| {
                        s.summary.enabled
                            && s.summary.parse_error.is_none()
                            && s.summary.name.eq_ignore_ascii_case(raw_name)
                    })
                    .ok_or_else(|| format!("Skill '{raw_name}' tidak ditemukan atau nonaktif."))?;

                if let Some(raw_rel) = rel_opt {
                    let rel = percent_decode(raw_rel);
                    let text = crate::skills::read_skill_resource_file(&skill, &rel)?;
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }))
                } else {
                    Ok(json!({
                        "contents": [{
                            "uri": other,
                            "mimeType": "text/markdown",
                            "text": skill.raw_md
                        }]
                    }))
                }
            } else {
                Err(format!("Resource URI tidak dikenal: {other}"))
            }
        }
    }
}

pub fn prompts_list() -> Value {
    json!([
        {
            "name": "code_review",
            "description": "Review uncommitted git changes or a specific area using token-efficient MCP tools.",
            "arguments": [
                { "name": "focus", "description": "Optional subfolder or focus area", "required": false }
            ]
        },
        {
            "name": "debug_error",
            "description": "Investigate a build/runtime failure systematically using smart_search, code_outline, and read_file_range.",
            "arguments": [
                { "name": "error_message", "description": "Error output or symptom", "required": true },
                { "name": "file_hint", "description": "Optional suspected file", "required": false }
            ]
        },
        {
            "name": "architecture_overview",
            "description": "Map the workspace structure, entry points, and module boundaries with minimal tokens.",
            "arguments": []
        },
        {
            "name": "safe_refactor",
            "description": "Plan and apply a surgical, verified refactor with rollback safety.",
            "arguments": [
                { "name": "target", "description": "Target file or module", "required": true },
                { "name": "goal", "description": "Desired refactoring goal", "required": true }
            ]
        }
    ])
}

pub async fn prompts_list_for_context(state: &AppState, pinned_ws: Option<&str>) -> Value {
    let mut items = prompts_list().as_array().cloned().unwrap_or_default();
    let skills = state.skills_for_context(pinned_ws).await;
    for s in skills {
        if !s.summary.enabled || s.summary.parse_error.is_some() {
            continue;
        }
        let manual_tag = if s.summary.disable_model_invocation {
            "[manual] "
        } else {
            ""
        };
        items.push(json!({
            "name": format!("skill:{}", s.summary.name),
            "description": format!("[{}] {manual_tag}{}", s.summary.source_label, s.summary.description),
            "arguments": [
                { "name": "task", "description": "Optional task or target for this skill", "required": false }
            ]
        }));
    }
    Value::Array(items)
}

#[allow(dead_code)]
pub async fn get_prompt(state: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    get_prompt_with_context(state, name, args, None).await
}

pub async fn get_prompt_with_context(
    state: &AppState,
    name: &str,
    args: &Value,
    pinned_ws: Option<&str>,
) -> Result<Value, String> {
    if let Some(skill_name) = name.strip_prefix("skill:").map(str::trim).filter(|s| !s.is_empty()) {
        let skills = state.skills_for_context(pinned_ws).await;
        let skill = skills
            .into_iter()
            .find(|s| {
                s.summary.enabled
                    && s.summary.parse_error.is_none()
                    && s.summary.name.eq_ignore_ascii_case(skill_name)
            })
            .ok_or_else(|| format!("Prompt skill '{skill_name}' tidak ditemukan atau nonaktif."))?;
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resources_hint = if skill.summary.resource_files.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nAvailable skill resources (load with `read_skill_resource(name=\"{}\", path=...)`):\n{}",
                skill.summary.name,
                skill
                    .summary
                    .resource_files
                    .iter()
                    .take(25)
                    .map(|r| format!("- {r}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        let task_prefix = task
            .map(|t| format!("Task: {t}\n\n"))
            .unwrap_or_default();
        let text = format!(
            "{task_prefix}Apply Agent Skill `{}` [{}]:\n\n{}{}",
            skill.summary.name, skill.summary.source_label, skill.body_md, resources_hint
        );
        return Ok(json!({
            "description": skill.summary.description,
            "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
        }));
    }

    let raw_root = state.workspace_root.read().await.display().to_string();
    let workspace = raw_root.strip_prefix(r"\\?\").unwrap_or(&raw_root).to_string();

    match name {
        "code_review" => {
            let focus = args
                .get("focus")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("entire working tree");
            let text = format!(
                "Review recent code changes in workspace `{workspace}` (focus: {focus}). \
                Start with `git_ops(op=\"status\")` and `git_ops(op=\"diff\")`. \
                Use `code_outline` and `read_file_range` only on touched sections, and report concrete bugs, security risks, and missing tests."
            );
            Ok(json!({
                "description": "Token-efficient code review workflow",
                "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
            }))
        }
        "debug_error" => {
            let err_msg = args
                .get("error_message")
                .and_then(|v| v.as_str())
                .unwrap_or("(no error message provided)");
            let hint = args
                .get("file_hint")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let hint_part = if hint.trim().is_empty() {
                String::new()
            } else {
                format!(" Suspect file hint: `{hint}`.")
            };
            let text = format!(
                "Debug the following issue in `{workspace}`:{hint_part}\n```\n{err_msg}\n```\n\
                Use `smart_search` and `code_outline` before reading slices via `read_file_range`. \
                Apply minimal fixes with `surgical_edit` or `patch_and_verify` (or `start_command_job` + `poll_command_job` for long test suites)."
            );
            Ok(json!({
                "description": "Systematic error debugging workflow",
                "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
            }))
        }
        "architecture_overview" => {
            let text = format!(
                "Explore `{workspace}` with minimal token usage: call `project_overview` and `find_files`, \
                then inspect key entry points with `code_outline` before slicing with `read_file_range`. \
                Summarize the architecture, data flow, and main dependencies."
            );
            Ok(json!({
                "description": "Minimal-token architecture mapping",
                "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
            }))
        }
        "safe_refactor" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or("(unspecified target)");
            let goal = args
                .get("goal")
                .and_then(|v| v.as_str())
                .unwrap_or("(unspecified goal)");
            let text = format!(
                "Refactor `{target}` in `{workspace}` with goal: {goal}. \
                First inspect symbol layout using `code_outline`, read needed ranges via `read_file_range`, \
                apply incremental edits with `surgical_edit` or `patch_and_verify`, and verify all tests pass."
            );
            Ok(json!({
                "description": "Safe verified refactor workflow",
                "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
            }))
        }
        other => Err(format!("Prompt tidak dikenal: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{normalize_clean_path, WorkspaceProfile};

    #[tokio::test]
    async fn test_aliased_resource_uris() {
        let base = std::env::temp_dir().join("smart_mcp_aliased_resources_test");
        let _ = fs::remove_dir_all(&base);
        let dir_api = base.join("api");
        let dir_web = base.join("web");
        fs::create_dir_all(&dir_api).unwrap();
        fs::create_dir_all(&dir_web).unwrap();
        fs::write(dir_api.join("api_entry.rs"), "// api entry\n").unwrap();
        fs::write(dir_web.join("web_entry.ts"), "export const ui = true;\n").unwrap();
        fs::write(dir_web.join(".env"), "SECRET=123\n").unwrap();

        let (_, clean_api) = normalize_clean_path(&dir_api).unwrap();
        let (_, clean_web) = normalize_clean_path(&dir_web).unwrap();

        let state = AppState::new(dir_api.clone());
        {
            let mut cfg = state.config.write().await;
            cfg.workspaces = vec![
                WorkspaceProfile {
                    id: "ws-api".to_string(),
                    alias: "api".to_string(),
                    path: clean_api,
                    enabled: true,
                    guardrail_override: None,
                    allow_sensitive_override: None,
                    extra_sensitive_patterns: vec![],
                    pinned: false,
                },
                WorkspaceProfile {
                    id: "ws-web".to_string(),
                    alias: "web".to_string(),
                    path: clean_web,
                    enabled: true,
                    guardrail_override: None,
                    allow_sensitive_override: None,
                    extra_sensitive_patterns: vec![],
                    pinned: false,
                },
            ];
            cfg.default_workspace_id = Some("ws-api".to_string());
        }
        state.sync_default_workspace_root().await;

        // 1. workspace://list lists both workspaces
        let list_val = read_resource_with_context(&state, "workspace://list", None)
            .await
            .unwrap();
        let list_txt = list_val["contents"][0]["text"].as_str().unwrap();
        assert!(list_txt.contains("\"alias\": \"api\""));
        assert!(list_txt.contains("\"alias\": \"web\""));

        // 2. Aliased overview, repo-map & file read work for @web even when default is @api
        let ov_web = read_resource_with_context(&state, "workspace://web/overview", None)
            .await
            .unwrap();
        assert!(ov_web["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("web_entry.ts"));

        let map_default = read_resource_with_context(&state, "workspace://repo-map", None)
            .await
            .unwrap();
        assert!(map_default["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("api_entry.rs"));

        let map_web = read_resource_with_context(&state, "workspace://web/repo-map", None)
            .await
            .unwrap();
        assert!(map_web["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("web_entry.ts"));

        let file_web =
            read_resource_with_context(&state, "workspace://web/file/web_entry.ts", None)
                .await
                .unwrap();
        assert!(file_web["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("export const ui"));

        // 3. Sensitive guard enforced on aliased file URI
        let env_err = read_resource_with_context(&state, "workspace://web/file/.env", None)
            .await
            .unwrap_err();
        assert!(env_err.contains("Sensitive File Guard"));

        // 4. Connection pinning isolates workspace://list and rejects cross-workspace URIs
        let pin_list = read_resource_with_context(&state, "workspace://list", Some("web"))
            .await
            .unwrap();
        let pin_list_txt = pin_list["contents"][0]["text"].as_str().unwrap();
        assert!(pin_list_txt.contains("\"alias\": \"web\""));
        assert!(!pin_list_txt.contains("\"alias\": \"api\""));

        let cross_err =
            read_resource_with_context(&state, "workspace://api/file/api_entry.rs", Some("web"))
                .await
                .unwrap_err();
        assert!(cross_err.contains("ditolak"));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_instructions_resource_and_dynamic_skill_prompts() {
        let base = std::env::temp_dir().join("smart_mcp_instructions_and_prompts_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("hub_data");
        let ws_dir = base.join("ws");
        fs::create_dir_all(data_dir.join("skills/demo-skill")).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        fs::write(
            data_dir.join("GEMINI.md"),
            "Always run `list_skills` before specialized tasks.",
        )
        .unwrap();
        fs::write(ws_dir.join("CLAUDE.md"), "Keep edits minimal and verified.").unwrap();
        fs::write(
            data_dir.join("skills/demo-skill/SKILL.md"),
            "---\nname: demo-skill\ndescription: Demo prompt workflow\n---\nStep 1: Audit.\nStep 2: Patch.",
        )
        .unwrap();

        let state = AppState::new_persistent(
            ws_dir.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let instr = read_resource_with_context(&state, "airlock://instructions", None)
            .await
            .unwrap();
        let instr_txt = instr["contents"][0]["text"].as_str().unwrap();
        assert!(instr_txt.contains("list_skills"));
        assert!(instr_txt.contains("Keep edits minimal"));

        let prm = prompts_list_for_context(&state, None).await;
        let arr = prm.as_array().unwrap();
        assert_eq!(arr.len(), 8);
        assert!(arr.iter().any(|p| p["name"] == "skill:demo-skill"));
        assert!(arr
            .iter()
            .any(|p| p["name"] == "skill:airlock-blueprint-workflow"));
        assert!(arr
            .iter()
            .any(|p| p["name"] == "skill:airlock-task-workflow"));
        assert!(arr
            .iter()
            .any(|p| p["name"] == "skill:airlock-unified-workflow"));

        let loaded = get_prompt_with_context(
            &state,
            "skill:demo-skill",
            &json!({"task": "Check login module"}),
            None,
        )
        .await
        .unwrap();
        let loaded_txt = loaded["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(loaded_txt.contains("Check login module"));
        assert!(loaded_txt.contains("Step 1: Audit."));

        let _ = fs::remove_dir_all(&base);
    }
}
