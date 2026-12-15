use super::guardrail::sha256_hex;
use crate::security::resolve_jailed_path;
use crate::state::AppState;
use std::fs;
use std::path::PathBuf;

async fn resolve_entry_root(
    state: &AppState,
    entry_ws_root: Option<String>,
    entry_ws_id: Option<String>,
) -> Result<PathBuf, String> {
    if let Some(raw_root) = entry_ws_root {
        let trimmed = raw_root.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if !candidate.exists() || !candidate.is_dir() {
                return Err(format!(
                    "Folder workspace asal '{trimmed}' tidak lagi tersedia di disk; revert dibatalkan demi keamanan."
                ));
            }
            return std::fs::canonicalize(&candidate)
                .map_err(|e| format!("Gagal memverifikasi folder workspace asal '{trimmed}': {e}"));
        }
    }

    if let Some(ws_id) = entry_ws_id {
        let trimmed_id = ws_id.trim();
        if !trimmed_id.is_empty() {
            let prof_path = {
                let cfg = state.config.read().await;
                cfg.workspaces
                    .iter()
                    .find(|w| w.id == trimmed_id)
                    .map(|w| w.path.clone())
            };
            let Some(raw_path) = prof_path else {
                return Err(format!(
                    "Workspace asal '{trimmed_id}' sudah dihapus dari registry; revert dibatalkan."
                ));
            };
            let candidate = PathBuf::from(&raw_path);
            if !candidate.exists() || !candidate.is_dir() {
                return Err(format!(
                    "Folder workspace asal '{raw_path}' tidak lagi tersedia di disk; revert dibatalkan."
                ));
            }
            return std::fs::canonicalize(&candidate)
                .map_err(|e| format!("Gagal memverifikasi folder workspace asal '{raw_path}': {e}"));
        }
    }

    Ok(state.workspace_root.read().await.clone())
}

async fn maybe_sync_handoff_after_revert(
    state: &AppState,
    ws_id: Option<&str>,
    ws_alias: Option<&str>,
    ws_root: Option<&str>,
    is_webmcp: bool,
) {
    if !is_webmcp {
        return;
    }
    let req = ws_id.or(ws_alias);
    let resolved = if let Some(key) = req.filter(|s| !s.trim().is_empty()) {
        crate::workspace::resolve_workspace(state, Some(key), None)
            .await
            .ok()
    } else if let Some(raw_root) = ws_root.filter(|s| !s.trim().is_empty()) {
        let current_default = state.workspace_root.read().await.clone();
        let clean_def = crate::workspace::clean_path_string(&current_default);
        if crate::workspace::paths_equal(raw_root, &clean_def) {
            crate::workspace::resolve_workspace(state, None, None).await.ok()
        } else {
            None
        }
    } else {
        crate::workspace::resolve_workspace(state, None, None).await.ok()
    };

    if let Some(ws) = resolved {
        if crate::handoff::workspace_has_handoff(&ws) {
            let _ = crate::handoff::sync_from_state(
                state,
                &ws,
                crate::handoff::HandoffTrigger::AuditReverted,
                false,
            )
            .await;
        }
    }
}

pub async fn revert_audit_entry(
    state: &AppState,
    audit_id: &str,
    force: bool,
) -> Result<String, String> {
    revert_audit_entry_inner(state, audit_id, force, true).await
}

enum PreparedRevert {
    MoveBack {
        target: PathBuf,
        orig_target: PathBuf,
        rel_path: String,
        orig_rel: String,
        force: bool,
    },
    RestoreFile {
        target: PathBuf,
        rel_path: String,
        orig_content: String,
    },
    RemoveNewFile {
        target: PathBuf,
        rel_path: String,
    },
    Noop {
        rel_path: String,
    },
}

impl PreparedRevert {
    fn rel_path(&self) -> &str {
        match self {
            PreparedRevert::MoveBack { rel_path, .. }
            | PreparedRevert::RestoreFile { rel_path, .. }
            | PreparedRevert::RemoveNewFile { rel_path, .. }
            | PreparedRevert::Noop { rel_path } => rel_path,
        }
    }

    fn mutated_paths(&self) -> Vec<String> {
        match self {
            PreparedRevert::MoveBack {
                rel_path, orig_rel, ..
            } => vec![rel_path.clone(), orig_rel.clone()],
            PreparedRevert::RestoreFile { rel_path, .. }
            | PreparedRevert::RemoveNewFile { rel_path, .. } => vec![rel_path.clone()],
            PreparedRevert::Noop { .. } => Vec::new(),
        }
    }
}

