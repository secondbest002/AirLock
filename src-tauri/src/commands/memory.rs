use crate::memory_store::{MemoryRecord, MemoryStore};
use crate::security::resolve_jailed_path;
use crate::state::AppState;
use crate::verification_ledger::{VerificationEntry, VerificationLedger};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tauri::State;

const MAX_SKILL_SLUG_LEN: usize = 48;

fn build_promoted_skill_slug(trigger_pattern: &str, fallback_id: &str) -> String {
    let raw = if trigger_pattern.trim().is_empty() {
        fallback_id
    } else {
        trigger_pattern
    };
    let mut slug = String::new();
    let mut prev_dash = false;

    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= MAX_SKILL_SLUG_LEN {
            break;
        }
    }

    let trimmed = slug.trim_matches('-').to_string();
    if !trimmed.is_empty() {
        return trimmed;
    }

    let fallback: String = fallback_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .map(|c| c.to_ascii_lowercase())
        .take(MAX_SKILL_SLUG_LEN)
        .collect();
    if !fallback.is_empty() {
        fallback
    } else {
        "memory".to_string()
    }
}

fn sanitize_yaml_scalar(raw: &str, max_chars: usize) -> String {
    let single_line = raw
        .replace('\r', " ")
        .replace('\n', " ")
        .replace('"', "'");
    let collapsed = single_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

fn render_promoted_skill_markdown(skill_name: &str, memory: &MemoryRecord) -> String {
    let description_src = if !memory.lesson.trim().is_empty() {
        memory.lesson.as_str()
    } else if !memory.trigger_pattern.trim().is_empty() {
        memory.trigger_pattern.as_str()
    } else {
        "Promoted procedural memory skill"
    };
    let description = sanitize_yaml_scalar(description_src, 160);

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("name: {skill_name}\n"));
    md.push_str(&format!("description: \"{description}\"\n"));
    md.push_str("---\n\n");
    md.push_str(&format!("# {skill_name}\n\n"));
    md.push_str(&format!(
        "> Promoted from procedural memory `{}` (tier: `{}`, provenance: `{}`, trust: `{}`).\n\n",
        memory.id, memory.tier, memory.provenance, memory.trust_level
    ));
    md.push_str("## Trigger\n\n");
    md.push_str(memory.trigger_pattern.trim());
    md.push_str("\n\n## Steps\n\n");
    md.push_str(memory.steps.trim());
    md.push_str("\n\n## Expected Outcome\n\n");
    md.push_str(memory.outcome.trim());
    md.push_str("\n\n## Lesson\n\n");
    md.push_str(memory.lesson.trim());
    md.push('\n');

    if !memory.covered_paths.is_empty() {
        md.push_str("\n## Covered Paths\n\n");
        for path in &memory.covered_paths {
            md.push_str(&format!("- `{path}`\n"));
        }
    }

    md
}

fn promote_memory_to_skill_in_workspace(
    workspace_root: &Path,
    memory: &MemoryRecord,
) -> Result<String, String> {
    let slug = build_promoted_skill_slug(&memory.trigger_pattern, &memory.id);
    let skill_name = format!("promoted-{slug}");
    let rel_path = format!(".airlock/skills/{skill_name}/SKILL.md");

    let jailed_path = resolve_jailed_path(workspace_root, &rel_path)?;
    if let Some(parent) = jailed_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Gagal membuat direktori skill '{}': {e}",
                parent.display()
            )
        })?;
    }

    // Re-verify jailed path after directory creation to guard against symlink races.
    let verified_path = resolve_jailed_path(workspace_root, &rel_path)?;
    let content = render_promoted_skill_markdown(&skill_name, memory);
    fs::write(&verified_path, content).map_err(|e| {
        format!(
            "Gagal menulis skill '{}': {e}",
            verified_path.display()
        )
    })?;

    Ok(rel_path)
}

#[tauri::command]
pub async fn verification_ledger_list(
    state: State<'_, Arc<AppState>>,
    workspace_id: Option<String>,
) -> Result<Vec<VerificationEntry>, String> {
    let requested = workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ws = crate::workspace::resolve_workspace(&state, requested, None).await?;
    let root = ws.canon_root;
    let ws_id = ws.id;

    tokio::task::spawn_blocking(move || {
        let mut ledger = VerificationLedger::load_for_workspace(&root, &ws_id)?;
        let _ = ledger.refresh_stale_entries(&root);
        Ok(ledger.entries().values().cloned().collect())
    })
    .await
    .map_err(|e| format!("Task verification_ledger_list gagal: {e}"))?
}

#[tauri::command]
pub async fn memory_list(
    state: State<'_, Arc<AppState>>,
    workspace_id: Option<String>,
    include_inactive: Option<bool>,
) -> Result<Vec<MemoryRecord>, String> {
    let resolved_ws_id = match workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(req) => match crate::workspace::resolve_workspace(&state, Some(req), None).await {
            Ok(ws) => Some(ws.id),
            Err(_) => Some(req.to_string()),
        },
        None => None,
    };
    let include_all = include_inactive.unwrap_or(false);

    tokio::task::spawn_blocking(move || {
        let store = MemoryStore::open_default()?;
        store.list_memories(resolved_ws_id.as_deref(), include_all)
    })
    .await
    .map_err(|e| format!("Task memory_list gagal: {e}"))?
}

