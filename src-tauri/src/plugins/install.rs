use super::manifest::*;
use super::runtime::{
    compute_runtime_deps_fingerprint, remove_dir_jailed_blocking, sync_plugin_runtime,
};
use super::vault::{is_valid_commit_sha, validate_git_ref_name};
use crate::config::DownstreamMcpConfig;
use crate::mcp_hub::sanitize_namespace;
use crate::plugin_scanner::{
    compute_owned_file_hashes, evaluate_install_policy, scan_directory, InstallPolicyDecision,
    ScanSeverity, SecurityScanReport,
};
use crate::secrets::ProviderSecrets;
use crate::security::resolve_jailed_path;
use crate::skills::{scan_plugin_skills_preview, SkillEntry, SkillScope, SkillSummary};
use crate::state::AppState;
use crate::workspace::clean_path_string;
use chrono::Local;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::process::Command;

pub fn materialize_plugin_mcp_configs(
    plugin: &InstalledPluginRecord,
    secret_map: Option<&HashMap<String, String>>,
    used_namespaces: &mut HashSet<String>,
) -> Vec<DownstreamMcpConfig> {
    materialize_plugin_mcp_configs_with_runtime(plugin, secret_map, used_namespaces, None, None)
}

pub fn materialize_plugin_mcp_configs_with_runtime(
    plugin: &InstalledPluginRecord,
    secret_map: Option<&HashMap<String, String>>,
    used_namespaces: &mut HashSet<String>,
    runtime_dir: Option<&Path>,
    cache_dir: Option<&Path>,
) -> Vec<DownstreamMcpConfig> {
    if !plugin.enabled || !plugin.trusted {
        return Vec::new();
    }
    let dir = PathBuf::from(&plugin.install_dir);
    let Ok(Some(mcp_file)) = load_plugin_mcp_file(&dir) else {
        return Vec::new();
    };
    let empty_secrets = HashMap::new();
    let secrets = secret_map.unwrap_or(&empty_secrets);

    let sorted_servers: BTreeMap<String, PluginMcpServerDef> =
        mcp_file.mcp_servers.into_iter().collect();
    let multi_server = sorted_servers.len() > 1;
    let plugin_slug = sanitize_plugin_slug(&plugin.name);
    let effective_pack_id = effective_plugin_pack(plugin).map(|p| p.id);
    let effective_rt = effective_plugin_runtime(plugin);
    let mut out = Vec::with_capacity(sorted_servers.len());

    for (server_key, def) in sorted_servers {
        if !plugin.selected_mcp_servers.is_empty()
            && !plugin
                .selected_mcp_servers
                .iter()
                .any(|selected| selected.eq_ignore_ascii_case(&server_key))
        {
            continue;
        }
        let url_interp = def
            .url
            .as_deref()
            .map(|u| interpolate_plugin_vars(u.trim(), &dir, secrets))
            .unwrap_or_default();
        let command_str = def
            .command
            .as_deref()
            .map(|c| interpolate_plugin_vars(c.trim(), &dir, secrets))
            .unwrap_or_default();
        let transport = match def.transport.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
            Some(t) if t == "http" || t == "streamable-http" || t == "sse" => "http".to_string(),
            Some(t) if t == "stdio" => "stdio".to_string(),
            _ => {
                if !url_interp.is_empty() {
                    "http".to_string()
                } else {
                    "stdio".to_string()
                }
            }
        };

        let preferred_ns = if multi_server {
            format!("{plugin_slug}_{server_key}")
        } else {
            let candidate = sanitize_namespace(&server_key);
            if used_namespaces.contains(&candidate) {
                format!("{plugin_slug}_{server_key}")
            } else {
                candidate
            }
        };
        let namespace = allocate_unique_namespace(&preferred_ns, used_namespaces);

        let mut env = HashMap::with_capacity(def.env.len() + 6);
        for (k, v) in def.env {
            env.insert(k, interpolate_plugin_vars(&v, &dir, secrets));
        }

        let mut args: Vec<String> = def
            .args
            .into_iter()
            .map(|a| interpolate_plugin_vars(&a, &dir, secrets))
            .collect();

        if let Some(ref rt) = effective_rt {
            if rt.kind.trim().eq_ignore_ascii_case("uv") {
                if let Some(rt_dir) = runtime_dir {
                    env.insert(
                        "UV_PROJECT_ENVIRONMENT".to_string(),
                        clean_path_string(&rt_dir.join(".venv")),
                    );
                }
                let cmd_base = Path::new(&command_str)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&command_str)
                    .to_ascii_lowercase();
                if (cmd_base == "uv" || cmd_base == "uv.exe")
                    && args.first().map(|s| s.as_str()) == Some("run")
                    && !args.iter().any(|a| a == "--no-sync")
                {
                    args.insert(1, "--no-sync".to_string());
                }
            }
            if let Some(c_dir) = cache_dir {
                let cache_str = clean_path_string(c_dir);
                let mut injected_cache_var = false;
                for raw_var in &rt.cache_env_vars {
                    let var_name = raw_var.trim();
                    if is_valid_env_var_name(var_name) {
                        env.insert(var_name.to_string(), cache_str.clone());
                        injected_cache_var = true;
                    }
                }
                if injected_cache_var {
                    env.entry("HF_HUB_DISABLE_SYMLINKS_WARNING".to_string())
                        .or_insert_with(|| "1".to_string());
                }
            }
        }

        let mut headers = HashMap::new();
        let mut bearer_token = String::new();
        for (k, v) in def.headers {
            let interp = interpolate_plugin_vars(&v, &dir, secrets);
            if k.trim().eq_ignore_ascii_case("authorization") {
                if let Some(tok) = interp
                    .trim()
                    .strip_prefix("Bearer ")
                    .or_else(|| interp.trim().strip_prefix("bearer "))
                {
                    bearer_token = tok.trim().to_string();
                    continue;
                }
            }
            headers.insert(k, interp);
        }

        out.push(DownstreamMcpConfig {
            id: format!("{}::{}", plugin.id, server_key),
            name: format!("{} ({})", plugin.name, server_key),
            namespace,
            transport,
            url: url_interp,
            bearer_token,
            command: command_str,
            args,
            env,
            headers,
            plugin_id: Some(plugin.id.clone()),
            pack_id: effective_pack_id.clone(),
            enabled: true,
            tools_include: def.tools_include.clone(),
            tools_exclude: def.tools_exclude.clone(),
            eager_tools: def.eager_tools.clone(),
            idle_timeout_secs: def.idle_timeout_secs,
            lazy: def.lazy,
        });
    }

    out
}

fn resolve_optional_subdir(base: &Path, subdir: Option<&str>) -> Result<PathBuf, String> {
    let Some(sub_trim) = subdir.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(base.to_path_buf());
    };
    if sub_trim.starts_with('/') || sub_trim.starts_with('\\') {
        return Err("Parameter subdir harus berupa path relatif di dalam plugin.".to_string());
    }
    for comp in Path::new(sub_trim).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err("Path traversal pada subdir plugin ditolak.".to_string());
        }
    }
    let resolved = resolve_jailed_path(base, sub_trim)?;
    if !resolved.is_dir() {
        return Err(format!("Subfolder plugin '{sub_trim}' bukan direktori."));
    }
    Ok(resolved)
}