fn prepare_revert_entry(
    state: &AppState,
    entry: &crate::state::AuditEntry,
    root: &std::path::Path,
    force: bool,
    simulated_files: &mut std::collections::HashMap<PathBuf, Option<Vec<u8>>>,
) -> Result<PreparedRevert, String> {
    if !entry.can_revert {
        return Err("Entri ini tidak mendukung rollback.".to_string());
    }
    if entry.reverted {
        return Err("Perubahan ini sudah pernah di-revert.".to_string());
    }

    let rel_path = entry
        .target_path
        .as_deref()
        .ok_or("Target path tidak ditemukan.")?;
    let target = resolve_jailed_path(root, rel_path)?;

    let effective_bytes = |path: &PathBuf,
                           sim: &std::collections::HashMap<PathBuf, Option<Vec<u8>>>|
     -> Result<Option<Vec<u8>>, String> {
        if let Some(sim_entry) = sim.get(path) {
            return Ok(sim_entry.clone());
        }
        if path.exists() {
            fs::read(path)
                .map(Some)
                .map_err(|e| format!("Gagal memverifikasi hash file '{}': {e}", path.display()))
        } else {
            Ok(None)
        }
    };

    let target_state = effective_bytes(&target, simulated_files)?;

    if !force {
        if let Some(expected_hash) = entry.post_edit_hash.as_deref() {
            if let Some(current_bytes) = target_state.as_ref() {
                let current_hash = sha256_hex(current_bytes);
                if current_hash != expected_hash {
                    return Err(format!(
                        "CONFLICT: File '{rel_path}' telah berubah sejak entri audit ini ({}). Gunakan Force Revert jika yakin ingin menimpa perubahan terbaru.",
                        entry.timestamp
                    ));
                }
            } else {
                return Err(format!(
                    "CONFLICT: File '{rel_path}' telah dihapus secara eksternal sejak entri audit ini ({}). Gunakan Force Revert untuk memulihkan versi sebelumnya.",
                    entry.timestamp
                ));
            }
        } else if entry.tool_name == "file_ops"
            && entry.move_from_path.is_none()
            && target_state.is_some()
        {
            return Err(format!(
                "CONFLICT: File '{rel_path}' telah dibuat ulang setelah dihapus pada ({}). Gunakan Force Revert jika ingin menimpa.",
                entry.timestamp
            ));
        }
    }

    if let Some(orig_rel) = entry.move_from_path.as_deref() {
        let orig_target = resolve_jailed_path(root, orig_rel)?;
        if target_state.is_none() {
            return Err(format!("File '{rel_path}' tidak ditemukan untuk dipindahkan kembali."));
        }
        let orig_exists = effective_bytes(&orig_target, simulated_files)?.is_some();
        if orig_exists && !force {
            return Err(format!(
                "CONFLICT: Lokasi asal '{orig_rel}' sudah ditempati file lain. Gunakan Force Revert untuk menimpa."
            ));
        }
        simulated_files.insert(orig_target.clone(), target_state);
        simulated_files.insert(target.clone(), None);
        Ok(PreparedRevert::MoveBack {
            target,
            orig_target,
            rel_path: rel_path.to_string(),
            orig_rel: orig_rel.to_string(),
            force,
        })
    } else if entry.file_existed_before {
        let orig = entry
            .original_content
            .clone()
            .or_else(|| {
                entry
                    .original_blob_hash
                    .as_deref()
                    .and_then(|h| state.snapshot_store.load_blob(h))
            })
            .ok_or("Snapshot konten asli tidak tersedia.")?;
        simulated_files.insert(target.clone(), Some(orig.as_bytes().to_vec()));
        Ok(PreparedRevert::RestoreFile {
            target,
            rel_path: rel_path.to_string(),
            orig_content: orig,
        })
    } else if target_state.is_some() {
        simulated_files.insert(target.clone(), None);
        Ok(PreparedRevert::RemoveNewFile {
            target,
            rel_path: rel_path.to_string(),
        })
    } else {
        Ok(PreparedRevert::Noop {
            rel_path: rel_path.to_string(),
        })
    }
}

