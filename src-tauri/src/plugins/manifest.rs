use crate::config::DownstreamMcpConfig;
use crate::mcp_hub::sanitize_namespace;
use crate::plugin_scanner::{ScanSeverity, SecurityScanReport};
use crate::skills::{SkillEntry, SkillScope, SkillSummary};
use crate::state::AppState;
use crate::tools::sha256_hex;
use crate::workspace::clean_path_string;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

pub(super) const MAX_PLUGIN_COPY_FILES: usize = 500;
pub(super) const MAX_PLUGIN_COPY_BYTES: u64 = 25 * 1024 * 1024;
pub(super) const STAGING_TTL_SECS: u64 = 3600;

fn default_plugin_version() -> String {
    "0.1.0".to_string()
}

fn secret_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\{SECRET:([A-Za-z0-9_.-]+)\}").expect("valid secret placeholder regex")
    })
}

pub(super) const PLUGIN_MANIFEST_CANDIDATES: &[&str] = &[
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".gemini-plugin/plugin.json",
    ".antigravity-plugin/plugin.json",
    "gemini-extension.json",
];

pub(super) const PLUGIN_MCP_CANDIDATES: &[&str] = &["mcp.json", ".mcp.json", "mcp_config.json"];

pub(super) fn find_first_existing_rel(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(|rel| dir.join(rel)).find(|p| p.is_file())
}

fn format_author_value(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        serde_json::Value::Object(map) => {
            let name = map
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let url = map
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let email = map
                .get("email")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (name, url, email) {
                (Some(n), Some(u), _) => Some(format!("{n} ({u})")),
                (Some(n), None, Some(e)) => Some(format!("{n} <{e}>")),
                (Some(n), None, None) => Some(n.to_string()),
                (None, Some(u), _) => Some(u.to_string()),
                (None, None, Some(e)) => Some(e.to_string()),
                (None, None, None) => None,
            }
        }
        _ => None,
    }
}