fn build_mcp_preview_items(
    mcp: &PluginMcpFile,
) -> (Vec<PluginMcpPreviewItem>, Vec<String>, Vec<String>) {
    let sorted: BTreeMap<&String, &PluginMcpServerDef> = mcp.mcp_servers.iter().collect();
    let mut items = Vec::with_capacity(sorted.len());
    let mut warnings = Vec::new();
    let all_secrets = extract_secret_placeholders(mcp);

    for (key, def) in sorted {
        let url = def.url.as_deref().unwrap_or("").trim().to_string();
        let command = def.command.as_deref().unwrap_or("").trim().to_string();
        let transport = match def.transport.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
            Some(t) if t == "http" || t == "streamable-http" || t == "sse" => "http".to_string(),
            Some(t) if t == "stdio" => "stdio".to_string(),
            _ => {
                if !url.is_empty() {
                    "http".to_string()
                } else {
                    "stdio".to_string()
                }
            }
        };

        let mut env_keys: Vec<String> = def.env.keys().cloned().collect();
        env_keys.sort();
        let mut header_keys: Vec<String> = def.headers.keys().cloned().collect();
        header_keys.sort();

        let mut per_server_secrets = BTreeSet::new();
        collect_placeholders_from_str(&url, &mut per_server_secrets);
        for v in def.env.values() {
            collect_placeholders_from_str(v, &mut per_server_secrets);
        }
        for v in def.headers.values() {
            collect_placeholders_from_str(v, &mut per_server_secrets);
        }
        for a in &def.args {
            collect_placeholders_from_str(a, &mut per_server_secrets);
        }

        if transport == "stdio" && !command.is_empty() {
            let cmd_preview = if def.args.is_empty() {
                command.clone()
            } else {
                format!("{command} {}", def.args.join(" "))
            };
            warnings.push(format!(
                "MCP '{key}' akan men-spawn proses stdio lokal: `{cmd_preview}`"
            ));
        } else if !url.is_empty() {
            warnings.push(format!(
                "MCP '{key}' akan mengirim tool calls ke endpoint HTTP eksternal: `{url}`"
            ));
        }

        items.push(PluginMcpPreviewItem {
            server_key: key.clone(),
            transport,
            command,
            args: def.args.clone(),
            url,
            env_keys,
            header_keys,
            secret_placeholders: per_server_secrets.into_iter().collect(),
        });
    }

    (items, all_secrets, warnings)
}

#[derive(Debug, Clone, Default)]
pub struct PluginSourcePin<'a> {
    pub git_tag: Option<&'a str>,
    pub expected_commit_sha: Option<&'a str>,
    pub vault_id: Option<&'a str>,
    pub vault_entry_id: Option<&'a str>,
    pub update_policy_default: Option<&'a str>,
}

pub fn verify_expected_commit_sha(
    expected: Option<&str>,
    actual: Option<&str>,
) -> Result<(), String> {
    let Some(exp_raw) = expected.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if !is_valid_commit_sha(exp_raw) {
        return Err(format!("expected_commit_sha tidak valid: '{exp_raw}'."));
    }
    let Some(act_raw) = actual.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("Gagal membaca commit SHA (HEAD) dari hasil clone Git.".to_string());
    };
    if !act_raw.eq_ignore_ascii_case(exp_raw) {
        return Err(format!(
            "Commit SHA mismatch: diharapkan '{exp_raw}', tetapi hasil clone adalah '{act_raw}'."
        ));
    }
    Ok(())
}

pub async fn inspect_plugin_source(
    state: &AppState,
    source_type: &str,
    location: &str,
    subdir: Option<&str>,
) -> Result<PluginInstallPreview, String> {
    inspect_plugin_source_pinned(state, source_type, location, subdir, PluginSourcePin::default())
        .await
}