fn apply_prepared_revert(prep: &PreparedRevert) -> Result<(), String> {
    match prep {
        PreparedRevert::MoveBack {
            target,
            orig_target,
            rel_path,
            orig_rel,
            force,
        } => {
            if let Some(parent) = orig_target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Gagal membuat direktori asal '{orig_rel}': {e}"))?;
            }
            if orig_target.exists() && *force {
                let _ = fs::remove_file(orig_target);
            }
            fs::rename(target, orig_target)
                .map_err(|e| format!("Gagal mengembalikan '{rel_path}' ke '{orig_rel}': {e}"))
        }
        PreparedRevert::RestoreFile {
            target,
            rel_path,
            orig_content,
        } => {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Gagal membuat direktori '{rel_path}': {e}"))?;
            }
            fs::write(target, orig_content)
                .map_err(|e| format!("Gagal memulihkan '{rel_path}': {e}"))
        }
        PreparedRevert::RemoveNewFile { target, rel_path } => fs::remove_file(target)
            .map_err(|e| format!("Gagal menghapus file baru '{rel_path}': {e}")),
        PreparedRevert::Noop { .. } => Ok(()),
    }
}

async fn revert_audit_entry_inner(
    state: &AppState,
    audit_id: &str,
    force: bool,
    sync_handoff: bool,
) -> Result<String, String> {
    let (entry_ws_root, entry_ws_id, entry_ws_alias, entry_source, entry_tool_name) = {
        let logs = state.audit_logs.read().await;
        let entry = logs
            .iter()
            .find(|e| e.id == audit_id)
            .ok_or_else(|| format!("Entri audit '{audit_id}' tidak ditemukan."))?;
        if !entry.can_revert {
            return Err("Entri ini tidak mendukung rollback.".to_string());
        }
        if entry.reverted {
            return Err("Perubahan ini sudah pernah di-revert.".to_string());
        }
        (
            entry.workspace_root.clone(),
            entry.workspace_id.clone(),
            entry.workspace_alias.clone(),
            entry.source.clone(),
            entry.tool_name.clone(),
        )
    };

    if entry_tool_name == "cross_pack_handoff" {
        return crate::handoff_bus::revert_cross_pack_handoff_by_audit(state, audit_id).await;
    }

    let root = resolve_entry_root(state, entry_ws_root.clone(), entry_ws_id.clone()).await?;
    let mut logs = state.audit_logs.write().await;

    let entry = logs
        .iter_mut()
        .find(|e| e.id == audit_id)
        .ok_or_else(|| format!("Entri audit '{audit_id}' tidak ditemukan."))?;

    let mut simulated_files = std::collections::HashMap::new();
    let prepared = prepare_revert_entry(state, entry, &root, force, &mut simulated_files)?;
    apply_prepared_revert(&prepared)?;
    let msg = format!("Berhasil revert perubahan pada {}.", prepared.rel_path());
    let mutated_paths = prepared.mutated_paths();

    entry.reverted = true;
    state.snapshot_store.save_audit_entries(&logs);
    drop(logs);
    if !mutated_paths.is_empty() {
        let ws_id = match entry_ws_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => {
                let def = state.default_workspace_id.read().await.clone();
                if def.trim().is_empty() {
                    "default".to_string()
                } else {
                    def
                }
            }
        };
        state
            .verification_tracker
            .record_mutated_paths(&root, &ws_id, &mutated_paths);
        state.webmcp_harness.reset_breaker_for_workspace(&ws_id);
    }
    state.emit_dashboard().await;

    if sync_handoff {
        maybe_sync_handoff_after_revert(
            state,
            entry_ws_id.as_deref(),
            entry_ws_alias.as_deref(),
            entry_ws_root.as_deref(),
            crate::handoff::is_webmcp_source(&entry_source),
        )
        .await;
    }
    Ok(msg)
}

