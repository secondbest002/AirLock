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
use crate::tools::sha256_hex;
use crate::workspace::clean_path_string;
use chrono::Local;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokio::process::Command;

const MAX_PLUGIN_COPY_FILES: usize = 500;
const MAX_PLUGIN_COPY_BYTES: u64 = 25 * 1024 * 1024;
const STAGING_TTL_SECS: u64 = 3600;

fn default_plugin_version() -> String {
    "0.1.0".to_string()
}

fn secret_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\{SECRET:([A-Za-z0-9_.-]+)\}").expect("valid secret placeholder regex")
    })
}

const PLUGIN_MANIFEST_CANDIDATES: &[&str] = &[
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".gemini-plugin/plugin.json",
    ".antigravity-plugin/plugin.json",
    "gemini-extension.json",
];

const PLUGIN_MCP_CANDIDATES: &[&str] = &["mcp.json", ".mcp.json", "mcp_config.json"];

fn find_first_existing_rel(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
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
    pub manifest: PluginManifest,
    pub manifest_sha256: String,
    pub mcp_server_keys: Vec<String>,
    pub skill_names: Vec<String>,
    pub required_secrets: Vec<String>,
    pub security_scan: Option<SecurityScanReport>,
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

fn collect_placeholders_from_str(s: &str, out: &mut BTreeSet<String>) {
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

fn load_plugin_mcp_file(dir: &Path) -> Result<Option<PluginMcpFile>, String> {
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

fn load_or_synthesize_manifest(dir: &Path) -> Result<(PluginManifest, Vec<String>), String> {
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
        },
        vec!["plugin.json tidak ditemukan — metadata nama/versi dibuat otomatis dari nama folder.".to_string()],
    ))
}

fn compute_plugin_manifest_hash(dir: &Path) -> String {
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

fn allocate_unique_namespace(base: &str, used: &mut HashSet<String>) -> String {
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

fn is_valid_env_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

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

pub async fn inspect_plugin_source(
    state: &AppState,
    source_type: &str,
    location: &str,
    subdir: Option<&str>,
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

            let mut cmd = Command::new("git");
            cmd.args(["clone", "--depth", "1", "--", &validated_url])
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

    let mcp_server_keys: Vec<String> = mcp_servers.iter().map(|m| m.server_key.clone()).collect();
    let skill_names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
    let entry = PluginStagingEntry {
        staging_id: staging_id.clone(),
        cleanup_dir,
        source_dir,
        source_label,
        source_kind,
        source_ref,
        manifest: manifest.clone(),
        manifest_sha256: manifest_sha256.clone(),
        mcp_server_keys,
        skill_names,
        required_secrets: required_secrets.clone(),
        security_scan: security_scan.clone(),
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
        subdir: subdir.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        manifest,
        manifest_sha256,
        mcp_servers,
        skills,
        required_secrets,
        warnings,
        security_scan,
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

fn copy_plugin_tree_recursive(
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
        let scan_report = match &staged_ref.security_scan {
            Some(rep) => Some(rep.clone()),
            None => scan_directory(&staged_ref.manifest.name, &staged_ref.source_dir).ok(),
        };
        if let Some(ref rep) = scan_report {
            if let InstallPolicyDecision::Blocked {
                critical_count,
                summary,
            } = evaluate_install_policy(rep, allow_critical_override)
            {
                return Err(format!(
                    "Instalasi plugin diblokir oleh kebijakan keamanan ({critical_count} temuan Critical): {summary}. Aktifkan allow_critical_override jika Anda telah mengaudit sumber ini."
                ));
            }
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

async fn refresh_or_mark_plugin_mcps(state: &AppState, plugin_id: &str) {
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

fn remove_dir_jailed(root: &Path, target: &Path) -> Result<(), String> {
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

pub(crate) struct UvSyncSpec {
    pub project_dir: PathBuf,
    pub venv_path: PathBuf,
    pub cache_dir: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub validated_extras: Vec<String>,
    pub plugin_name: String,
}

pub(crate) async fn build_uv_sync_spec(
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

pub(crate) async fn sync_plugin_runtime_with_program(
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
                let _ = remove_dir_jailed(&rt_root, &rt_dir);
                let _ = remove_dir_jailed(&cache_root, &cache_dir);
            })
            .await;
        }
    }
    state.plugin_disk_usage_cache.write().await.remove(plugin_id);

    state.save_config_state().await;
    let _ = state.refresh_skills().await;
    Ok(())
}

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
            reports.push(scan_directory(t, &dir_path)?);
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

    let preview = inspect_plugin_source(state, "git", &validated_url, None).await?;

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
            }
        })
        .collect()
}

pub const PACK_UI_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; object-src 'none'; base-uri 'none';";
const MAX_PACK_UI_ASSET_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackUiAssetResponse {
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub csp: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackUiAssetError {
    pub status: u16,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackToolCallResult {
    pub text: String,
    pub is_error: bool,
    pub content: Vec<serde_json::Value>,
}

fn percent_decode_strict(raw: &str) -> Result<String, PackUiAssetError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(PackUiAssetError {
                    status: 400,
                    message: "Percent-encoding tidak valid pada URI pack UI.".to_string(),
                });
            }
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(PackUiAssetError {
                    status: 400,
                    message: "Karakter heksadesimal percent-encoding tidak valid.".to_string(),
                });
            };
            let decoded_byte = ((hi << 4) | lo) as u8;
            if decoded_byte == 0 {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Byte NUL ditolak pada path pack UI.".to_string(),
                });
            }
            out.push(decoded_byte);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Byte NUL ditolak pada path pack UI.".to_string(),
                });
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| PackUiAssetError {
        status: 400,
        message: "Encoding UTF-8 URI pack UI tidak valid.".to_string(),
    })
}

fn parse_pack_ui_uri(raw_uri: &str) -> Result<(String, String), PackUiAssetError> {
    let without_frag = raw_uri.split('#').next().unwrap_or("");
    let cleaned = without_frag.split('?').next().unwrap_or("").trim();
    if cleaned.is_empty() || cleaned.contains('\\') || cleaned.contains('\0') {
        return Err(PackUiAssetError {
            status: 403,
            message: "URI pack UI tidak valid atau mengandung karakter terlarang.".to_string(),
        });
    }

    let lower = cleaned.to_ascii_lowercase();
    let (raw_plugin_id, raw_rest) = if lower.starts_with("http://airlock-pack.localhost")
        || lower.starts_with("https://airlock-pack.localhost")
    {
        let prefix_len = if lower.starts_with("https://") {
            "https://airlock-pack.localhost".len()
        } else {
            "http://airlock-pack.localhost".len()
        };
        let after_host = &cleaned[prefix_len..];
        let trimmed_path = after_host.trim_start_matches('/');
        if after_host.is_empty() || !after_host.starts_with('/') || trimmed_path.is_empty() {
            return Err(PackUiAssetError {
                status: 404,
                message: "Plugin ID tidak disertakan pada URI pack UI.".to_string(),
            });
        }
        match trimmed_path.split_once('/') {
            Some((pid, rest)) => (pid, rest),
            None => (trimmed_path, ""),
        }
    } else if lower.starts_with("airlock-pack://") {
        let after_scheme = &cleaned["airlock-pack://".len()..];
        let (authority, rest_after_auth) = match after_scheme.split_once('/') {
            Some((auth, rest)) => (auth, rest),
            None => (after_scheme, ""),
        };
        if authority.eq_ignore_ascii_case("localhost") {
            let trimmed_path = rest_after_auth.trim_start_matches('/');
            if trimmed_path.is_empty() {
                return Err(PackUiAssetError {
                    status: 404,
                    message: "Plugin ID tidak disertakan pada URI pack UI.".to_string(),
                });
            }
            match trimmed_path.split_once('/') {
                Some((pid, rest)) => (pid, rest),
                None => (trimmed_path, ""),
            }
        } else {
            (authority, rest_after_auth)
        }
    } else {
        return Err(PackUiAssetError {
            status: 403,
            message: "Skema atau host URI pack UI tidak diizinkan.".to_string(),
        });
    };

    let decoded_plugin_id = percent_decode_strict(raw_plugin_id)?;
    let plugin_id = validate_plugin_id_segment(&decoded_plugin_id).map_err(|msg| PackUiAssetError {
        status: 403,
        message: msg,
    })?;

    let mut trimmed_rest = raw_rest.trim_start_matches('/');
    if trimmed_rest.ends_with('/') {
        trimmed_rest = trimmed_rest.trim_end_matches('/');
    }
    if trimmed_rest.is_empty() {
        return Ok((plugin_id, String::new()));
    }

    let mut clean_segments = Vec::new();
    for raw_seg in trimmed_rest.split('/') {
        let seg = percent_decode_strict(raw_seg)?;
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
            || seg.contains(':')
        {
            return Err(PackUiAssetError {
                status: 403,
                message: format!("Segmen path pack UI ditolak: '{seg}'"),
            });
        }
        clean_segments.push(seg);
    }

    Ok((plugin_id, clean_segments.join("/")))
}