#[tauri::command]
pub async fn memory_set_trust(
    _state: State<'_, Arc<AppState>>,
    id: String,
    trust_level: String,
) -> Result<MemoryRecord, String> {
    let trimmed_id = id.trim().to_string();
    if trimmed_id.is_empty() {
        return Err("Memory id tidak boleh kosong.".to_string());
    }

    tokio::task::spawn_blocking(move || {
        let store = MemoryStore::open_default()?;
        store.set_trust_level(&trimmed_id, &trust_level)
    })
    .await
    .map_err(|e| format!("Task memory_set_trust gagal: {e}"))?
}

#[tauri::command]
pub async fn memory_promote_to_skill(
    state: State<'_, Arc<AppState>>,
    id: String,
    workspace_id: Option<String>,
) -> Result<String, String> {
    let trimmed_id = id.trim().to_string();
    if trimmed_id.is_empty() {
        return Err("Memory id tidak boleh kosong.".to_string());
    }

    let memory = tokio::task::spawn_blocking(move || {
        let store = MemoryStore::open_default()?;
        store
            .get_memory(&trimmed_id)?
            .ok_or_else(|| format!("Memory '{}' tidak ditemukan.", trimmed_id))
    })
    .await
    .map_err(|e| format!("Task memory_promote_to_skill gagal: {e}"))??;

    let requested_ws = workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            memory
                .workspace_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let ws = crate::workspace::resolve_workspace(&state, requested_ws, None).await?;
    if ws.effective_guardrail == "read_only" {
        return Err(format!(
            "Workspace '@{}' dalam mode read_only; tidak dapat mempromosikan skill ke disk.",
            ws.alias
        ));
    }

    let root = ws.canon_root;
    tokio::task::spawn_blocking(move || promote_memory_to_skill_in_workspace(&root, &memory))
        .await
        .map_err(|e| format!("Task memory_promote_to_skill write gagal: {e}"))?
}

#[tauri::command]
pub async fn memory_deprecate(
    _state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<MemoryRecord, String> {
    let trimmed_id = id.trim().to_string();
    if trimmed_id.is_empty() {
        return Err("Memory id tidak boleh kosong.".to_string());
    }

    tokio::task::spawn_blocking(move || {
        let store = MemoryStore::open_default()?;
        store.deprecate_memory(&trimmed_id)
    })
    .await
    .map_err(|e| format!("Task memory_deprecate gagal: {e}"))?
}

#[tauri::command]
pub async fn memory_delete(
    _state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<bool, String> {
    let trimmed_id = id.trim().to_string();
    if trimmed_id.is_empty() {
        return Err("Memory id tidak boleh kosong.".to_string());
    }

    tokio::task::spawn_blocking(move || {
        let store = MemoryStore::open_default()?;
        store.delete_memory(&trimmed_id)
    })
    .await
    .map_err(|e| format!("Task memory_delete gagal: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_memory() -> MemoryRecord {
        MemoryRecord {
            id: "mem-abc123".to_string(),
            workspace_id: Some("ws-1".to_string()),
            tier: "recipe".to_string(),
            trigger_pattern: "Fix cargo test --headless feature gate!".to_string(),
            steps: "1. Gate tauri imports behind #[cfg(feature = \"desktop\")].".to_string(),
            outcome: "Headless build passes cleanly.".to_string(),
            lesson: "Always keep core modules independent of desktop feature.".to_string(),
            covered_paths: vec!["src-tauri/src/jobs.rs".to_string()],
            code_hash: None,
            strength: 2.5,
            reuse_count: 2,
            provenance: "verified_run".to_string(),
            trust_level: "trusted".to_string(),
            valid_from: "2026-12-05T00:00:00Z".to_string(),
            valid_until: None,
            supersedes_id: None,
            last_used_at: "2026-12-05T00:00:00Z".to_string(),
            created_at: "2026-12-05T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn test_build_promoted_skill_slug_sanitizes_traversal_and_punctuation() {
        assert_eq!(
            build_promoted_skill_slug("../../etc/passwd && Fix Cargo!", "mem-1"),
            "etc-passwd-fix-cargo"
        );
        assert_eq!(build_promoted_skill_slug("   !!!   ", "mem-fallback"), "mem-fallback");
    }

    #[test]
    fn test_promote_memory_to_skill_writes_jailed_skill_md() {
        let temp_dir = std::env::temp_dir().join("airlock_promote_memory_skill_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let mem = sample_memory();
        let rel = promote_memory_to_skill_in_workspace(&temp_dir, &mem).unwrap();
        assert_eq!(
            rel,
            ".airlock/skills/promoted-fix-cargo-test-headless-feature-gate/SKILL.md"
        );

        let full_path = temp_dir.join(&rel);
        let content = fs::read_to_string(&full_path).unwrap();
        assert!(content.contains("name: promoted-fix-cargo-test-headless-feature-gate"));
        assert!(content.contains("description: \"Always keep core modules independent of desktop feature.\""));
        assert!(content.contains("## Trigger"));
        assert!(content.contains("src-tauri/src/jobs.rs"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
