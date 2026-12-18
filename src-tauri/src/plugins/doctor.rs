use super::install::{inspect_plugin_source_pinned, PluginSourcePin};
use super::manifest::*;
use crate::mcp_hub::sanitize_namespace;
use crate::plugin_scanner::{
    compute_owned_file_hashes, scan_directory, ScanSeverity, SecurityScanReport,
};
use crate::skills::scan_plugin_skills_preview;
use crate::state::AppState;
use crate::workspace::clean_path_string;
use chrono::Local;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

fn command_exists_on_path(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = Path::new(trimmed);
    if trimmed.contains('/') || trimmed.contains('\\') || path.is_absolute() {
        if path.is_file() {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            if path.extension().is_none() {
                for ext in [".exe", ".cmd", ".bat", ".com"] {
                    let with_ext = PathBuf::from(format!("{trimmed}{ext}"));
                    if with_ext.is_file() {
                        return true;
                    }
                }
            }
        }
        return false;
    }

    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(target_os = "windows")]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            if Path::new(trimmed).extension().is_none() {
                for ext in &exts {
                    let with_ext = dir.join(format!("{trimmed}{ext}"));
                    if with_ext.is_file() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub async fn scan_plugin_or_skills(
    state: &AppState,
    target: Option<&str>,
) -> Result<Vec<SecurityScanReport>, String> {
    let target_trim = target.map(str::trim).filter(|s| !s.is_empty());
    let mut reports = Vec::new();

    if let Some(t) = target_trim {
        if t.eq_ignore_ascii_case("global_skills") || t.eq_ignore_ascii_case("skills") {
            let Some(gdir) = state.global_skills_dir() else {
                return Err("Direktori global skills tidak tersedia.".to_string());
            };
            if gdir.is_dir() {
                reports.push(scan_directory("global_skills", &gdir)?);
            }
            return Ok(reports);
        }
        if t.eq_ignore_ascii_case("skill_drafts") {
            let ddir = AppState::skill_drafts_dir();
            if ddir.is_dir() {
                reports.push(scan_directory("skill_drafts", &ddir)?);
            }
            return Ok(reports);
        }

        let matched_plugin = {
            let cfg = state.config.read().await;
            cfg.installed_plugins.iter().find(|p| p.id == t).cloned()
        };
        if let Some(plugin) = matched_plugin {
            let dir = PathBuf::from(&plugin.install_dir);
            if !dir.is_dir() {
                return Err(format!("Direktori plugin '{}' tidak ditemukan di disk.", plugin.id));
            }
            let report = scan_directory(&plugin.id, &dir)?;
            {
                let mut cfg = state.config.write().await;
                if let Some(rec) = cfg.installed_plugins.iter_mut().find(|p| p.id == plugin.id) {
                    rec.last_scan_severity = Some(report.max_severity);
                    rec.last_scan_hash = Some(report.content_hash.clone());
                }
            }
            state.save_config_state().await;
            reports.push(report);
            return Ok(reports);
        }

        let dir_path = PathBuf::from(t);
        if dir_path.is_dir() {
            let canon_target = std::fs::canonicalize(&dir_path)
                .map_err(|e| format!("Gagal memverifikasi direktori scan '{t}': {e}"))?;
            let allowed_roots: Vec<PathBuf> = {
                let cfg = state.config.read().await;
                let mut roots: Vec<PathBuf> = cfg
                    .workspaces
                    .iter()
                    .map(|w| PathBuf::from(&w.path))
                    .chain(cfg.installed_plugins.iter().map(|p| PathBuf::from(&p.install_dir)))
                    .filter_map(|p| std::fs::canonicalize(&p).ok())
                    .collect();
                if let Some(home) = std::env::var_os("USERPROFILE")
                    .or_else(|| std::env::var_os("HOME"))
                    .map(PathBuf::from)
                {
                    if let Ok(skills_root) = std::fs::canonicalize(home.join(".airlock").join("skills")) {
                        roots.push(skills_root);
                    }
                }
                roots
            };
            if !allowed_roots.iter().any(|root| canon_target.starts_with(root)) {
                return Err(format!(
                    "Target security scan '{t}' berada di luar workspace, plugin, atau direktori skills terdaftar."
                ));
            }
            reports.push(scan_directory(t, &canon_target)?);
            return Ok(reports);
        }

        return Err(format!("Target security scan '{t}' tidak ditemukan."));
    }

    // Scan all installed plugins + global skills dir
    let plugins = {
        let cfg = state.config.read().await;
        cfg.installed_plugins.clone()
    };
    let mut updated_scans: HashMap<String, (ScanSeverity, String)> = HashMap::new();
    for plugin in &plugins {
        let dir = PathBuf::from(&plugin.install_dir);
        if dir.is_dir() {
            if let Ok(report) = scan_directory(&plugin.id, &dir) {
                updated_scans.insert(
                    plugin.id.clone(),
                    (report.max_severity, report.content_hash.clone()),
                );
                reports.push(report);
            }
        }
    }
    if !updated_scans.is_empty() {
        {
            let mut cfg = state.config.write().await;
            for rec in &mut cfg.installed_plugins {
                if let Some((sev, hash)) = updated_scans.get(&rec.id) {
                    rec.last_scan_severity = Some(*sev);
                    rec.last_scan_hash = Some(hash.clone());
                }
            }
        }
        state.save_config_state().await;
    }

    if let Some(gdir) = state.global_skills_dir() {
        if gdir.is_dir() {
            if let Ok(report) = scan_directory("global_skills", &gdir) {
                reports.push(report);
            }
        }
    }

    let drafts_dir = AppState::skill_drafts_dir();
    if drafts_dir.is_dir() {
        if let Ok(report) = scan_directory("skill_drafts", &drafts_dir) {
            reports.push(report);
        }
    }

    Ok(reports)
}

#[cfg(windows)]
fn find_system_chromium_browser() -> Option<(&'static str, PathBuf)> {
    let mut candidates: Vec<(&'static str, PathBuf)> = Vec::new();
    let pf_x86 = std::env::var_os("PROGRAMFILES(X86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let pf = std::env::var_os("PROGRAMFILES")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));

    candidates.push((
        "Microsoft Edge",
        pf_x86
            .join("Microsoft")
            .join("Edge")
            .join("Application")
            .join("msedge.exe"),
    ));
    candidates.push((
        "Microsoft Edge",
        pf.join("Microsoft")
            .join("Edge")
            .join("Application")
            .join("msedge.exe"),
    ));
    candidates.push((
        "Google Chrome",
        pf.join("Google")
            .join("Chrome")
            .join("Application")
            .join("chrome.exe"),
    ));
    candidates.push((
        "Google Chrome",
        pf_x86
            .join("Google")
            .join("Chrome")
            .join("Application")
            .join("chrome.exe"),
    ));
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push((
            "Google Chrome",
            local_app_data
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
        ));
    }

    candidates.into_iter().find(|(_, p)| p.is_file())
}

#[cfg(windows)]
fn collect_windows_low_end_advisories(
    plugin: &InstalledPluginRecord,
    issues: &mut Vec<PluginDoctorIssue>,
) {
    let id_lower = plugin.id.trim().to_ascii_lowercase();
    let name_lower = plugin.name.trim().to_ascii_lowercase();

    if id_lower == "greenci" || id_lower.contains("greenci") || name_lower.contains("greenci") {
        if let Some(user_profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            let wslconfig_path = user_profile.join(".wslconfig");
            let wslconfig_display = clean_path_string(&wslconfig_path);
            match std::fs::read_to_string(&wslconfig_path) {
                Ok(content) => {
                    let lower = content.to_ascii_lowercase();
                    let has_memory = lower.contains("memory=");
                    let has_reclaim = lower.contains("automemoryreclaim");
                    if !has_memory || !has_reclaim {
                        let mut missing = Vec::new();
                        if !has_memory {
                            missing.push("memory=");
                        }
                        if !has_reclaim {
                            missing.push("autoMemoryReclaim");
                        }
                        issues.push(PluginDoctorIssue {
                            plugin_id: Some(plugin.id.clone()),
                            category: "low_end_advisory".to_string(),
                            severity: ScanSeverity::Info,
                            message: format!(
                                "Advisory Windows low-RAM (greenci): .wslconfig belum mencantumkan {}. Disarankan menambahkan [wsl2] memory=2GB dan autoMemoryReclaim=gradual agar WSL2 tidak menghabiskan RAM.",
                                missing.join(" & ")
                            ),
                            path: Some(wslconfig_display),
                        });
                    }
                }
                Err(_) => {
                    issues.push(PluginDoctorIssue {
                        plugin_id: Some(plugin.id.clone()),
                        category: "low_end_advisory".to_string(),
                        severity: ScanSeverity::Info,
                        message: "Advisory Windows low-RAM (greenci): %USERPROFILE%\\.wslconfig tidak ditemukan. Disarankan membuat .wslconfig dengan [wsl2] memory=2GB dan autoMemoryReclaim=gradual agar WSL2 tetap hemat RAM.".to_string(),
                        path: Some(wslconfig_display),
                    });
                }
            }
        }
    }

    if id_lower == "scrapling" || id_lower.contains("scrapling") || name_lower.contains("scrapling") {
        let already_set = std::env::var("SCRAPLING_EXECUTABLE_PATH")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        if !already_set {
            if let Some((browser_name, browser_path)) = find_system_chromium_browser() {
                let path_str = clean_path_string(&browser_path);
                issues.push(PluginDoctorIssue {
                    plugin_id: Some(plugin.id.clone()),
                    category: "low_end_advisory".to_string(),
                    severity: ScanSeverity::Info,
                    message: format!(
                        "Advisory Windows low-RAM (scrapling): {browser_name} terdeteksi di sistem ({path_str}). Anda dapat mengatur SCRAPLING_EXECUTABLE_PATH ke binary ini untuk menghindari unduhan Chromium Playwright terpisah."
                    ),
                    path: Some(path_str),
                });
            }
        }
    }
}

#[cfg(not(windows))]
fn collect_windows_low_end_advisories(
    _plugin: &InstalledPluginRecord,
    _issues: &mut Vec<PluginDoctorIssue>,
) {
}

pub async fn run_plugin_doctor(
    state: &AppState,
    plugin_id: Option<&str>,
) -> Result<PluginDoctorReport, String> {
    let (all_plugins, manual_mcps) = {
        let cfg = state.config.read().await;
        (cfg.installed_plugins.clone(), cfg.downstream_mcps.clone())
    };
    let secrets_snapshot = state.provider_secrets.read().await.clone();

    let target_plugins: Vec<InstalledPluginRecord> = match plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pid) => {
            let found = all_plugins
                .iter()
                .find(|p| p.id == pid)
                .cloned()
                .ok_or_else(|| format!("Plugin '{pid}' tidak ditemukan."))?;
            vec![found]
        }
        None => all_plugins.clone(),
    };

    let mut issues: Vec<PluginDoctorIssue> = Vec::new();
    let mut rescanned_reports: Vec<SecurityScanReport> = Vec::new();
    let mut unhealthy_ids: HashSet<String> = HashSet::new();
    let mut updated_scans: HashMap<String, (ScanSeverity, String)> = HashMap::new();

    for plugin in &target_plugins {
        let install_dir = PathBuf::from(&plugin.install_dir);
        if !install_dir.is_dir() {
            unhealthy_ids.insert(plugin.id.clone());
            issues.push(PluginDoctorIssue {
                plugin_id: Some(plugin.id.clone()),
                category: "file_drift".to_string(),
                severity: ScanSeverity::High,
                message: format!("Direktori instalasi plugin '{}' hilang dari disk.", plugin.name),
                path: Some(plugin.install_dir.clone()),
            });
            continue;
        }

        // 1. Check owned_files integrity (modified, missing, untracked)
        let mut drift_detected = false;
        let current_hashes = compute_owned_file_hashes(&install_dir).unwrap_or_default();
        if !plugin.owned_files.is_empty() {
            for (rel, expected_hash) in &plugin.owned_files {
                match current_hashes.get(rel) {
                    None => {
                        drift_detected = true;
                        unhealthy_ids.insert(plugin.id.clone());
                        issues.push(PluginDoctorIssue {
                            plugin_id: Some(plugin.id.clone()),
                            category: "file_drift".to_string(),
                            severity: ScanSeverity::High,
                            message: format!("File plugin hilang: {rel}"),
                            path: Some(rel.clone()),
                        });
                    }
                    Some(actual_hash) if actual_hash != expected_hash => {
                        drift_detected = true;
                        unhealthy_ids.insert(plugin.id.clone());
                        issues.push(PluginDoctorIssue {
                            plugin_id: Some(plugin.id.clone()),
                            category: "file_drift".to_string(),
                            severity: ScanSeverity::High,
                            message: format!("File plugin dimodifikasi di luar manifest (hash drift): {rel}"),
                            path: Some(rel.clone()),
                        });
                    }
                    Some(_) => {}
                }
            }
            for rel in current_hashes.keys() {
                if rel == ".airlock-meta.json" {
                    continue;
                }
                if !plugin.owned_files.contains_key(rel) {
                    drift_detected = true;
                    unhealthy_ids.insert(plugin.id.clone());
                    issues.push(PluginDoctorIssue {
                        plugin_id: Some(plugin.id.clone()),
                        category: "file_drift".to_string(),
                        severity: ScanSeverity::Medium,
                        message: format!("File tidak tercatat di manifest plugin (untracked): {rel}"),
                        path: Some(rel.clone()),
                    });
                }
            }
        }

        // 2. Check runtime binary prerequisites in mcp.json
        if let Ok(Some(mcp_file)) = load_plugin_mcp_file(&install_dir) {
            let empty_secs = HashMap::new();
            for (server_key, def) in &mcp_file.mcp_servers {
                if !plugin.selected_mcp_servers.is_empty()
                    && !plugin
                        .selected_mcp_servers
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(server_key))
                {
                    continue;
                }
                let url_val = def.url.as_deref().map(str::trim).unwrap_or("");
                let cmd_raw = def.command.as_deref().map(str::trim).unwrap_or("");
                let is_stdio = match def.transport.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
                    Some(t) if t == "http" || t == "streamable-http" || t == "sse" => false,
                    Some(t) if t == "stdio" => true,
                    _ => url_val.is_empty(),
                };
                if is_stdio && !cmd_raw.is_empty() {
                    let resolved_cmd = interpolate_plugin_vars(cmd_raw, &install_dir, &empty_secs);
                    if !command_exists_on_path(&resolved_cmd) {
                        unhealthy_ids.insert(plugin.id.clone());
                        issues.push(PluginDoctorIssue {
                            plugin_id: Some(plugin.id.clone()),
                            category: "missing_binary".to_string(),
                            severity: ScanSeverity::Medium,
                            message: format!(
                                "Binary '{resolved_cmd}' untuk MCP server '{server_key}' tidak ditemukan di PATH."
                            ),
                            path: Some(resolved_cmd),
                        });
                    }
                }
            }
        }

        // 2b. Check isolated uv runtime readiness
        if effective_plugin_runtime(plugin)
            .is_some_and(|rt| rt.kind.trim().eq_ignore_ascii_case("uv"))
            && !is_plugin_runtime_provisioned(&state.plugin_runtimes_root(), &plugin.id)
        {
            unhealthy_ids.insert(plugin.id.clone());
            issues.push(PluginDoctorIssue {
                plugin_id: Some(plugin.id.clone()),
                category: "missing_runtime".to_string(),
                severity: ScanSeverity::High,
                message: format!(
                    "Runtime Python terisolasi (uv .venv) untuk plugin '{}' belum disiapkan. Buka Hub & Tools -> klik 'Setup Runtime'.",
                    plugin.name
                ),
                path: state
                    .plugin_runtime_dir(&plugin.id)
                    .ok()
                    .map(|p| clean_path_string(&p)),
            });
        }

        // 3. Check ${SECRET:...} completeness in DPAPI vault
        let stored_secrets = secrets_snapshot.plugin_secrets.get(&plugin.id);
        for req_secret in &plugin.required_secrets {
            let present = stored_secrets
                .and_then(|m| m.get(req_secret))
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false);
            if !present {
                unhealthy_ids.insert(plugin.id.clone());
                issues.push(PluginDoctorIssue {
                    plugin_id: Some(plugin.id.clone()),
                    category: "missing_secret".to_string(),
                    severity: ScanSeverity::Medium,
                    message: format!("Secret '${{SECRET:{req_secret}}}' belum dikonfigurasi."),
                    path: None,
                });
            }
        }

        // 4. Security re-scan when hash drift is detected or plugin has no previous scan hash
        if drift_detected || plugin.last_scan_hash.is_none() {
            match scan_directory(&plugin.id, &install_dir) {
                Ok(report) => {
                    let hash_changed = plugin.last_scan_hash.as_deref() != Some(report.content_hash.as_str());
                    if hash_changed || drift_detected {
                        updated_scans.insert(
                            plugin.id.clone(),
                            (report.max_severity, report.content_hash.clone()),
                        );
                        if !report.findings.is_empty() {
                            unhealthy_ids.insert(plugin.id.clone());
                            issues.push(PluginDoctorIssue {
                                plugin_id: Some(plugin.id.clone()),
                                category: "security_scan".to_string(),
                                severity: report.max_severity,
                                message: format!(
                                    "Security re-scan menemukan {} temuan (max severity: {:?}).",
                                    report.findings.len(),
                                    report.max_severity
                                ),
                                path: None,
                            });
                        }
                        rescanned_reports.push(report);
                    }
                }
                Err(err) => {
                    unhealthy_ids.insert(plugin.id.clone());
                    issues.push(PluginDoctorIssue {
                        plugin_id: Some(plugin.id.clone()),
                        category: "security_scan".to_string(),
                        severity: ScanSeverity::Medium,
                        message: format!("Gagal menjalankan security re-scan: {err}"),
                        path: None,
                    });
                }
            }
        }

        // 4b. Non-blocking Windows low-end hardware advisories (greenci / scrapling)
        collect_windows_low_end_advisories(plugin, &mut issues);
    }

    // 5. Name collision detection: skills & MCP namespaces across installed plugins + manual MCPs
    let mut skill_owners: HashMap<String, Vec<String>> = HashMap::new();
    let mut ns_owners: HashMap<String, Vec<String>> = HashMap::new();

    for m in &manual_mcps {
        if m.enabled {
            let ns = sanitize_namespace(&m.namespace);
            ns_owners.entry(ns).or_default().push(format!("manual:{}", m.name));
        }
    }

    for plugin in &all_plugins {
        let dir = PathBuf::from(&plugin.install_dir);
        if !dir.is_dir() {
            continue;
        }
        for sk in scan_plugin_skills_preview(&dir) {
            skill_owners
                .entry(sk.name.to_ascii_lowercase())
                .or_default()
                .push(plugin.id.clone());
        }
        if let Ok(Some(mcp_file)) = load_plugin_mcp_file(&dir) {
            for server_key in mcp_file.mcp_servers.keys() {
                if !plugin.selected_mcp_servers.is_empty()
                    && !plugin
                        .selected_mcp_servers
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(server_key))
                {
                    continue;
                }
                let ns = sanitize_namespace(server_key);
                ns_owners.entry(ns).or_default().push(plugin.id.clone());
            }
        }
    }

    let target_ids: HashSet<&str> = target_plugins.iter().map(|p| p.id.as_str()).collect();
    for (skill_name, owners) in skill_owners {
        if owners.len() > 1 && owners.iter().any(|o| target_ids.contains(o.as_str())) {
            for owner in &owners {
                if target_ids.contains(owner.as_str()) {
                    unhealthy_ids.insert(owner.clone());
                }
            }
            issues.push(PluginDoctorIssue {
                plugin_id: owners.iter().find(|o| target_ids.contains(o.as_str())).cloned(),
                category: "name_collision".to_string(),
                severity: ScanSeverity::Low,
                message: format!(
                    "Tabrakan nama skill '{skill_name}' antar plugin: {}",
                    owners.join(", ")
                ),
                path: None,
            });
        }
    }

    for (ns, owners) in ns_owners {
        if owners.len() > 1 && owners.iter().any(|o| target_ids.contains(o.as_str())) {
            for owner in &owners {
                if target_ids.contains(owner.as_str()) {
                    unhealthy_ids.insert(owner.clone());
                }
            }
            issues.push(PluginDoctorIssue {
                plugin_id: owners.iter().find(|o| target_ids.contains(o.as_str())).cloned(),
                category: "name_collision".to_string(),
                severity: ScanSeverity::Low,
                message: format!(
                    "Tabrakan namespace MCP '{ns}' pada: {}",
                    owners.join(", ")
                ),
                path: None,
            });
        }
    }

    if !updated_scans.is_empty() {
        {
            let mut cfg = state.config.write().await;
            for rec in &mut cfg.installed_plugins {
                if let Some((sev, hash)) = updated_scans.get(&rec.id) {
                    rec.last_scan_severity = Some(*sev);
                    rec.last_scan_hash = Some(hash.clone());
                }
            }
        }
        state.save_config_state().await;
    }

    let checked_plugins = target_plugins.len();
    let healthy_plugins = target_plugins
        .iter()
        .filter(|p| !unhealthy_ids.contains(&p.id))
        .count();

    Ok(PluginDoctorReport {
        checked_plugins,
        healthy_plugins,
        issues,
        rescanned_reports,
        checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

pub async fn preview_plugin_update(
    state: &AppState,
    plugin_id: &str,
) -> Result<PluginUpdatePreview, String> {
    preview_plugin_update_pinned(state, plugin_id, None, None).await
}

pub async fn preview_plugin_update_pinned(
    state: &AppState,
    plugin_id: &str,
    target_tag: Option<&str>,
    expected_commit_sha: Option<&str>,
) -> Result<PluginUpdatePreview, String> {
    let plugin = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{plugin_id}' tidak ditemukan."))?
    };

    let git_url = plugin
        .source
        .strip_prefix("git:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "Update preview otomatis hanya didukung untuk plugin bersumber Git (sumber saat ini: '{}').",
                plugin.source
            )
        })?;
    let validated_url = validate_git_url(git_url)?;

    let pin = PluginSourcePin {
        git_tag: target_tag,
        expected_commit_sha,
        vault_id: plugin.vault_id.as_deref(),
        vault_entry_id: plugin.vault_entry_id.as_deref(),
        update_policy_default: Some(plugin.update_policy.as_str()),
    };
    let preview = inspect_plugin_source_pinned(
        state,
        "git",
        &validated_url,
        plugin.source_subdir.as_deref(),
        pin,
    )
    .await?;

    let (staged_dir, next_ref) = {
        let guard = state.plugin_staging.read().await;
        let entry = guard
            .get(&preview.staging_id)
            .ok_or_else(|| "Staging update plugin tidak ditemukan.".to_string())?;
        (entry.source_dir.clone(), entry.source_ref.clone())
    };

    let next_hashes = compute_owned_file_hashes(&staged_dir).unwrap_or_default();
    let current_hashes = if !plugin.owned_files.is_empty() {
        plugin.owned_files.clone()
    } else {
        compute_owned_file_hashes(&PathBuf::from(&plugin.install_dir)).unwrap_or_default()
    };

    let mut added_files = Vec::new();
    let mut modified_files = Vec::new();
    let mut removed_files = Vec::new();

    for (rel, next_hash) in &next_hashes {
        if rel == ".airlock-meta.json" {
            continue;
        }
        match current_hashes.get(rel) {
            None => added_files.push(rel.clone()),
            Some(cur_hash) if cur_hash != next_hash => modified_files.push(rel.clone()),
            Some(_) => {}
        }
    }
    for rel in current_hashes.keys() {
        if rel == ".airlock-meta.json" {
            continue;
        }
        if !next_hashes.contains_key(rel) {
            removed_files.push(rel.clone());
        }
    }

    Ok(PluginUpdatePreview {
        plugin_id: plugin.id,
        staging_id: preview.staging_id,
        current_version: plugin.version,
        next_version: preview.manifest.version,
        current_ref: plugin.source_ref,
        next_ref,
        added_files,
        modified_files,
        removed_files,
        security_scan: preview.security_scan,
        warnings: preview.warnings,
    })
}