fn mime_type_for_pack_asset(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn resolve_pack_ui_asset_sync(
    plugins_root: &Path,
    plugin: &InstalledPluginRecord,
    rel_path: &str,
) -> Result<PackUiAssetResponse, PackUiAssetError> {
    let ui_manifest = effective_plugin_ui(plugin).ok_or_else(|| PackUiAssetError {
        status: 404,
        message: format!("Plugin '{}' tidak menyediakan antarmuka UI.", plugin.name),
    })?;
    let entry_rel = ui_manifest.entry.trim();
    if entry_rel.is_empty() {
        return Err(PackUiAssetError {
            status: 404,
            message: "Manifest UI plugin tidak memiliki entry HTML.".to_string(),
        });
    }
    if entry_rel.contains('\\') || entry_rel.contains('\0') || entry_rel.contains(':') {
        return Err(PackUiAssetError {
            status: 403,
            message: "Entry UI plugin mengandung karakter terlarang.".to_string(),
        });
    }
    for comp in Path::new(entry_rel).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(PackUiAssetError {
                status: 403,
                message: "Entry UI plugin tidak boleh keluar dari direktori plugin.".to_string(),
            });
        }
    }

    let canon_plugins_root = fs::canonicalize(plugins_root).map_err(|_| PackUiAssetError {
        status: 404,
        message: "Direktori plugins tidak ditemukan.".to_string(),
    })?;
    let canon_install = fs::canonicalize(&plugin.install_dir).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Direktori instalasi plugin '{}' tidak ditemukan.", plugin.id),
    })?;
    if !canon_install.starts_with(&canon_plugins_root) || canon_install == canon_plugins_root {
        return Err(PackUiAssetError {
            status: 403,
            message: "Direktori plugin berada di luar root instalasi.".to_string(),
        });
    }

    let entry_candidate = canon_install.join(entry_rel);
    let canon_entry = fs::canonicalize(&entry_candidate).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("File entry UI plugin '{entry_rel}' tidak ditemukan."),
    })?;
    if !canon_entry.starts_with(&canon_install) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Entry UI plugin berada di luar direktori instalasi.".to_string(),
        });
    }
    if !canon_entry.is_file() {
        return Err(PackUiAssetError {
            status: 404,
            message: "Entry UI plugin bukan file reguler.".to_string(),
        });
    }

    let canon_ui_root = canon_entry
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| PackUiAssetError {
            status: 403,
            message: "UI root plugin tidak valid.".to_string(),
        })?;
    if !canon_ui_root.starts_with(&canon_install) {
        return Err(PackUiAssetError {
            status: 403,
            message: "UI root plugin berada di luar direktori instalasi.".to_string(),
        });
    }

    let default_entry_file = canon_entry
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| PackUiAssetError {
            status: 404,
            message: "Nama file entry UI tidak valid.".to_string(),
        })?;

    let is_plugin_root = canon_ui_root == canon_install;
    let target_rel = if rel_path.is_empty() {
        default_entry_file
    } else {
        rel_path
    };

    if is_plugin_root {
        let forbidden_root_files = [
            "plugin.json",
            "mcp.json",
            "mcp_config.json",
            "gemini-extension.json",
        ];
        for seg in target_rel.split('/') {
            if seg.starts_with('.')
                || forbidden_root_files
                    .iter()
                    .any(|f| seg.eq_ignore_ascii_case(f))
            {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Akses langsung ke file konfigurasi plugin ditolak.".to_string(),
                });
            }
        }
    }

    let candidate = canon_ui_root.join(target_rel);
    if fs::symlink_metadata(&candidate).is_err() {
        return Err(PackUiAssetError {
            status: 404,
            message: format!("Aset UI plugin '{target_rel}' tidak ditemukan."),
        });
    }
    let canon_file = fs::canonicalize(&candidate).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Aset UI plugin '{target_rel}' tidak dapat diakses."),
    })?;
    if !canon_file.starts_with(&canon_ui_root) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Akses ditolak: path atau symlink keluar dari UI root plugin.".to_string(),
        });
    }
    let meta = fs::metadata(&canon_file).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Metadata aset UI '{target_rel}' gagal dibaca."),
    })?;
    if !meta.is_file() {
        return Err(PackUiAssetError {
            status: 403,
            message: "Target aset UI bukan file reguler.".to_string(),
        });
    }
    if meta.len() > MAX_PACK_UI_ASSET_BYTES {
        return Err(PackUiAssetError {
            status: 413,
            message: "Ukuran aset UI melebihi batas 10 MB.".to_string(),
        });
    }

    let body = fs::read(&canon_file).map_err(|e| PackUiAssetError {
        status: 500,
        message: format!("Gagal membaca aset UI plugin: {e}"),
    })?;

    Ok(PackUiAssetResponse {
        body,
        content_type: mime_type_for_pack_asset(&canon_file),
        csp: PACK_UI_CSP,
    })
}

pub async fn resolve_pack_ui_asset(
    state: &AppState,
    raw_uri: &str,
) -> Result<PackUiAssetResponse, PackUiAssetError> {
    let (plugin_id, rel_path) = parse_pack_ui_uri(raw_uri)?;
    let plugin = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
            .ok_or_else(|| PackUiAssetError {
                status: 404,
                message: format!("Plugin '{plugin_id}' tidak ditemukan."),
            })?
    };

    if !plugin.enabled || !plugin.trusted {
        return Err(PackUiAssetError {
            status: 403,
            message: "Plugin dinonaktifkan atau belum tepercaya.".to_string(),
        });
    }

    let plugins_root = state.plugins_dir();
    tokio::task::spawn_blocking(move || resolve_pack_ui_asset_sync(&plugins_root, &plugin, &rel_path))
        .await
        .map_err(|e| PackUiAssetError {
            status: 500,
            message: format!("Task resolver aset UI gagal dijalankan: {e}"),
        })?
}

pub async fn invoke_pack_tool(
    state: &AppState,
    plugin_id: &str,
    tool_name: &str,
    args: serde_json::Value,
    workspace: Option<&str>,
) -> Result<PackToolCallResult, String> {
    let clean_plugin_id = validate_plugin_id_segment(plugin_id)?;
    let plugin = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == clean_plugin_id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{clean_plugin_id}' tidak ditemukan."))?
    };
    if !plugin.enabled || !plugin.trusted {
        return Err(format!(
            "Plugin '{}' sedang nonaktif atau belum tepercaya.",
            plugin.name
        ));
    }

    let trimmed_tool = tool_name.trim();
    let Some((ns, raw_tool)) = trimmed_tool.split_once("__") else {
        return Err(format!(
            "Pack UI tidak diizinkan memanggil built-in tool atau nama tool tidak ber-namespace: '{trimmed_tool}'"
        ));
    };
    if ns.is_empty() || raw_tool.is_empty() {
        return Err(format!(
            "Format namespaced tool pack UI tidak valid: '{trimmed_tool}'"
        ));
    }

    let configs = state.resolved_downstream_mcps().await;
    let Some(cfg) = configs
        .iter()
        .find(|c| c.enabled && sanitize_namespace(&c.namespace) == ns)
    else {
        return Err(format!(
            "Server MCP untuk namespace '{ns}' tidak ditemukan atau nonaktif."
        ));
    };

    if cfg.plugin_id.as_deref() != Some(clean_plugin_id.as_str()) {
        return Err(format!(
            "Akses ditolak: tool '{trimmed_tool}' bukan milik plugin '{clean_plugin_id}'."
        ));
    }

    if !cfg.is_tool_allowed(raw_tool) {
        return Err(format!(
            "Tool '{trimmed_tool}' diblokir oleh filter manifest plugin."
        ));
    }

    let normalized_args = if args.is_null() {
        serde_json::json!({})
    } else if args.is_object() {
        args
    } else {
        return Err("Argumen tool harus berupa objek JSON.".to_string());
    };

    let out = state
        .mcp_hub
        .call_downstream_tool_for_workspace(
            state,
            &format!("PackUI:{clean_plugin_id}"),
            trimmed_tool,
            normalized_args,
            workspace,
        )
        .await;

    Ok(PackToolCallResult {
        content: out.to_mcp_content_json(),
        text: out.text,
        is_error: out.is_error,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackWorkspaceEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default = "default_true_pack_ws")]
    pub exists: bool,
}

fn default_true_pack_ws() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PackWorkspaceState {
    pub pack_id: String,
    pub active_id: Option<String>,
    pub workspaces: Vec<PackWorkspaceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredPackWorkspacesFile {
    #[serde(default)]
    packs: HashMap<String, PackWorkspaceState>,
}

fn pack_workspaces_file_path(state: &AppState) -> PathBuf {
    let base = state
        .data_dir
        .clone()
        .unwrap_or_else(crate::snapshots::default_data_dir);
    base.join("pack_workspaces.json")
}

fn load_pack_workspaces_file(path: &Path) -> StoredPackWorkspacesFile {
    let Ok(raw) = fs::read_to_string(path) else {
        return StoredPackWorkspacesFile::default();
    };
    serde_json::from_str::<StoredPackWorkspacesFile>(&raw).unwrap_or_default()
}

fn save_pack_workspaces_file(path: &Path, data: &StoredPackWorkspacesFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat folder pack_workspaces.json: {e}"))?;
    }
    let body = serde_json::to_string_pretty(data)
        .map_err(|e| format!("Gagal serialisasi pack_workspaces.json: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("Gagal menulis pack_workspaces.json.tmp: {e}"))?;
    fs::rename(&tmp, path)
        .or_else(|_| {
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path)
        })
        .map_err(|e| format!("Gagal menyimpan pack_workspaces.json: {e}"))
}

fn sanitize_pack_key(pack_id: &str) -> Result<String, String> {
    let clean = pack_id.trim().to_ascii_lowercase();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("pack_id tidak valid: '{pack_id}'"));
    }
    Ok(clean)
}

fn refresh_pack_ws_state(pack_id: &str, mut st: PackWorkspaceState) -> PackWorkspaceState {
    st.pack_id = pack_id.to_string();
    for entry in &mut st.workspaces {
        entry.exists = Path::new(&entry.path).is_dir();
    }
    if let Some(ref aid) = st.active_id {
        if !st.workspaces.iter().any(|w| &w.id == aid) {
            st.active_id = st.workspaces.first().map(|w| w.id.clone());
        }
    } else if let Some(first) = st.workspaces.first() {
        st.active_id = Some(first.id.clone());
    }
    st
}

