use crate::packs::{list_airpacks, list_workspaces_by_pack, UnifiedWorkspaceRecord};
use crate::security::{is_sensitive_path, resolve_jailed_path, sanitize_invisible_unicode};
use crate::state::{AppState, AuditEntry, PendingToolApproval, ToolApprovalDecision};
use crate::tauri_compat::{Emitter, Manager};
use crate::tools::{
    check_internal_file_block, normalize_guardrail_mode, protected_internal_files, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::oneshot;

pub const DEFAULT_MAX_HANDOFF_BYTES: u64 = 5 * 1024 * 1024; // 5 MB
pub const MAX_INTENT_NOTE_CHARS: usize = 200;
const MAX_STORED_HANDOFFS: usize = 200;

const BASELINE_SENSITIVE_PATTERNS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "id_rsa",
    "id_ed25519",
    "secrets.json",
    "credentials.json",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffPayloadType {
    ArtifactFile,
    SummaryNote,
    BenchmarkData,
    SpecMarkdown,
}

impl HandoffPayloadType {
    pub fn default_extension(&self) -> &'static str {
        match self {
            Self::ArtifactFile => "txt",
            Self::SummaryNote | Self::SpecMarkdown => "md",
            Self::BenchmarkData => "json",
        }
    }

    pub fn from_str_loose(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "artifact_file" | "artifact" | "file" => Ok(Self::ArtifactFile),
            "summary_note" | "summary" | "note" => Ok(Self::SummaryNote),
            "benchmark_data" | "benchmark" | "data" => Ok(Self::BenchmarkData),
            "spec_markdown" | "spec" | "markdown" => Ok(Self::SpecMarkdown),
            other => Err(format!(
                "payload_type tidak valid: '{other}'. Gunakan: artifact_file, summary_note, benchmark_data, atau spec_markdown."
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    PendingApproval,
    Delivered,
    Rejected,
    Reverted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffEnvelope {
    pub id: String,
    pub created_at: String,
    pub delivered_at: Option<String>,
    pub source_pack_id: String,
    pub source_workspace_id: String,
    pub source_workspace_alias: String,
    pub target_pack_id: String,
    pub target_workspace_id: String,
    pub target_workspace_alias: String,
    pub payload_type: HandoffPayloadType,
    pub title: String,
    pub intent_note: String,
    pub source_rel_path: Option<String>,
    pub staged_rel_path: Option<String>,
    pub sha256: String,
    pub size_bytes: u64,
    pub initiated_by: String,
    pub status: HandoffStatus,
    pub audit_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffTargetGroup {
    pub pack_id: String,
    pub display_name: String,
    pub workspaces: Vec<UnifiedWorkspaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffPreview {
    pub file_name: String,
    pub size_bytes: u64,
    pub preview_lines: Vec<String>,
    pub sensitive_ok: bool,
    pub sensitive_reason: Option<String>,
    pub sanitized_invisible_unicode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateHandoffRequest {
    pub source_pack_id: String,
    pub source_workspace_id: String,
    pub target_pack_id: String,
    pub target_workspace_id: String,
    pub payload_type: HandoffPayloadType,
    pub title: String,
    pub intent_note: String,
    #[serde(default)]
    pub source_rel_path: Option<String>,
    #[serde(default)]
    pub inline_content: Option<String>,
    #[serde(default)]
    pub initiated_by: Option<String>,
}

struct PreparedPayload {
    file_name: String,
    bytes: Vec<u8>,
    sha256: String,
    size_bytes: u64,
    preview_lines: Vec<String>,
    sanitized_invisible_unicode: bool,
}

pub fn load_handoffs_from_path(path: &Path) -> Vec<HandoffEnvelope> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<HandoffEnvelope>>(&raw).unwrap_or_default()
}

pub fn save_handoffs_to_path(path: &Path, entries: &[HandoffEnvelope]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let pid = std::process::id();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = path.with_extension(format!("json.{pid}.{nonce}.tmp"));
        if std::fs::write(&tmp, &json).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, &json);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn handoffs_persist_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn persist_handoffs(state: &AppState) {
    let _guard = handoffs_persist_lock().lock().await;
    if let Some(path) = state.handoffs_store_path() {
        let entries = state.cross_pack_handoffs.read().await.clone();
        let _ = tokio::task::spawn_blocking(move || save_handoffs_to_path(&path, &entries)).await;
    }
}

fn is_text_filename(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "md" | "markdown"
            | "json"
            | "csv"
            | "tsv"
            | "txt"
            | "yaml"
            | "yml"
            | "toml"
            | "log"
            | "xml"
            | "html"
            | "css"
            | "js"
            | "ts"
            | "rs"
            | "py"
    )
}

fn sanitize_handoff_filename(raw_name: &str, payload_type: &HandoffPayloadType) -> String {
    let base = Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_start_matches('.').trim_matches('_').to_string();
    if cleaned.is_empty() || cleaned.contains("..") {
        return format!("payload.{}", payload_type.default_extension());
    }
    if !cleaned.contains('.') {
        return format!("{cleaned}.{}", payload_type.default_extension());
    }
    cleaned
}

fn truncate_intent_note(raw: &str) -> String {
    let trimmed = sanitize_invisible_unicode(raw.trim());
    trimmed.chars().take(MAX_INTENT_NOTE_CHARS).collect()
}

fn extract_preview_lines(bytes: &[u8], max_lines: usize) -> Vec<String> {
    match std::str::from_utf8(bytes) {
        Ok(text) => text
            .lines()
            .take(max_lines)
            .map(|l| l.chars().take(160).collect())
            .collect(),
        Err(_) => vec![format!("[Binary payload: {} bytes]", bytes.len())],
    }
}

async fn combined_sensitive_patterns(state: &AppState) -> Vec<String> {
    let mut patterns = state.config.read().await.sensitive_deny_patterns.clone();
    for pat in BASELINE_SENSITIVE_PATTERNS {
        if !patterns.iter().any(|p| p.eq_ignore_ascii_case(pat)) {
            patterns.push((*pat).to_string());
        }
    }
    patterns
}

async fn resolve_workspace_for_pack(
    state: &AppState,
    pack_id: &str,
    selector: &str,
) -> Result<UnifiedWorkspaceRecord, String> {
    let workspaces = list_workspaces_by_pack(state, pack_id).await?;
    if workspaces.is_empty() {
        return Err(format!(
            "Tidak ada workspace aktif yang terdaftar untuk pack '{pack_id}'."
        ));
    }
    let needle = selector.trim();
    if needle.is_empty() {
        return workspaces
            .iter()
            .find(|w| w.is_default_for_pack && w.enabled)
            .or_else(|| workspaces.iter().find(|w| w.enabled))
            .cloned()
            .ok_or_else(|| format!("Tidak ada workspace aktif untuk pack '{pack_id}'."));
    }
    let needle_no_at = needle.trim_start_matches('@');
    workspaces
        .into_iter()
        .find(|w| {
            w.id == needle
                || w.alias.eq_ignore_ascii_case(needle_no_at)
                || w.display_name.eq_ignore_ascii_case(needle_no_at)
        })
        .ok_or_else(|| {
            format!("Workspace '{selector}' tidak ditemukan pada pack '{pack_id}'.")
        })
}

async fn enforce_handoff_guardrail(
    state: &AppState,
    source_ws: &UnifiedWorkspaceRecord,
) -> Result<(), String> {
    let raw_mode = match source_ws.guardrail_mode.as_deref() {
        Some(m) if !m.trim().is_empty() => m.to_string(),
        _ => state.guardrail_mode.read().await.clone(),
    };
    let mode = normalize_guardrail_mode(&raw_mode);
    if mode == "read_only" {
        return Err(format!(
            "Cross-Pack Handoff diblokir oleh Guardrail Mode (Read-Only) pada workspace @{}.",
            source_ws.alias
        ));
    }
    Ok(())
}

async fn prepare_handoff_payload(
    state: &AppState,
    source_ws: &UnifiedWorkspaceRecord,
    payload_type: &HandoffPayloadType,
    title: &str,
    source_rel_path: Option<&str>,
    inline_content: Option<&str>,
) -> Result<PreparedPayload, String> {
    let rel_opt = source_rel_path.map(str::trim).filter(|s| !s.is_empty());
    let inline_opt = inline_content.filter(|s| !s.is_empty());

    if let Some(rel) = rel_opt {
        let source_root = PathBuf::from(&source_ws.root_path);
        let resolved = resolve_jailed_path(&source_root, rel)?;
        let protected = protected_internal_files(state);
        check_internal_file_block(&protected, &resolved, rel)?;

        let patterns = combined_sensitive_patterns(state).await;
        if let Some(matched) = is_sensitive_path(&resolved, &patterns) {
            return Err(format!(
                "File '{rel}' ditolak untuk Cross-Pack Handoff karena cocok dengan pola file sensitif ('{matched}')."
            ));
        }

        let meta = std::fs::metadata(&resolved)
            .map_err(|e| format!("Gagal membaca metadata file sumber '{rel}': {e}"))?;
        if !meta.is_file() {
            return Err(format!(
                "Path sumber '{rel}' bukan file reguler yang dapat dikirim lewat handoff."
            ));
        }
        if meta.len() > DEFAULT_MAX_HANDOFF_BYTES {
            return Err(format!(
                "Ukuran file '{}' ({} bytes) melebihi batas Cross-Pack Handoff ({} bytes).",
                rel,
                meta.len(),
                DEFAULT_MAX_HANDOFF_BYTES
            ));
        }

        let raw_bytes = std::fs::read(&resolved)
            .map_err(|e| format!("Gagal membaca file sumber '{rel}': {e}"))?;
        let file_name = sanitize_handoff_filename(rel, payload_type);

        let mut sanitized = false;
        let final_bytes = if is_text_filename(&file_name) {
            match String::from_utf8(raw_bytes) {
                Ok(text) => {
                    let clean = sanitize_invisible_unicode(&text);
                    if clean != text {
                        sanitized = true;
                    }
                    clean.into_bytes()
                }
                Err(e) => e.into_bytes(),
            }
        } else {
            raw_bytes
        };

        let size_bytes = final_bytes.len() as u64;
        let sha256 = sha256_hex(&final_bytes);
        let preview_lines = extract_preview_lines(&final_bytes, 4);

        return Ok(PreparedPayload {
            file_name,
            bytes: final_bytes,
            sha256,
            size_bytes,
            preview_lines,
            sanitized_invisible_unicode: sanitized,
        });
    }

    if let Some(content) = inline_opt {
        let clean = sanitize_invisible_unicode(content);
        let sanitized = clean != content;
        let final_bytes = clean.into_bytes();
        let size_bytes = final_bytes.len() as u64;
        if size_bytes > DEFAULT_MAX_HANDOFF_BYTES {
            return Err(format!(
                "Ukuran payload teks ({size_bytes} bytes) melebihi batas Cross-Pack Handoff ({DEFAULT_MAX_HANDOFF_BYTES} bytes)."
            ));
        }
        let suggested = if title.trim().is_empty() {
            format!("payload.{}", payload_type.default_extension())
        } else {
            title.trim().to_string()
        };
        let file_name = sanitize_handoff_filename(&suggested, payload_type);
        let sha256 = sha256_hex(&final_bytes);
        let preview_lines = extract_preview_lines(&final_bytes, 4);

        return Ok(PreparedPayload {
            file_name,
            bytes: final_bytes,
            sha256,
            size_bytes,
            preview_lines,
            sanitized_invisible_unicode: sanitized,
        });
    }

    Err("Harus menyertakan source_rel_path atau inline_content untuk Cross-Pack Handoff.".to_string())
}

/// Lists all other AirPacks and their active workspaces as valid cross-pack handoff targets.
pub async fn list_handoff_targets(
    state: &AppState,
    source_pack_id: &str,
) -> Result<Vec<HandoffTargetGroup>, String> {
    let norm_source = crate::config::normalize_pack_id(source_pack_id)
        .ok_or_else(|| format!("source_pack_id tidak valid: '{source_pack_id}'"))?;
    let packs = list_airpacks(state).await;
    let mut groups = Vec::new();
    for pack in packs {
        if pack.pack_id == norm_source {
            continue;
        }
        let workspaces = list_workspaces_by_pack(state, &pack.pack_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.enabled)
            .collect::<Vec<_>>();
        groups.push(HandoffTargetGroup {
            pack_id: pack.pack_id,
            display_name: pack.display_name,
            workspaces,
        });
    }
    Ok(groups)
}

/// Previews a handoff payload and verifies path jail & sensitive file guards before sending.
pub async fn preview_handoff_payload(
    state: &AppState,
    source_pack_id: &str,
    source_workspace_id: &str,
    payload_type: HandoffPayloadType,
    source_rel_path: Option<String>,
    inline_content: Option<String>,
) -> Result<HandoffPreview, String> {
    let norm_source = crate::config::normalize_pack_id(source_pack_id)
        .ok_or_else(|| format!("source_pack_id tidak valid: '{source_pack_id}'"))?;
    let source_ws = resolve_workspace_for_pack(state, &norm_source, source_workspace_id).await?;

    if let Some(rel) = source_rel_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let source_root = PathBuf::from(&source_ws.root_path);
        let resolved = resolve_jailed_path(&source_root, rel)?;
        let patterns = combined_sensitive_patterns(state).await;
        if let Some(matched) = is_sensitive_path(&resolved, &patterns) {
            return Ok(HandoffPreview {
                file_name: sanitize_handoff_filename(rel, &payload_type),
                size_bytes: std::fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0),
                preview_lines: Vec::new(),
                sensitive_ok: false,
                sensitive_reason: Some(format!(
                    "File cocok dengan pola sensitif ('{matched}') dan diblokir untuk handoff."
                )),
                sanitized_invisible_unicode: false,
            });
        }
    }

    let prepared = prepare_handoff_payload(
        state,
        &source_ws,
        &payload_type,
        "",
        source_rel_path.as_deref(),
        inline_content.as_deref(),
    )
    .await?;

    Ok(HandoffPreview {
        file_name: prepared.file_name,
        size_bytes: prepared.size_bytes,
        preview_lines: prepared.preview_lines,
        sensitive_ok: true,
        sensitive_reason: None,
        sanitized_invisible_unicode: prepared.sanitized_invisible_unicode,
    })
}

async fn write_staging_and_record_audit(
    state: &AppState,
    envelope: &mut HandoffEnvelope,
    target_ws: &UnifiedWorkspaceRecord,
    prepared: &PreparedPayload,
    audit_source: &str,
) -> Result<(), String> {
    let target_root = PathBuf::from(&target_ws.root_path);
    if !target_root.is_dir() {
        return Err(format!(
            "Direktori workspace tujuan '{}' (@{}) tidak ditemukan.",
            target_ws.root_path, target_ws.alias
        ));
    }

    let staging_rel_dir = format!(".airlock/handoffs/{}", envelope.id);
    let staging_dir = target_root
        .join(".airlock")
        .join("handoffs")
        .join(&envelope.id);
    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Gagal membuat direktori staging handoff: {e}"))?;

    let payload_path = staging_dir.join(&prepared.file_name);
    std::fs::write(&payload_path, &prepared.bytes)
        .map_err(|e| format!("Gagal menulis payload handoff ke staging tujuan: {e}"))?;

    let staged_rel_path = format!("{staging_rel_dir}/{}", prepared.file_name);
    envelope.staged_rel_path = Some(staged_rel_path.clone());
    envelope.delivered_at = Some(chrono::Utc::now().to_rfc3339());
    envelope.status = HandoffStatus::Delivered;

    let audit_id = AppState::next_audit_id();
    envelope.audit_entry_id = Some(audit_id.clone());

    let manifest_path = staging_dir.join("manifest.json");
    let manifest_json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| format!("Gagal serialisasi manifest handoff: {e}"))?;
    std::fs::write(&manifest_path, manifest_json)
        .map_err(|e| format!("Gagal menulis manifest.json handoff: {e}"))?;

    let summary = format!(
        "{} (@{}) → {} (@{}): {}",
        envelope.source_pack_id,
        envelope.source_workspace_alias,
        envelope.target_pack_id,
        envelope.target_workspace_alias,
        if envelope.intent_note.is_empty() {
            envelope.title.as_str()
        } else {
            envelope.intent_note.as_str()
        }
    );

    state
        .record_audit(
            AuditEntry {
                id: audit_id,
                timestamp: AppState::now_timestamp(),
                source: audit_source.to_string(),
                tool_name: "cross_pack_handoff".to_string(),
                target_path: Some(staged_rel_path),
                summary,
                diff_text: None,
                can_revert: true,
                reverted: false,
                tokens_saved: 0,
                original_content: None,
                original_blob_hash: None,
                file_existed_before: false,
                post_edit_hash: Some(envelope.sha256.clone()),
                group_id: Some(envelope.id.clone()),
                move_from_path: None,
                workspace_id: Some(target_ws.id.clone()),
                workspace_alias: Some(target_ws.alias.clone()),
                workspace_root: Some(target_ws.root_path.clone()),
                pack_id: Some("handoff".to_string()),
            },
            0,
        )
        .await;

    Ok(())
}

async fn upsert_envelope(state: &AppState, envelope: HandoffEnvelope) {
    {
        let mut guard = state.cross_pack_handoffs.write().await;
        if let Some(existing) = guard.iter_mut().find(|e| e.id == envelope.id) {
            *existing = envelope;
        } else {
            guard.push(envelope);
            if guard.len() > MAX_STORED_HANDOFFS {
                let excess = guard.len() - MAX_STORED_HANDOFFS;
                guard.drain(0..excess);
            }
        }
    }
    persist_handoffs(state).await;
}

/// Executes an approved Cross-Pack Handoff (invoked directly from UI approval modal).
pub async fn execute_cross_pack_handoff(
    state: &AppState,
    req: CreateHandoffRequest,
) -> Result<HandoffEnvelope, String> {
    let source_pack = crate::config::normalize_pack_id(&req.source_pack_id)
        .ok_or_else(|| format!("source_pack_id tidak valid: '{}'", req.source_pack_id))?;
    let target_pack = crate::config::normalize_pack_id(&req.target_pack_id)
        .ok_or_else(|| format!("target_pack_id tidak valid: '{}'", req.target_pack_id))?;

    if source_pack == target_pack {
        return Err(format!(
            "Cross-Pack Handoff membutuhkan pack sumber dan tujuan yang berbeda (keduanya '{source_pack}')."
        ));
    }

    let source_ws = resolve_workspace_for_pack(state, &source_pack, &req.source_workspace_id).await?;
    let target_ws = resolve_workspace_for_pack(state, &target_pack, &req.target_workspace_id).await?;
    enforce_handoff_guardrail(state, &source_ws).await?;

    let prepared = prepare_handoff_payload(
        state,
        &source_ws,
        &req.payload_type,
        &req.title,
        req.source_rel_path.as_deref(),
        req.inline_content.as_deref(),
    )
    .await?;

    let title = if req.title.trim().is_empty() {
        prepared.file_name.clone()
    } else {
        sanitize_invisible_unicode(req.title.trim())
    };
    let initiated_by = req
        .initiated_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("user_ui")
        .to_string();

    let mut envelope = HandoffEnvelope {
        id: format!("hof_{}", &AppState::generate_token()[..8]),
        created_at: chrono::Utc::now().to_rfc3339(),
        delivered_at: None,
        source_pack_id: source_pack,
        source_workspace_id: source_ws.id.clone(),
        source_workspace_alias: source_ws.alias.clone(),
        target_pack_id: target_pack,
        target_workspace_id: target_ws.id.clone(),
        target_workspace_alias: target_ws.alias.clone(),
        payload_type: req.payload_type,
        title,
        intent_note: truncate_intent_note(&req.intent_note),
        source_rel_path: req
            .source_rel_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        staged_rel_path: None,
        sha256: prepared.sha256.clone(),
        size_bytes: prepared.size_bytes,
        initiated_by: initiated_by.clone(),
        status: HandoffStatus::PendingApproval,
        audit_entry_id: None,
    };

    let audit_source = if initiated_by == "mcp_agent" {
        "WebMCP"
    } else {
        "AirLock UI"
    };
    write_staging_and_record_audit(state, &mut envelope, &target_ws, &prepared, audit_source).await?;
    upsert_envelope(state, envelope.clone()).await;
    state.emit_dashboard().await;

    Ok(envelope)
}

/// Lists cross-pack handoffs, optionally filtered by `pack_id` and `direction` (`incoming` | `outgoing`).
pub async fn list_cross_pack_handoffs(
    state: &AppState,
    pack_id: Option<&str>,
    direction: Option<&str>,
    limit: Option<usize>,
) -> Vec<HandoffEnvelope> {
    let norm_pack = pack_id.and_then(crate::config::normalize_pack_id);
    let dir = direction
        .map(|d| d.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let cap = limit.unwrap_or(50).clamp(1, 200);

    let guard = state.cross_pack_handoffs.read().await;
    guard
        .iter()
        .rev()
        .filter(|env| match (&norm_pack, dir.as_str()) {
            (Some(p), "incoming") => env.target_pack_id == *p,
            (Some(p), "outgoing") => env.source_pack_id == *p,
            (Some(p), _) => env.source_pack_id == *p || env.target_pack_id == *p,
            (None, _) => true,
        })
        .take(cap)
        .cloned()
        .collect()
}

/// Reverts a delivered Cross-Pack Handoff by deleting its staging directory in the target workspace.
pub async fn revert_cross_pack_handoff(
    state: &AppState,
    handoff_id: &str,
) -> Result<HandoffEnvelope, String> {
    let id = handoff_id.trim();
    if !id.starts_with("hof_")
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
    {
        return Err(format!("handoff_id tidak valid: '{id}'"));
    }

    let existing = {
        let guard = state.cross_pack_handoffs.read().await;
        guard
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| format!("Cross-Pack Handoff '{id}' tidak ditemukan."))?
    };

    if existing.status == HandoffStatus::Reverted {
        return Err(format!("Cross-Pack Handoff '{id}' sudah pernah di-revert."));
    }
    if existing.status != HandoffStatus::Delivered {
        return Err(format!(
            "Hanya handoff berstatus 'delivered' yang dapat di-revert (status saat ini: {:?}).",
            existing.status
        ));
    }

    let target_ws = resolve_workspace_for_pack(
        state,
        &existing.target_pack_id,
        &existing.target_workspace_id,
    )
    .await?;
    let staging_dir = PathBuf::from(&target_ws.root_path)
        .join(".airlock")
        .join("handoffs")
        .join(id);
    if staging_dir.exists() {
        std::fs::remove_dir_all(&staging_dir)
            .map_err(|e| format!("Gagal menghapus folder staging handoff: {e}"))?;
    }

    let mut updated = existing.clone();
    updated.status = HandoffStatus::Reverted;
    upsert_envelope(state, updated.clone()).await;

    if let Some(ref audit_id) = updated.audit_entry_id {
        let mut logs = state.audit_logs.write().await;
        if let Some(entry) = logs.iter_mut().find(|e| e.id == *audit_id) {
            entry.reverted = true;
            state.snapshot_store.save_audit_entries(&logs);
        }
    }

    state.emit_dashboard().await;
    Ok(updated)
}

/// Reverts a Cross-Pack Handoff triggered from Diff & Audit via `audit_id`.
pub async fn revert_cross_pack_handoff_by_audit(
    state: &AppState,
    audit_id: &str,
) -> Result<String, String> {
    let handoff_id = {
        let guard = state.cross_pack_handoffs.read().await;
        guard
            .iter()
            .find(|e| e.audit_entry_id.as_deref() == Some(audit_id))
            .map(|e| e.id.clone())
            .ok_or_else(|| {
                format!("Handoff yang terkait dengan entri audit '{audit_id}' tidak ditemukan.")
            })?
    };
    let reverted = revert_cross_pack_handoff(state, &handoff_id).await?;
    Ok(format!(
        "Berhasil revert Cross-Pack Handoff {} (staging {} dihapus).",
        reverted.id,
        reverted.staged_rel_path.as_deref().unwrap_or(".airlock/handoffs")
    ))
}

async fn request_mandatory_handoff_hitl(
    state: &AppState,
    source: &str,
    envelope: &HandoffEnvelope,
    preview_lines: &[String],
) -> Result<(), String> {
    let request_id = format!("hitl_hof_{}", &AppState::generate_token()[..8]);
    let summary = format!(
        "{source} mengajukan Cross-Pack Handoff: {} (@{}) → {} (@{}) — {} ({} bytes)",
        envelope.source_pack_id,
        envelope.source_workspace_alias,
        envelope.target_pack_id,
        envelope.target_workspace_alias,
        envelope.title,
        envelope.size_bytes
    );
    let args_preview = serde_json::to_string_pretty(&serde_json::json!({
        "handoff_id": envelope.id,
        "source_pack": envelope.source_pack_id,
        "source_workspace": format!("@{}", envelope.source_workspace_alias),
        "target_pack": envelope.target_pack_id,
        "target_workspace": format!("@{}", envelope.target_workspace_alias),
        "payload_type": envelope.payload_type,
        "title": envelope.title,
        "intent_note": envelope.intent_note,
        "size_bytes": envelope.size_bytes,
        "sha256": envelope.sha256,
        "preview": preview_lines,
    }))
    .unwrap_or_else(|_| "{}".to_string());

    let info = PendingToolApproval {
        request_id: request_id.clone(),
        source: source.to_string(),
        tool_name: "core_handoff_propose".to_string(),
        summary,
        args_preview,
        created_at: AppState::now_timestamp(),
    };

    let (tx, rx) = oneshot::channel::<ToolApprovalDecision>();
    {
        let mut pending = state.pending_tool_approvals.write().await;
        pending.insert(request_id.clone(), (info.clone(), tx));
    }

    if let Some(app) = state.app_handle.read().await.clone() {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
        }
        let _ = app.emit("tool-approval-request", &info);
    }
    crate::approval_channel::notify_tool_approval_requested(state, &info).await;

    let res = tokio::time::timeout(Duration::from_secs(90), rx).await;

    {
        let mut pending = state.pending_tool_approvals.write().await;
        pending.remove(&request_id);
    }
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("tool-approval-resolved", &request_id);
    }

    match res {
        Ok(Ok(ToolApprovalDecision::ApproveOnce | ToolApprovalDecision::ApproveForSession)) => {
            Ok(())
        }
        Ok(Ok(ToolApprovalDecision::Deny)) => {
            Err("Cross-Pack Handoff ditolak oleh user (HITL).".to_string())
        }
        Err(_) | Ok(Err(_)) => {
            Err("Cross-Pack Handoff timeout menunggu persetujuan user (90s).".to_string())
        }
    }
}

