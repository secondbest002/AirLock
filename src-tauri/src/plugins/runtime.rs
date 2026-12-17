use super::install::refresh_or_mark_plugin_mcps;
use super::manifest::*;
use crate::security::resolve_jailed_path;
use crate::state::AppState;
use crate::workspace::clean_path_string;
use chrono::Local;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

fn dir_size_bytes(path: &Path) -> u64 {
    if path.file_name().and_then(|n| n.to_str()) == Some(PLUGIN_RUNTIME_READY_MARKER) {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        total = total.saturating_add(dir_size_bytes(&entry.path()));
    }
    total
}

pub(super) fn remove_dir_jailed(root: &Path, target: &Path) -> Result<(), String> {
    if target == root || !target.starts_with(root) {
        return Err("Target direktori berada di luar root terisolasi plugin.".to_string());
    }
    if !target.exists() {
        return Ok(());
    }
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_target = fs::canonicalize(target)
        .map_err(|e| format!("Gagal memverifikasi direktori terisolasi: {e}"))?;
    if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
        return Err("Symlink atau path escape pada direktori plugin ditolak.".to_string());
    }
    if let Err(first_err) = fs::remove_dir_all(&canon_target) {
        std::thread::sleep(Duration::from_millis(150));
        fs::remove_dir_all(&canon_target).map_err(|e| {
            format!(
                "Gagal menghapus direktori terisolasi '{}': {e} (sebelumnya: {first_err})",
                clean_path_string(&canon_target)
            )
        })?;
    }
    Ok(())
}

pub async fn get_plugin_disk_usage(
    state: &AppState,
    plugin_id: &str,
) -> Result<PluginDiskUsage, String> {
    let rt_dir = state.plugin_runtime_dir(plugin_id)?;
    let cache_dir = state.plugin_cache_dir(plugin_id)?;

    let usage = tokio::task::spawn_blocking(move || {
        let runtime_bytes = dir_size_bytes(&rt_dir);
        let cache_bytes = dir_size_bytes(&cache_dir);
        PluginDiskUsage {
            runtime_bytes,
            cache_bytes,
            total_bytes: runtime_bytes.saturating_add(cache_bytes),
        }
    })
    .await
    .map_err(|e| format!("Gagal menghitung penggunaan disk plugin: {e}"))?;

    state
        .plugin_disk_usage_cache
        .write()
        .await
        .insert(plugin_id.to_string(), usage.clone());
    Ok(usage)
}

fn is_valid_extra_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(super) struct UvSyncSpec {
    pub project_dir: PathBuf,
    pub venv_path: PathBuf,
    pub cache_dir: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub validated_extras: Vec<String>,
    pub plugin_name: String,
}

/// Computes a deterministic SHA-256 fingerprint over a plugin's dependency manifests
/// (`pyproject.toml`, `uv.lock`, `requirements.txt`, `package-lock.json`) so transactional updates
/// only re-run `uv sync` when dependencies actually changed — preserving multi-GB model caches.
pub fn compute_runtime_deps_fingerprint(
    install_dir: &Path,
    runtime: Option<&PluginRuntimeManifest>,
) -> Option<String> {
    let rt = runtime?;
    let proj_rel = rt.project_dir.trim();
    let project_dir = if proj_rel.is_empty() || proj_rel == "." {
        install_dir.to_path_buf()
    } else {
        resolve_jailed_path(install_dir, proj_rel).ok()?
    };
    if !project_dir.is_dir() {
        return None;
    }

    const DEP_FILES: [&str; 4] = [
        "pyproject.toml",
        "uv.lock",
        "requirements.txt",
        "package-lock.json",
    ];
    let mut hasher = Sha256::new();
    let mut matched = 0usize;
    for filename in DEP_FILES {
        let p = project_dir.join(filename);
        if let Ok(bytes) = fs::read(&p) {
            hasher.update(filename.as_bytes());
            hasher.update(b"\0");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
            hasher.update(b"\n");
            matched += 1;
        }
    }
    if matched == 0 {
        None
    } else {
        Some(format!("{:x}", hasher.finalize()))
    }
}