pub async fn inspect_plugin_source_pinned(
    state: &AppState,
    source_type: &str,
    location: &str,
    subdir: Option<&str>,
    pin: PluginSourcePin<'_>,
) -> Result<PluginInstallPreview, String> {
    let stype = source_type.trim().to_ascii_lowercase();
    let loc_trim = location.trim();
    if loc_trim.is_empty() {
        return Err("Lokasi sumber plugin tidak boleh kosong.".to_string());
    }

    let staging_id = format!("stg_{}", &AppState::generate_token()[..8]);
    {
        let mut staging_map = state.plugin_staging.write().await;
        staging_map.retain(|_, entry| {
            let alive = entry.created_at.elapsed().as_secs() <= STAGING_TTL_SECS;
            if !alive {
                if let Some(ref dir) = entry.cleanup_dir {
                    let _ = fs::remove_dir_all(dir);
                }
            }
            alive
        });
    }
    let (cleanup_dir, base_dir, source_label, source_kind, source_ref) = match stype.as_str() {
        "local" => {
            let path = PathBuf::from(loc_trim);
            let canon = fs::canonicalize(&path).map_err(|e| {
                format!("Folder plugin lokal '{loc_trim}' tidak ditemukan: {e}")
            })?;
            if !canon.is_dir() {
                return Err(format!("'{loc_trim}' bukan direktori."));
            }
            (
                None,
                canon.clone(),
                format!("local:{}", clean_path_string(&canon)),
                "local_dir".to_string(),
                None,
            )
        }
        "git" => {
            let validated_url = validate_git_url(loc_trim)?;
            let staging_root = state.plugins_dir().join(".staging").join(&staging_id);
            if staging_root.exists() {
                let _ = fs::remove_dir_all(&staging_root);
            }
            fs::create_dir_all(
                staging_root
                    .parent()
                    .expect("staging dir has parent"),
            )
            .map_err(|e| format!("Gagal membuat direktori staging plugin: {e}"))?;

            let validated_tag = match pin.git_tag.map(str::trim).filter(|s| !s.is_empty()) {
                Some(t) => Some(validate_git_ref_name(t)?),
                None => None,
            };

            let mut cmd = Command::new("git");
            cmd.args(["clone", "--depth", "1"]);
            if let Some(ref tag) = validated_tag {
                cmd.args(["--branch", tag]);
            }
            cmd.args(["--", &validated_url])
                .arg(&staging_root)
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            #[cfg(target_os = "windows")]
            cmd.creation_flags(0x08000000);

            let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
                .await
                .map_err(|_| {
                    let _ = fs::remove_dir_all(&staging_root);
                    "Git clone plugin timeout setelah 60 detik.".to_string()
                })?
                .map_err(|e| {
                    let _ = fs::remove_dir_all(&staging_root);
                    format!("Gagal menjalankan git clone: {e}")
                })?;

            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let _ = fs::remove_dir_all(&staging_root);
                return Err(format!("Git clone plugin gagal: {}", stderr.trim()));
            }
            let canon = fs::canonicalize(&staging_root).unwrap_or_else(|_| staging_root.clone());

            let mut rev_cmd = Command::new("git");
            rev_cmd
                .arg("-C")
                .arg(&canon)
                .args(["rev-parse", "HEAD"])
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            #[cfg(target_os = "windows")]
            rev_cmd.creation_flags(0x08000000);
            let git_sha = tokio::time::timeout(Duration::from_secs(5), rev_cmd.output())
                .await
                .ok()
                .and_then(|r| r.ok())
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty());

            if let Err(err) =
                verify_expected_commit_sha(pin.expected_commit_sha, git_sha.as_deref())
            {
                let _ = fs::remove_dir_all(&canon);
                return Err(err);
            }

            (
                Some(canon.clone()),
                canon,
                format!("git:{validated_url}"),
                "git".to_string(),
                git_sha,
            )
        }
        other => return Err(format!("source_type plugin tidak dikenal: '{other}' (gunakan 'local' atau 'git').")),
    };

    type StagedPluginInspection = (
        PathBuf,
        PluginManifest,
        String,
        Vec<PluginMcpPreviewItem>,
        Vec<SkillSummary>,
        Vec<String>,
        Vec<String>,
        Option<SecurityScanReport>,
    );
    let inspected_res = (|| -> Result<StagedPluginInspection, String> {
        let source_dir = resolve_optional_subdir(&base_dir, subdir)?;
        let has_manifest = find_first_existing_rel(&source_dir, PLUGIN_MANIFEST_CANDIDATES).is_some();
        let mcp_opt = load_plugin_mcp_file(&source_dir)?;
        let has_mcp = mcp_opt.is_some();
        let bundled_skills = scan_plugin_skills_preview(&source_dir);
        if !has_manifest && !has_mcp && bundled_skills.is_empty() {
            return Err("Folder tidak berisi manifest plugin (plugin.json / .claude-plugin / gemini-extension.json), mcp.json, maupun skills/*/SKILL.md yang valid.".to_string());
        }

        let (manifest, mut warnings) = load_or_synthesize_manifest(&source_dir)?;
        let (mcp_items, required_secrets, mcp_warnings) = match mcp_opt {
            Some(ref m) => build_mcp_preview_items(m),
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        warnings.extend(mcp_warnings);
        if !required_secrets.is_empty() {
            warnings.push(format!(
                "Plugin membutuhkan {} secret terenkripsi DPAPI: {}",
                required_secrets.len(),
                required_secrets.join(", ")
            ));
        }

        let security_scan = match scan_directory(&manifest.name, &source_dir) {
            Ok(report) => {
                if !report.findings.is_empty()
                    && matches!(
                        report.max_severity,
                        ScanSeverity::Medium | ScanSeverity::High | ScanSeverity::Critical
                    )
                {
                    warnings.push(format!(
                        "Security scanner menemukan {} temuan (max severity: {:?}).",
                        report.findings.len(),
                        report.max_severity
                    ));
                }
                Some(report)
            }
            Err(err) => {
                warnings.push(format!("Security scan tidak dapat diselesaikan: {err}"));
                None
            }
        };

        let manifest_sha256 = compute_plugin_manifest_hash(&source_dir);
        Ok((
            source_dir,
            manifest,
            manifest_sha256,
            mcp_items,
            bundled_skills,
            required_secrets,
            warnings,
            security_scan,
        ))
    })();

    let (
        source_dir,
        manifest,
        manifest_sha256,
        mcp_servers,
        skills,
        required_secrets,
        warnings,
        security_scan,
    ) = match inspected_res {
        Ok(v) => v,
        Err(e) => {
            if let Some(dir) = cleanup_dir {
                let _ = fs::remove_dir_all(dir);
            }
            return Err(e);
        }
    };

    let mut warnings = warnings;
    let compatibility = check_plugin_compatibility(
        manifest.compatibility.as_ref(),
        CURRENT_AIRLOCK_VERSION,
        CURRENT_PACK_API_VERSION,
    );
    if !compatibility.compatible {
        for reason in &compatibility.reasons {
            warnings.push(format!("Inkompatibel dengan host: {reason}"));
        }
    }

    let normalized_subdir = subdir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mcp_server_keys: Vec<String> = mcp_servers.iter().map(|m| m.server_key.clone()).collect();
    let skill_names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
    let entry = PluginStagingEntry {
        staging_id: staging_id.clone(),
        cleanup_dir,
        source_dir,
        source_label,
        source_kind,
        source_ref,
        source_subdir: normalized_subdir.clone(),
        vault_id: pin
            .vault_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        vault_entry_id: pin
            .vault_entry_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        pinned_tag: pin
            .git_tag
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        update_policy_default: pin
            .update_policy_default
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_update_policy(s).to_string()),
        manifest: manifest.clone(),
        manifest_sha256: manifest_sha256.clone(),
        mcp_server_keys,
        skill_names,
        required_secrets: required_secrets.clone(),
        security_scan: security_scan.clone(),
        compatibility: compatibility.clone(),
        created_at: Instant::now(),
    };
    state
        .plugin_staging
        .write()
        .await
        .insert(staging_id.clone(), entry);

    Ok(PluginInstallPreview {
        staging_id,
        source_type: stype,
        location: loc_trim.to_string(),
        subdir: normalized_subdir,
        manifest,
        manifest_sha256,
        mcp_servers,
        skills,
        required_secrets,
        warnings,
        security_scan,
        compatibility,
    })
}

