use crate::state::AppState;
use crate::workspace::{clean_path_string, paths_equal};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AirPackRuntimeKind {
    FirstPartyNative,
    PluginProcess,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AirPackUiKind {
    NativeShellView,
    SandboxedMicroUi,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AirPackDescriptor {
    pub pack_id: String,
    pub display_name: String,
    pub version: String,
    pub runtime_kind: AirPackRuntimeKind,
    pub ui_kind: AirPackUiKind,
    pub nav_group: String,
    pub enabled: bool,
    pub plugin_id: Option<String>,
    pub webmcp_query: String,
    pub capabilities: Vec<String>,
    pub accepts_handoff_types: Vec<String>,
    #[serde(default)]
    pub builtin_allowlist: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnifiedWorkspaceRecord {
    pub id: String,
    pub alias: String,
    pub display_name: String,
    pub root_path: String,
    pub pack_id: String,
    pub guardrail_mode: Option<String>,
    pub is_default_for_pack: bool,
    pub enabled: bool,
    pub exists: bool,
}

/// Returns the first-party native AirPack descriptor for CodeAir (`pack=code`).
pub fn codeair_descriptor() -> AirPackDescriptor {
    AirPackDescriptor {
        pack_id: "code".to_string(),
        display_name: "CodeAir".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime_kind: AirPackRuntimeKind::FirstPartyNative,
        ui_kind: AirPackUiKind::NativeShellView,
        nav_group: "apps".to_string(),
        enabled: true,
        plugin_id: None,
        webmcp_query: "?profile=compact&mode=task&pack=code".to_string(),
        capabilities: vec![
            "git".to_string(),
            "lsp".to_string(),
            "surgical_edit".to_string(),
            "jobs".to_string(),
            "checkpoints".to_string(),
            "handoff".to_string(),
        ],
        accepts_handoff_types: vec![
            "artifact_file".to_string(),
            "summary_note".to_string(),
            "benchmark_data".to_string(),
            "spec_markdown".to_string(),
        ],
        builtin_allowlist: Vec::new(),
    }
}

/// Lists all registered AirPacks in deterministic order:
/// 1) First-party native packs (`CodeAir`)
/// 2) Installed domain packs (`NotebookAir`, etc.) sorted by display name.
pub async fn list_airpacks(state: &AppState) -> Vec<AirPackDescriptor> {
    let mut packs = vec![codeair_descriptor()];

    let installed = {
        let cfg = state.config.read().await;
        cfg.installed_plugins.clone()
    };

    let mut domain_packs: Vec<AirPackDescriptor> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    seen_ids.insert("code".to_string());

    for plg in installed {
        let Some(pack_id) = plg
            .pack_id
            .as_deref()
            .and_then(crate::config::normalize_pack_id)
        else {
            continue;
        };
        if !seen_ids.insert(pack_id.clone()) {
            continue;
        }
        let display_name = plg
            .pack_display_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                plg.ui
                    .as_ref()
                    .and_then(|u| u.title.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| plg.name.clone());
        let nav_group = plg
            .ui
            .as_ref()
            .and_then(|u| u.nav_group.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "apps".to_string());
        let ui_kind = if plg.ui.is_some() {
            AirPackUiKind::SandboxedMicroUi
        } else {
            AirPackUiKind::NativeShellView
        };

        let mut builtin_allowlist: Vec<String> = crate::plugins::effective_plugin_pack(&plg)
            .map(|p| p.builtin_allowlist)
            .unwrap_or_default();
        if builtin_allowlist.is_empty() {
            builtin_allowlist = crate::plugins::DEFAULT_NON_CODE_PACK_BUILTINS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
        } else {
            for core_handoff_tool in ["core_handoff_propose", "core_handoff_list"] {
                if !builtin_allowlist.iter().any(|t| t == core_handoff_tool) {
                    builtin_allowlist.push(core_handoff_tool.to_string());
                }
            }
        }

        domain_packs.push(AirPackDescriptor {
            pack_id: pack_id.clone(),
            display_name,
            version: plg.version.clone(),
            runtime_kind: AirPackRuntimeKind::PluginProcess,
            ui_kind,
            nav_group,
            enabled: plg.enabled,
            plugin_id: Some(plg.id.clone()),
            webmcp_query: format!("?profile=compact&mode=task&pack={pack_id}"),
            capabilities: vec!["domain_mcp".to_string(), "handoff".to_string()],
            accepts_handoff_types: vec![
                "artifact_file".to_string(),
                "summary_note".to_string(),
                "benchmark_data".to_string(),
                "spec_markdown".to_string(),
            ],
            builtin_allowlist,
        });
    }

    domain_packs.sort_by_key(|a| a.display_name.to_lowercase());
    packs.extend(domain_packs);
    packs
}

/// Enforces the strict `1 Workspace = 1 Primary Pack` invariant across CodeAir (`config.workspaces`)
/// and all Domain Packs (`pack_workspaces.json`).
pub async fn assert_path_pack_exclusive(
    state: &AppState,
    target_pack_id: &str,
    clean_path: &str,
) -> Result<(), String> {
    let target = crate::config::normalize_pack_id(target_pack_id)
        .ok_or_else(|| format!("pack_id tidak valid: '{target_pack_id}'"))?;

    if target != "code" {
        let code_workspaces = {
            let cfg = state.config.read().await;
            cfg.workspaces.clone()
        };
        if let Some(conflict) = code_workspaces
            .iter()
            .find(|w| paths_equal(&w.path, clean_path))
        {
            return Err(format!(
                "Folder '{}' sudah terdaftar di CodeAir (@{}). AirLock menerapkan 1 Workspace = 1 Primary Pack; gunakan Cross-Pack Handoff untuk bertukar artefak.",
                clean_path, conflict.alias
            ));
        }
    }

    let domain_map = crate::plugins::list_all_pack_workspaces_map(state);
    for (existing_pack, pack_state) in domain_map {
        if existing_pack == target {
            continue;
        }
        if let Some(conflict) = pack_state
            .workspaces
            .iter()
            .find(|w| paths_equal(&w.path, clean_path))
        {
            return Err(format!(
                "Folder '{}' sudah terdaftar untuk pack '{}' ({}). AirLock menerapkan 1 Workspace = 1 Primary Pack; gunakan Cross-Pack Handoff untuk bertukar artefak.",
                clean_path, existing_pack, conflict.name
            ));
        }
    }

    Ok(())
}

/// Resolves the active or requested workspace strictly inside the given domain pack
/// (`pack_workspaces.json`), enforcing `1 Workspace = 1 Primary Pack` at tool execution time.
pub async fn resolve_domain_pack_workspace(
    state: &AppState,
    pack_id: &str,
    requested: Option<&str>,
    pinned_connection_ws: Option<&str>,
) -> Result<crate::workspace::ResolvedWorkspace, String> {
    let key = crate::config::normalize_pack_id(pack_id)
        .filter(|k| k != "code")
        .ok_or_else(|| format!("pack_id domain tidak valid: '{pack_id}'"))?;

    let pack_state = crate::plugins::list_pack_workspaces(state, &key).await?;
    if pack_state.workspaces.is_empty() {
        return Err(format!(
            "Pack '{}' belum memiliki workspace terdaftar (1 Workspace = 1 Primary Pack). Tambahkan folder di AirLock -> Apps -> {} terlebih dahulu.",
            key, key
        ));
    }

    let matches_entry = |entry: &crate::plugins::PackWorkspaceEntry, raw_query: &str| -> bool {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return false;
        }
        let clean_alias = trimmed.strip_prefix('@').unwrap_or(trimmed).trim();
        if entry.id == trimmed
            || (!clean_alias.is_empty()
                && (entry.name.eq_ignore_ascii_case(clean_alias)
                    || crate::workspace::sanitize_alias(&entry.name)
                        .eq_ignore_ascii_case(clean_alias)))
            || paths_equal(&entry.path, trimmed)
        {
            return true;
        }
        let q_path = Path::new(trimmed);
        if q_path.exists() {
            if let Ok(canon) = std::fs::canonicalize(q_path) {
                let canon_str = clean_path_string(&canon);
                return paths_equal(&entry.path, &canon_str);
            }
        }
        false
    };

    let pin_key = pinned_connection_ws
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let req_key = requested.map(str::trim).filter(|s| !s.is_empty());

    let selected = if let Some(pin) = pin_key {
        let pin_entry = pack_state
            .workspaces
            .iter()
            .find(|w| matches_entry(w, pin))
            .ok_or_else(|| {
                format!(
                    "Workspace ter-pin '{}' bukan milik pack '{}' (1 Workspace = 1 Primary Pack). Daftarkan folder khusus di pack '{}' atau gunakan Cross-Pack Handoff.",
                    pin, key, key
                )
            })?;
        if let Some(req) = req_key {
            let req_entry = pack_state
                .workspaces
                .iter()
                .find(|w| matches_entry(w, req))
                .ok_or_else(|| {
                    format!(
                        "Workspace '{}' bukan milik pack '{}' (1 Workspace = 1 Primary Pack). Daftarkan folder khusus di pack '{}' atau gunakan Cross-Pack Handoff.",
                        req, key, key
                    )
                })?;
            if req_entry.id != pin_entry.id {
                return Err(format!(
                    "Koneksi pack '{}' di-pin ke workspace '{}'; akses lintas-workspace ke '{}' ditolak.",
                    key, pin_entry.name, req
                ));
            }
        }
        pin_entry
    } else if let Some(req) = req_key {
        pack_state
            .workspaces
            .iter()
            .find(|w| matches_entry(w, req))
            .ok_or_else(|| {
                format!(
                    "Workspace '{}' bukan milik pack '{}' (1 Workspace = 1 Primary Pack). Daftarkan folder khusus di pack '{}' atau gunakan Cross-Pack Handoff.",
                    req, key, key
                )
            })?
    } else {
        let active_id = pack_state.active_id.as_deref().unwrap_or("");
        pack_state
            .workspaces
            .iter()
            .find(|w| w.id == active_id)
            .unwrap_or(&pack_state.workspaces[0])
    };

    let (canon_root, clean_path) =
        crate::workspace::normalize_clean_path(Path::new(&selected.path)).map_err(|_| {
            format!(
                "Folder workspace '{}' untuk pack '{}' tidak ditemukan di disk: {}",
                selected.name, key, selected.path
            )
        })?;

    let global_guardrail = state.guardrail_mode.read().await.clone();
    let global_allow_sensitive = state
        .allow_sensitive_reads
        .load(std::sync::atomic::Ordering::SeqCst);
    let global_patterns = state.config.read().await.sensitive_deny_patterns.clone();

    Ok(crate::workspace::ResolvedWorkspace {
        id: selected.id.clone(),
        alias: crate::workspace::sanitize_alias(&selected.name),
        canon_root,
        clean_path,
        effective_guardrail: crate::workspace::effective_guardrail_mode(&global_guardrail, None),
        effective_allow_sensitive: global_allow_sensitive,
        effective_sensitive_patterns: global_patterns,
    })
}

/// Returns all workspaces belonging to a specific `pack_id` in unified format.
pub async fn list_workspaces_by_pack(
    state: &AppState,
    pack_id: &str,
) -> Result<Vec<UnifiedWorkspaceRecord>, String> {
    let key = crate::config::normalize_pack_id(pack_id)
        .ok_or_else(|| format!("pack_id tidak valid: '{pack_id}'"))?;

    if key == "code" {
        let (workspaces, cfg_def) = {
            let cfg = state.config.read().await;
            (cfg.workspaces.clone(), cfg.default_workspace_id.clone())
        };
        let state_def = state.default_workspace_id.read().await.clone();
        let def_id = if !state_def.is_empty() {
            state_def
        } else {
            cfg_def.unwrap_or_default()
        };

        return Ok(workspaces
            .into_iter()
            .map(|w| {
                let exists = Path::new(&w.path).is_dir();
                let display_name = Path::new(&w.path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| w.alias.clone());
                let is_default = w.id == def_id;
                UnifiedWorkspaceRecord {
                    id: w.id,
                    alias: w.alias,
                    display_name,
                    root_path: clean_path_string(Path::new(&w.path)),
                    pack_id: "code".to_string(),
                    guardrail_mode: w.guardrail_override,
                    is_default_for_pack: is_default,
                    enabled: w.enabled,
                    exists,
                }
            })
            .collect());
    }

    let pack_state = crate::plugins::list_pack_workspaces(state, &key).await?;
    let active_id = pack_state.active_id.unwrap_or_default();
    Ok(pack_state
        .workspaces
        .into_iter()
        .map(|w| {
            let alias = w
                .name
                .trim()
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                .collect::<String>();
            let is_default = w.id == active_id;
            UnifiedWorkspaceRecord {
                id: w.id,
                alias: if alias.is_empty() { "workspace".to_string() } else { alias },
                display_name: w.name,
                root_path: w.path,
                pack_id: key.clone(),
                guardrail_mode: None,
                is_default_for_pack: is_default,
                enabled: true,
                exists: w.exists,
            }
        })
        .collect())
}

/// Infers the owning `pack_id` for an audit entry when not explicitly stamped.
pub fn infer_audit_pack_id(source: &str, tool_name: &str) -> String {
    if tool_name == "cross_pack_handoff" || tool_name.starts_with("core_handoff_") {
        return "handoff".to_string();
    }
    if let Some((ns, _)) = tool_name.split_once("__") {
        if let Some(norm) = crate::config::normalize_pack_id(ns) {
            return norm;
        }
    }
    if let Some(rest) = source.split("pack=").nth(1) {
        let raw = rest
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .next()
            .unwrap_or("");
        if let Some(norm) = crate::config::normalize_pack_id(raw) {
            return norm;
        }
    }
    if matches!(
        tool_name,
        "guardrail_seal" | "plugin_install" | "plugin_uninstall" | "tunnel" | "oauth"
    ) {
        return "core".to_string();
    }
    "code".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{InstalledPluginRecord, PluginUiManifest};
    use crate::workspace::WorkspaceProfile;
    use std::fs;

    #[tokio::test]
    async fn test_list_airpacks_returns_codeair_and_domain_pack() {
        let tmp = std::env::temp_dir().join(format!(
            "airlock_packs_list_{}",
            AppState::generate_token()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let mut state = AppState::new(tmp.clone());
        state.data_dir = Some(tmp.join("data"));

        {
            let mut cfg = state.config.write().await;
            cfg.installed_plugins.push(InstalledPluginRecord {
                id: "plg_notebook_1".to_string(),
                name: "airlock-notebook".to_string(),
                version: "0.2.0".to_string(),
                description: "Academic pack".to_string(),
                source: "local".to_string(),
                install_dir: tmp.display().to_string(),
                enabled: true,
                trusted: true,
                manifest_sha256: "abc".to_string(),
                mcp_server_ids: vec![],
                required_secrets: vec![],
                installed_at: "2026-12-11T00:00:00Z".to_string(),
                source_kind: "local".to_string(),
                source_ref: None,
                selected_skills: vec![],
                selected_mcp_servers: vec![],
                owned_files: Default::default(),
                last_scan_severity: None,
                last_scan_hash: None,
                tool_schema_hashes: Default::default(),
                pack_id: Some("notebook".to_string()),
                pack_display_name: Some("NotebookAir".to_string()),
                pack_builtin_allowlist: vec!["list_workspaces".to_string()],
                runtime: None,
                ui: Some(PluginUiManifest {
                    entry: "ui/index.html".to_string(),
                    title: Some("NotebookAir".to_string()),
                    icon: Some("book-open".to_string()),
                    nav_group: Some("apps".to_string()),
                }),
                enabled_extras: vec![],
                runtime_status: "ready".to_string(),
                ..Default::default()
            });
        }

        let packs = list_airpacks(&state).await;
        assert_eq!(packs.len(), 2);
        assert_eq!(packs[0].pack_id, "code");
        assert_eq!(packs[0].display_name, "CodeAir");
        assert_eq!(packs[0].runtime_kind, AirPackRuntimeKind::FirstPartyNative);
        assert_eq!(packs[0].ui_kind, AirPackUiKind::NativeShellView);

        assert_eq!(packs[1].pack_id, "notebook");
        assert_eq!(packs[1].display_name, "NotebookAir");
        assert_eq!(packs[1].runtime_kind, AirPackRuntimeKind::PluginProcess);
        assert_eq!(packs[1].ui_kind, AirPackUiKind::SandboxedMicroUi);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_assert_path_pack_exclusive_blocks_cross_pack_collision() {
        let tmp = std::env::temp_dir().join(format!(
            "airlock_packs_excl_{}",
            AppState::generate_token()
        ));
        let repo_dir = tmp.join("my-repo");
        let research_dir = tmp.join("my-research");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&research_dir).unwrap();

        let mut state = AppState::new(repo_dir.clone());
        state.data_dir = Some(tmp.join("data"));
        let clean_repo = clean_path_string(&fs::canonicalize(&repo_dir).unwrap());
        let clean_research = clean_path_string(&fs::canonicalize(&research_dir).unwrap());

        {
            let mut cfg = state.config.write().await;
            cfg.workspaces = vec![WorkspaceProfile {
                id: "ws-repo".to_string(),
                alias: "my-repo".to_string(),
                path: clean_repo.clone(),
                enabled: true,
                guardrail_override: None,
                allow_sensitive_override: None,
                extra_sensitive_patterns: vec![],
                pinned: false,
            }];
        }

        // Registering the CodeAir repo folder under notebook must fail.
        let err = assert_path_pack_exclusive(&state, "notebook", &clean_repo)
            .await
            .unwrap_err();
        assert!(err.contains("1 Workspace = 1 Primary Pack"));

        // Registering a separate research folder under notebook succeeds.
        assert!(assert_path_pack_exclusive(&state, "notebook", &clean_research)
            .await
            .is_ok());

        // Once added to notebook, registering the same research folder under code must fail.
        crate::plugins::add_pack_workspace(&state, "notebook", &clean_research, Some("Penelitian"))
            .await
            .unwrap();
        let err_back = assert_path_pack_exclusive(&state, "code", &clean_research)
            .await
            .unwrap_err();
        assert!(err_back.contains("notebook"));

        // Listing workspaces by pack isolates code vs notebook cleanly.
        let code_ws = list_workspaces_by_pack(&state, "code").await.unwrap();
        assert_eq!(code_ws.len(), 1);
        assert_eq!(code_ws[0].pack_id, "code");

        let nb_ws = list_workspaces_by_pack(&state, "notebook").await.unwrap();
        assert_eq!(nb_ws.len(), 1);
        assert_eq!(nb_ws[0].pack_id, "notebook");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_infer_audit_pack_id() {
        assert_eq!(infer_audit_pack_id("ui", "cross_pack_handoff"), "handoff");
        assert_eq!(infer_audit_pack_id("webmcp", "notebook__search"), "notebook");
        assert_eq!(infer_audit_pack_id("webmcp:pack=notebook", "list_workspaces"), "notebook");
        assert_eq!(infer_audit_pack_id("webmcp", "image__image_library"), "image");
        assert_eq!(infer_audit_pack_id("webmcp:pack=image", "list_workspaces"), "image");
        assert_eq!(infer_audit_pack_id("ui", "guardrail_seal"), "core");
        assert_eq!(infer_audit_pack_id("webmcp", "multi_surgical_edit"), "code");
    }

    #[tokio::test]
    async fn test_resolve_domain_pack_workspace_enforces_pack_isolation() {
        let tmp = std::env::temp_dir().join(format!(
            "airlock_packs_runtime_isol_{}",
            AppState::generate_token()
        ));
        let repo_dir = tmp.join("my-repo");
        let research_dir = tmp.join("my-research");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&research_dir).unwrap();

        let mut state = AppState::new(repo_dir.clone());
        state.data_dir = Some(tmp.join("data"));
        let clean_repo = clean_path_string(&fs::canonicalize(&repo_dir).unwrap());
        let clean_research = clean_path_string(&fs::canonicalize(&research_dir).unwrap());

        {
            let mut cfg = state.config.write().await;
            cfg.workspaces = vec![WorkspaceProfile {
                id: "ws-repo".to_string(),
                alias: "my-repo".to_string(),
                path: clean_repo.clone(),
                enabled: true,
                guardrail_override: None,
                allow_sensitive_override: None,
                extra_sensitive_patterns: vec![],
                pinned: false,
            }];
        }

        // Before adding a notebook workspace, resolving fails cleanly.
        let empty_err = resolve_domain_pack_workspace(&state, "notebook", None, None)
            .await
            .unwrap_err();
        assert!(empty_err.contains("1 Workspace = 1 Primary Pack"));

        crate::plugins::add_pack_workspace(&state, "notebook", &clean_research, Some("Penelitian"))
            .await
            .unwrap();

        // Default and alias resolution succeed inside notebook pack.
        let resolved_def = resolve_domain_pack_workspace(&state, "notebook", None, None)
            .await
            .unwrap();
        assert_eq!(resolved_def.clean_path, clean_research);

        let resolved_alias =
            resolve_domain_pack_workspace(&state, "notebook", Some("@Penelitian"), None)
                .await
                .unwrap();
        assert_eq!(resolved_alias.clean_path, clean_research);

        // Passing CodeAir alias or folder path to notebook pack MUST be rejected.
        let err_alias = resolve_domain_pack_workspace(&state, "notebook", Some("@my-repo"), None)
            .await
            .unwrap_err();
        assert!(err_alias.contains("1 Workspace = 1 Primary Pack"));

        let err_path =
            resolve_domain_pack_workspace(&state, "notebook", Some(&clean_repo), None)
                .await
                .unwrap_err();
        assert!(err_path.contains("1 Workspace = 1 Primary Pack"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