pub async fn revert_audit_group(
    state: &AppState,
    group_id: &str,
    force: bool,
) -> Result<String, String> {
    let (targets, sync_meta) = {
        let logs = state.audit_logs.read().await;
        let matching: Vec<&crate::state::AuditEntry> = logs
            .iter()
            .rev()
            .filter(|e| {
                e.group_id.as_deref() == Some(group_id) && e.can_revert && !e.reverted
            })
            .collect();
        let has_webmcp = matching
            .iter()
            .any(|e| crate::handoff::is_webmcp_source(&e.source));
        let meta = matching.first().map(|e| {
            (
                has_webmcp,
                e.workspace_id.clone(),
                e.workspace_alias.clone(),
                e.workspace_root.clone(),
            )
        });
        let targets: Vec<(String, Option<String>, Option<String>)> = matching
            .into_iter()
            .map(|e| (e.id.clone(), e.workspace_root.clone(), e.workspace_id.clone()))
            .collect();
        (targets, meta)
    };

    if targets.is_empty() {
        return Err(format!(
            "Tidak ada perubahan yang dapat di-revert untuk grup '{group_id}'."
        ));
    }

    // Resolve all entry workspace roots before acquiring the write lock.
    let mut resolved_roots: Vec<(String, PathBuf, Option<String>)> = Vec::with_capacity(targets.len());
    for (id, ws_root, ws_id) in targets {
        let root = resolve_entry_root(state, ws_root, ws_id.clone()).await?;
        resolved_roots.push((id, root, ws_id));
    }

    let count = resolved_roots.len();
    let mut mutated_batches: Vec<(PathBuf, Option<String>, Vec<String>)> = Vec::with_capacity(count);
    {
        let mut logs = state.audit_logs.write().await;

        // Phase 1 (Pre-flight): validate EVERY entry in the group before mutating disk or state,
        // simulating reverse-chronological file transitions for multi-edit entries on the same file.
        let mut simulated_files = std::collections::HashMap::new();
        let mut prepared_batch: Vec<(String, PathBuf, Option<String>, PreparedRevert)> =
            Vec::with_capacity(count);
        for (id, root, ws_id) in &resolved_roots {
            let entry = logs
                .iter()
                .find(|e| e.id == *id)
                .ok_or_else(|| format!("Entri audit '{id}' tidak ditemukan."))?;
            let prep = prepare_revert_entry(state, entry, root, force, &mut simulated_files)?;
            prepared_batch.push((id.clone(), root.clone(), ws_id.clone(), prep));
        }

        // Phase 2 (Apply): all entries validated cleanly; apply disk changes and mark reverted.
        for (id, root, ws_id, prep) in &prepared_batch {
            apply_prepared_revert(prep)?;
            let paths = prep.mutated_paths();
            if !paths.is_empty() {
                mutated_batches.push((root.clone(), ws_id.clone(), paths));
            }
            if let Some(entry) = logs.iter_mut().find(|e| e.id == *id) {
                entry.reverted = true;
            }
        }
        state.snapshot_store.save_audit_entries(&logs);
    }

    if !mutated_batches.is_empty() {
        let fallback_ws_id = {
            let def = state.default_workspace_id.read().await.clone();
            if def.trim().is_empty() {
                "default".to_string()
            } else {
                def
            }
        };
        for (root, ws_id_opt, paths) in mutated_batches {
            let ws_id = ws_id_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback_ws_id);
            state
                .verification_tracker
                .record_mutated_paths(&root, ws_id, &paths);
            state.webmcp_harness.reset_breaker_for_workspace(ws_id);
        }
    }

    state.emit_dashboard().await;

    if let Some((is_webmcp, ws_id, ws_alias, ws_root)) = sync_meta {
        maybe_sync_handoff_after_revert(
            state,
            ws_id.as_deref(),
            ws_alias.as_deref(),
            ws_root.as_deref(),
            is_webmcp,
        )
        .await;
    }

    Ok(format!(
        "Berhasil revert {count} perubahan pada grup '{group_id}'."
    ))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RestorePointDiff {
    pub restore_point: crate::snapshots::RestorePoint,
    pub affected_files: Vec<String>,
    pub unified_diff: String,
}

fn entry_belongs_to_restore_point(
    entry: &crate::state::AuditEntry,
    point: &crate::snapshots::RestorePoint,
) -> bool {
    if let Some(eid) = entry.workspace_id.as_deref() {
        if eid == point.workspace_id {
            return true;
        }
    }
    if let Some(eroot) = entry.workspace_root.as_deref() {
        if crate::workspace::paths_equal(eroot, &point.workspace_root) {
            return true;
        }
    }
    entry.workspace_id.is_none() && entry.workspace_root.is_none()
}