pub async fn cancel_staging(state: &AppState, staging_id: &str) {
    let removed = state.plugin_staging.write().await.remove(staging_id.trim());
    if let Some(entry) = removed {
        if let Some(dir) = entry.cleanup_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

pub(super) fn copy_plugin_tree_recursive(
    src_root: &Path,
    src_dir: &Path,
    dst_dir: &Path,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    fs::create_dir_all(dst_dir)
        .map_err(|e| format!("Gagal membuat folder tujuan plugin: {e}"))?;
    let entries = fs::read_dir(src_dir)
        .map_err(|e| format!("Gagal membaca direktori sumber plugin: {e}"))?;
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();

    for path in children {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(
            name,
            ".git"
                | "node_modules"
                | ".airlock-meta.json"
                | ".venv"
                | "venv"
                | "__pycache__"
                | ".pytest_cache"
                | ".mypy_cache"
                | ".ruff_cache"
        ) {
            continue;
        }
        let Ok(sym_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        if sym_meta.is_dir() && name == "tests" {
            continue;
        }
        let Ok(canon_src) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon_src.starts_with(src_root) {
            continue;
        }
        let dest_path = dst_dir.join(name);
        if sym_meta.is_dir() {
            copy_plugin_tree_recursive(src_root, &canon_src, &dest_path, file_count, total_bytes)?;
        } else if sym_meta.is_file() {
            *file_count += 1;
            if *file_count > MAX_PLUGIN_COPY_FILES {
                return Err(format!(
                    "Paket plugin melebihi batas maksimum {MAX_PLUGIN_COPY_FILES} file."
                ));
            }
            *total_bytes += sym_meta.len();
            if *total_bytes > MAX_PLUGIN_COPY_BYTES {
                return Err("Ukuran total paket plugin melebihi batas 25 MB.".to_string());
            }
            fs::copy(&canon_src, &dest_path)
                .map_err(|e| format!("Gagal menyalin file plugin '{name}': {e}"))?;
        }
    }
    Ok(())
}

pub async fn confirm_install_plugin(
    state: &AppState,
    staging_id: &str,
    enable_immediately: bool,
    secrets: HashMap<String, String>,
    selected_skills: Option<Vec<String>>,
    selected_mcp_servers: Option<Vec<String>>,
    allow_critical_override: bool,
) -> Result<InstalledPluginRecord, String> {
    let key = staging_id.trim();

    // Enforce security policy gate BEFORE removing the staging entry so the user can retry with override
    {
        let staging_guard = state.plugin_staging.read().await;
        let staged_ref = staging_guard
            .get(key)
            .ok_or_else(|| "Sesi preview/staging plugin tidak ditemukan atau sudah kedaluwarsa.".to_string())?;
        if !staged_ref.compatibility.compatible {
            return Err(format!(
                "Instalasi plugin '{}' diblokir karena tidak kompatibel dengan versi Airlock saat ini: {}",
                staged_ref.manifest.name,
                staged_ref.compatibility.reasons.join("; ")
            ));
        }
        let scan_report = match &staged_ref.security_scan {
            Some(rep) => rep.clone(),
            None => scan_directory(&staged_ref.manifest.name, &staged_ref.source_dir).map_err(
                |e| format!(
                    "Gagal memindai keamanan plugin '{}': {e}",
                    staged_ref.manifest.name
                ),
            )?,
        };
        if let InstallPolicyDecision::Blocked {
            critical_count,
            summary,
        } = evaluate_install_policy(&scan_report, allow_critical_override)
        {
            return Err(format!(
                "Instalasi plugin diblokir oleh kebijakan keamanan ({critical_count} temuan Critical): {summary}. Aktifkan allow_critical_override jika Anda telah mengaudit sumber ini."
            ));
        }
    }

    let staged = state
        .plugin_staging
        .write()
        .await
        .remove(key)
        .ok_or_else(|| "Sesi preview/staging plugin tidak ditemukan atau sudah kedaluwarsa.".to_string())?;

    let plugins_root = state.plugins_dir();
    fs::create_dir_all(&plugins_root)
        .map_err(|e| format!("Gagal membuat direktori plugins: {e}"))?;

    let slug = sanitize_plugin_slug(&staged.manifest.name);
    let plugin_id = format!("plg_{slug}_{}", &AppState::generate_token()[..6]);
    let target_dir = plugins_root.join(&plugin_id);

    let canon_src_root =
        fs::canonicalize(&staged.source_dir).unwrap_or_else(|_| staged.source_dir.clone());
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let copy_res = copy_plugin_tree_recursive(
        &canon_src_root,
        &canon_src_root,
        &target_dir,
        &mut file_count,
        &mut total_bytes,
    );

    if let Some(dir) = staged.cleanup_dir {
        let _ = fs::remove_dir_all(dir);
    }

    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&target_dir);
        return Err(err);
    }

    let canon_target = fs::canonicalize(&target_dir).unwrap_or_else(|_| target_dir.clone());
    let owned_files = compute_owned_file_hashes(&canon_target).unwrap_or_default();

    // Filter MCP servers if user provided a non-empty selective list
    let normalized_selected_mcp: Vec<String> = selected_mcp_servers
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let effective_mcp_keys: Vec<String> = if normalized_selected_mcp.is_empty() {
        staged.mcp_server_keys.clone()
    } else {
        staged
            .mcp_server_keys
            .iter()
            .filter(|k| {
                normalized_selected_mcp
                    .iter()
                    .any(|sel| sel.eq_ignore_ascii_case(k))
            })
            .cloned()
            .collect()
    };
    let mcp_server_ids: Vec<String> = effective_mcp_keys
        .iter()
        .map(|k| format!("{plugin_id}::{k}"))
        .collect();
    let recorded_selected_mcp = if normalized_selected_mcp.is_empty() {
        Vec::new()
    } else {
        effective_mcp_keys
    };

    // Selective skill filtering: keep all files on disk, disable unselected skills in config
    let normalized_selected_skills: Vec<String> = selected_skills
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let unselected_skills: Vec<String> = if normalized_selected_skills.is_empty() {
        Vec::new()
    } else {
        staged
            .skill_names
            .iter()
            .filter(|name| {
                !normalized_selected_skills
                    .iter()
                    .any(|sel| sel.eq_ignore_ascii_case(name))
            })
            .cloned()
            .collect()
    };

    let (pack_id, pack_display_name, pack_builtin_allowlist) = match staged.manifest.pack {
        Some(pack) => (
            crate::config::normalize_pack_id(&pack.id),
            pack.display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            pack.builtin_allowlist
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        ),
        None => (None, None, Vec::new()),
    };

    let runtime_status = if staged.manifest.runtime.is_some() {
        "not_provisioned".to_string()
    } else {
        String::new()
    };

    let record = InstalledPluginRecord {
        id: plugin_id.clone(),
        name: staged.manifest.name,
        version: staged.manifest.version,
        description: staged.manifest.description,
        source: staged.source_label,
        install_dir: clean_path_string(&canon_target),
        enabled: enable_immediately,
        trusted: true,
        manifest_sha256: staged.manifest_sha256,
        mcp_server_ids,
        required_secrets: staged.required_secrets,
        installed_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        source_kind: staged.source_kind,
        source_ref: staged.source_ref,
        selected_skills: normalized_selected_skills,
        selected_mcp_servers: recorded_selected_mcp,
        owned_files,
        last_scan_severity: staged.security_scan.as_ref().map(|r| r.max_severity),
        last_scan_hash: staged.security_scan.as_ref().map(|r| r.content_hash.clone()),
        tool_schema_hashes: BTreeMap::new(),
        pack_id,
        pack_display_name,
        pack_builtin_allowlist,
        runtime: staged.manifest.runtime,
        ui: staged.manifest.ui,
        enabled_extras: Vec::new(),
        runtime_status,
        source_subdir: staged.source_subdir,
        vault_id: staged.vault_id,
        vault_entry_id: staged.vault_entry_id,
        pinned_tag: staged.pinned_tag,
        update_policy: staged
            .update_policy_default
            .as_deref()
            .map(normalize_update_policy)
            .unwrap_or("notify")
            .to_string(),
        dev_override_path: None,
    };

    if let Ok(meta_json) = serde_json::to_string_pretty(&record) {
        let _ = fs::write(canon_target.join(".airlock-meta.json"), meta_json);
    }

    // Store non-empty secrets strictly in DPAPI SecretsStore (never in config.json)
    {
        let mut secs = state.provider_secrets.write().await;
        let mut clean_map = HashMap::new();
        for (k, v) in secrets {
            let kt = k.trim();
            let vt = v.trim();
            if !kt.is_empty() && !vt.is_empty() {
                clean_map.insert(kt.to_string(), vt.to_string());
            }
        }
        if !clean_map.is_empty() {
            secs.plugin_secrets.insert(plugin_id.clone(), clean_map);
            state.secrets_store.save(&secs)?;
        }
    }

    {
        let mut cfg = state.config.write().await;
        for skill_name in &unselected_skills {
            let norm = skill_name.trim().to_ascii_lowercase();
            if !norm.is_empty()
                && !cfg
                    .disabled_skills
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&norm))
            {
                cfg.disabled_skills.push(norm);
            }
        }
        cfg.installed_plugins.push(record.clone());
    }
    state.save_config_state().await;

    if enable_immediately {
        refresh_or_mark_plugin_mcps(state, &plugin_id).await;
    }

    let _ = state.refresh_skills().await;
    Ok(record)
}