/// WebMCP tool: `core_handoff_propose`
/// Always requires explicit HITL approval (even in `autonomous` mode) and rejects in `read_only`.
pub async fn exec_core_handoff_propose(
    state: &AppState,
    source: &str,
    tool_pack: Option<&str>,
    args: &Value,
) -> Result<String, String> {
    let source_pack = tool_pack
        .and_then(crate::config::normalize_pack_id)
        .unwrap_or_else(|| "code".to_string());
    let target_pack_raw = args
        .get("target_pack")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Parameter 'target_pack' wajib diisi.".to_string())?;
    let target_pack = crate::config::normalize_pack_id(target_pack_raw)
        .ok_or_else(|| format!("target_pack tidak valid: '{target_pack_raw}'"))?;
    if source_pack == target_pack {
        return Err(format!(
            "Cross-Pack Handoff membutuhkan pack berbeda dari pack aktif ('{source_pack}')."
        ));
    }

    let source_ws_sel = args
        .get("source_workspace")
        .or_else(|| args.get("workspace"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let target_ws_sel = args
        .get("target_workspace")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let source_ws = resolve_workspace_for_pack(state, &source_pack, source_ws_sel).await?;
    let target_ws = resolve_workspace_for_pack(state, &target_pack, target_ws_sel).await?;
    enforce_handoff_guardrail(state, &source_ws).await?;

    let payload_type_raw = args
        .get("payload_type")
        .and_then(|v| v.as_str())
        .unwrap_or("summary_note");
    let payload_type = HandoffPayloadType::from_str_loose(payload_type_raw)?;

    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Parameter 'title' wajib diisi.".to_string())?;
    let intent_note = args
        .get("intent_note")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let source_rel_path = args.get("source_rel_path").and_then(|v| v.as_str());
    let content = args.get("content").and_then(|v| v.as_str());

    let prepared = prepare_handoff_payload(
        state,
        &source_ws,
        &payload_type,
        title,
        source_rel_path,
        content,
    )
    .await?;

    let mut envelope = HandoffEnvelope {
        id: format!("hof_{}", &AppState::generate_token()[..8]),
        created_at: chrono::Utc::now().to_rfc3339(),
        delivered_at: None,
        source_pack_id: source_pack,
        source_workspace_id: source_ws.id.clone(),
        source_workspace_alias: source_ws.alias.clone(),
        target_pack_id: target_pack,
        target_workspace_id: target_ws.id.clone(),
        target_workspace_alias: target_ws.alias.clone(),
        payload_type,
        title: sanitize_invisible_unicode(title),
        intent_note: truncate_intent_note(intent_note),
        source_rel_path: source_rel_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        staged_rel_path: None,
        sha256: prepared.sha256.clone(),
        size_bytes: prepared.size_bytes,
        initiated_by: "mcp_agent".to_string(),
        status: HandoffStatus::PendingApproval,
        audit_entry_id: None,
    };

    upsert_envelope(state, envelope.clone()).await;

    if let Err(err) =
        request_mandatory_handoff_hitl(state, source, &envelope, &prepared.preview_lines).await
    {
        envelope.status = HandoffStatus::Rejected;
        upsert_envelope(state, envelope).await;
        state.emit_dashboard().await;
        return Err(err);
    }

    write_staging_and_record_audit(state, &mut envelope, &target_ws, &prepared, source).await?;
    upsert_envelope(state, envelope.clone()).await;
    state.emit_dashboard().await;

    Ok(format!(
        "CROSS_PACK_HANDOFF_DELIVERED\nid: {}\nroute: {} (@{}) -> {} (@{})\ntitle: {}\nstaged_rel_path: {}\nsize_bytes: {}\nsha256: {}",
        envelope.id,
        envelope.source_pack_id,
        envelope.source_workspace_alias,
        envelope.target_pack_id,
        envelope.target_workspace_alias,
        envelope.title,
        envelope.staged_rel_path.as_deref().unwrap_or(""),
        envelope.size_bytes,
        envelope.sha256
    ))
}

/// WebMCP tool: `core_handoff_list`
/// Returns incoming/outgoing handoffs for the caller's pack without ever exposing cross-pack filesystem paths.
pub async fn exec_core_handoff_list(
    state: &AppState,
    tool_pack: Option<&str>,
    args: &Value,
) -> Result<String, String> {
    let pack_id = tool_pack
        .and_then(crate::config::normalize_pack_id)
        .unwrap_or_else(|| "code".to_string());
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("incoming");
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(20)
        .clamp(1, 50);

    let dir_filter = match direction.to_ascii_lowercase().as_str() {
        "incoming" => Some("incoming"),
        "outgoing" => Some("outgoing"),
        "all" => None,
        other => {
            return Err(format!(
                "direction tidak valid: '{other}'. Gunakan 'incoming', 'outgoing', atau 'all'."
            ))
        }
    };

    let items = list_cross_pack_handoffs(state, Some(&pack_id), dir_filter, Some(limit)).await;
    if items.is_empty() {
        return Ok(format!(
            "Tidak ada Cross-Pack Handoff ({direction}) untuk pack '{pack_id}'."
        ));
    }

    let mut lines = vec![format!(
        "Cross-Pack Handoffs (pack={}, direction={}, count={}):",
        pack_id,
        direction,
        items.len()
    )];
    for env in items {
        let status_label = match env.status {
            HandoffStatus::PendingApproval => "pending_approval",
            HandoffStatus::Delivered => "delivered",
            HandoffStatus::Rejected => "rejected",
            HandoffStatus::Reverted => "reverted",
        };
        let staged = env.staged_rel_path.as_deref().unwrap_or("-");
        lines.push(format!(
            "- [{}] ({}) {} (@{}) -> {} (@{}) | title=\"{}\" | staged=\"{}\" | size={}B | note=\"{}\"",
            env.id,
            status_label,
            env.source_pack_id,
            env.source_workspace_alias,
            env.target_pack_id,
            env.target_workspace_alias,
            env.title,
            staged,
            env.size_bytes,
            env.intent_note
        ));
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{add_pack_workspace, InstalledPluginRecord, PluginUiManifest};

    async fn setup_two_pack_state(
        test_name: &str,
    ) -> (AppState, PathBuf, PathBuf, PathBuf, String, String) {
        let base = std::env::temp_dir().join(format!(
            "airlock_handoff_bus_{test_name}_{}",
            AppState::generate_token()
        ));
        let code_dir = base.join("code_repo");
        let nb_dir = base.join("notebook_corpus");
        std::fs::create_dir_all(&code_dir).unwrap();
        std::fs::create_dir_all(&nb_dir).unwrap();

        let mut state = AppState::new(code_dir.clone());
        state.data_dir = Some(base.join("data"));
        {
            let mut cfg = state.config.write().await;
            cfg.installed_plugins.push(InstalledPluginRecord {
                id: "plg_notebook".to_string(),
                name: "airlock-notebook".to_string(),
                version: "0.1.0".to_string(),
                description: "NotebookAir test plugin".to_string(),
                source: "local".to_string(),
                install_dir: base.join("plugins").to_string_lossy().to_string(),
                enabled: true,
                trusted: true,
                manifest_sha256: "abc".to_string(),
                mcp_server_ids: vec![],
                required_secrets: vec![],
                installed_at: AppState::now_timestamp(),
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
                pack_builtin_allowlist: vec![],
                runtime: None,
                ui: Some(PluginUiManifest {
                    entry: "ui/index.html".to_string(),
                    title: Some("NotebookAir".to_string()),
                    icon: None,
                    nav_group: Some("apps".to_string()),
                }),
                enabled_extras: vec![],
                runtime_status: "ready".to_string(),
                ..Default::default()
            });
        }

        let code_ws_id = state.default_workspace_id.read().await.clone();
        let nb_state = add_pack_workspace(
            &state,
            "notebook",
            &nb_dir.to_string_lossy(),
            Some("penelitian"),
        )
        .await
        .unwrap();
        let nb_ws_id = nb_state.active_id.unwrap();

        (state, base, code_dir, nb_dir, code_ws_id, nb_ws_id)
    }

    #[tokio::test]
    async fn test_handoff_rejects_path_traversal() {
        let (state, base, _code_dir, _nb_dir, code_ws_id, nb_ws_id) =
            setup_two_pack_state("traversal").await;
        std::fs::write(base.join("outside.txt"), "secret outside").unwrap();

        let err = execute_cross_pack_handoff(
            &state,
            CreateHandoffRequest {
                source_pack_id: "code".to_string(),
                source_workspace_id: code_ws_id,
                target_pack_id: "notebook".to_string(),
                target_workspace_id: nb_ws_id,
                payload_type: HandoffPayloadType::ArtifactFile,
                title: "Escape attempt".to_string(),
                intent_note: "should fail".to_string(),
                source_rel_path: Some("../outside.txt".to_string()),
                inline_content: None,
                initiated_by: Some("user_ui".to_string()),
            },
        )
        .await
        .unwrap_err();
        assert!(!err.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_handoff_rejects_sensitive_files() {
        let (state, base, code_dir, _nb_dir, code_ws_id, nb_ws_id) =
            setup_two_pack_state("sensitive").await;

        for sensitive in [".env", "id_rsa", "secrets.json"] {
            std::fs::write(code_dir.join(sensitive), "TOP_SECRET=123").unwrap();
            let err = execute_cross_pack_handoff(
                &state,
                CreateHandoffRequest {
                    source_pack_id: "code".to_string(),
                    source_workspace_id: code_ws_id.clone(),
                    target_pack_id: "notebook".to_string(),
                    target_workspace_id: nb_ws_id.clone(),
                    payload_type: HandoffPayloadType::ArtifactFile,
                    title: sensitive.to_string(),
                    intent_note: "leak".to_string(),
                    source_rel_path: Some(sensitive.to_string()),
                    inline_content: None,
                    initiated_by: Some("user_ui".to_string()),
                },
            )
            .await
            .unwrap_err();
            assert!(
                err.contains("sensitif"),
                "expected sensitive block for {sensitive}, got: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_handoff_rejects_same_pack_transfer() {
        let (state, base, _code_dir, _nb_dir, code_ws_id, _nb_ws_id) =
            setup_two_pack_state("same_pack").await;

        let err = execute_cross_pack_handoff(
            &state,
            CreateHandoffRequest {
                source_pack_id: "code".to_string(),
                source_workspace_id: code_ws_id.clone(),
                target_pack_id: "code".to_string(),
                target_workspace_id: code_ws_id,
                payload_type: HandoffPayloadType::SummaryNote,
                title: "Same pack".to_string(),
                intent_note: "not allowed".to_string(),
                source_rel_path: None,
                inline_content: Some("hello".to_string()),
                initiated_by: Some("user_ui".to_string()),
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("berbeda"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_handoff_rejects_when_guardrail_read_only() {
        let (state, base, _code_dir, _nb_dir, code_ws_id, nb_ws_id) =
            setup_two_pack_state("readonly").await;
        *state.guardrail_mode.write().await = "read_only".to_string();

        let err = execute_cross_pack_handoff(
            &state,
            CreateHandoffRequest {
                source_pack_id: "code".to_string(),
                source_workspace_id: code_ws_id,
                target_pack_id: "notebook".to_string(),
                target_workspace_id: nb_ws_id,
                payload_type: HandoffPayloadType::SummaryNote,
                title: "Blocked".to_string(),
                intent_note: "readonly".to_string(),
                source_rel_path: None,
                inline_content: Some("data".to_string()),
                initiated_by: Some("user_ui".to_string()),
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("Read-Only"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_handoff_sanitizes_invisible_unicode() {
        let (state, base, _code_dir, nb_dir, code_ws_id, nb_ws_id) =
            setup_two_pack_state("unicode").await;

        let smuggled = "Benchmark latency: 12ms\u{E0069}\u{E0067}\u{E006E}\u{E006F}\u{E0072}\u{E0065}";
        let env = execute_cross_pack_handoff(
            &state,
            CreateHandoffRequest {
                source_pack_id: "code".to_string(),
                source_workspace_id: code_ws_id,
                target_pack_id: "notebook".to_string(),
                target_workspace_id: nb_ws_id,
                payload_type: HandoffPayloadType::SummaryNote,
                title: "bench_note.md".to_string(),
                intent_note: "clean unicode".to_string(),
                source_rel_path: None,
                inline_content: Some(smuggled.to_string()),
                initiated_by: Some("user_ui".to_string()),
            },
        )
        .await
        .unwrap();

        let staged_path = nb_dir.join(env.staged_rel_path.as_deref().unwrap());
        let written = std::fs::read_to_string(&staged_path).unwrap();
        assert_eq!(written, "Benchmark latency: 12ms");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn test_handoff_lifecycle_deliver_audit_and_revert() {
        let (state, base, code_dir, nb_dir, code_ws_id, nb_ws_id) =
            setup_two_pack_state("lifecycle").await;

        std::fs::write(
            code_dir.join("bench.json"),
            r#"{"p50_ms": 11.4, "p95_ms": 24.8}"#,
        )
        .unwrap();

        let env = execute_cross_pack_handoff(
            &state,
            CreateHandoffRequest {
                source_pack_id: "code".to_string(),
                source_workspace_id: code_ws_id,
                target_pack_id: "notebook".to_string(),
                target_workspace_id: nb_ws_id,
                payload_type: HandoffPayloadType::BenchmarkData,
                title: "LSP Benchmark".to_string(),
                intent_note: "Kirim hasil benchmark latensi LSP untuk tabel BAB IV".to_string(),
                source_rel_path: Some("bench.json".to_string()),
                inline_content: None,
                initiated_by: Some("user_ui".to_string()),
            },
        )
        .await
        .unwrap();

        assert_eq!(env.status, HandoffStatus::Delivered);
        let staging_dir = nb_dir.join(".airlock").join("handoffs").join(&env.id);
        assert!(staging_dir.join("bench.json").is_file());
        assert!(staging_dir.join("manifest.json").is_file());

        // Verify AuditEntry stamped with pack_id = "handoff"
        {
            let logs = state.audit_logs.read().await;
            let entry = logs
                .iter()
                .find(|e| Some(e.id.as_str()) == env.audit_entry_id.as_deref())
                .expect("audit entry recorded");
            assert_eq!(entry.tool_name, "cross_pack_handoff");
            assert_eq!(entry.pack_id.as_deref(), Some("handoff"));
            assert!(entry.can_revert);
            assert!(!entry.reverted);
        }

        // Verify MCP core_handoff_list(direction="incoming") for NotebookAir isolates source root
        let list_out = exec_core_handoff_list(
            &state,
            Some("notebook"),
            &serde_json::json!({ "direction": "incoming" }),
        )
        .await
        .unwrap();
        assert!(list_out.contains(&env.id));
        assert!(list_out.contains(".airlock/handoffs/"));
        assert!(
            !list_out.contains(&code_dir.to_string_lossy().to_string()),
            "target pack must never receive source workspace absolute path"
        );

        // Verify revert deletes staging dir and marks both envelope & audit entry reverted
        let reverted = revert_cross_pack_handoff(&state, &env.id).await.unwrap();
        assert_eq!(reverted.status, HandoffStatus::Reverted);
        assert!(!staging_dir.exists());
        {
            let logs = state.audit_logs.read().await;
            let entry = logs
                .iter()
                .find(|e| Some(e.id.as_str()) == env.audit_entry_id.as_deref())
                .unwrap();
            assert!(entry.reverted);
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
