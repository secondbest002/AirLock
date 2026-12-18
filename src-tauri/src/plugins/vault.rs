use super::doctor::preview_plugin_update_pinned;
use super::install::{
    apply_plugin_update, cancel_staging, inspect_plugin_source_pinned, PluginSourcePin,
};
use super::manifest::{
    check_plugin_compatibility, normalize_update_policy, sanitize_plugin_slug, validate_git_url,
    validate_plugin_id_segment, InstalledPluginRecord, PluginCompatibility,
    PluginCompatibilityStatus, PluginInstallPreview, VaultSourceConfig, CURRENT_AIRLOCK_VERSION,
    CURRENT_PACK_API_VERSION,
};
use crate::plugin_scanner::ScanSeverity;
use crate::state::AppState;
use chrono::Utc;
use reqwest::header::{ETAG, IF_NONE_MATCH, USER_AGENT};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const SUPPORTED_VAULT_SCHEMA_VERSION: u32 = 1;
const MAX_VAULT_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const VAULT_HTTP_TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultEntrySource {
    #[serde(rename = "type", default = "default_vault_source_type")]
    pub source_type: String,
    pub repo_url: String,
    #[serde(default)]
    pub subdir: Option<String>,
    #[serde(default)]
    pub git_tag: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub archive_url: Option<String>,
    #[serde(default)]
    pub archive_sha256: Option<String>,
}

fn default_vault_source_type() -> String {
    "git".to_string()
}