pub(super) async fn build_uv_sync_spec(
    state: &AppState,
    plugin_id: &str,
    extras: Vec<String>,
) -> Result<UvSyncSpec, String> {
    let rec = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{plugin_id}' tidak ditemukan."))?
    };

    let rt = effective_plugin_runtime(&rec).ok_or_else(|| {
        format!(
            "Plugin '{}' tidak mendeklarasikan runtime terisolasi di plugin.json.",
            rec.name
        )
    })?;
    if !rt.kind.trim().eq_ignore_ascii_case("uv") {
        return Err(format!(
            "Jenis runtime '{}' belum didukung (saat ini mendukung 'uv').",
            rt.kind
        ));
    }

    let mut validated_extras = Vec::new();
    let mut seen_extras = HashSet::new();
    for raw in extras {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_valid_extra_id(trimmed) {
            return Err(format!("Nama extra runtime tidak valid: '{trimmed}'"));
        }
        if !rt.extras.is_empty() && !rt.extras.iter().any(|e| e.id == trimmed) {
            return Err(format!(
                "Extra runtime '{trimmed}' tidak terdaftar di plugin '{}'.",
                rec.name
            ));
        }
        if seen_extras.insert(trimmed.to_string()) {
            validated_extras.push(trimmed.to_string());
        }
    }

    let install_dir = PathBuf::from(&rec.install_dir);
    let proj_rel = rt.project_dir.trim();
    let project_dir = if proj_rel.is_empty() || proj_rel == "." {
        fs::canonicalize(&install_dir).unwrap_or_else(|_| install_dir.clone())
    } else {
        resolve_jailed_path(&install_dir, proj_rel)?
    };
    if !project_dir.is_dir() {
        return Err(format!(
            "Direktori proyek plugin tidak ditemukan: {}",
            clean_path_string(&project_dir)
        ));
    }

    let rt_dir = state.plugin_runtime_dir(plugin_id)?;
    let venv_path = rt_dir.join(".venv");
    let cache_dir = state.plugin_cache_dir(plugin_id)?;

    let mut args = vec![
        "sync".to_string(),
        "--project".to_string(),
        clean_path_string(&project_dir),
    ];
    if let Some(py) = rt.python.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if py.len() > 32
            || !py
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
            return Err(format!("Versi Python tidak valid pada manifest: '{py}'"));
        }
        args.push("--python".to_string());
        args.push(py.to_string());
    }
    for extra in &validated_extras {
        args.push("--extra".to_string());
        args.push(extra.clone());
    }

    let venv_str = clean_path_string(&venv_path);
    let cache_str = clean_path_string(&cache_dir);
    let mut env = vec![
        ("UV_PROJECT_ENVIRONMENT".to_string(), venv_str),
        ("HF_HUB_DISABLE_SYMLINKS_WARNING".to_string(), "1".to_string()),
        ("NO_COLOR".to_string(), "1".to_string()),
    ];
    for raw_var in &rt.cache_env_vars {
        let var_name = raw_var.trim();
        if is_valid_env_var_name(var_name) {
            env.push((var_name.to_string(), cache_str.clone()));
        }
    }

    Ok(UvSyncSpec {
        project_dir,
        venv_path,
        cache_dir,
        args,
        env,
        validated_extras,
        plugin_name: rec.name,
    })
}

pub async fn sync_plugin_runtime(
    state: Arc<AppState>,
    plugin_id: &str,
    extras: Vec<String>,
) -> Result<PluginRuntimeSyncResult, String> {
    sync_plugin_runtime_with_program(state, plugin_id, extras, "uv", None).await
}