/// Checks whether any incoming plugin skill names collide with existing active skills in
/// workspace, global, or another plugin scope (`workspace > global > plugin` precedence).
pub async fn detect_skill_collisions(
    state: &AppState,
    plugin_id: &str,
    incoming_skills: &[String],
) -> Vec<SkillCollisionWarning> {
    if incoming_skills.is_empty() {
        return Vec::new();
    }
    let existing = state.skills_cache.read().await;
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();
    for raw_name in incoming_skills {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            continue;
        }
        for entry in existing.iter() {
            if !entry.summary.name.eq_ignore_ascii_case(trimmed) {
                continue;
            }
            if entry.summary.plugin_id.as_deref() == Some(plugin_id) {
                continue;
            }
            let scope_str = match entry.summary.scope {
                SkillScope::Workspace => "workspace",
                SkillScope::Global => "global",
                SkillScope::Plugin => "plugin",
            };
            warnings.push(SkillCollisionWarning {
                skill_name: trimmed.to_string(),
                shadowed_by_scope: scope_str.to_string(),
                shadowed_by_source: entry.summary.source_label.clone(),
            });
            break;
        }
    }
    warnings
}

fn rename_dir_with_retry(src: &Path, dst: &Path) -> Result<(), String> {
    let attempts = if cfg!(target_os = "windows") { 4 } else { 1 };
    let mut last_err = String::new();
    for attempt in 0..attempts {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                if attempt + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
        }
    }
    Err(format!(
        "Gagal memindahkan direktori '{}' -> '{}': {last_err}",
        clean_path_string(src),
        clean_path_string(dst)
    ))
}

/// Applies a staged plugin update using a transactional atomic swap with Windows-safe MCP process
/// drain, user-state preservation, selective `uv` runtime sync, and automatic rollback on failure.
pub async fn apply_plugin_update(
    state: Arc<AppState>,
    plugin_id: &str,
    staging_id: &str,
    allow_critical_override: bool,
) -> Result<PluginUpdateApplyResult, String> {
    apply_plugin_update_with_hook::<fn(&Path, &InstalledPluginRecord) -> Result<(), String>>(
        state,
        plugin_id,
        staging_id,
        allow_critical_override,
        None,
    )
    .await
}