fn entries_after_watermark<'a>(
    logs: &'a [crate::state::AuditEntry],
    point: &crate::snapshots::RestorePoint,
) -> Vec<&'a crate::state::AuditEntry> {
    let start_idx = match point.audit_watermark_id.as_deref() {
        Some(wm_id) => logs
            .iter()
            .position(|e| e.id == wm_id)
            .map(|i| i + 1)
            .unwrap_or(0),
        None => 0,
    };
    logs[start_idx..]
        .iter()
        .filter(|e| e.can_revert && !e.reverted && entry_belongs_to_restore_point(e, point))
        .collect()
}

pub async fn create_restore_point(
    state: &AppState,
    name: &str,
    workspace: Option<&str>,
) -> Result<crate::snapshots::RestorePoint, String> {
    let clean_name: String = name.trim().chars().take(64).collect();
    if clean_name.is_empty() {
        return Err("Nama restore point tidak boleh kosong.".to_string());
    }
    let ws = crate::workspace::resolve_workspace(state, workspace, None).await?;
    let watermark_id = state.audit_logs.read().await.last().map(|e| e.id.clone());
    let token = AppState::generate_token();
    let point = crate::snapshots::RestorePoint {
        id: format!("rp-{}", &token[..10]),
        name: clean_name,
        workspace_id: ws.id,
        workspace_alias: ws.alias,
        workspace_root: ws.clean_path,
        created_at: AppState::now_timestamp(),
        audit_watermark_id: watermark_id,
    };

    let mut all = state.snapshot_store.load_restore_points();
    all.push(point.clone());
    state.snapshot_store.save_restore_points(&all);
    Ok(point)
}

pub async fn list_restore_points(
    state: &AppState,
    workspace: Option<&str>,
) -> Vec<crate::snapshots::RestorePoint> {
    let mut all = state.snapshot_store.load_restore_points();
    if let Some(ws_req) = workspace.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(ws) = crate::workspace::resolve_workspace(state, Some(ws_req), None).await {
            all.retain(|p| p.workspace_id == ws.id || p.workspace_alias == ws.alias);
        }
    }
    all.reverse();
    all
}

pub async fn get_restore_point_diff(
    state: &AppState,
    point_id: &str,
) -> Result<RestorePointDiff, String> {
    let point = state
        .snapshot_store
        .load_restore_points()
        .into_iter()
        .find(|p| p.id == point_id)
        .ok_or_else(|| format!("Restore point '{point_id}' tidak ditemukan."))?;

    let root = resolve_entry_root(
        state,
        Some(point.workspace_root.clone()),
        Some(point.workspace_id.clone()),
    )
    .await?;

    // Collect earliest baseline content per modified file since the restore point watermark.
    let mut baselines: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    {
        let logs = state.audit_logs.read().await;
        for entry in entries_after_watermark(&logs, &point) {
            let Some(rel) = entry.target_path.as_deref() else {
                continue;
            };
            if baselines.contains_key(rel) {
                continue;
            }
            let base = if entry.file_existed_before {
                entry.original_content.clone().or_else(|| {
                    entry
                        .original_blob_hash
                        .as_deref()
                        .and_then(|h| state.snapshot_store.load_blob(h))
                })
            } else {
                None
            };
            baselines.insert(rel.to_string(), base);
        }
    }

    let mut affected_files = Vec::new();
    let mut diff_chunks = Vec::new();
    for (rel, base_opt) in baselines {
        let Ok(target) = resolve_jailed_path(&root, &rel) else {
            continue;
        };
        let current_opt = fs::read_to_string(&target).ok();
        let old_str = base_opt.as_deref().unwrap_or("");
        let new_str = current_opt.as_deref().unwrap_or("");
        if old_str == new_str && base_opt.is_some() == current_opt.is_some() {
            continue;
        }
        affected_files.push(rel.clone());
        let diff = similar::TextDiff::from_lines(old_str, new_str);
        let unified = diff
            .unified_diff()
            .context_radius(2)
            .header(&format!("a/{rel} (restore-point:{})", point.name), &format!("b/{rel} (current)"))
            .to_string();
        diff_chunks.push(unified);
    }

    Ok(RestorePointDiff {
        restore_point: point,
        affected_files,
        unified_diff: if diff_chunks.is_empty() {
            "(Tidak ada perbedaan file sejak restore point ini.)".to_string()
        } else {
            diff_chunks.join("\n")
        },
    })
}