pub(super) async fn sync_plugin_runtime_with_program(
    state: Arc<AppState>,
    plugin_id: &str,
    extras: Vec<String>,
    program: &str,
    override_args: Option<Vec<String>>,
) -> Result<PluginRuntimeSyncResult, String> {
    let spec = build_uv_sync_spec(&state, plugin_id, extras).await?;
    let rt_dir = state.plugin_runtime_dir(plugin_id)?;
    let marker_path = rt_dir.join(PLUGIN_RUNTIME_READY_MARKER);
    let _ = fs::remove_file(&marker_path);

    if let Some(parent) = spec.venv_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat direktori runtime plugin: {e}"))?;
    }
    fs::create_dir_all(&spec.cache_dir)
        .map_err(|e| format!("Gagal membuat direktori cache plugin: {e}"))?;

    let auto_refresh_mcp = override_args.is_none();
    let mut cmd = Command::new(program);
    let effective_args = override_args.unwrap_or_else(|| spec.args.clone());
    let display_cmd = if effective_args.is_empty() {
        program.to_string()
    } else {
        format!("{program} {}", effective_args.join(" "))
    };
    cmd.args(&effective_args)
        .current_dir(clean_path_string(&spec.project_dir));
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    let (job, mut done_rx) = crate::jobs::start_direct_command_job(
        &state,
        cmd,
        display_cmd,
        Some(format!("Sync runtime: {}", spec.plugin_name)),
        1800,
        Some("PluginRuntime".to_string()),
    )
    .await?;

    let server_ids = {
        let mut cfg = state.config.write().await;
        if let Some(rec) = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
        {
            rec.runtime_status = "syncing".to_string();
            rec.enabled_extras = spec.validated_extras.clone();
            rec.mcp_server_ids.clone()
        } else {
            Vec::new()
        }
    };
    for sid in &server_ids {
        state.mcp_hub.mark_server_status(sid, "syncing", None).await;
    }
    state.save_config_state().await;
    state.emit_dashboard().await;

    let state_bg = Arc::clone(&state);
    let plugin_id_bg = plugin_id.to_string();
    let job_id_bg = job.job_id.clone();
    let venv_path_bg = spec.venv_path.clone();
    let marker_path_bg = marker_path.clone();
    let extras_bg = spec.validated_extras.clone();
    let server_ids_bg = server_ids.clone();
    tokio::spawn(async move {
        while !*done_rx.borrow() {
            if done_rx.changed().await.is_err() {
                break;
            }
        }
        let final_status = crate::jobs::get_job_status(&state_bg, &job_id_bg).await;
        let ok = final_status == Some(crate::jobs::JobStatus::Completed) && venv_path_bg.is_dir();

        if ok {
            let marker_json = serde_json::json!({
                "plugin_id": plugin_id_bg,
                "extras": extras_bg,
                "synced_at": Local::now().to_rfc3339(),
            });
            if let Ok(serialized) = serde_json::to_string_pretty(&marker_json) {
                let _ = fs::write(&marker_path_bg, serialized);
            }
        } else {
            let _ = fs::remove_file(&marker_path_bg);
        }

        let is_enabled = {
            let mut cfg = state_bg.config.write().await;
            if let Some(rec) = cfg
                .installed_plugins
                .iter_mut()
                .find(|p| p.id == plugin_id_bg)
            {
                rec.runtime_status = if ok { "ready" } else { "error" }.to_string();
                rec.enabled
            } else {
                false
            }
        };
        state_bg.save_config_state().await;
        let _ = get_plugin_disk_usage(&state_bg, &plugin_id_bg).await;

        if ok {
            if auto_refresh_mcp && is_enabled {
                refresh_or_mark_plugin_mcps(&state_bg, &plugin_id_bg).await;
            }
        } else {
            let err_tail = crate::jobs::get_job_logs(&state_bg, &job_id_bg)
                .await
                .ok()
                .map(|raw| {
                    let lines: Vec<&str> = raw
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .collect();
                    let start = lines.len().saturating_sub(2);
                    lines[start..].join(" | ").chars().take(300).collect::<String>()
                })
                .filter(|s| !s.is_empty());
            let err_msg = match err_tail {
                Some(tail) => format!("Runtime sync gagal: {tail}"),
                None => "Runtime sync gagal. Cek tab Live Monitor untuk detail log.".to_string(),
            };
            for sid in &server_ids_bg {
                state_bg
                    .mcp_hub
                    .mark_server_status(sid, "error", Some(err_msg.clone()))
                    .await;
            }
        }
        state_bg.emit_dashboard().await;
    });

    Ok(PluginRuntimeSyncResult {
        plugin_id: plugin_id.to_string(),
        job,
        extras: spec.validated_extras,
        venv_path: clean_path_string(&spec.venv_path),
        cache_dir: clean_path_string(&spec.cache_dir),
    })
}

pub async fn purge_plugin_runtime(
    state: &AppState,
    plugin_id: &str,
    include_caches: bool,
) -> Result<PluginDiskUsage, String> {
    let (server_ids, is_enabled) = {
        let cfg = state.config.read().await;
        let Some(rec) = cfg.installed_plugins.iter().find(|p| p.id == plugin_id) else {
            return Err(format!("Plugin '{plugin_id}' tidak ditemukan."));
        };
        (rec.mcp_server_ids.clone(), rec.enabled)
    };

    for sid in &server_ids {
        state.mcp_hub.remove_server(sid).await;
    }

    let rt_root = state.plugin_runtimes_root();
    let rt_dir = state.plugin_runtime_dir(plugin_id)?;
    let cache_root = state.plugin_caches_root();
    let cache_dir = state.plugin_cache_dir(plugin_id)?;

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        remove_dir_jailed(&rt_root, &rt_dir)?;
        if include_caches {
            remove_dir_jailed(&cache_root, &cache_dir)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("Task purge runtime gagal dijalankan: {e}"))??;

    {
        let mut cfg = state.config.write().await;
        if let Some(rec) = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
        {
            rec.runtime_status = "not_provisioned".to_string();
            rec.enabled_extras.clear();
        }
    }
    state.save_config_state().await;
    if is_enabled {
        refresh_or_mark_plugin_mcps(state, plugin_id).await;
    }
    get_plugin_disk_usage(state, plugin_id).await
}