pub(crate) fn list_all_pack_workspaces_map(state: &AppState) -> HashMap<String, PackWorkspaceState> {
    let path = pack_workspaces_file_path(state);
    load_pack_workspaces_file(&path).packs
}

pub async fn list_pack_workspaces(state: &AppState, pack_id: &str) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let path = pack_workspaces_file_path(state);
    let file = load_pack_workspaces_file(&path);
    let st = file.packs.get(&key).cloned().unwrap_or_default();
    Ok(refresh_pack_ws_state(&key, st))
}

pub async fn add_pack_workspace(
    state: &AppState,
    pack_id: &str,
    folder_path: &str,
    display_name: Option<&str>,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let raw_trimmed = folder_path.trim();
    if raw_trimmed.is_empty() {
        return Err("Path folder workspace tidak boleh kosong.".to_string());
    }
    let candidate = PathBuf::from(raw_trimmed);
    if !candidate.is_dir() {
        return Err(format!("Folder tidak ditemukan: {}", candidate.display()));
    }
    let canon = fs::canonicalize(&candidate).unwrap_or(candidate);
    let clean_path = crate::workspace::clean_path_string(&canon);

    crate::packs::assert_path_pack_exclusive(state, &key, &clean_path).await?;

    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    if let Some(existing) = entry_state
        .workspaces
        .iter()
        .find(|w| crate::workspace::paths_equal(&w.path, &clean_path))
    {
        entry_state.active_id = Some(existing.id.clone());
    } else {
        let derived_name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                canon
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "Workspace".to_string());
        let id = format!(
            "pws_{}_{}",
            key,
            &AppState::generate_token()[..8]
        );
        entry_state.workspaces.push(PackWorkspaceEntry {
            id: id.clone(),
            name: derived_name,
            path: clean_path,
            exists: true,
        });
        entry_state.active_id = Some(id);
    }

    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