fn default_vault_update_policy() -> String {
    "notify".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultRegistryEntry {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub maintainer_tier: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub source: VaultEntrySource,
    #[serde(default)]
    pub compatibility: Option<PluginCompatibility>,
    #[serde(default = "default_vault_update_policy")]
    pub update_policy_default: String,
    #[serde(default)]
    pub est_disk_mb: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultRegistry {
    pub schema_version: u32,
    pub vault_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub entries: Vec<VaultRegistryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultFetchOutcome {
    NotModified,
    Updated {
        registry: VaultRegistry,
        etag: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultCatalogEntryView {
    pub vault_id: String,
    pub entry: VaultRegistryEntry,
    pub compatibility_status: PluginCompatibilityStatus,
    pub installed_plugin_id: Option<String>,
    pub installed_version: Option<String>,
    pub installed_ref: Option<String>,
    pub update_available: bool,
}

pub fn is_valid_commit_sha(sha: &str) -> bool {
    let trimmed = sha.trim();
    trimmed.len() == 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_git_ref_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Git tag/ref tidak boleh kosong.".to_string());
    }
    if trimmed.starts_with('-') || trimmed.contains("..") || trimmed.contains('\0') {
        return Err(format!("Git tag/ref '{trimmed}' tidak valid."));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Err(format!("Git tag/ref '{trimmed}' mengandung karakter terlarang."));
    }
    Ok(trimmed.to_string())
}

pub fn validate_vault_registry_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL registry Vault tidak boleh kosong.".to_string());
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| format!("URL registry Vault tidak valid '{trimmed}': {e}"))?;
    match parsed.scheme() {
        "https" => {}
        "http" => {
            let host = parsed.host_str().unwrap_or_default();
            if host != "127.0.0.1" && host != "localhost" && host != "::1" {
                return Err(format!(
                    "URL registry Vault harus menggunakan HTTPS (kecuali localhost): '{trimmed}'"
                ));
            }
        }
        other => {
            return Err(format!(
                "Skema URL registry Vault '{other}' tidak didukung (gunakan https)."
            ));
        }
    }
    Ok(trimmed.to_string())
}

pub fn parse_and_validate_vault_registry(raw_json: &str) -> Result<VaultRegistry, String> {
    if raw_json.len() > MAX_VAULT_REGISTRY_BYTES {
        return Err(format!(
            "Ukuran registry.json melebihi batas {} byte.",
            MAX_VAULT_REGISTRY_BYTES
        ));
    }
    let registry: VaultRegistry = serde_json::from_str(raw_json)
        .map_err(|e| format!("Gagal parsing registry.json Vault: {e}"))?;

    if registry.schema_version != SUPPORTED_VAULT_SCHEMA_VERSION {
        return Err(format!(
            "schema_version registry Vault v{} tidak didukung (host mendukung v{}).",
            registry.schema_version, SUPPORTED_VAULT_SCHEMA_VERSION
        ));
    }

    let vault_id = registry.vault_id.trim();
    if vault_id.is_empty() || validate_plugin_id_segment(vault_id).is_err() {
        return Err(format!("vault_id '{vault_id}' tidak valid."));
    }

    let mut seen_ids = HashSet::with_capacity(registry.entries.len());
    for entry in &registry.entries {
        let eid = entry.id.trim();
        if eid.is_empty() || validate_plugin_id_segment(eid).is_err() {
            return Err(format!("ID entri Vault '{eid}' tidak valid."));
        }
        if !seen_ids.insert(eid.to_ascii_lowercase()) {
            return Err(format!("ID entri Vault duplikat: '{eid}'."));
        }
        if entry.name.trim().is_empty() {
            return Err(format!("Entri Vault '{eid}' harus memiliki nama."));
        }
        if entry.source.source_type.trim().eq_ignore_ascii_case("git") {
            let _ = validate_git_url(&entry.source.repo_url)?;
            let tag = entry
                .source
                .git_tag
                .as_deref()
                .ok_or_else(|| format!("Entri Vault '{eid}' wajib menyertakan source.git_tag."))?;
            let _ = validate_git_ref_name(tag)?;
            let sha = entry.source.commit_sha.as_deref().ok_or_else(|| {
                format!("Entri Vault '{eid}' wajib menyertakan source.commit_sha (40-char hex).")
            })?;
            if !is_valid_commit_sha(sha) {
                return Err(format!(
                    "Entri Vault '{eid}' memiliki commit_sha tidak valid: '{sha}'."
                ));
            }
        }
    }

    Ok(registry)
}

pub fn vault_cache_path(state: &AppState, vault_id: &str) -> Result<PathBuf, String> {
    let trimmed = vault_id.trim();
    if trimmed.is_empty() || validate_plugin_id_segment(trimmed).is_err() {
        return Err(format!("vault_id '{trimmed}' tidak valid untuk cache."));
    }
    Ok(state
        .plugins_dir()
        .join(".vault_cache")
        .join(format!("{trimmed}.json")))
}

pub fn read_cached_vault_registry(state: &AppState, vault_id: &str) -> Option<VaultRegistry> {
    let path = vault_cache_path(state, vault_id).ok()?;
    let raw = fs::read_to_string(path).ok()?;
    parse_and_validate_vault_registry(&raw).ok()
}

pub fn write_cached_vault_registry(
    state: &AppState,
    vault_id: &str,
    registry: &VaultRegistry,
) -> Result<(), String> {
    let path = vault_cache_path(state, vault_id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat folder cache Vault: {e}"))?;
    }
    let body = serde_json::to_string_pretty(registry)
        .map_err(|e| format!("Gagal serialisasi cache Vault: {e}"))?;
    fs::write(&path, body).map_err(|e| format!("Gagal menulis cache Vault: {e}"))
}

pub async fn fetch_vault_registry_http(
    client: &reqwest::Client,
    registry_url: &str,
    if_none_match: Option<&str>,
) -> Result<VaultFetchOutcome, String> {
    let validated_url = validate_vault_registry_url(registry_url)?;
    let mut req = client
        .get(&validated_url)
        .header(USER_AGENT, format!("Airlock/{CURRENT_AIRLOCK_VERSION}"));
    if let Some(etag) = if_none_match.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(IF_NONE_MATCH, etag);
    }

    let resp = tokio::time::timeout(Duration::from_secs(VAULT_HTTP_TIMEOUT_SECS), req.send())
        .await
        .map_err(|_| format!("Timeout mengambil registry Vault dari '{validated_url}'."))?
        .map_err(|e| format!("Gagal menghubungi registry Vault '{validated_url}': {e}"))?;

    if resp.status() == StatusCode::NOT_MODIFIED {
        return Ok(VaultFetchOutcome::NotModified);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "Registry Vault '{validated_url}' mengembalikan HTTP {}.",
            resp.status()
        ));
    }

    let next_etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Gagal membaca body registry Vault: {e}"))?;
    if bytes.len() > MAX_VAULT_REGISTRY_BYTES {
        return Err(format!(
            "Body registry Vault melebihi batas {} byte.",
            MAX_VAULT_REGISTRY_BYTES
        ));
    }
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| format!("Registry Vault bukan UTF-8 valid: {e}"))?;
    let registry = parse_and_validate_vault_registry(&text)?;

    Ok(VaultFetchOutcome::Updated {
        registry,
        etag: next_etag,
    })
}