pub(super) async fn apply_plugin_update_with_hook<F>(
    state: Arc<AppState>,
    plugin_id: &str,
    staging_id: &str,
    allow_critical_override: bool,
    post_swap_healthcheck_hook: Option<F>,
) -> Result<PluginUpdateApplyResult, String>
where
    F: FnOnce(&Path, &InstalledPluginRecord) -> Result<(), String>,
{
    let pid = validate_plugin_id_segment(plugin_id)?;
    let prev_record = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == pid)
            .cloned()
            .ok_or_else(|| format!("Plugin '{pid}' tidak ditemukan."))?
    };

    let key = staging_id.trim();
    // 1. Validate compatibility and security scan BEFORE mutating staging or disk
    {
        let staging_guard = state.plugin_staging.read().await;
        let staged_ref = staging_guard
            .get(key)
            .ok_or_else(|| "Sesi preview/staging update plugin tidak ditemukan atau sudah kedaluwarsa.".to_string())?;
        if !staged_ref.compatibility.compatible {
            return Err(format!(
                "Update plugin '{}' diblokir karena tidak kompatibel dengan versi Airlock saat ini: {}",
                staged_ref.manifest.name,
                staged_ref.compatibility.reasons.join("; ")
            ));
        }
        let scan_report = match &staged_ref.security_scan {
            Some(rep) => rep.clone(),
            None => scan_directory(&staged_ref.manifest.name, &staged_ref.source_dir).map_err(
                |e| format!(
                    "Gagal memindai keamanan update plugin '{}': {e}",
                    staged_ref.manifest.name
                ),
            )?,
        };
        if let InstallPolicyDecision::Blocked {
            critical_count,
            summary,
        } = evaluate_install_policy(&scan_report, allow_critical_override)
        {
            return Err(format!(
                "Update plugin diblokir oleh kebijakan keamanan ({critical_count} temuan Critical): {summary}. Aktifkan allow_critical_override jika Anda telah mengaudit sumber ini."
            ));
        }
    }

    let staged = state
        .plugin_staging
        .write()
        .await
        .remove(key)
        .ok_or_else(|| "Sesi preview/staging update plugin tidak ditemukan atau sudah kedaluwarsa.".to_string())?;

    let plugins_root = state.plugins_dir();
    fs::create_dir_all(&plugins_root)
        .map_err(|e| format!("Gagal membuat direktori plugins: {e}"))?;
    let install_dir = PathBuf::from(&prev_record.install_dir);
    if !install_dir.is_dir() {
        if let Some(ref root) = staged.cleanup_dir {
            let _ = fs::remove_dir_all(root);
        }
        return Err(format!(
            "Direktori instalasi plugin '{}' tidak ditemukan: {}",
            prev_record.name, prev_record.install_dir
        ));
    }

    // 2. Stage copy into sibling `.next_<ts>` directory (same filesystem for atomic rename)
    let ts = chrono::Utc::now().timestamp_millis();
    let parent_dir = install_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| plugins_root.clone());
    let next_dir = parent_dir.join(format!("{pid}.next_{ts}"));
    let rollback_dir = parent_dir.join(format!("{pid}.rollback_{ts}"));

    let canon_src_root =
        fs::canonicalize(&staged.source_dir).unwrap_or_else(|_| staged.source_dir.clone());
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    if let Err(err) = copy_plugin_tree_recursive(
        &canon_src_root,
        &canon_src_root,
        &next_dir,
        &mut file_count,
        &mut total_bytes,
    ) {
        let _ = fs::remove_dir_all(&next_dir);
        if let Some(ref root) = staged.cleanup_dir {
            let _ = fs::remove_dir_all(root);
        }
        return Err(err);
    }

    // Compute dependency fingerprints before swap to decide selective runtime sync
    let old_deps_fp = compute_runtime_deps_fingerprint(&install_dir, prev_record.runtime.as_ref());
    let new_deps_fp = compute_runtime_deps_fingerprint(&next_dir, staged.manifest.runtime.as_ref());

    // Build updated InstalledPluginRecord preserving all user selections, extras, policy, dev_override
    let new_mcp_keys: Vec<String> = staged.mcp_server_keys.clone();
    let preserved_selected_mcp: Vec<String> = if prev_record.selected_mcp_servers.is_empty() {
        Vec::new()
    } else {
        prev_record
            .selected_mcp_servers
            .iter()
            .filter(|k| new_mcp_keys.iter().any(|nk| nk == *k))
            .cloned()
            .collect()
    };
    let effective_mcp_keys: Vec<String> = if preserved_selected_mcp.is_empty() {
        new_mcp_keys.clone()
    } else {
        preserved_selected_mcp.clone()
    };
    let mcp_server_ids: Vec<String> = effective_mcp_keys
        .iter()
        .map(|k| format!("{pid}::{k}"))
        .collect();

    let preserved_selected_skills: Vec<String> = if prev_record.selected_skills.is_empty() {
        Vec::new()
    } else {
        prev_record
            .selected_skills
            .iter()
            .filter(|s| staged.skill_names.iter().any(|ns| ns.eq_ignore_ascii_case(s)))
            .cloned()
            .collect()
    };
    let unselected_skills: Vec<String> = if preserved_selected_skills.is_empty() {
        Vec::new()
    } else {
        staged
            .skill_names
            .iter()
            .filter(|name| {
                !preserved_selected_skills
                    .iter()
                    .any(|sel| sel.eq_ignore_ascii_case(name))
            })
            .cloned()
            .collect()
    };

    let (pack_id, pack_display_name, pack_builtin_allowlist) = match staged.manifest.pack.clone() {
        Some(pack) => (
            crate::config::normalize_pack_id(&pack.id),
            pack.display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            pack.builtin_allowlist
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        ),
        None => (None, None, Vec::new()),
    };

    let owned_files = compute_owned_file_hashes(&next_dir).unwrap_or_default();
    let runtime_status = if staged.manifest.runtime.is_none() {
        String::new()
    } else if prev_record.runtime_status.is_empty() {
        "not_provisioned".to_string()
    } else {
        prev_record.runtime_status.clone()
    };

    let updated_record = InstalledPluginRecord {
        id: prev_record.id.clone(),
        name: staged.manifest.name.clone(),
        version: staged.manifest.version.clone(),
        description: staged.manifest.description.clone(),
        source: prev_record.source.clone(),
        install_dir: prev_record.install_dir.clone(),
        enabled: prev_record.enabled,
        trusted: prev_record.trusted,
        manifest_sha256: staged.manifest_sha256.clone(),
        mcp_server_ids,
        required_secrets: staged.required_secrets.clone(),
        installed_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        source_kind: if prev_record.source_kind.is_empty() {
            staged.source_kind.clone()
        } else {
            prev_record.source_kind.clone()
        },
        source_ref: staged.source_ref.clone().or_else(|| prev_record.source_ref.clone()),
        selected_skills: preserved_selected_skills,
        selected_mcp_servers: preserved_selected_mcp,
        owned_files,
        last_scan_severity: staged.security_scan.as_ref().map(|r| r.max_severity),
        last_scan_hash: staged.security_scan.as_ref().map(|r| r.content_hash.clone()),
        tool_schema_hashes: prev_record.tool_schema_hashes.clone(),
        pack_id,
        pack_display_name,
        pack_builtin_allowlist,
        runtime: staged.manifest.runtime.clone(),
        ui: staged.manifest.ui.clone(),
        enabled_extras: prev_record.enabled_extras.clone(),
        runtime_status,
        source_subdir: staged
            .source_subdir
            .clone()
            .or_else(|| prev_record.source_subdir.clone()),
        vault_id: staged.vault_id.clone().or_else(|| prev_record.vault_id.clone()),
        vault_entry_id: staged
            .vault_entry_id
            .clone()
            .or_else(|| prev_record.vault_entry_id.clone()),
        pinned_tag: staged
            .pinned_tag
            .clone()
            .or_else(|| prev_record.pinned_tag.clone()),
        update_policy: prev_record.update_policy.clone(),
        dev_override_path: prev_record.dev_override_path.clone(),
    };

    // 3. Graceful Drain (Windows-Safe): terminate active MCP child processes owned by this plugin
    let _drained = state
        .mcp_hub
        .drain_servers(&prev_record.mcp_server_ids, 3000)
        .await;

    // 4. Atomic Directory Swap: install_dir -> rollback_dir, next_dir -> install_dir
    if let Err(err) = rename_dir_with_retry(&install_dir, &rollback_dir) {
        let _ = fs::remove_dir_all(&next_dir);
        if let Some(ref root) = staged.cleanup_dir {
            let _ = fs::remove_dir_all(root);
        }
        return Err(format!(
            "Gagal mengarsipkan versi lama plugin '{}' sebelum swap (tidak ada perubahan dilakukan): {err}",
            prev_record.name
        ));
    }

    if let Err(err) = rename_dir_with_retry(&next_dir, &install_dir) {
        let _ = rename_dir_with_retry(&rollback_dir, &install_dir);
        let _ = fs::remove_dir_all(&next_dir);
        if let Some(ref root) = staged.cleanup_dir {
            let _ = fs::remove_dir_all(root);
        }
        return Err(format!(
            "Gagal memindahkan versi baru plugin '{}' ke install_dir (rollback otomatis berhasil): {err}",
            prev_record.name
        ));
    }

    // 5. Write metadata & run post-swap healthcheck with automatic rollback on ANY failure
    let healthcheck_res: Result<(), String> = (|| {
        if let Ok(meta_json) = serde_json::to_string_pretty(&updated_record) {
            fs::write(install_dir.join(".airlock-meta.json"), meta_json)
                .map_err(|e| format!("Gagal menulis .airlock-meta.json: {e}"))?;
        }
        let manifest_path = install_dir.join("plugin.json");
        if manifest_path.is_file() {
            let raw = fs::read_to_string(&manifest_path)
                .map_err(|e| format!("Gagal membaca plugin.json pasca-swap: {e}"))?;
            serde_json::from_str::<PluginManifest>(&raw)
                .map_err(|e| format!("plugin.json pasca-swap tidak valid: {e}"))?;
        }
        let mcp_path = install_dir.join("mcp.json");
        if mcp_path.is_file() {
            let raw = fs::read_to_string(&mcp_path)
                .map_err(|e| format!("Gagal membaca mcp.json pasca-swap: {e}"))?;
            serde_json::from_str::<PluginMcpFile>(&raw)
                .map_err(|e| format!("mcp.json pasca-swap tidak valid: {e}"))?;
        }
        let mut used_ns = HashSet::new();
        let _ = materialize_plugin_mcp_configs_with_runtime(
            &updated_record,
            None,
            &mut used_ns,
            None,
            None,
        );
        if let Some(hook) = post_swap_healthcheck_hook {
            hook(&install_dir, &updated_record)?;
        }
        Ok(())
    })();

    if let Err(reason) = healthcheck_res {
        // Automatic rollback: stop any processes, remove broken install_dir, restore rollback_dir
        let _ = state
            .mcp_hub
            .drain_servers(&updated_record.mcp_server_ids, 2000)
            .await;
        let _ = remove_dir_jailed_blocking(&plugins_root, &install_dir);
        let rollback_ok = rename_dir_with_retry(&rollback_dir, &install_dir);
        if let Some(ref root) = staged.cleanup_dir {
            let _ = fs::remove_dir_all(root);
        }
        return match rollback_ok {
            Ok(()) => Err(format!(
                "Update plugin '{}' gagal saat healthcheck dan telah di-rollback otomatis ke v{}: {reason}",
                prev_record.name, prev_record.version
            )),
            Err(rb_err) => Err(format!(
                "Update plugin '{}' gagal saat healthcheck ({reason}) dan rollback mengalami kendala: {rb_err}",
                prev_record.name
            )),
        };
    }

    // 6. Commit updated InstalledPluginRecord (secrets in provider_secrets stay keyed by plugin_id)
    {
        let mut cfg = state.config.write().await;
        if let Some(slot) = cfg.installed_plugins.iter_mut().find(|p| p.id == pid) {
            *slot = updated_record.clone();
        }
        for skill_name in &unselected_skills {
            let norm = skill_name.trim().to_ascii_lowercase();
            if !norm.is_empty()
                && !cfg
                    .disabled_skills
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&norm))
            {
                cfg.disabled_skills.push(norm);
            }
        }
    }
    state.save_config_state().await;

    // Cleanup rollback dir and staging root now that update is committed
    let _ = remove_dir_jailed_blocking(&plugins_root, &rollback_dir);
    if let Some(ref root) = staged.cleanup_dir {
        let _ = fs::remove_dir_all(root);
    }

    // 7. Selective runtime sync: ONLY if dependency manifests changed and runtime was provisioned
    let mut warnings = Vec::new();
    let mut runtime_sync_triggered = false;
    let mut runtime_sync_job_id = None;
    if updated_record.runtime.is_some() && old_deps_fp != new_deps_fp {
        let rt_provisioned = state
            .plugin_runtime_dir(&pid)
            .map(|rt_dir| {
                rt_dir
                    .parent()
                    .is_some_and(|root| is_plugin_runtime_provisioned(root, &pid))
            })
            .unwrap_or(false);
        if prev_record.runtime_status == "ready" || rt_provisioned {
            runtime_sync_triggered = true;
            match sync_plugin_runtime(
                Arc::clone(&state),
                &pid,
                updated_record.enabled_extras.clone(),
            )
            .await
            {
                Ok(sync_res) => {
                    runtime_sync_job_id = Some(sync_res.job.job_id);
                }
                Err(sync_err) => {
                    warnings.push(format!(
                        "Dependency runtime berubah, tetapi sync otomatis gagal dimulai (cache model tetap aman): {sync_err}"
                    ));
                }
            }
        }
    }

    if updated_record.enabled {
        refresh_or_mark_plugin_mcps(&state, &pid).await;
    }

    let _ = state.refresh_skills().await;
    let skill_collisions = detect_skill_collisions(&state, &pid, &staged.skill_names).await;

    Ok(PluginUpdateApplyResult {
        plugin: updated_record.clone(),
        previous_version: prev_record.version,
        next_version: updated_record.version,
        runtime_sync_triggered,
        runtime_sync_job_id,
        skill_collisions,
        warnings,
    })
}