fn deserialize_optional_author<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(opt.and_then(|val| format_author_value(&val)))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginPackManifest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub builtin_allowlist: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginRuntimeExtra {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub est_mb: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginRuntimeManifest {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub project_dir: String,
    #[serde(default)]
    pub python: Option<String>,
    #[serde(default)]
    pub cache_env_vars: Vec<String>,
    #[serde(default)]
    pub extras: Vec<PluginRuntimeExtra>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginUiManifest {
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub nav_group: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginDiskUsage {
    #[serde(default)]
    pub runtime_bytes: u64,
    #[serde(default)]
    pub cache_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginRuntimeSyncResult {
    pub plugin_id: String,
    pub job: crate::jobs::JobSummary,
    pub extras: Vec<String>,
    pub venv_path: String,
    pub cache_dir: String,
}

pub const CURRENT_PACK_API_VERSION: u32 = 1;
pub const CURRENT_AIRLOCK_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn default_plugin_update_policy() -> String {
    "notify".to_string()
}

pub fn normalize_update_policy(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => "auto",
        "manual" => "manual",
        _ => "notify",
    }
}

fn default_vault_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginCompatibility {
    #[serde(default)]
    pub min_airlock_version: Option<String>,
    #[serde(default)]
    pub pack_api_version: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginCompatibilityStatus {
    pub compatible: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultSourceConfig {
    pub id: String,
    pub display_name: String,
    pub registry_url: String,
    #[serde(default = "default_vault_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub last_etag: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_plugin_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "deserialize_optional_author")]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default, alias = "keywords")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pack: Option<PluginPackManifest>,
    #[serde(default)]
    pub runtime: Option<PluginRuntimeManifest>,
    #[serde(default)]
    pub ui: Option<PluginUiManifest>,
    #[serde(default)]
    pub compatibility: Option<PluginCompatibility>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMcpServerDef {
    #[serde(default, alias = "type")]
    pub transport: Option<String>,
    #[serde(default, alias = "httpUrl", alias = "serverUrl")]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub lazy: bool,
    #[serde(default)]
    pub idle_timeout_secs: u64,
    #[serde(default)]
    pub tools_include: Vec<String>,
    #[serde(default)]
    pub tools_exclude: Vec<String>,
    #[serde(default)]
    pub eager_tools: Vec<String>,
    #[serde(default)]
    pub resource_class: Option<String>,
    #[serde(default)]
    pub low_ram_idle_timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginMcpFile {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: HashMap<String, PluginMcpServerDef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstalledPluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub install_dir: String,
    pub enabled: bool,
    pub trusted: bool,
    pub manifest_sha256: String,
    #[serde(default)]
    pub mcp_server_ids: Vec<String>,
    #[serde(default)]
    pub required_secrets: Vec<String>,
    #[serde(default)]
    pub installed_at: String,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub selected_skills: Vec<String>,
    #[serde(default)]
    pub selected_mcp_servers: Vec<String>,
    #[serde(default)]
    pub owned_files: BTreeMap<String, String>,
    #[serde(default)]
    pub last_scan_severity: Option<ScanSeverity>,
    #[serde(default)]
    pub last_scan_hash: Option<String>,
    #[serde(default)]
    pub tool_schema_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub pack_id: Option<String>,
    #[serde(default)]
    pub pack_display_name: Option<String>,
    #[serde(default)]
    pub pack_builtin_allowlist: Vec<String>,
    #[serde(default)]
    pub runtime: Option<PluginRuntimeManifest>,
    #[serde(default)]
    pub ui: Option<PluginUiManifest>,
    #[serde(default)]
    pub enabled_extras: Vec<String>,
    #[serde(default)]
    pub runtime_status: String,
    #[serde(default)]
    pub source_subdir: Option<String>,
    #[serde(default)]
    pub vault_id: Option<String>,
    #[serde(default)]
    pub vault_entry_id: Option<String>,
    #[serde(default)]
    pub pinned_tag: Option<String>,
    #[serde(default = "default_plugin_update_policy")]
    pub update_policy: String,
    #[serde(default)]
    pub dev_override_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub install_dir: String,
    pub enabled: bool,
    pub trusted: bool,
    pub manifest_sha256: String,
    pub mcp_servers_count: usize,
    pub skills_count: usize,
    pub required_secrets: Vec<String>,
    pub missing_secrets: Vec<String>,
    pub configured_secrets: Vec<String>,
    pub installed_at: String,
    pub source_kind: String,
    pub last_scan_severity: Option<ScanSeverity>,
    pub owned_files_count: usize,
    pub pack_id: Option<String>,
    pub pack_display_name: Option<String>,
    pub runtime_kind: Option<String>,
    pub runtime_status: String,
    pub runtime_extras: Vec<PluginRuntimeExtra>,
    pub enabled_extras: Vec<String>,
    pub runtime_bytes: u64,
    pub cache_bytes: u64,
    pub total_disk_bytes: u64,
    pub has_ui: bool,
    pub ui_title: Option<String>,
    pub ui_icon: Option<String>,
    pub ui_entry: Option<String>,
    pub ui_nav_group: Option<String>,
    pub source_subdir: Option<String>,
    pub vault_id: Option<String>,
    pub pinned_tag: Option<String>,
    pub update_policy: String,
    pub dev_override_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginMcpPreviewItem {
    pub server_key: String,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub env_keys: Vec<String>,
    pub header_keys: Vec<String>,
    pub secret_placeholders: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginInstallPreview {
    pub staging_id: String,
    pub source_type: String,
    pub location: String,
    pub subdir: Option<String>,
    pub manifest: PluginManifest,
    pub manifest_sha256: String,
    pub mcp_servers: Vec<PluginMcpPreviewItem>,
    pub skills: Vec<SkillSummary>,
    pub required_secrets: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub security_scan: Option<SecurityScanReport>,
    pub compatibility: PluginCompatibilityStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillCollisionWarning {
    pub skill_name: String,
    pub shadowed_by_scope: String,
    pub shadowed_by_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginUpdateApplyResult {
    pub plugin: InstalledPluginRecord,
    pub previous_version: String,
    pub next_version: String,
    pub runtime_sync_triggered: bool,
    pub runtime_sync_job_id: Option<String>,
    pub skill_collisions: Vec<SkillCollisionWarning>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PluginStagingEntry {
    #[allow(dead_code)]
    pub staging_id: String,
    pub cleanup_dir: Option<PathBuf>,
    pub source_dir: PathBuf,
    pub source_label: String,
    pub source_kind: String,
    pub source_ref: Option<String>,
    pub source_subdir: Option<String>,
    pub vault_id: Option<String>,
    pub vault_entry_id: Option<String>,
    pub pinned_tag: Option<String>,
    pub update_policy_default: Option<String>,
    pub manifest: PluginManifest,
    pub manifest_sha256: String,
    pub mcp_server_keys: Vec<String>,
    pub skill_names: Vec<String>,
    pub required_secrets: Vec<String>,
    pub security_scan: Option<SecurityScanReport>,
    pub compatibility: PluginCompatibilityStatus,
    pub created_at: Instant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginDoctorIssue {
    pub plugin_id: Option<String>,
    pub category: String,
    pub severity: ScanSeverity,
    pub message: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginDoctorReport {
    pub checked_plugins: usize,
    pub healthy_plugins: usize,
    pub issues: Vec<PluginDoctorIssue>,
    pub rescanned_reports: Vec<SecurityScanReport>,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginUpdatePreview {
    pub plugin_id: String,
    pub staging_id: String,
    pub current_version: String,
    pub next_version: String,
    pub current_ref: Option<String>,
    pub next_ref: Option<String>,
    pub added_files: Vec<String>,
    pub modified_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub security_scan: Option<SecurityScanReport>,
    pub warnings: Vec<String>,
}

pub fn sanitize_plugin_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_underscore = false;
        } else if (ch == '-' || ch == '_' || ch == ' ') && !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "plugin".to_string()
    } else if trimmed.len() > 32 {
        trimmed[..32].trim_matches('_').to_string()
    } else {
        trimmed
    }
}

pub fn validate_git_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Git URL tidak boleh kosong.".to_string());
    }
    if trimmed.starts_with('-') {
        return Err("Git URL tidak valid: tidak boleh diawali '-' (option injection blocked).".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Git URL tidak boleh mengandung spasi atau karakter kontrol.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file:") || lower.starts_with("ext::") || lower.starts_with("fd::") {
        return Err(format!("Skema Git URL '{}' ditolak demi keamanan.", trimmed));
    }

    if let Ok(parsed) = url::Url::parse(trimmed) {
        let scheme = parsed.scheme();
        if scheme == "https" || scheme == "ssh" {
            if parsed.host_str().map(str::is_empty).unwrap_or(true) {
                return Err("Git URL wajib memiliki host yang valid.".to_string());
            }
            return Ok(trimmed.to_string());
        }
        if scheme == "http" {
            let is_loopback = matches!(
                parsed.host_str(),
                Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("[::1]")
            );
            if is_loopback {
                return Ok(trimmed.to_string());
            }
            return Err("Git URL HTTP non-lokal ditolak; gunakan HTTPS atau SSH.".to_string());
        }
        return Err(format!("Skema Git URL '{scheme}://' tidak diizinkan."));
    }

    // SCP-style git@host:owner/repo.git
    if let Some((user_host, path_part)) = trimmed.split_once(':') {
        if let Some((user, host)) = user_host.split_once('@') {
            let valid_user = !user.is_empty()
                && user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
            let valid_host = !host.is_empty()
                && !host.starts_with('-')
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
            let valid_path = !path_part.is_empty()
                && !path_part.starts_with('-')
                && !path_part.contains("..");
            if valid_user && valid_host && valid_path {
                return Ok(trimmed.to_string());
            }
        }
    }

    Err("Format Git URL tidak valid. Gunakan HTTPS, SSH, atau git@host:org/repo.git.".to_string())
}

pub(super) fn collect_placeholders_from_str(s: &str, out: &mut BTreeSet<String>) {
    let re = secret_placeholder_re();
    for cap in re.captures_iter(s) {
        if let Some(m) = cap.get(1) {
            out.insert(m.as_str().to_string());
        }
    }
}

pub fn extract_secret_placeholders(mcp: &PluginMcpFile) -> Vec<String> {
    let mut keys = BTreeSet::new();
    for def in mcp.mcp_servers.values() {
        if let Some(u) = &def.url {
            collect_placeholders_from_str(u, &mut keys);
        }
        for v in def.env.values() {
            collect_placeholders_from_str(v, &mut keys);
        }
        for v in def.headers.values() {
            collect_placeholders_from_str(v, &mut keys);
        }
        for a in &def.args {
            collect_placeholders_from_str(a, &mut keys);
        }
    }
    keys.into_iter().collect()
}

pub fn interpolate_secret_str(raw: &str, secret_map: &HashMap<String, String>) -> String {
    let re = secret_placeholder_re();
    re.replace_all(raw, |caps: &regex::Captures| {
        let key = &caps[1];
        secret_map
            .get(key)
            .map(String::as_str)
            .unwrap_or("")
            .to_string()
    })
    .to_string()
}

pub fn interpolate_plugin_vars(
    raw: &str,
    plugin_dir: &Path,
    secret_map: &HashMap<String, String>,
) -> String {
    let root = clean_path_string(plugin_dir);
    let root_trimmed = root.trim_end_matches(['/', '\\']);
    let with_dir = raw
        .replace("${PLUGIN_DIR}", root_trimmed)
        .replace("${CLAUDE_PLUGIN_ROOT}", root_trimmed);
    interpolate_secret_str(&with_dir, secret_map)
}

pub(super) fn load_plugin_mcp_file(dir: &Path) -> Result<Option<PluginMcpFile>, String> {
    if let Some(mcp_path) = find_first_existing_rel(dir, PLUGIN_MCP_CANDIDATES) {
        let label = mcp_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("mcp.json");
        let raw = fs::read_to_string(&mcp_path)
            .map_err(|e| format!("Gagal membaca {label} plugin: {e}"))?;
        let parsed = serde_json::from_str::<PluginMcpFile>(&raw)
            .map_err(|e| format!("Format {label} plugin tidak valid: {e}"))?;
        return Ok(Some(parsed));
    }

    // Fallback for Claude/Gemini manifests (e.g. gemini-extension.json) that inline `mcpServers`
    if let Some(manifest_path) = find_first_existing_rel(dir, PLUGIN_MANIFEST_CANDIDATES) {
        if let Ok(raw) = fs::read_to_string(&manifest_path) {
            if let Ok(parsed) = serde_json::from_str::<PluginMcpFile>(&raw) {
                if !parsed.mcp_servers.is_empty() {
                    return Ok(Some(parsed));
                }
            }
        }
    }

    Ok(None)
}

pub(super) fn load_or_synthesize_manifest(dir: &Path) -> Result<(PluginManifest, Vec<String>), String> {
    if let Some(manifest_path) = find_first_existing_rel(dir, PLUGIN_MANIFEST_CANDIDATES) {
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("Gagal membaca manifest plugin: {e}"))?;
        let mut parsed = serde_json::from_str::<PluginManifest>(&raw)
            .map_err(|e| format!("Format manifest plugin tidak valid: {e}"))?;
        parsed.name = parsed.name.trim().to_string();
        if parsed.name.is_empty() {
            parsed.name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unnamed-plugin")
                .to_string();
        }
        return Ok((parsed, Vec::new()));
    }

    let fallback_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("local-plugin")
        .to_string();
    Ok((
        PluginManifest {
            name: fallback_name,
            version: default_plugin_version(),
            description: "Agent Plugin tanpa plugin.json eksplisit".to_string(),
            author: None,
            homepage: None,
            tags: Vec::new(),
            pack: None,
            runtime: None,
            ui: None,
            compatibility: None,
        },
        vec!["plugin.json tidak ditemukan — metadata nama/versi dibuat otomatis dari nama folder.".to_string()],
    ))
}

pub(super) fn compute_plugin_manifest_hash(dir: &Path) -> String {
    let plugin_bytes = find_first_existing_rel(dir, PLUGIN_MANIFEST_CANDIDATES)
        .and_then(|p| fs::read(p).ok())
        .unwrap_or_default();
    let mcp_bytes = find_first_existing_rel(dir, PLUGIN_MCP_CANDIDATES)
        .and_then(|p| fs::read(p).ok())
        .unwrap_or_default();
    let mut combined = Vec::with_capacity(plugin_bytes.len() + mcp_bytes.len() + 2);
    combined.extend_from_slice(&plugin_bytes);
    combined.push(b'\n');
    combined.extend_from_slice(&mcp_bytes);
    sha256_hex(&combined)
}

pub(super) fn allocate_unique_namespace(base: &str, used: &mut HashSet<String>) -> String {
    let clean = sanitize_namespace(base);
    if used.insert(clean.clone()) {
        return clean;
    }
    for idx in 2..1000 {
        let candidate = format!("{clean}_{idx}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("{clean}_{}", used.len() + 1);
    used.insert(fallback.clone());
    fallback
}

pub fn effective_plugin_pack(plugin: &InstalledPluginRecord) -> Option<PluginPackManifest> {
    if let Some(id) = plugin
        .pack_id
        .as_deref()
        .and_then(crate::config::normalize_pack_id)
    {
        return Some(PluginPackManifest {
            id,
            display_name: plugin
                .pack_display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            builtin_allowlist: plugin
                .pack_builtin_allowlist
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        });
    }
    let dir_trim = plugin.install_dir.trim();
    if dir_trim.is_empty() {
        return None;
    }
    let Ok((manifest, _)) = load_or_synthesize_manifest(Path::new(dir_trim)) else {
        return None;
    };
    let pack = manifest.pack?;
    let id = crate::config::normalize_pack_id(&pack.id)?;
    Some(PluginPackManifest {
        id,
        display_name: pack
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        builtin_allowlist: pack
            .builtin_allowlist
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    })
}

pub const DEFAULT_NON_CODE_PACK_BUILTINS: &[&str] = &[
    "list_workspaces",
    "core_handoff_propose",
    "core_handoff_list",
    "list_skills",
    "load_skill",
    "read_skill_resource",
    "session_checkpoint",
    "memory_ops",
];

#[derive(Debug, Clone)]
pub enum PackPolicyKind {
    Unscoped,
    Code,
    Domain {
        pack_id: String,
        display_name: String,
        matched_plugin_ids: Vec<String>,
        builtin_allowlist: Vec<String>,
        has_active_provider: bool,
    },
}

#[derive(Debug, Clone)]
pub struct PackPolicy {
    pub kind: PackPolicyKind,
    non_code_plugin_ids: HashSet<String>,
}

impl PackPolicy {
    pub fn unscoped() -> Self {
        Self {
            kind: PackPolicyKind::Unscoped,
            non_code_plugin_ids: HashSet::new(),
        }
    }

    pub fn pack_id(&self) -> Option<&str> {
        match &self.kind {
            PackPolicyKind::Unscoped => None,
            PackPolicyKind::Code => Some("code"),
            PackPolicyKind::Domain { pack_id, .. } => Some(pack_id.as_str()),
        }
    }

    pub fn is_domain_scoped(&self) -> bool {
        matches!(self.kind, PackPolicyKind::Domain { .. })
    }

    pub fn allows_builtin(&self, tool_name: &str) -> bool {
        match &self.kind {
            PackPolicyKind::Unscoped | PackPolicyKind::Code => true,
            PackPolicyKind::Domain {
                builtin_allowlist, ..
            } => builtin_allowlist.iter().any(|allowed| allowed == tool_name),
        }
    }

    pub fn allows_downstream(&self, cfg: &DownstreamMcpConfig) -> bool {
        match &self.kind {
            PackPolicyKind::Unscoped => true,
            PackPolicyKind::Code => {
                if let Some(ref pid) = cfg.plugin_id {
                    if self.non_code_plugin_ids.contains(pid) {
                        return false;
                    }
                }
                match cfg
                    .pack_id
                    .as_deref()
                    .and_then(crate::config::normalize_pack_id)
                    .as_deref()
                {
                    None | Some("code") => true,
                    Some(_) => false,
                }
            }
            PackPolicyKind::Domain {
                pack_id,
                matched_plugin_ids,
                ..
            } => {
                cfg.pack_id
                    .as_deref()
                    .and_then(crate::config::normalize_pack_id)
                    .as_deref()
                    == Some(pack_id.as_str())
                    || cfg
                        .plugin_id
                        .as_ref()
                        .map(|pid| matched_plugin_ids.contains(pid))
                        .unwrap_or(false)
            }
        }
    }

    pub fn allows_downstream_tool(
        &self,
        cfgs: &[DownstreamMcpConfig],
        namespaced_tool_name: &str,
    ) -> bool {
        if matches!(self.kind, PackPolicyKind::Unscoped) {
            return true;
        }
        let Some((ns, _raw_tool)) = namespaced_tool_name.split_once("__") else {
            return false;
        };
        cfgs.iter()
            .find(|c| c.enabled && (sanitize_namespace(&c.namespace) == ns || c.namespace == ns))
            .map(|c| self.allows_downstream(c))
            .unwrap_or(false)
    }

    pub fn allows_skill(&self, skill: &SkillEntry) -> bool {
        match &self.kind {
            PackPolicyKind::Unscoped => true,
            PackPolicyKind::Code => match skill.summary.scope {
                SkillScope::Plugin => !skill
                    .summary
                    .plugin_id
                    .as_ref()
                    .map(|pid| self.non_code_plugin_ids.contains(pid))
                    .unwrap_or(false),
                SkillScope::Workspace | SkillScope::Global => true,
            },
            PackPolicyKind::Domain {
                matched_plugin_ids, ..
            } => match skill.summary.scope {
                SkillScope::Workspace => true,
                SkillScope::Plugin => skill
                    .summary
                    .plugin_id
                    .as_ref()
                    .map(|pid| matched_plugin_ids.contains(pid))
                    .unwrap_or(false),
                SkillScope::Global => false,
            },
        }
    }
}

pub async fn resolve_pack_policy(state: &AppState, tool_pack: Option<&str>) -> PackPolicy {
    let Some(norm_pack) = tool_pack.and_then(crate::config::normalize_pack_id) else {
        return PackPolicy::unscoped();
    };
    let (plugins, manual_downstreams) = {
        let cfg = state.config.read().await;
        (cfg.installed_plugins.clone(), cfg.downstream_mcps.clone())
    };
    let mut non_code_plugin_ids = HashSet::new();
    for plugin in &plugins {
        if plugin.enabled && plugin.trusted {
            if let Some(pack) = effective_plugin_pack(plugin) {
                if pack.id != "code" {
                    non_code_plugin_ids.insert(plugin.id.clone());
                }
            }
        }
    }

    if norm_pack == "code" {
        return PackPolicy {
            kind: PackPolicyKind::Code,
            non_code_plugin_ids,
        };
    }

    let mut matched_plugin_ids = Vec::new();
    let mut display_name: Option<String> = None;
    let mut allowlist_seen = HashSet::new();
    let mut builtin_allowlist = Vec::new();

    for plugin in &plugins {
        if !plugin.enabled || !plugin.trusted {
            continue;
        }
        let Some(pack) = effective_plugin_pack(plugin) else {
            continue;
        };
        if pack.id != norm_pack {
            continue;
        }
        matched_plugin_ids.push(plugin.id.clone());
        if display_name.is_none() {
            display_name = pack.display_name;
        }
        for tool in pack.builtin_allowlist {
            if allowlist_seen.insert(tool.clone()) {
                builtin_allowlist.push(tool);
            }
        }
    }

    if builtin_allowlist.is_empty() {
        builtin_allowlist = DEFAULT_NON_CODE_PACK_BUILTINS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
    } else {
        for core_handoff_tool in ["core_handoff_propose", "core_handoff_list"] {
            if allowlist_seen.insert(core_handoff_tool.to_string()) {
                builtin_allowlist.push(core_handoff_tool.to_string());
            }
        }
    }
    let has_manual_provider = manual_downstreams.iter().any(|c| {
        c.enabled
            && c.pack_id
                .as_deref()
                .and_then(crate::config::normalize_pack_id)
                .as_deref()
                == Some(norm_pack.as_str())
    });
    let has_active_provider = !matched_plugin_ids.is_empty() || has_manual_provider;

    PackPolicy {
        kind: PackPolicyKind::Domain {
            display_name: display_name.unwrap_or_else(|| norm_pack.clone()),
            pack_id: norm_pack,
            matched_plugin_ids,
            builtin_allowlist,
            has_active_provider,
        },
        non_code_plugin_ids,
    }
}

pub const PLUGIN_RUNTIME_READY_MARKER: &str = ".airlock-runtime-ready.json";

pub fn validate_plugin_id_segment(plugin_id: &str) -> Result<String, String> {
    let trimmed = plugin_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return Err(format!(
            "ID plugin tidak valid untuk direktori terisolasi: '{plugin_id}'"
        ));
    }
    Ok(trimmed.to_string())
}

pub fn is_plugin_runtime_provisioned(runtimes_root: &Path, plugin_id: &str) -> bool {
    if runtimes_root.as_os_str().is_empty() {
        return false;
    }
    let Ok(seg) = validate_plugin_id_segment(plugin_id) else {
        return false;
    };
    let rt_dir = runtimes_root.join(seg);
    rt_dir.join(".venv").is_dir() && rt_dir.join(PLUGIN_RUNTIME_READY_MARKER).is_file()
}

pub fn effective_plugin_runtime(plugin: &InstalledPluginRecord) -> Option<PluginRuntimeManifest> {
    if let Some(ref rt) = plugin.runtime {
        if !rt.kind.trim().is_empty() {
            return Some(rt.clone());
        }
    }
    let dir_trim = plugin.install_dir.trim();
    if dir_trim.is_empty() {
        return None;
    }
    let Ok((manifest, _)) = load_or_synthesize_manifest(Path::new(dir_trim)) else {
        return None;
    };
    manifest
        .runtime
        .filter(|rt| !rt.kind.trim().is_empty())
}

pub fn effective_plugin_ui(plugin: &InstalledPluginRecord) -> Option<PluginUiManifest> {
    if let Some(ref ui) = plugin.ui {
        if !ui.entry.trim().is_empty() {
            return Some(ui.clone());
        }
    }
    let dir_trim = plugin.install_dir.trim();
    if dir_trim.is_empty() {
        return None;
    }
    let Ok((manifest, _)) = load_or_synthesize_manifest(Path::new(dir_trim)) else {
        return None;
    };
    manifest
        .ui
        .filter(|ui| !ui.entry.trim().is_empty())
}

pub(super) fn is_valid_env_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return None;
    }
    let core = trimmed
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn check_plugin_compatibility(
    compat: Option<&PluginCompatibility>,
    host_version: &str,
    host_pack_api_version: u32,
) -> PluginCompatibilityStatus {
    let Some(compat) = compat else {
        return PluginCompatibilityStatus {
            compatible: true,
            reasons: Vec::new(),
        };
    };

    let mut reasons = Vec::new();

    if let Some(min_ver_raw) = compat
        .min_airlock_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match (
            parse_semver_triplet(min_ver_raw),
            parse_semver_triplet(host_version),
        ) {
            (Some(min_v), Some(host_v)) => {
                if host_v < min_v {
                    reasons.push(format!(
                        "Requires Airlock >= {min_ver_raw} (current host: {host_version})"
                    ));
                }
            }
            (None, _) => {
                reasons.push(format!(
                    "Invalid min_airlock_version '{min_ver_raw}' in plugin compatibility metadata"
                ));
            }
            (_, None) => {
                reasons.push(format!(
                    "Unable to parse host Airlock version '{host_version}'"
                ));
            }
        }
    }

    if let Some(req_api) = compat.pack_api_version {
        if req_api == 0 || req_api > host_pack_api_version {
            reasons.push(format!(
                "Requires Pack API v{req_api} (current host supports up to v{host_pack_api_version})"
            ));
        }
    }

    PluginCompatibilityStatus {
        compatible: reasons.is_empty(),
        reasons,
    }
}