pub async fn refresh_vault_source(
    state: &AppState,
    vault_id: &str,
) -> Result<VaultRegistry, String> {
    let source = {
        let cfg = state.config.read().await;
        cfg.vault_sources
            .iter()
            .find(|v| v.id == vault_id)
            .cloned()
            .ok_or_else(|| format!("Sumber Vault '{vault_id}' tidak ditemukan."))?
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(VAULT_HTTP_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("Gagal membuat HTTP client Vault: {e}"))?;

    match fetch_vault_registry_http(&client, &source.registry_url, source.last_etag.as_deref())
        .await
    {
        Ok(VaultFetchOutcome::NotModified) => {
            {
                let mut cfg = state.config.write().await;
                if let Some(item) = cfg.vault_sources.iter_mut().find(|v| v.id == vault_id) {
                    item.last_checked_at = Some(Utc::now().to_rfc3339());
                }
            }
            state.save_config_state().await;
            read_cached_vault_registry(state, vault_id).ok_or_else(|| {
                format!("Vault '{vault_id}' mengembalikan 304 tetapi cache lokal tidak ditemukan.")
            })
        }
        Ok(VaultFetchOutcome::Updated { registry, etag }) => {
            write_cached_vault_registry(state, vault_id, &registry)?;
            {
                let mut cfg = state.config.write().await;
                if let Some(item) = cfg.vault_sources.iter_mut().find(|v| v.id == vault_id) {
                    item.last_etag = etag;
                    item.last_checked_at = Some(Utc::now().to_rfc3339());
                }
            }
            state.save_config_state().await;
            Ok(registry)
        }
        Err(err) => {
            if let Some(cached) = read_cached_vault_registry(state, vault_id) {
                Ok(cached)
            } else {
                Err(err)
            }
        }
    }
}

pub fn build_vault_catalog_views(
    vault_id: &str,
    registry: &VaultRegistry,
    installed: &[InstalledPluginRecord],
    host_version: &str,
    host_pack_api_version: u32,
) -> Vec<VaultCatalogEntryView> {
    registry
        .entries
        .iter()
        .map(|entry| {
            let compat = check_plugin_compatibility(
                entry.compatibility.as_ref(),
                host_version,
                host_pack_api_version,
            );
            let matched = installed.iter().find(|p| {
                p.vault_entry_id
                    .as_deref()
                    .is_some_and(|eid| eid.eq_ignore_ascii_case(&entry.id))
                    || p.name.eq_ignore_ascii_case(&entry.id)
            });

            let update_available = match matched {
                Some(p) if p.dev_override_path.is_none() => {
                    let target_sha = entry.source.commit_sha.as_deref();
                    let target_tag = entry.source.git_tag.as_deref();
                    let sha_differs = match (p.source_ref.as_deref(), target_sha) {
                        (Some(cur), Some(next)) => !cur.eq_ignore_ascii_case(next),
                        _ => false,
                    };
                    let tag_differs = match (p.pinned_tag.as_deref(), target_tag) {
                        (Some(cur), Some(next)) => cur != next,
                        _ => false,
                    };
                    sha_differs || tag_differs
                }
                _ => false,
            };

            VaultCatalogEntryView {
                vault_id: vault_id.to_string(),
                entry: entry.clone(),
                compatibility_status: compat,
                installed_plugin_id: matched.map(|p| p.id.clone()),
                installed_version: matched.map(|p| p.version.clone()),
                installed_ref: matched.and_then(|p| p.source_ref.clone()),
                update_available,
            }
        })
        .collect()
}

pub fn build_vault_catalog_views_for_host(
    vault_id: &str,
    registry: &VaultRegistry,
    installed: &[InstalledPluginRecord],
) -> Vec<VaultCatalogEntryView> {
    build_vault_catalog_views(
        vault_id,
        registry,
        installed,
        CURRENT_AIRLOCK_VERSION,
        CURRENT_PACK_API_VERSION,
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultUpdateCheckItem {
    pub plugin_id: String,
    pub plugin_name: String,
    pub vault_id: String,
    pub vault_entry_id: String,
    pub current_version: String,
    pub latest_tag: Option<String>,
    pub current_sha: Option<String>,
    pub latest_sha: Option<String>,
    pub effective_policy: String,
    pub action: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultUpdateCheckReport {
    pub checked_at: String,
    pub vaults_checked: usize,
    pub items: Vec<VaultUpdateCheckItem>,
}

/// Resolves the effective update policy for an installed Vault plugin:
/// - `dev_override_path` active -> always `"manual"`.
/// - `"auto"` is permitted ONLY for `first-party` `skill-pack` plugins with zero MCP servers and no Pack UI.
/// - All executable MCP/Pack plugins or non-first-party entries safely downgrade `"auto"` -> `"notify"`.
pub fn resolve_effective_update_policy(
    plugin: &InstalledPluginRecord,
    entry: &VaultRegistryEntry,
) -> String {
    if plugin
        .dev_override_path
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty())
    {
        return "manual".to_string();
    }
    let normalized = normalize_update_policy(&plugin.update_policy);
    if normalized == "auto" {
        let is_safe_skill_only = entry.maintainer_tier.eq_ignore_ascii_case("first-party")
            && entry.kind.eq_ignore_ascii_case("skill-pack")
            && plugin.mcp_server_ids.is_empty()
            && plugin.pack_id.is_none();
        if is_safe_skill_only {
            return "auto".to_string();
        }
        return "notify".to_string();
    }
    normalized.to_string()
}

/// Refreshes enabled Vault registries (via ETag / `304 Not Modified` fast path) and evaluates
/// updates for all Vault-tracked installed plugins. When `auto_apply` is true, eligible
/// `first-party` skill-only packs with zero Medium/High/Critical scan findings and zero MCP
/// servers are updated automatically via transactional atomic swap.
pub async fn check_and_apply_vault_updates(
    state: Arc<AppState>,
    auto_apply: bool,
) -> VaultUpdateCheckReport {
    let (vault_ids, installed) = {
        let cfg = state.config.read().await;
        let ids: Vec<String> = cfg
            .vault_sources
            .iter()
            .filter(|v| v.enabled)
            .map(|v| v.id.clone())
            .collect();
        (ids, cfg.installed_plugins.clone())
    };

    let mut registries: HashMap<String, VaultRegistry> = HashMap::new();
    for vid in &vault_ids {
        if let Ok(reg) = refresh_vault_source(&state, vid).await {
            registries.insert(vid.clone(), reg);
        }
    }

    let mut items = Vec::new();
    for plugin in &installed {
        let (Some(vid), Some(entry_id)) = (
            plugin.vault_id.as_deref().filter(|s| !s.trim().is_empty()),
            plugin
                .vault_entry_id
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
        ) else {
            continue;
        };
        let Some(reg) = registries.get(vid) else {
            continue;
        };
        let Some(entry) = reg
            .entries
            .iter()
            .find(|e| e.id.eq_ignore_ascii_case(entry_id))
        else {
            continue;
        };

        let effective_policy = resolve_effective_update_policy(plugin, entry);
        let latest_tag = entry.source.git_tag.clone();
        let latest_sha = entry.source.commit_sha.clone();

        if plugin
            .dev_override_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            items.push(VaultUpdateCheckItem {
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                vault_id: vid.to_string(),
                vault_entry_id: entry.id.clone(),
                current_version: plugin.version.clone(),
                latest_tag,
                current_sha: plugin.source_ref.clone(),
                latest_sha,
                effective_policy,
                action: "skipped_dev_override".to_string(),
                detail: Some("dev_override_path aktif; auto-update dinonaktifkan.".to_string()),
            });
            continue;
        }

        let sha_differs = match (plugin.source_ref.as_deref(), latest_sha.as_deref()) {
            (Some(cur), Some(next)) => !cur.eq_ignore_ascii_case(next),
            _ => false,
        };
        let tag_differs = match (plugin.pinned_tag.as_deref(), latest_tag.as_deref()) {
            (Some(cur), Some(next)) => cur != next,
            _ => false,
        };
        if !sha_differs && !tag_differs {
            items.push(VaultUpdateCheckItem {
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                vault_id: vid.to_string(),
                vault_entry_id: entry.id.clone(),
                current_version: plugin.version.clone(),
                latest_tag,
                current_sha: plugin.source_ref.clone(),
                latest_sha,
                effective_policy,
                action: "up_to_date".to_string(),
                detail: None,
            });
            continue;
        }

        let compat = check_plugin_compatibility(
            entry.compatibility.as_ref(),
            CURRENT_AIRLOCK_VERSION,
            CURRENT_PACK_API_VERSION,
        );
        if !compat.compatible {
            items.push(VaultUpdateCheckItem {
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                vault_id: vid.to_string(),
                vault_entry_id: entry.id.clone(),
                current_version: plugin.version.clone(),
                latest_tag,
                current_sha: plugin.source_ref.clone(),
                latest_sha,
                effective_policy,
                action: "incompatible".to_string(),
                detail: Some(compat.reasons.join("; ")),
            });
            continue;
        }

        if effective_policy == "auto" && auto_apply {
            match preview_plugin_update_pinned(
                &state,
                &plugin.id,
                latest_tag.as_deref(),
                latest_sha.as_deref(),
            )
            .await
            {
                Ok(preview) => {
                    let (has_risky_findings, has_unexpected_mcp) = {
                        let guard = state.plugin_staging.read().await;
                        if let Some(staged) = guard.get(&preview.staging_id) {
                            let risky = staged
                                .security_scan
                                .as_ref()
                                .is_some_and(|s| s.max_severity >= ScanSeverity::Medium);
                            let has_mcp = !staged.mcp_server_keys.is_empty();
                            (risky, has_mcp)
                        } else {
                            (true, false)
                        }
                    };

                    if has_risky_findings || has_unexpected_mcp {
                        cancel_staging(&state, &preview.staging_id).await;
                        items.push(VaultUpdateCheckItem {
                            plugin_id: plugin.id.clone(),
                            plugin_name: plugin.name.clone(),
                            vault_id: vid.to_string(),
                            vault_entry_id: entry.id.clone(),
                            current_version: plugin.version.clone(),
                            latest_tag,
                            current_sha: plugin.source_ref.clone(),
                            latest_sha,
                            effective_policy: "notify".to_string(),
                            action: "auto_downgraded_to_notify".to_string(),
                            detail: Some(
                                "Auto-update dibatalkan dan diturunkan ke notify karena ditemukan temuan scanner Medium+ atau MCP executable baru."
                                    .to_string(),
                            ),
                        });
                        continue;
                    }

                    match apply_plugin_update(
                        Arc::clone(&state),
                        &plugin.id,
                        &preview.staging_id,
                        false,
                    )
                    .await
                    {
                        Ok(applied) => {
                            items.push(VaultUpdateCheckItem {
                                plugin_id: plugin.id.clone(),
                                plugin_name: plugin.name.clone(),
                                vault_id: vid.to_string(),
                                vault_entry_id: entry.id.clone(),
                                current_version: applied.next_version,
                                latest_tag,
                                current_sha: applied.plugin.source_ref,
                                latest_sha,
                                effective_policy,
                                action: "auto_updated".to_string(),
                                detail: None,
                            });
                        }
                        Err(err) => {
                            items.push(VaultUpdateCheckItem {
                                plugin_id: plugin.id.clone(),
                                plugin_name: plugin.name.clone(),
                                vault_id: vid.to_string(),
                                vault_entry_id: entry.id.clone(),
                                current_version: plugin.version.clone(),
                                latest_tag,
                                current_sha: plugin.source_ref.clone(),
                                latest_sha,
                                effective_policy,
                                action: "error".to_string(),
                                detail: Some(err),
                            });
                        }
                    }
                }
                Err(err) => {
                    items.push(VaultUpdateCheckItem {
                        plugin_id: plugin.id.clone(),
                        plugin_name: plugin.name.clone(),
                        vault_id: vid.to_string(),
                        vault_entry_id: entry.id.clone(),
                        current_version: plugin.version.clone(),
                        latest_tag,
                        current_sha: plugin.source_ref.clone(),
                        latest_sha,
                        effective_policy,
                        action: "error".to_string(),
                        detail: Some(err),
                    });
                }
            }
        } else {
            let action = if effective_policy == "manual" {
                "manual_available"
            } else {
                "notify"
            };
            items.push(VaultUpdateCheckItem {
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                vault_id: vid.to_string(),
                vault_entry_id: entry.id.clone(),
                current_version: plugin.version.clone(),
                latest_tag,
                current_sha: plugin.source_ref.clone(),
                latest_sha,
                effective_policy,
                action: action.to_string(),
                detail: None,
            });
        }
    }

    VaultUpdateCheckReport {
        checked_at: Utc::now().to_rfc3339(),
        vaults_checked: registries.len(),
        items,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultCatalogSnapshot {
    pub sources: Vec<VaultSourceConfig>,
    pub entries: Vec<VaultCatalogEntryView>,
    pub offline: bool,
    pub host_version: String,
    pub host_pack_api_version: u32,
}

pub async fn list_vault_catalog(state: &AppState) -> VaultCatalogSnapshot {
    let (sources, installed) = {
        let cfg = state.config.read().await;
        (cfg.vault_sources.clone(), cfg.installed_plugins.clone())
    };
    let mut entries = Vec::new();
    for src in sources.iter().filter(|s| s.enabled) {
        if let Some(reg) = read_cached_vault_registry(state, &src.id) {
            entries.extend(build_vault_catalog_views_for_host(
                &src.id,
                &reg,
                &installed,
            ));
        }
    }
    VaultCatalogSnapshot {
        sources,
        entries,
        offline: false,
        host_version: CURRENT_AIRLOCK_VERSION.to_string(),
        host_pack_api_version: CURRENT_PACK_API_VERSION,
    }
}

pub async fn refresh_vaults(
    state: &AppState,
    vault_id: Option<&str>,
) -> Result<VaultCatalogSnapshot, String> {
    let target_ids: Vec<String> = {
        let cfg = state.config.read().await;
        if let Some(vid) = vault_id.map(str::trim).filter(|s| !s.is_empty()) {
            vec![vid.to_string()]
        } else {
            cfg.vault_sources
                .iter()
                .filter(|v| v.enabled)
                .map(|v| v.id.clone())
                .collect()
        }
    };

    let mut offline = false;
    let mut first_err: Option<String> = None;
    for vid in &target_ids {
        let source = {
            let cfg = state.config.read().await;
            cfg.vault_sources.iter().find(|v| v.id == *vid).cloned()
        };
        let Some(src) = source else {
            continue;
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(VAULT_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|e| format!("Gagal membuat HTTP client Vault: {e}"))?;
        match fetch_vault_registry_http(&client, &src.registry_url, src.last_etag.as_deref()).await
        {
            Ok(VaultFetchOutcome::NotModified) => {
                {
                    let mut cfg = state.config.write().await;
                    if let Some(item) = cfg.vault_sources.iter_mut().find(|v| v.id == *vid) {
                        item.last_checked_at = Some(Utc::now().to_rfc3339());
                    }
                }
                state.save_config_state().await;
            }
            Ok(VaultFetchOutcome::Updated { registry, etag }) => {
                write_cached_vault_registry(state, vid, &registry)?;
                {
                    let mut cfg = state.config.write().await;
                    if let Some(item) = cfg.vault_sources.iter_mut().find(|v| v.id == *vid) {
                        item.last_etag = etag;
                        item.last_checked_at = Some(Utc::now().to_rfc3339());
                    }
                }
                state.save_config_state().await;
            }
            Err(err) => {
                offline = true;
                if read_cached_vault_registry(state, vid).is_none() && first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    let mut snap = list_vault_catalog(state).await;
    snap.offline = offline;
    if snap.entries.is_empty() {
        if let Some(err) = first_err {
            return Err(err);
        }
    }
    Ok(snap)
}

pub async fn stage_install_from_vault(
    state: &AppState,
    vault_id: &str,
    entry_id: &str,
) -> Result<PluginInstallPreview, String> {
    let vid = vault_id.trim();
    let eid = entry_id.trim();
    if vid.is_empty() || eid.is_empty() {
        return Err("vault_id dan entry_id tidak boleh kosong.".to_string());
    }
    let reg = match read_cached_vault_registry(state, vid) {
        Some(r) => r,
        None => refresh_vault_source(state, vid).await?,
    };
    let entry = reg
        .entries
        .iter()
        .find(|e| e.id.eq_ignore_ascii_case(eid))
        .ok_or_else(|| format!("Entry Vault '{eid}' tidak ditemukan di '{vid}'."))?;

    let compat = check_plugin_compatibility(
        entry.compatibility.as_ref(),
        CURRENT_AIRLOCK_VERSION,
        CURRENT_PACK_API_VERSION,
    );
    if !compat.compatible {
        return Err(format!(
            "Plugin '{}' tidak kompatibel dengan Airlock v{}: {}",
            entry.name,
            CURRENT_AIRLOCK_VERSION,
            compat.reasons.join("; ")
        ));
    }

    let pin = PluginSourcePin {
        git_tag: entry.source.git_tag.as_deref(),
        expected_commit_sha: entry.source.commit_sha.as_deref(),
        vault_id: Some(vid),
        vault_entry_id: Some(&entry.id),
        update_policy_default: Some(&entry.update_policy_default),
    };
    inspect_plugin_source_pinned(
        state,
        &entry.source.source_type,
        &entry.source.repo_url,
        entry.source.subdir.as_deref(),
        pin,
    )
    .await
}

pub async fn set_plugin_update_policy(
    state: &AppState,
    plugin_id: &str,
    policy: &str,
) -> Result<(), String> {
    let normalized = normalize_update_policy(policy);
    {
        let mut cfg = state.config.write().await;
        let rec = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
            .ok_or_else(|| format!("Plugin '{plugin_id}' tidak ditemukan."))?;
        if rec
            .dev_override_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            rec.update_policy = "manual".to_string();
        } else {
            rec.update_policy = normalized.to_string();
        }
    }
    state.save_config_state().await;
    Ok(())
}

pub async fn set_plugin_dev_override(
    state: &AppState,
    plugin_id: &str,
    local_path: Option<&str>,
) -> Result<(), String> {
    let cleaned = local_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref path_str) = cleaned {
        let p = PathBuf::from(path_str);
        if !p.is_dir() {
            return Err(format!(
                "Folder dev override tidak ditemukan atau bukan direktori: '{path_str}'"
            ));
        }
    }
    {
        let mut cfg = state.config.write().await;
        let rec = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
            .ok_or_else(|| format!("Plugin '{plugin_id}' tidak ditemukan."))?;
        rec.dev_override_path = cleaned.clone();
        if cleaned.is_some() {
            rec.update_policy = "manual".to_string();
        }
    }
    state.save_config_state().await;
    Ok(())
}

pub async fn upsert_vault_source(
    state: &AppState,
    id: Option<&str>,
    display_name: &str,
    registry_url: &str,
    enabled: Option<bool>,
) -> Result<Vec<VaultSourceConfig>, String> {
    let name = display_name.trim();
    if name.is_empty() {
        return Err("Nama Vault tidak boleh kosong.".to_string());
    }
    let validated_url = validate_vault_registry_url(registry_url)?;
    let target_id = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_plugin_slug(name).replace('_', "-"));
    validate_plugin_id_segment(&target_id)?;

    let sources = {
        let mut cfg = state.config.write().await;
        if let Some(existing) = cfg.vault_sources.iter_mut().find(|v| v.id == target_id) {
            existing.display_name = name.to_string();
            if existing.registry_url != validated_url {
                existing.registry_url = validated_url;
                existing.last_etag = None;
            }
            if let Some(en) = enabled {
                existing.enabled = en;
            }
        } else {
            cfg.vault_sources.push(VaultSourceConfig {
                id: target_id,
                display_name: name.to_string(),
                registry_url: validated_url,
                enabled: enabled.unwrap_or(true),
                last_etag: None,
                last_checked_at: None,
            });
        }
        cfg.vault_sources.clone()
    };
    state.save_config_state().await;
    Ok(sources)
}

pub async fn remove_vault_source(
    state: &AppState,
    vault_id: &str,
) -> Result<Vec<VaultSourceConfig>, String> {
    let vid = vault_id.trim();
    let sources = {
        let mut cfg = state.config.write().await;
        let before = cfg.vault_sources.len();
        cfg.vault_sources.retain(|v| v.id != vid);
        if cfg.vault_sources.len() == before {
            return Err(format!("Sumber Vault '{vid}' tidak ditemukan."));
        }
        cfg.vault_sources.clone()
    };
    state.save_config_state().await;
    Ok(sources)
}