pub(super) async fn refresh_or_mark_plugin_mcps(state: &AppState, plugin_id: &str) {
    let plugin_cfgs: Vec<DownstreamMcpConfig> = state
        .resolved_downstream_mcps()
        .await
        .into_iter()
        .filter(|c| c.plugin_id.as_deref() == Some(plugin_id))
        .collect();
    if plugin_cfgs.is_empty() {
        return;
    }
    let ready_cfgs = state.filter_ready_downstream_mcps(&plugin_cfgs).await;
    for cfg in ready_cfgs {
        if state
            .mcp_hub
            .refresh_server(&state.http_client, &cfg)
            .await
            .is_ok()
        {
            if let Some(cache_path) = state.mcp_tool_cache_path() {
                state
                    .mcp_hub
                    .save_tool_cache_for_server(&cfg.id, &cache_path)
                    .await;
            }
        }
    }
}

pub async fn toggle_plugin(state: &AppState, plugin_id: &str, enabled: bool) -> Result<(), String> {
    let server_ids = {
        let mut cfg = state.config.write().await;
        let Some(rec) = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
        else {
            return Err(format!("Plugin '{plugin_id}' tidak ditemukan."));
        };
        rec.enabled = enabled;
        if enabled {
            rec.trusted = true;
        }
        rec.mcp_server_ids.clone()
    };

    state.save_config_state().await;

    if enabled {
        refresh_or_mark_plugin_mcps(state, plugin_id).await;
    } else {
        for sid in server_ids {
            state.mcp_hub.remove_server(&sid).await;
        }
    }

    let _ = state.refresh_skills().await;
    Ok(())
}

pub async fn update_plugin_secrets(
    state: &AppState,
    plugin_id: &str,
    secrets: HashMap<String, String>,
) -> Result<(), String> {
    let is_enabled = {
        let cfg = state.config.read().await;
        let Some(rec) = cfg.installed_plugins.iter().find(|p| p.id == plugin_id) else {
            return Err(format!("Plugin '{plugin_id}' tidak ditemukan."));
        };
        rec.enabled
    };

    {
        let mut secs = state.provider_secrets.write().await;
        let entry = secs
            .plugin_secrets
            .entry(plugin_id.to_string())
            .or_default();
        for (k, v) in secrets {
            let kt = k.trim();
            if kt.is_empty() {
                continue;
            }
            let vt = v.trim();
            if vt == "__CLEAR__" {
                entry.remove(kt);
            } else if !vt.is_empty() {
                entry.insert(kt.to_string(), vt.to_string());
            }
        }
        if entry.is_empty() {
            secs.plugin_secrets.remove(plugin_id);
        }
        state.secrets_store.save(&secs)?;
    }

    if is_enabled {
        refresh_or_mark_plugin_mcps(state, plugin_id).await;
    }

    Ok(())
}