pub async fn restore_workspace_to_point(
    state: &AppState,
    point_id: &str,
    force: bool,
) -> Result<String, String> {
    let point = state
        .snapshot_store
        .load_restore_points()
        .into_iter()
        .find(|p| p.id == point_id)
        .ok_or_else(|| format!("Restore point '{point_id}' tidak ditemukan."))?;

    let targets: Vec<(String, Option<String>, Option<String>)> = {
        let logs = state.audit_logs.read().await;
        entries_after_watermark(&logs, &point)
            .into_iter()
            .rev()
            .map(|e| (e.id.clone(), e.workspace_root.clone(), e.workspace_id.clone()))
            .collect()
    };

    if targets.is_empty() {
        return Ok(format!(
            "Workspace sudah berada pada kondisi restore point '{}'.",
            point.name
        ));
    }

    let mut resolved_roots: Vec<(String, PathBuf)> = Vec::with_capacity(targets.len());
    for (id, ws_root, ws_id) in targets {
        let root = resolve_entry_root(state, ws_root, ws_id).await?;
        resolved_roots.push((id, root));
    }

    let count = resolved_roots.len();
    let mut mutated_batches: Vec<(PathBuf, Vec<String>)> = Vec::with_capacity(count);
    {
        let mut logs = state.audit_logs.write().await;
        let mut simulated_files = std::collections::HashMap::new();
        let mut prepared_batch: Vec<(String, PathBuf, PreparedRevert)> =
            Vec::with_capacity(count);
        for (id, root) in &resolved_roots {
            let entry = logs
                .iter()
                .find(|e| e.id == *id)
                .ok_or_else(|| format!("Entri audit '{id}' tidak ditemukan."))?;
            let prep = prepare_revert_entry(state, entry, root, force, &mut simulated_files)?;
            prepared_batch.push((id.clone(), root.clone(), prep));
        }

        for (id, root, prep) in &prepared_batch {
            apply_prepared_revert(prep)?;
            let paths = prep.mutated_paths();
            if !paths.is_empty() {
                mutated_batches.push((root.clone(), paths));
            }
            if let Some(entry) = logs.iter_mut().find(|e| e.id == *id) {
                entry.reverted = true;
            }
        }
        state.snapshot_store.save_audit_entries(&logs);
    }

    for (root, paths) in mutated_batches {
        state
            .verification_tracker
            .record_mutated_paths(&root, &point.workspace_id, &paths);
    }
    state
        .webmcp_harness
        .reset_breaker_for_workspace(&point.workspace_id);

    state.emit_dashboard().await;
    Ok(format!(
        "Berhasil memulihkan workspace ke restore point '{}' ({count} perubahan di-revert secara atomik).",
        point.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AuditEntry;

    #[tokio::test]
    async fn test_named_restore_point_diff_and_atomic_restore_without_git() {
        let temp_dir = std::env::temp_dir().join("airlock_named_restore_point_test");
        let data_dir = temp_dir.join("_data");
        let ws_dir = temp_dir.join("nongit_ws");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let app_file = ws_dir.join("app.txt");
        std::fs::write(&app_file, "v1\n").unwrap();

        let state = AppState::new_persistent(
            ws_dir.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        // Create restore point before any edits (no .git directory exists)
        let rp = create_restore_point(&state, "before-refactor", None)
            .await
            .expect("create restore point");
        assert_eq!(rp.name, "before-refactor");

        // Simulate two subsequent edits: modify app.txt and create extra.txt
        std::fs::write(&app_file, "v2\n").unwrap();
        let extra_file = ws_dir.join("extra.txt");
        std::fs::write(&extra_file, "new-file\n").unwrap();

        {
            let mut logs = state.audit_logs.write().await;
            logs.push(AuditEntry {
                id: "aud-rp-1".to_string(),
                timestamp: AppState::now_timestamp(),
                source: "WebMCP".to_string(),
                tool_name: "surgical_edit".to_string(),
                target_path: Some("app.txt".to_string()),
                summary: "edit app.txt".to_string(),
                diff_text: None,
                can_revert: true,
                reverted: false,
                tokens_saved: 0,
                original_content: Some("v1\n".to_string()),
                original_blob_hash: None,
                file_existed_before: true,
                post_edit_hash: Some(sha256_hex(b"v2\n")),
                group_id: None,
                move_from_path: None,
                workspace_id: Some(rp.workspace_id.clone()),
                workspace_alias: Some(rp.workspace_alias.clone()),
                workspace_root: Some(rp.workspace_root.clone()),
                pack_id: None,
            });
            logs.push(AuditEntry {
                id: "aud-rp-2".to_string(),
                timestamp: AppState::now_timestamp(),
                source: "WebMCP".to_string(),
                tool_name: "write_file_jailed".to_string(),
                target_path: Some("extra.txt".to_string()),
                summary: "create extra.txt".to_string(),
                diff_text: None,
                can_revert: true,
                reverted: false,
                tokens_saved: 0,
                original_content: None,
                original_blob_hash: None,
                file_existed_before: false,
                post_edit_hash: Some(sha256_hex(b"new-file\n")),
                group_id: None,
                move_from_path: None,
                workspace_id: Some(rp.workspace_id.clone()),
                workspace_alias: Some(rp.workspace_alias.clone()),
                workspace_root: Some(rp.workspace_root.clone()),
                pack_id: None,
            });
        }

        let diff = get_restore_point_diff(&state, &rp.id)
            .await
            .expect("compute cumulative diff");
        assert_eq!(diff.affected_files.len(), 2);
        assert!(diff.unified_diff.contains("-v1"));
        assert!(diff.unified_diff.contains("+v2"));

        let msg = restore_workspace_to_point(&state, &rp.id, false)
            .await
            .expect("atomic restore should succeed");
        assert!(msg.contains("before-refactor"));
        assert_eq!(std::fs::read_to_string(&app_file).unwrap(), "v1\n");
        assert!(!extra_file.exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_revert_audit_group_is_atomic_on_conflict() {
        let temp_dir = std::env::temp_dir().join("airlock_atomic_group_revert_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let file_a = temp_dir.join("a.txt");
        let file_b = temp_dir.join("b.txt");
        std::fs::write(&file_a, "v2-a").unwrap();
        std::fs::write(&file_b, "external-edit-b").unwrap();

        let state = AppState::new(temp_dir.clone());
        let entry_a = AuditEntry {
            id: "aud-1".to_string(),
            timestamp: AppState::now_timestamp(),
            source: "WebMCP".to_string(),
            tool_name: "multi_surgical_edit".to_string(),
            target_path: Some("a.txt".to_string()),
            summary: "edit a".to_string(),
            diff_text: None,
            can_revert: true,
            reverted: false,
            tokens_saved: 0,
            original_content: Some("v1-a".to_string()),
            original_blob_hash: None,
            file_existed_before: true,
            post_edit_hash: Some(sha256_hex(b"v2-a")),
            group_id: Some("grp-atomic".to_string()),
            move_from_path: None,
            workspace_id: None,
            workspace_alias: None,
            workspace_root: None,
            pack_id: None,
        };
        let entry_b = AuditEntry {
            id: "aud-2".to_string(),
            timestamp: AppState::now_timestamp(),
            source: "WebMCP".to_string(),
            tool_name: "multi_surgical_edit".to_string(),
            target_path: Some("b.txt".to_string()),
            summary: "edit b".to_string(),
            diff_text: None,
            can_revert: true,
            reverted: false,
            tokens_saved: 0,
            original_content: Some("v1-b".to_string()),
            original_blob_hash: None,
            file_existed_before: true,
            post_edit_hash: Some(sha256_hex(b"v2-b")),
            group_id: Some("grp-atomic".to_string()),
            move_from_path: None,
            workspace_id: None,
            workspace_alias: None,
            workspace_root: None,
            pack_id: None,
        };
        {
            let mut logs = state.audit_logs.write().await;
            logs.push(entry_a);
            logs.push(entry_b);
        }

        // Non-force revert must fail on b.txt CONFLICT without touching a.txt or reverted flags.
        let err = revert_audit_group(&state, "grp-atomic", false)
            .await
            .expect_err("expected conflict on b.txt");
        assert!(err.contains("CONFLICT"), "Unexpected error: {err}");
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v2-a");
        assert!(state.audit_logs.read().await.iter().all(|e| !e.reverted));

        // Subsequent force revert must cleanly restore both files.
        revert_audit_group(&state, "grp-atomic", true)
            .await
            .expect("force revert should succeed");
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v1-a");
        assert_eq!(std::fs::read_to_string(&file_b).unwrap(), "v1-b");
        assert!(state.audit_logs.read().await.iter().all(|e| e.reverted));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