pub async fn set_active_pack_workspace(
    state: &AppState,
    pack_id: &str,
    workspace_id: &str,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let target_id = workspace_id.trim();
    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    if !entry_state.workspaces.iter().any(|w| w.id == target_id) {
        return Err(format!("Pack workspace tidak ditemukan: '{target_id}'"));
    }
    entry_state.active_id = Some(target_id.to_string());
    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

pub async fn remove_pack_workspace(
    state: &AppState,
    pack_id: &str,
    workspace_id: &str,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let target_id = workspace_id.trim();
    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    entry_state.workspaces.retain(|w| w.id != target_id);
    if entry_state.active_id.as_deref() == Some(target_id) {
        entry_state.active_id = entry_state.workspaces.first().map(|w| w.id.clone());
    }
    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

#[derive(Debug, Clone, Serialize)]
pub struct BundledPluginCandidate {
    pub name: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub path: String,
    pub pack_id: Option<String>,
    pub has_runtime: bool,
    pub has_ui: bool,
    pub already_installed: bool,
}

pub async fn list_bundled_plugins(state: &AppState) -> Vec<BundledPluginCandidate> {
    let (workspaces, installed) = {
        let cfg = state.config.read().await;
        (cfg.workspaces.clone(), cfg.installed_plugins.clone())
    };
    let active_ws_root = state.workspace_root.read().await.clone();

    let mut search_roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            search_roots.push(exe_dir.join("plugins"));
            search_roots.push(exe_dir.join("resources").join("plugins"));
        }
    }
    for ws in &workspaces {
        if ws.enabled {
            search_roots.push(PathBuf::from(&ws.path).join("plugins"));
        }
    }
    search_roots.push(active_ws_root.join("plugins"));

    let mut visited_roots: HashSet<PathBuf> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut candidates: Vec<BundledPluginCandidate> = Vec::new();

    for root in search_roots {
        let Ok(canon_root) = fs::canonicalize(&root) else {
            continue;
        };
        if !canon_root.is_dir() || !visited_roots.insert(canon_root.clone()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&canon_root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();

        for dir in dirs {
            if find_first_existing_rel(&dir, PLUGIN_MANIFEST_CANDIDATES).is_none() {
                continue;
            }
            let Ok((manifest, _)) = load_or_synthesize_manifest(&dir) else {
                continue;
            };
            let name = manifest.name.trim().to_string();
            if name.is_empty() || !seen_names.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let pack_id = manifest
                .pack
                .as_ref()
                .and_then(|pk| crate::config::normalize_pack_id(&pk.id));
            let display_name = manifest
                .ui
                .as_ref()
                .and_then(|u| u.title.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    manifest
                        .pack
                        .as_ref()
                        .and_then(|pk| pk.display_name.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(name.as_str())
                .to_string();
            let has_runtime = manifest
                .runtime
                .as_ref()
                .is_some_and(|rt| !rt.kind.trim().is_empty());
            let has_ui = manifest
                .ui
                .as_ref()
                .is_some_and(|ui| !ui.entry.trim().is_empty());
            let already_installed = installed.iter().any(|p| {
                p.name.eq_ignore_ascii_case(&name)
                    || (pack_id.is_some()
                        && effective_plugin_pack(p).map(|pk| pk.id) == pack_id)
            });

            candidates.push(BundledPluginCandidate {
                name,
                display_name,
                version: manifest.version,
                description: manifest.description,
                path: clean_path_string(&dir),
                pack_id,
                has_runtime,
                has_ui,
                already_installed,
            });
        }
    }

    candidates.sort_by(|a, b| {
        let a_nb = a.pack_id.as_deref() == Some("notebook");
        let b_nb = b.pack_id.as_deref() == Some("notebook");
        b_nb.cmp(&a_nb)
            .then_with(|| b.pack_id.is_some().cmp(&a.pack_id.is_some()))
            .then_with(|| a.name.cmp(&b.name))
    });
    candidates
}

/// Refreshes bundled local plugin `ui/` assets and `plugin.json` metadata in-place
/// when the bundled workspace copy is newer, leaving user `.venv`, secrets, and runtime
/// files untouched.
pub async fn sync_bundled_plugin_ui_assets(state: &AppState) -> usize {
    let candidates = list_bundled_plugins(state).await;
    if candidates.is_empty() {
        return 0;
    }

    let plugins_root = state.plugins_dir();
    let Ok(canon_plugins_root) = fs::canonicalize(&plugins_root) else {
        return 0;
    };

    let installed = {
        let cfg = state.config.read().await;
        cfg.installed_plugins.clone()
    };
    if installed.is_empty() {
        return 0;
    }

    let cand_by_name: HashMap<String, &BundledPluginCandidate> = candidates
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();

    let mut updates: HashMap<String, InstalledPluginRecord> = HashMap::new();

    for rec in &installed {
        let is_local = rec.source_kind == "local"
            || rec.source == "local"
            || rec.source.starts_with("local:");
        if !is_local {
            continue;
        }
        let Some(cand) = cand_by_name.get(&rec.name.to_ascii_lowercase()) else {
            continue;
        };
        let Ok(src_dir) = fs::canonicalize(&cand.path) else {
            continue;
        };
        let Ok(dst_dir) = fs::canonicalize(&rec.install_dir) else {
            continue;
        };
        if !dst_dir.starts_with(&canon_plugins_root) || dst_dir == canon_plugins_root {
            continue;
        }
        if src_dir == dst_dir {
            continue;
        }
        let Ok((manifest, _)) = load_or_synthesize_manifest(&src_dir) else {
            continue;
        };

        let mut changed = false;

        if let Some(ref ui_manifest) = manifest.ui {
            let entry_trim = ui_manifest.entry.trim();
            let valid_entry = !entry_trim.is_empty()
                && !entry_trim.contains('\\')
                && !entry_trim.contains('\0')
                && !entry_trim.contains(':')
                && !Path::new(entry_trim).components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                });
            if valid_entry {
                if let Some(ui_rel_dir) = Path::new(entry_trim)
                    .parent()
                    .filter(|p| p.components().any(|c| matches!(c, Component::Normal(_))))
                {
                    let src_ui = src_dir.join(ui_rel_dir);
                    let dst_ui = dst_dir.join(ui_rel_dir);
                    if let Ok(canon_src_ui) = fs::canonicalize(&src_ui) {
                        if canon_src_ui.is_dir() && canon_src_ui.starts_with(&src_dir) {
                            let src_hashes = compute_owned_file_hashes(&canon_src_ui).ok();
                            let dst_hashes = if dst_ui.is_dir() {
                                compute_owned_file_hashes(&dst_ui).ok()
                            } else if !dst_ui.exists() {
                                Some(BTreeMap::new())
                            } else {
                                None
                            };
                            if src_hashes.is_some() && src_hashes != dst_hashes {
                                let can_replace = if dst_ui.exists() {
                                    let is_symlink = fs::symlink_metadata(&dst_ui)
                                        .map(|m| m.file_type().is_symlink())
                                        .unwrap_or(true);
                                    if is_symlink {
                                        false
                                    } else if let Ok(canon_dst_ui) = fs::canonicalize(&dst_ui) {
                                        if canon_dst_ui.starts_with(&dst_dir)
                                            && canon_dst_ui != dst_dir
                                        {
                                            fs::remove_dir_all(&canon_dst_ui).is_ok()
                                        } else {
                                            false
                                        }
                                    } else {
                                        false
                                    }
                                } else {
                                    true
                                };
                                if can_replace {
                                    let mut file_count = 0usize;
                                    let mut total_bytes = 0u64;
                                    if copy_plugin_tree_recursive(
                                        &canon_src_ui,
                                        &canon_src_ui,
                                        &dst_ui,
                                        &mut file_count,
                                        &mut total_bytes,
                                    )
                                    .is_ok()
                                    {
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let src_manifest = src_dir.join("plugin.json");
        let dst_manifest = dst_dir.join("plugin.json");
        if src_manifest.is_file() {
            if let Ok(src_bytes) = fs::read(&src_manifest) {
                let dst_bytes = fs::read(&dst_manifest).unwrap_or_default();
                if src_bytes != dst_bytes && fs::write(&dst_manifest, &src_bytes).is_ok() {
                    changed = true;
                }
            }
        }

        let new_hash = compute_plugin_manifest_hash(&dst_dir);
        let meta_differs = rec.description != manifest.description
            || rec.version != manifest.version
            || rec.ui != manifest.ui
            || rec.manifest_sha256 != new_hash;

        if changed || meta_differs {
            let mut updated = rec.clone();
            updated.description = manifest.description;
            updated.version = manifest.version;
            updated.ui = manifest.ui;
            updated.manifest_sha256 = new_hash;
            if let Ok(owned) = compute_owned_file_hashes(&dst_dir) {
                updated.owned_files = owned;
            }
            if let Ok(meta_json) = serde_json::to_string_pretty(&updated) {
                let _ = fs::write(dst_dir.join(".airlock-meta.json"), meta_json);
            }
            updates.insert(updated.id.clone(), updated);
        }
    }

    if updates.is_empty() {
        return 0;
    }

    let synced_count = updates.len();
    {
        let mut cfg = state.config.write().await;
        for rec in &mut cfg.installed_plugins {
            if let Some(updated) = updates.get(&rec.id) {
                *rec = updated.clone();
            }
        }
    }
    state.save_config_state().await;
    synced_count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::SecretsStore;

    #[test]
    fn test_git_url_validation_blocks_option_injection() {
        assert!(validate_git_url("--upload-pack=calc.exe").is_err());
        assert!(validate_git_url("-c core.sshCommand=evil https://github.com/a/b").is_err());
        assert!(validate_git_url("file:///C:/Windows/System32").is_err());
        assert!(validate_git_url("ext::sh -c evil").is_err());
        assert!(validate_git_url("http://example.com/repo.git").is_err());
        assert!(validate_git_url("").is_err());

        assert!(validate_git_url("https://github.com/modelcontextprotocol/servers.git").is_ok());
        assert!(validate_git_url("git@github.com:modelcontextprotocol/servers.git").is_ok());
        assert!(validate_git_url("http://127.0.0.1:8080/test-plugin.git").is_ok());
    }

    #[tokio::test]
    async fn test_plugin_mcp_secret_interpolation_never_leaks_to_config_json() {
        let base = std::env::temp_dir().join("smart_mcp_plugin_secret_interp_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("sample_plugin");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"VaultProbe","version":"1.2.0","description":"Tests secret interpolation"}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "probe": {
                  "transport": "http",
                  "url": "http://127.0.0.1:59999/mcp",
                  "headers": {
                    "Authorization": "Bearer ${SECRET:API_KEY}",
                    "X-Custom-Key": "${SECRET:EXTRA_KEY}"
                  },
                  "env": {
                    "INTERNAL_TOKEN": "${SECRET:API_KEY}"
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview = inspect_plugin_source(
            &state,
            "local",
            pkg_dir.to_str().unwrap(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(preview.required_secrets, vec!["API_KEY", "EXTRA_KEY"]);

        let mut sec_vals = HashMap::new();
        sec_vals.insert("API_KEY".to_string(), "super-secret-api-key-value".to_string());
        sec_vals.insert("EXTRA_KEY".to_string(), "extra-secret-header-value".to_string());

        let installed = confirm_install_plugin(&state, &preview.staging_id, false, sec_vals, None, None, false)
            .await
            .unwrap();
        toggle_plugin(&state, &installed.id, true).await.unwrap();

        let resolved = state.resolved_downstream_mcps().await;
        let probe = resolved
            .iter()
            .find(|c| c.plugin_id.as_deref() == Some(installed.id.as_str()))
            .expect("materialized plugin MCP should be present");
        assert_eq!(probe.bearer_token, "super-secret-api-key-value");
        assert_eq!(
            probe.headers.get("X-Custom-Key").map(String::as_str),
            Some("extra-secret-header-value")
        );
        assert_eq!(
            probe.env.get("INTERNAL_TOKEN").map(String::as_str),
            Some("super-secret-api-key-value")
        );

        // config.json must stay completely clean of secret values and plugin materialized configs
        let cfg_on_disk = fs::read_to_string(data_dir.join("config.json")).unwrap();
        assert!(!cfg_on_disk.contains("super-secret-api-key-value"));
        assert!(!cfg_on_disk.contains("extra-secret-header-value"));

        // DPAPI SecretsStore persists the plugin secrets safely
        let vault = SecretsStore::new_persistent(data_dir.clone()).load();
        assert_eq!(
            vault
                .plugin_secrets
                .get(&installed.id)
                .and_then(|m| m.get("API_KEY"))
                .map(String::as_str),
            Some("super-secret-api-key-value")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_plugin_install_toggle_and_uninstall_lifecycle() {
        let base = std::env::temp_dir().join("smart_mcp_plugin_lifecycle_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("bundle_plugin");
        fs::create_dir_all(pkg_dir.join("skills/bundle-helper/references")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"BundleSuite","version":"2.0.0","description":"Bundled skill + MCP"}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{"mcpServers":{"docs":{"transport":"http","url":"http://127.0.0.1:59998/mcp"}}}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/bundle-helper/SKILL.md"),
            "---\nname: bundle-helper\ndescription: Skill from BundleSuite\n---\nHelper steps",
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/bundle-helper/references/ref.txt"),
            "ref data",
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(preview.skills.len(), 1);
        assert_eq!(preview.mcp_servers.len(), 1);

        let record = confirm_install_plugin(&state, &preview.staging_id, false, HashMap::new(), None, None, false)
            .await
            .unwrap();
        assert!(!record.enabled);
        assert_eq!(
            state
                .skills_cache
                .read()
                .await
                .iter()
                .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
                .count(),
            0
        );

        // Enable -> skill and downstream MCP appear
        toggle_plugin(&state, &record.id, true).await.unwrap();
        assert_eq!(
            state
                .skills_cache
                .read()
                .await
                .iter()
                .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
                .count(),
            1
        );
        assert_eq!(state.resolved_downstream_mcps().await.len(), 1);

        // Disable -> skill and downstream MCP disappear immediately
        toggle_plugin(&state, &record.id, false).await.unwrap();
        assert_eq!(
            state
                .skills_cache
                .read()
                .await
                .iter()
                .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
                .count(),
            0
        );
        assert!(state.resolved_downstream_mcps().await.is_empty());

        // Re-enable then uninstall -> everything cleaned from config, disk, skills, secrets
        toggle_plugin(&state, &record.id, true).await.unwrap();
        let mut sec = HashMap::new();
        sec.insert("TOKEN".to_string(), "temp_tok".to_string());
        update_plugin_secrets(&state, &record.id, sec)
            .await
            .unwrap();

        let install_dir = PathBuf::from(&record.install_dir);
        assert!(install_dir.exists());

        uninstall_plugin(&state, &record.id).await.unwrap();
        assert!(!install_dir.exists());
        assert!(state.config.read().await.installed_plugins.is_empty());
        assert_eq!(
            state
                .skills_cache
                .read()
                .await
                .iter()
                .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
                .count(),
            0
        );
        assert!(state.resolved_downstream_mcps().await.is_empty());
        assert!(!state
            .provider_secrets
            .read()
            .await
            .plugin_secrets
            .contains_key(&record.id));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_plugin_object_author_keywords_and_claude_gemini_manifests() {
        let base = std::env::temp_dir().join("smart_mcp_plugin_object_author_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let mwg_dir = base.join("mwg_like");
        let claude_dir = base.join("claude_like");
        fs::create_dir_all(mwg_dir.join("skills/modern-web-guidance")).unwrap();
        fs::create_dir_all(claude_dir.join(".claude-plugin")).unwrap();
        fs::create_dir_all(claude_dir.join("skills/helper")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        fs::write(
            mwg_dir.join("plugin.json"),
            r#"{
              "name": "modern-web-guidance-plugin",
              "displayName": "Modern Web Guidance",
              "version": "1.0.1",
              "description": "Web best practices",
              "author": { "name": "Google Chrome", "url": "https://developer.chrome.com" },
              "keywords": ["web", "html", "css"]
            }"#,
        )
        .unwrap();
        fs::write(
            mwg_dir.join("skills/modern-web-guidance/SKILL.md"),
            "---\nname: modern-web-guidance\ndescription: Web APIs\n---\nInstructions",
        )
        .unwrap();

        fs::write(
            claude_dir.join(".claude-plugin/plugin.json"),
            r#"{
              "name": "claude-ext",
              "version": "0.2.0",
              "description": "Claude style manifest",
              "author": { "name": "Google", "email": "dev@example.com" }
            }"#,
        )
        .unwrap();
        fs::write(
            claude_dir.join(".mcp.json"),
            r#"{"mcpServers":{"web":{"type":"http","httpUrl":"http://127.0.0.1:59997/mcp"}}}"#,
        )
        .unwrap();
        fs::write(
            claude_dir.join("skills/helper/SKILL.md"),
            "---\nname: helper\ndescription: Helper\n---\nHelp",
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let mwg_preview =
            inspect_plugin_source(&state, "local", mwg_dir.to_str().unwrap(), None)
                .await
                .unwrap();
        assert_eq!(mwg_preview.manifest.name, "modern-web-guidance-plugin");
        assert_eq!(
            mwg_preview.manifest.author.as_deref(),
            Some("Google Chrome (https://developer.chrome.com)")
        );
        assert_eq!(mwg_preview.manifest.tags, vec!["web", "html", "css"]);
        assert_eq!(mwg_preview.skills.len(), 1);
        cancel_staging(&state, &mwg_preview.staging_id).await;

        let claude_preview =
            inspect_plugin_source(&state, "local", claude_dir.to_str().unwrap(), None)
                .await
                .unwrap();
        assert_eq!(claude_preview.manifest.name, "claude-ext");
        assert_eq!(
            claude_preview.manifest.author.as_deref(),
            Some("Google <dev@example.com>")
        );
        assert_eq!(claude_preview.mcp_servers.len(), 1);
        assert_eq!(claude_preview.mcp_servers[0].transport, "http");
        assert_eq!(
            claude_preview.mcp_servers[0].url,
            "http://127.0.0.1:59997/mcp"
        );
        cancel_staging(&state, &claude_preview.staging_id).await;

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_plugin_dir_vars_and_lazy_idle_timeout_materialization() {
        let base = std::env::temp_dir().join(format!(
            "airlock_plugin_vars_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("mcp.json"),
            r#"{
              "mcpServers": {
                "agent_reach": {
                  "transport": "stdio",
                  "command": "python",
                  "args": ["${PLUGIN_DIR}/server/agent_reach_mcp.py"],
                  "lazy": true,
                  "idle_timeout_secs": 300,
                  "env": {
                    "ROOT_COPY": "${CLAUDE_PLUGIN_ROOT}",
                    "GROQ_API_KEY": "${SECRET:GROQ_API_KEY}"
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let record = InstalledPluginRecord {
            id: "plg_agent_reach_test".to_string(),
            name: "agent-reach".to_string(),
            version: "0.1.0".to_string(),
            description: "test".to_string(),
            source: "local".to_string(),
            install_dir: clean_path_string(&base),
            enabled: true,
            trusted: true,
            manifest_sha256: "abc".to_string(),
            mcp_server_ids: vec!["plg_agent_reach_test::agent_reach".to_string()],
            required_secrets: vec!["GROQ_API_KEY".to_string()],
            installed_at: "2026-11-30 00:00:00".to_string(),
            ..Default::default()
        };

        let mut secrets = HashMap::new();
        secrets.insert("GROQ_API_KEY".to_string(), "gsk_test_123".to_string());
        let mut used_ns = HashSet::new();
        let configs = materialize_plugin_mcp_configs(&record, Some(&secrets), &mut used_ns);

        assert_eq!(configs.len(), 1);
        let cfg = &configs[0];
        assert!(cfg.lazy);
        assert_eq!(cfg.idle_timeout_secs, 300);
        let expected_dir = clean_path_string(&base);
        let expected_trimmed = expected_dir.trim_end_matches(['/', '\\']);
        assert_eq!(
            cfg.args,
            vec![format!("{expected_trimmed}/server/agent_reach_mcp.py")]
        );
        assert_eq!(
            cfg.env.get("ROOT_COPY").map(String::as_str),
            Some(expected_trimmed)
        );
        assert_eq!(
            cfg.env.get("GROQ_API_KEY").map(String::as_str),
            Some("gsk_test_123")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_copy_plugin_tree_skips_python_venv_and_caches() {
        let base = std::env::temp_dir().join(format!(
            "airlock_plugin_copy_skip_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("server/__pycache__")).unwrap();
        fs::create_dir_all(src.join(".venv/Lib")).unwrap();
        fs::create_dir_all(src.join("venv/bin")).unwrap();
        fs::create_dir_all(src.join(".pytest_cache")).unwrap();
        fs::create_dir_all(src.join("node_modules/pkg")).unwrap();
        fs::write(src.join("server/ok.py"), "print('ok')\n").unwrap();
        fs::write(src.join("server/__pycache__/ok.cpython-312.pyc"), "bin").unwrap();
        fs::write(src.join(".venv/Lib/site.py"), "venv").unwrap();
        fs::write(src.join("venv/bin/python"), "venv").unwrap();
        fs::write(src.join(".pytest_cache/README.md"), "cache").unwrap();
        fs::write(src.join("node_modules/pkg/index.js"), "js").unwrap();

        let canon_src = fs::canonicalize(&src).unwrap();
        let mut file_count = 0usize;
        let mut total_bytes = 0u64;
        copy_plugin_tree_recursive(&canon_src, &canon_src, &dst, &mut file_count, &mut total_bytes)
            .unwrap();

        assert_eq!(file_count, 1);
        assert!(dst.join("server/ok.py").is_file());
        assert!(!dst.join(".venv").exists());
        assert!(!dst.join("venv").exists());
        assert!(!dst.join("server/__pycache__").exists());
        assert!(!dst.join(".pytest_cache").exists());
        assert!(!dst.join("node_modules").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_installed_plugin_record_backward_compat_deserialization() {
        let legacy_json = r#"{
            "id": "plg_legacy_123456",
            "name": "LegacyPack",
            "version": "1.0.0",
            "description": "Old format record",
            "source": "local:/tmp/legacy",
            "install_dir": "/tmp/plugins/plg_legacy_123456",
            "enabled": true,
            "trusted": true,
            "manifest_sha256": "deadbeef",
            "mcp_server_ids": ["plg_legacy_123456::srv"],
            "required_secrets": ["API_KEY"],
            "installed_at": "2026-11-01 10:00:00"
        }"#;

        let rec: InstalledPluginRecord =
            serde_json::from_str(legacy_json).expect("legacy InstalledPluginRecord must deserialize");
        assert_eq!(rec.id, "plg_legacy_123456");
        assert!(rec.source_kind.is_empty());
        assert!(rec.source_ref.is_none());
        assert!(rec.selected_skills.is_empty());
        assert!(rec.selected_mcp_servers.is_empty());
        assert!(rec.owned_files.is_empty());
        assert!(rec.last_scan_severity.is_none());
        assert!(rec.last_scan_hash.is_none());
        assert!(rec.tool_schema_hashes.is_empty());
    }

    #[tokio::test]
    async fn test_selective_skill_and_mcp_install_disables_unselected_skills() {
        let base = std::env::temp_dir().join(format!(
            "airlock_plugin_selective_install_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("multi_plugin");
        fs::create_dir_all(pkg_dir.join("skills/alpha-skill")).unwrap();
        fs::create_dir_all(pkg_dir.join("skills/beta-skill")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"MultiPack","version":"1.0.0","description":"Selective test"}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "srv_a": {"transport": "http", "url": "https://127.0.0.1:59991/mcp"},
                "srv_b": {"transport": "http", "url": "https://127.0.0.1:59992/mcp"}
              }
            }"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/alpha-skill/SKILL.md"),
            "---\nname: alpha-skill\ndescription: Alpha skill\n---\nAlpha body",
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/beta-skill/SKILL.md"),
            "---\nname: beta-skill\ndescription: Beta skill\n---\nBeta body",
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(preview.skills.len(), 2);
        assert_eq!(preview.mcp_servers.len(), 2);

        let record = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            Some(vec!["alpha-skill".to_string()]),
            Some(vec!["srv_a".to_string()]),
            false,
        )
        .await
        .unwrap();

        // Both skill files copied to managed dir, owned_files populated
        let install_dir = PathBuf::from(&record.install_dir);
        assert!(install_dir.join("skills/alpha-skill/SKILL.md").is_file());
        assert!(install_dir.join("skills/beta-skill/SKILL.md").is_file());
        assert!(!record.owned_files.is_empty());
        assert_eq!(record.source_kind, "local_dir");

        // Unselected skill added to disabled_skills
        let cfg = state.config.read().await;
        assert!(cfg.disabled_skills.iter().any(|s| s == "beta-skill"));
        assert!(!cfg.disabled_skills.iter().any(|s| s == "alpha-skill"));
        drop(cfg);

        // Only selected MCP server registered & materialized
        assert_eq!(record.mcp_server_ids, vec![format!("{}::srv_a", record.id)]);
        assert_eq!(record.selected_mcp_servers, vec!["srv_a".to_string()]);
        let mut enabled_rec = record.clone();
        enabled_rec.enabled = true;
        let mut used_ns = HashSet::new();
        let materialized = materialize_plugin_mcp_configs(&enabled_rec, None, &mut used_ns);
        assert_eq!(materialized.len(), 1);
        assert_eq!(materialized[0].id, format!("{}::srv_a", record.id));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_owned_file_uninstall_preserves_untracked_user_files() {
        let base = std::env::temp_dir().join(format!(
            "airlock_plugin_owned_uninstall_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("owned_plugin");
        fs::create_dir_all(pkg_dir.join("skills/clean-skill")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"OwnedPack","version":"1.0.0","description":"Owned files test"}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/clean-skill/SKILL.md"),
            "---\nname: clean-skill\ndescription: Clean skill\n---\nBody",
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let record = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert!(!record.owned_files.is_empty());

        let install_dir = PathBuf::from(&record.install_dir);
        let user_note = install_dir.join("user_custom_notes.txt");
        fs::write(&user_note, "keep me safe").unwrap();

        uninstall_plugin(&state, &record.id).await.unwrap();

        assert!(!install_dir.join("plugin.json").exists());
        assert!(!install_dir.join("skills/clean-skill/SKILL.md").exists());
        assert!(!install_dir.join(".airlock-meta.json").exists());
        assert!(user_note.is_file(), "untracked user file must not be deleted by uninstall");

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_plugin_doctor_detects_file_drift_and_missing_secrets() {
        let base = std::env::temp_dir().join(format!(
            "airlock_plugin_doctor_drift_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("doctor_plugin");
        fs::create_dir_all(pkg_dir.join("skills/doc-skill")).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"DoctorPack","version":"1.0.0","description":"Doctor test"}"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "api": {
                  "transport": "http",
                  "url": "https://127.0.0.1:59993/mcp",
                  "headers": {
                    "Authorization": "Bearer ${SECRET:DOCTOR_TOKEN}"
                  }
                }
              }
            }"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("skills/doc-skill/SKILL.md"),
            "---\nname: doc-skill\ndescription: Doc skill\n---\nOriginal body",
        )
        .unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let record = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        let install_dir = PathBuf::from(&record.install_dir);
        // Tamper with an owned file and add an untracked file
        fs::write(
            install_dir.join("skills/doc-skill/SKILL.md"),
            "---\nname: doc-skill\ndescription: Doc skill\n---\nTampered body",
        )
        .unwrap();
        fs::write(install_dir.join("stray.txt"), "untracked").unwrap();

        let report = run_plugin_doctor(&state, Some(&record.id)).await.unwrap();
        assert_eq!(report.checked_plugins, 1);
        assert_eq!(report.healthy_plugins, 0);
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.category == "file_drift" && i.message.contains("dimodifikasi")),
            "expected modified file_drift issue"
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.category == "file_drift" && i.message.contains("untracked")),
            "expected untracked file_drift issue"
        );
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.category == "missing_secret" && i.message.contains("DOCTOR_TOKEN")),
            "expected missing_secret issue"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_pack_policy_resolution_and_materialization() {
        let base = std::env::temp_dir().join("smart_mcp_pack_policy_test");
        let _ = fs::remove_dir_all(&base);
        let plg_dir = base.join("airlock-notebook");
        fs::create_dir_all(&plg_dir).unwrap();
        fs::write(
            plg_dir.join("plugin.json"),
            r#"{
              "name": "airlock-notebook",
              "version": "0.1.0",
              "pack": {
                "id": "notebook",
                "display_name": "NotebookAir",
                "builtin_allowlist": ["list_workspaces", "list_skills", "memory_ops"]
              }
            }"#,
        )
        .unwrap();
        fs::write(
            plg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "notebook": {
                  "transport": "stdio",
                  "command": "uv",
                  "args": ["run", "python", "server.py"],
                  "lazy": true
                }
              }
            }"#,
        )
        .unwrap();

        let record = InstalledPluginRecord {
            id: "plg_notebook_1".to_string(),
            name: "airlock-notebook".to_string(),
            version: "0.1.0".to_string(),
            description: "Notebook".to_string(),
            source: "local".to_string(),
            install_dir: clean_path_string(&plg_dir),
            enabled: true,
            trusted: true,
            manifest_sha256: "abc".to_string(),
            pack_id: Some("notebook".to_string()),
            pack_display_name: Some("NotebookAir".to_string()),
            pack_builtin_allowlist: vec![
                "list_workspaces".to_string(),
                "list_skills".to_string(),
                "memory_ops".to_string(),
            ],
            ..Default::default()
        };

        let mut used_ns = HashSet::new();
        let materialized = materialize_plugin_mcp_configs(&record, None, &mut used_ns);
        assert_eq!(materialized.len(), 1);
        assert_eq!(materialized[0].pack_id.as_deref(), Some("notebook"));

        let state = AppState::new(base.clone());
        state.config.write().await.installed_plugins.push(record);

        let nb_policy = resolve_pack_policy(&state, Some("Notebook")).await;
        assert_eq!(nb_policy.pack_id(), Some("notebook"));
        assert!(nb_policy.is_domain_scoped());
        assert!(nb_policy.allows_builtin("list_workspaces"));
        assert!(nb_policy.allows_builtin("memory_ops"));
        assert!(!nb_policy.allows_builtin("multi_surgical_edit"));
        assert!(nb_policy.allows_downstream(&materialized[0]));
        assert!(nb_policy.allows_downstream_tool(&materialized, "notebook__notebook_search"));
        assert!(!nb_policy.allows_downstream_tool(&materialized, "github__list_issues"));

        let code_policy = resolve_pack_policy(&state, Some("code")).await;
        assert_eq!(code_policy.pack_id(), Some("code"));
        assert!(!code_policy.is_domain_scoped());
        assert!(code_policy.allows_builtin("multi_surgical_edit"));
        assert!(!code_policy.allows_downstream(&materialized[0]));

        let unscoped = resolve_pack_policy(&state, None).await;
        assert_eq!(unscoped.pack_id(), None);
        assert!(unscoped.allows_builtin("multi_surgical_edit"));
        assert!(unscoped.allows_downstream(&materialized[0]));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_validate_plugin_id_segment_rejects_traversal() {
        assert!(validate_plugin_id_segment("../evil").is_err());
        assert!(validate_plugin_id_segment("a/b").is_err());
        assert!(validate_plugin_id_segment(r"a\b").is_err());
        assert!(validate_plugin_id_segment(".hidden").is_err());
        assert!(validate_plugin_id_segment("").is_err());
        assert!(validate_plugin_id_segment("plg_notebook_abc123").is_ok());
    }

    #[tokio::test]
    async fn test_runtime_isolation_sync_disk_usage_pause_purge_and_uninstall() {
        let base = std::env::temp_dir().join("smart_mcp_runtime_lifecycle_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("pkg_notebook");
        let ws_dir = base.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        let user_ws_file = ws_dir.join("thesis_notes.md");
        fs::write(&user_ws_file, "Keep thesis notes untouched").unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{
              "name": "airlock-notebook",
              "version": "0.2.0",
              "description": "NotebookAir runtime test",
              "pack": { "id": "notebook", "display_name": "NotebookAir" },
              "runtime": {
                "kind": "uv",
                "project_dir": ".",
                "python": "3.12",
                "cache_env_vars": ["HF_HOME", "FASTEMBED_CACHE_PATH", "DOCLING_SERVE_ARTIFACTS_PATH"],
                "extras": [
                  { "id": "heavy-layout", "label": "Deep PDF Layout", "est_mb": 1800 },
                  { "id": "zotero", "label": "Zotero Sync", "est_mb": 15 }
                ]
              },
              "ui": { "entry": "ui/index.html", "title": "NotebookAir" }
            }"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "notebook": {
                  "transport": "stdio",
                  "command": "uv",
                  "args": ["run", "--project", "${PLUGIN_DIR}", "python", "${PLUGIN_DIR}/server.py"],
                  "lazy": true
                }
              }
            }"#,
        )
        .unwrap();

        let state = Arc::new(AppState::new_persistent(
            ws_dir.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        ));

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let rec = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(rec.runtime_status, "not_provisioned");
        assert!(rec.runtime.is_some());
        assert!(rec.ui.is_some());

        // 1. Deterministic MCP materialization injects isolated env + --no-sync
        toggle_plugin(&state, &rec.id, true).await.unwrap();
        let cfgs = state.resolved_downstream_mcps().await;
        let nb_cfg = cfgs
            .iter()
            .find(|c| c.plugin_id.as_deref() == Some(rec.id.as_str()))
            .expect("expected materialized plugin MCP config");
        let expected_rt = state.plugin_runtime_dir(&rec.id).unwrap();
        let expected_venv = clean_path_string(&expected_rt.join(".venv"));
        let expected_cache = clean_path_string(&state.plugin_cache_dir(&rec.id).unwrap());
        assert_eq!(
            nb_cfg.env.get("UV_PROJECT_ENVIRONMENT").map(String::as_str),
            Some(expected_venv.as_str())
        );
        assert_eq!(
            nb_cfg.env.get("HF_HOME").map(String::as_str),
            Some(expected_cache.as_str())
        );
        assert_eq!(
            nb_cfg.env.get("FASTEMBED_CACHE_PATH").map(String::as_str),
            Some(expected_cache.as_str())
        );
        assert_eq!(
            nb_cfg
                .env
                .get("DOCLING_SERVE_ARTIFACTS_PATH")
                .map(String::as_str),
            Some(expected_cache.as_str())
        );
        assert_eq!(
            nb_cfg
                .env
                .get("HF_HUB_DISABLE_SYMLINKS_WARNING")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(nb_cfg.args.first().map(String::as_str), Some("run"));
        assert_eq!(nb_cfg.args.get(1).map(String::as_str), Some("--no-sync"));

        // 2. build_uv_sync_spec validates extras & generates deterministic args
        assert!(build_uv_sync_spec(&state, &rec.id, vec!["; calc.exe".to_string()])
            .await
            .is_err());
        assert!(build_uv_sync_spec(&state, &rec.id, vec!["unknown-extra".to_string()])
            .await
            .is_err());
        let spec = build_uv_sync_spec(&state, &rec.id, vec!["zotero".to_string()])
            .await
            .unwrap();
        assert_eq!(spec.args[0], "sync");
        assert!(spec.args.contains(&"--python".to_string()));
        assert!(spec.args.contains(&"3.12".to_string()));
        assert!(spec.args.contains(&"--extra".to_string()));
        assert!(spec.args.contains(&"zotero".to_string()));

        // 3. Async sync populates isolated .venv & cache and reports disk usage
        let node_script = "const fs=require('fs'),p=require('path');\
fs.mkdirSync(process.env.UV_PROJECT_ENVIRONMENT,{recursive:true});\
fs.writeFileSync(path.join(process.env.UV_PROJECT_ENVIRONMENT,'marker.bin'),Buffer.alloc(1024));\
fs.writeFileSync(path.join(process.env.HF_HOME,'model.bin'),Buffer.alloc(2048));";
        let sync_res = sync_plugin_runtime_with_program(
            Arc::clone(&state),
            &rec.id,
            vec!["zotero".to_string()],
            "node",
            Some(vec!["-e".to_string(), node_script.to_string()]),
        )
        .await
        .unwrap();
        assert_eq!(sync_res.extras, vec!["zotero".to_string()]);

        let mut synced_status = String::new();
        for _ in 0..80 {
            let status_now = {
                let cfg = state.config.read().await;
                cfg.installed_plugins
                    .iter()
                    .find(|p| p.id == rec.id)
                    .map(|p| p.runtime_status.clone())
                    .unwrap_or_default()
            };
            if status_now == "ready" || status_now == "error" {
                synced_status = status_now;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(synced_status, "ready");

        let usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
        assert_eq!(usage.runtime_bytes, 1024, "usage={usage:?}");
        assert_eq!(usage.cache_bytes, 2048, "usage={usage:?}");
        assert_eq!(usage.total_bytes, 3072);

        // 4. Pause (toggle_plugin false) preserves .venv & cache for fast resume
        toggle_plugin(&state, &rec.id, false).await.unwrap();
        assert!(expected_rt.join(".venv").is_dir());
        let paused_usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
        assert_eq!(paused_usage, usage);

        // 5. True Purge deletes .venv & cache without touching user workspace files
        let after_purge = purge_plugin_runtime(&state, &rec.id, true).await.unwrap();
        assert_eq!(after_purge, PluginDiskUsage::default());
        assert!(!expected_rt.exists());
        assert!(!state.plugin_cache_dir(&rec.id).unwrap().exists());
        assert!(user_ws_file.is_file());
        {
            let cfg = state.config.read().await;
            let rec_after = cfg.installed_plugins.iter().find(|p| p.id == rec.id).unwrap();
            assert_eq!(rec_after.runtime_status, "not_provisioned");
            assert!(rec_after.enabled_extras.is_empty());
        }

        // 6. Uninstall with purge_runtime=true reclaims isolated dirs & plugin install dir
        let c_dir = state.plugin_cache_dir(&rec.id).unwrap();
        fs::create_dir_all(expected_rt.join(".venv")).unwrap();
        fs::create_dir_all(&c_dir).unwrap();
        fs::write(expected_rt.join(".venv").join("temp.txt"), "rt").unwrap();
        fs::write(c_dir.join("temp.bin"), "cache").unwrap();

        uninstall_plugin_with_options(&state, &rec.id, true)
            .await
            .unwrap();
        assert!(!expected_rt.exists());
        assert!(!c_dir.exists());
        assert!(!PathBuf::from(&rec.install_dir).exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_pack_ui_protocol_serves_assets_and_blocks_traversal_symlinks_and_disabled() {
        let base = std::env::temp_dir().join("smart_mcp_pack_ui_protocol_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("pkg_pack_ui");
        let ui_dir = pkg_dir.join("ui");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&ui_dir).unwrap();

        let outside_secret = base.join("outside_secret.txt");
        fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_SANDBOX").unwrap();
        fs::write(pkg_dir.join("secret.txt"), "PACKAGE_ROOT_SECRET").unwrap();
        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{
              "name": "pack-ui-probe",
              "version": "0.1.0",
              "description": "Pack UI protocol security probe",
              "ui": { "entry": "ui/index.html", "title": "UI Probe", "icon": "book-open", "nav_group": "apps" }
            }"#,
        )
        .unwrap();
        fs::write(
            ui_dir.join("index.html"),
            "<!doctype html><html><body>Probe</body></html>",
        )
        .unwrap();
        fs::write(ui_dir.join("app.js"), "console.log('pack ui ready');").unwrap();
        fs::write(ui_dir.join("styles.css"), "body { color: inherit; }").unwrap();

        let state = Arc::new(AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        ));

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let rec = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        // Disabled plugin must be blocked with 403
        let disabled_err = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/", rec.id))
            .await
            .expect_err("disabled plugin UI must return 403");
        assert_eq!(disabled_err.status, 403);

        // Enable plugin and verify valid asset serving across platform URL forms
        toggle_plugin(&state, &rec.id, true).await.unwrap();

        let index_res = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/", rec.id))
            .await
            .unwrap();
        assert_eq!(index_res.content_type, "text/html; charset=utf-8");
        assert_eq!(index_res.csp, PACK_UI_CSP);
        assert!(index_res.csp.contains("connect-src 'none'"));
        assert_eq!(
            String::from_utf8(index_res.body).unwrap(),
            "<!doctype html><html><body>Probe</body></html>"
        );

        let js_res = resolve_pack_ui_asset(
            &state,
            &format!("http://airlock-pack.localhost/{}/app.js?v=1", rec.id),
        )
        .await
        .unwrap();
        assert_eq!(js_res.content_type, "application/javascript; charset=utf-8");
        assert_eq!(
            String::from_utf8(js_res.body).unwrap(),
            "console.log('pack ui ready');"
        );

        let css_res = resolve_pack_ui_asset(
            &state,
            &format!("airlock-pack://localhost/{}/styles.css", rec.id),
        )
        .await
        .unwrap();
        assert_eq!(css_res.content_type, "text/css; charset=utf-8");

        // Block path traversal & backslash escapes
        for bad_uri in [
            format!("airlock-pack://{}/../plugin.json", rec.id),
            format!("airlock-pack://{}/%2e%2e/secret.txt", rec.id),
            format!("airlock-pack://{}/..\\plugin.json", rec.id),
            format!("http://airlock-pack.localhost/{}/../../etc/passwd", rec.id),
            "airlock-pack://%2e%2e/secret.txt".to_string(),
            format!("https://evil.example/{}/index.html", rec.id),
        ] {
            let err = resolve_pack_ui_asset(&state, &bad_uri)
                .await
                .expect_err(&format!("expected 403 for {bad_uri}"));
            assert_eq!(err.status, 403, "unexpected status for {bad_uri}: {err:?}");
        }

        // Non-existent file returns 404
        let missing = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/missing.js", rec.id))
            .await
            .expect_err("expected 404 for missing asset");
        assert_eq!(missing.status, 404);

        // Symlink escape inside installed ui/ dir must return 403 when OS permits symlink creation
        let installed_escape = PathBuf::from(&rec.install_dir).join("ui").join("escape.txt");
        #[cfg(unix)]
        let symlink_res = std::os::unix::fs::symlink(&outside_secret, &installed_escape);
        #[cfg(windows)]
        let symlink_res = std::os::windows::fs::symlink_file(&outside_secret, &installed_escape);
        if symlink_res.is_ok() {
            let esc_err = resolve_pack_ui_asset(
                &state,
                &format!("airlock-pack://{}/escape.txt", rec.id),
            )
            .await
            .expect_err("symlink escaping UI root must be rejected with 403");
            assert_eq!(esc_err.status, 403);
        }

        // Verify summary includes ui_entry and ui_nav_group
        let summaries = build_plugin_summaries(
            std::slice::from_ref(&rec),
            &ProviderSecrets::default(),
            &[],
        );
        assert_eq!(summaries[0].ui_entry.as_deref(), Some("ui/index.html"));
        assert_eq!(summaries[0].ui_nav_group.as_deref(), Some("apps"));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_invoke_pack_tool_enforces_namespace_pinning_and_blocks_builtins_and_cross_plugin() {
        use axum::{routing::post, Json, Router};
        use serde_json::{json, Value};

        async fn mock_mcp_handler(Json(payload): Json<Value>) -> Json<Value> {
            let id = payload.get("id").cloned().unwrap_or_else(|| json!(1));
            let method = payload.get("method").and_then(|v| v.as_str()).unwrap_or("");
            let result = match method {
                "initialize" => json!({
                    "protocolVersion": "2024-11-05",
                    "serverInfo": { "name": "mock-alpha", "version": "0.1.0" },
                    "capabilities": { "tools": {} }
                }),
                "tools/list" => json!({
                    "tools": [
                        {
                            "name": "ping",
                            "description": "Read-only ping",
                            "inputSchema": { "type": "object", "properties": {} },
                            "annotations": { "readOnlyHint": true, "destructiveHint": false }
                        },
                        {
                            "name": "mutate",
                            "description": "Mutating tool",
                            "inputSchema": { "type": "object", "properties": {} },
                            "annotations": { "readOnlyHint": false, "destructiveHint": false }
                        }
                    ]
                }),
                "tools/call" => {
                    let tool = payload
                        .get("params")
                        .and_then(|p| p.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    json!({
                        "content": [{ "type": "text", "text": format!("pong-from-alpha:{tool}") }],
                        "isError": false
                    })
                }
                _ => json!({}),
            };
            Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = Router::new().route("/mcp", post(mock_mcp_handler));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let base = std::env::temp_dir().join("smart_mcp_invoke_pack_tool_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_a = base.join("pkg_alpha");
        let pkg_b = base.join("pkg_beta");
        let ws_dir = base.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&pkg_a).unwrap();
        fs::create_dir_all(&pkg_b).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        let mcp_url = format!("http://{addr}/mcp");
        fs::write(
            pkg_a.join("plugin.json"),
            r#"{"name":"AlphaPack","version":"0.1.0","description":"Alpha UI pack"}"#,
        )
        .unwrap();
        fs::write(
            pkg_a.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "alpha": { "transport": "http", "url": mcp_url }
                }
            })
            .to_string(),
        )
        .unwrap();

        fs::write(
            pkg_b.join("plugin.json"),
            r#"{"name":"BetaPack","version":"0.1.0","description":"Beta UI pack"}"#,
        )
        .unwrap();
        fs::write(
            pkg_b.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "beta": { "transport": "http", "url": mcp_url }
                }
            })
            .to_string(),
        )
        .unwrap();

        let state = Arc::new(AppState::new_persistent(
            ws_dir,
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        ));
        *state.guardrail_mode.write().await = "autonomous".to_string();
        state.config.write().await.guardrail_mode = "autonomous".to_string();

        let prev_a = inspect_plugin_source(&state, "local", pkg_a.to_str().unwrap(), None)
            .await
            .unwrap();
        let plg_a = confirm_install_plugin(&state, &prev_a.staging_id, true, HashMap::new(), None, None, false)
            .await
            .unwrap();

        let prev_b = inspect_plugin_source(&state, "local", pkg_b.to_str().unwrap(), None)
            .await
            .unwrap();
        let _plg_b = confirm_install_plugin(&state, &prev_b.staging_id, true, HashMap::new(), None, None, false)
            .await
            .unwrap();

        // Manual downstream server (plugin_id == None) must also be inaccessible from a Pack UI
        {
            let mut cfg = state.config.write().await;
            cfg.downstream_mcps.push(DownstreamMcpConfig {
                id: "manual_srv".to_string(),
                name: "Manual".to_string(),
                namespace: "manual_ns".to_string(),
                transport: "http".to_string(),
                url: mcp_url.clone(),
                bearer_token: String::new(),
                command: String::new(),
                args: Vec::new(),
                env: HashMap::new(),
                headers: HashMap::new(),
                plugin_id: None,
                pack_id: None,
                enabled: true,
                tools_include: Vec::new(),
                tools_exclude: Vec::new(),
                eager_tools: Vec::new(),
                idle_timeout_secs: 60,
                lazy: false,
            });
        }

        // 1. Core built-ins must never be invocable from Pack UI
        assert!(invoke_pack_tool(&state, &plg_a.id, "run_command", json!({}), None)
            .await
            .is_err());
        assert!(invoke_pack_tool(&state, &plg_a.id, "write_file_jailed", json!({}), None)
            .await
            .is_err());

        // 2. Cross-plugin & manual downstream calls must be rejected
        assert!(invoke_pack_tool(&state, &plg_a.id, "beta__ping", json!({}), None)
            .await
            .is_err());
        assert!(invoke_pack_tool(&state, &plg_a.id, "manual_ns__ping", json!({}), None)
            .await
            .is_err());

        // 3. Owning plugin's namespaced tool succeeds
        let ok_res = invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({"q": "ok"}), None)
            .await
            .unwrap();
        assert!(!ok_res.is_error, "unexpected error: {:?}", ok_res);
        assert!(ok_res.text.contains("pong-from-alpha:ping"));

        // 4. Guardrail enforcement applies: in read_only, alpha__ping works while alpha__mutate is blocked
        *state.guardrail_mode.write().await = "read_only".to_string();
        state.config.write().await.guardrail_mode = "read_only".to_string();

        let ro_ping = invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({}), None)
            .await
            .unwrap();
        assert!(!ro_ping.is_error);

        let ro_mutate = invoke_pack_tool(&state, &plg_a.id, "alpha__mutate", json!({}), None)
            .await
            .unwrap();
        assert!(ro_mutate.is_error, "mutating tool must be blocked in read_only");

        // 5. Disabled plugin cannot invoke its own tools
        toggle_plugin(&state, &plg_a.id, false).await.unwrap();
        assert!(invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({}), None)
            .await
            .is_err());

        server_task.abort();
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_empty_venv_without_ready_marker_reports_not_provisioned_and_skips_premature_spawn() {
        let base = std::env::temp_dir().join("smart_mcp_empty_venv_sentinel_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("pkg_notebook_probe");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{
              "name": "probe-notebook",
              "version": "0.1.0",
              "description": "Probe notebook runtime sentinel",
              "pack": { "id": "notebook", "display_name": "NotebookAir" },
              "runtime": { "kind": "uv", "project_dir": ".", "python": "3.12" }
            }"#,
        )
        .unwrap();
        fs::write(
            pkg_dir.join("mcp.json"),
            r#"{
              "mcpServers": {
                "notebook": {
                  "transport": "stdio",
                  "command": "nonexistent_uv_must_not_be_spawned",
                  "args": ["run", "--project", "${PLUGIN_DIR}", "python", "server.py"]
                }
              }
            }"#,
        )
        .unwrap();

        let state = Arc::new(AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        ));

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let rec = confirm_install_plugin(
            &state,
            &preview.staging_id,
            true,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        // Simulate empty uv-created .venv WITHOUT .airlock-runtime-ready.json
        let rt_dir = state.plugin_runtime_dir(&rec.id).unwrap();
        fs::create_dir_all(rt_dir.join(".venv")).unwrap();

        assert!(!is_plugin_runtime_provisioned(
            &state.plugin_runtimes_root(),
            &rec.id
        ));

        let snap = state.snapshot().await;
        let plg_sum = snap.plugins.iter().find(|p| p.id == rec.id).unwrap();
        assert_eq!(plg_sum.runtime_status, "not_provisioned");

        let srv_sum = snap
            .downstream_mcps
            .iter()
            .find(|s| s.plugin_id.as_deref() == Some(rec.id.as_str()))
            .unwrap();
        assert_eq!(srv_sum.status, "needs_runtime");
        assert!(srv_sum
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("Setup Runtime"));

        // Calling a tool while unprovisioned must fail cleanly without spawning the command
        let call_out = state
            .mcp_hub
            .call_downstream_tool(&state, "Test", "notebook__ping", serde_json::json!({}))
            .await;
        assert!(call_out.is_error);
        assert!(call_out.text.contains("Setup Runtime"));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_sync_writes_ready_marker_excluded_from_disk_usage() {
        let base = std::env::temp_dir().join("smart_mcp_sync_marker_disk_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let pkg_dir = base.join("pkg_sync_marker");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();

        fs::write(
            pkg_dir.join("plugin.json"),
            r#"{
              "name": "marker-probe",
              "version": "0.1.0",
              "description": "Marker disk usage test",
              "runtime": { "kind": "uv", "project_dir": ".", "python": "3.12" }
            }"#,
        )
        .unwrap();

        let state = Arc::new(AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        ));

        let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        let rec = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        let node_script = "const fs=require('fs'),p=require('path');\
fs.mkdirSync(process.env.UV_PROJECT_ENVIRONMENT,{recursive:true});\
fs.writeFileSync(path.join(process.env.UV_PROJECT_ENVIRONMENT,'pkg.bin'),Buffer.alloc(512));";
        sync_plugin_runtime_with_program(
            Arc::clone(&state),
            &rec.id,
            Vec::new(),
            "node",
            Some(vec!["-e".to_string(), node_script.to_string()]),
        )
        .await
        .unwrap();

        let mut synced_status = String::new();
        for _ in 0..80 {
            let status_now = {
                let cfg = state.config.read().await;
                cfg.installed_plugins
                    .iter()
                    .find(|p| p.id == rec.id)
                    .map(|p| p.runtime_status.clone())
                    .unwrap_or_default()
            };
            if status_now == "ready" || status_now == "error" {
                synced_status = status_now;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(synced_status, "ready");
        assert!(is_plugin_runtime_provisioned(
            &state.plugin_runtimes_root(),
            &rec.id
        ));

        let usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
        assert_eq!(usage.runtime_bytes, 512, "marker file must not inflate runtime_bytes");

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_sync_bundled_plugin_ui_assets_refreshes_stale_ui_preserves_venv() {
        let base = std::env::temp_dir().join("smart_mcp_sync_bundled_ui_test");
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let bundled_pkg = base.join("plugins").join("airlock-notebook");
        let bundled_ui = bundled_pkg.join("ui");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&bundled_ui).unwrap();

        fs::write(
            bundled_pkg.join("plugin.json"),
            r#"{
              "name": "airlock-notebook",
              "version": "0.2.0",
              "description": "Old bundled description",
              "ui": {
                "entry": "ui/index.html",
                "title": "NotebookAir",
                "icon": "book-open",
                "nav_group": "apps"
              }
            }"#,
        )
        .unwrap();
        fs::write(bundled_ui.join("index.html"), "<html>STALE_UI</html>").unwrap();

        let state = AppState::new_persistent(
            base.clone(),
            data_dir.join("auth.json"),
            data_dir.join("config.json"),
        );

        let preview =
            inspect_plugin_source(&state, "local", bundled_pkg.to_str().unwrap(), None)
                .await
                .unwrap();
        let rec = confirm_install_plugin(
            &state,
            &preview.staging_id,
            false,
            HashMap::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();

        let install_dir = PathBuf::from(&rec.install_dir);
        fs::create_dir_all(install_dir.join(".venv")).unwrap();
        fs::write(install_dir.join(".venv").join("marker.txt"), "keep-venv").unwrap();

        // Update bundled source UI & manifest description without changing plugin version
        fs::write(
            bundled_pkg.join("plugin.json"),
            r#"{
              "name": "airlock-notebook",
              "version": "0.2.0",
              "description": "Academic corpus, grounded retrieval, and claim evidence ledger.",
              "ui": {
                "entry": "ui/index.html",
                "title": "NotebookAir",
                "icon": "book-open",
                "nav_group": "apps"
              }
            }"#,
        )
        .unwrap();
        fs::write(bundled_ui.join("index.html"), "<html>FRESH_UI_CONTENT</html>").unwrap();

        let synced = sync_bundled_plugin_ui_assets(&state).await;
        assert_eq!(synced, 1);

        let updated_html = fs::read_to_string(install_dir.join("ui").join("index.html")).unwrap();
        assert_eq!(updated_html, "<html>FRESH_UI_CONTENT</html>");
        assert_eq!(
            fs::read_to_string(install_dir.join(".venv").join("marker.txt")).unwrap(),
            "keep-venv"
        );

        let cfg_desc = {
            let cfg = state.config.read().await;
            cfg.installed_plugins
                .iter()
                .find(|p| p.id == rec.id)
                .map(|p| p.description.clone())
                .unwrap()
        };
        assert_eq!(
            cfg_desc,
            "Academic corpus, grounded retrieval, and claim evidence ledger."
        );

        // Second pass must be idempotent
        assert_eq!(sync_bundled_plugin_ui_assets(&state).await, 0);

        let _ = fs::remove_dir_all(&base);
    }
}