fn remove_empty_dirs_bottom_up(root: &Path, dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            remove_empty_dirs_bottom_up(root, &path);
        }
    }
    if let Ok(mut remaining) = fs::read_dir(dir) {
        if remaining.next().is_none() && (dir == root || dir.starts_with(root)) {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn is_safe_relative_owned_path(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute() || rel.trim().is_empty() {
        return false;
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return false;
        }
    }
    true
}

pub async fn uninstall_plugin(state: &AppState, plugin_id: &str) -> Result<(), String> {
    uninstall_plugin_with_options(state, plugin_id, true).await
}

pub async fn uninstall_plugin_with_options(
    state: &AppState,
    plugin_id: &str,
    purge_runtime: bool,
) -> Result<(), String> {
    let removed = {
        let mut cfg = state.config.write().await;
        let Some(idx) = cfg.installed_plugins.iter().position(|p| p.id == plugin_id) else {
            return Err(format!("Plugin '{plugin_id}' tidak ditemukan."));
        };
        cfg.installed_plugins.remove(idx)
    };

    for sid in &removed.mcp_server_ids {
        state.mcp_hub.remove_server(sid).await;
    }

    {
        let mut secs = state.provider_secrets.write().await;
        if secs.plugin_secrets.remove(plugin_id).is_some() {
            let _ = state.secrets_store.save(&secs);
        }
    }

    let plugins_root = fs::canonicalize(state.plugins_dir()).unwrap_or_else(|_| state.plugins_dir());
    let install_path = PathBuf::from(&removed.install_dir);
    if let Ok(canon_install) = fs::canonicalize(&install_path) {
        if canon_install.starts_with(&plugins_root) && canon_install != plugins_root {
            if !removed.owned_files.is_empty() {
                for rel_path in removed.owned_files.keys() {
                    if !is_safe_relative_owned_path(rel_path) {
                        continue;
                    }
                    let candidate = canon_install.join(rel_path);
                    if let Ok(meta) = fs::symlink_metadata(&candidate) {
                        if meta.file_type().is_file() || meta.file_type().is_symlink() {
                            let _ = fs::remove_file(&candidate);
                        }
                    }
                }
                let meta_file = canon_install.join(".airlock-meta.json");
                if meta_file.is_file() {
                    let _ = fs::remove_file(&meta_file);
                }
                remove_empty_dirs_bottom_up(&canon_install, &canon_install);
            } else {
                // Backward-compat fallback for legacy plugins without owned_files manifest
                let _ = fs::remove_dir_all(canon_install);
            }
        }
    }

    if purge_runtime {
        let rt_root = state.plugin_runtimes_root();
        let cache_root = state.plugin_caches_root();
        if let (Ok(rt_dir), Ok(cache_dir)) = (
            state.plugin_runtime_dir(plugin_id),
            state.plugin_cache_dir(plugin_id),
        ) {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = remove_dir_jailed_blocking(&rt_root, &rt_dir);
                let _ = remove_dir_jailed_blocking(&cache_root, &cache_dir);
            })
            .await;
        }
    }
    state.plugin_disk_usage_cache.write().await.remove(plugin_id);

    state.save_config_state().await;
    let _ = state.refresh_skills().await;
    Ok(())
}

pub fn cleanup_stale_staging(plugins_dir: &Path) {
    let staging_dir = plugins_dir.join(".staging");
    let Ok(entries) = fs::read_dir(&staging_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if let Ok(age) = now.duration_since(modified) {
                    if age.as_secs() > STAGING_TTL_SECS {
                        let _ = fs::remove_dir_all(path);
                    }
                }
            }
        }
    }
}

pub fn build_plugin_summaries(
    plugins: &[InstalledPluginRecord],
    secrets: &ProviderSecrets,
    skills: &[SkillEntry],
) -> Vec<PluginSummary> {
    build_plugin_summaries_with_runtime(
        plugins,
        secrets,
        skills,
        &HashMap::new(),
        Path::new(""),
    )
}

pub fn build_plugin_summaries_with_runtime(
    plugins: &[InstalledPluginRecord],
    secrets: &ProviderSecrets,
    skills: &[SkillEntry],
    disk_cache: &HashMap<String, PluginDiskUsage>,
    runtimes_root: &Path,
) -> Vec<PluginSummary> {
    plugins
        .iter()
        .map(|p| {
            let stored = secrets.plugin_secrets.get(&p.id);
            let mut missing = Vec::new();
            let mut configured = Vec::new();
            for req in &p.required_secrets {
                let has_val = stored
                    .and_then(|m| m.get(req))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if has_val {
                    configured.push(req.clone());
                } else {
                    missing.push(req.clone());
                }
            }
            let skills_count = skills
                .iter()
                .filter(|s| {
                    s.summary.scope == SkillScope::Plugin
                        && s.summary.plugin_id.as_deref() == Some(p.id.as_str())
                })
                .count();
            let effective_pack = effective_plugin_pack(p);
            let effective_rt = effective_plugin_runtime(p);
            let effective_ui = effective_plugin_ui(p);
            let runtime_status = if p.runtime_status == "syncing" || p.runtime_status == "error" {
                p.runtime_status.clone()
            } else if effective_rt.is_some() {
                if is_plugin_runtime_provisioned(runtimes_root, &p.id) {
                    "ready".to_string()
                } else {
                    "not_provisioned".to_string()
                }
            } else {
                String::new()
            };
            let usage = disk_cache.get(&p.id);

            PluginSummary {
                id: p.id.clone(),
                name: p.name.clone(),
                version: p.version.clone(),
                description: p.description.clone(),
                source: p.source.clone(),
                install_dir: p.install_dir.clone(),
                enabled: p.enabled,
                trusted: p.trusted,
                manifest_sha256: p.manifest_sha256.clone(),
                mcp_servers_count: p.mcp_server_ids.len(),
                skills_count,
                required_secrets: p.required_secrets.clone(),
                missing_secrets: missing,
                configured_secrets: configured,
                installed_at: p.installed_at.clone(),
                source_kind: p.source_kind.clone(),
                last_scan_severity: p.last_scan_severity,
                owned_files_count: p.owned_files.len(),
                pack_id: effective_pack.as_ref().map(|pk| pk.id.clone()),
                pack_display_name: effective_pack.and_then(|pk| pk.display_name),
                runtime_kind: effective_rt.as_ref().map(|rt| rt.kind.clone()),
                runtime_status,
                runtime_extras: effective_rt
                    .map(|rt| rt.extras)
                    .unwrap_or_default(),
                enabled_extras: p.enabled_extras.clone(),
                runtime_bytes: usage.map(|u| u.runtime_bytes).unwrap_or(0),
                cache_bytes: usage.map(|u| u.cache_bytes).unwrap_or(0),
                total_disk_bytes: usage.map(|u| u.total_bytes).unwrap_or(0),
                has_ui: effective_ui
                    .as_ref()
                    .is_some_and(|u| !u.entry.trim().is_empty()),
                ui_title: effective_ui.as_ref().and_then(|u| u.title.clone()),
                ui_icon: effective_ui.as_ref().and_then(|u| u.icon.clone()),
                ui_entry: effective_ui
                    .as_ref()
                    .map(|u| u.entry.trim().to_string())
                    .filter(|s| !s.is_empty()),
                ui_nav_group: effective_ui.and_then(|u| {
                    u.nav_group
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                }),
                source_subdir: p.source_subdir.clone(),
                vault_id: p.vault_id.clone(),
                pinned_tag: p.pinned_tag.clone(),
                update_policy: normalize_update_policy(&p.update_policy).to_string(),
                dev_override_path: p.dev_override_path.clone(),
            }
        })
        .collect()
}
