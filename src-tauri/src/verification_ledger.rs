use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const MAX_OUTPUT_EXCERPT_CHARS: usize = 512;
pub const MAX_AUTO_COVERED_PATHS: usize = 64;
pub const MAX_LEDGER_ENTRIES: usize = 64;
pub const STALE_FAIL_TTL_DAYS: i64 = 7;
pub const DEFAULT_WAIVER_TTL_HOURS: i64 = 72;
pub const LEDGER_RELATIVE_PATH: &str = ".airlock/verification-ledger.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationSource {
    #[default]
    Local,
    Ci,
    Waiver,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneReport {
    #[serde(default)]
    pub pruned_ids: Vec<String>,
    #[serde(default)]
    pub superseded_ids: Vec<String>,
    #[serde(default)]
    pub expired_ids: Vec<String>,
    #[serde(default)]
    pub evicted_ids: Vec<String>,
}

impl PruneReport {
    pub fn is_empty(&self) -> bool {
        self.pruned_ids.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiCheckResult {
    pub name: String,
    pub kind: Option<String>,
    pub conclusion: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiImportReport {
    pub run_id: String,
    pub head_matched: bool,
    pub imported_passed: Vec<String>,
    pub imported_failed: Vec<String>,
    pub skipped_dirty: Vec<String>,
    pub prune_report: PruneReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Pass,
    Fail,
    Stale,
    Waived,
}

impl VerificationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Stale => "stale",
            Self::Waived => "waived",
        }
    }
}

impl fmt::Display for VerificationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationEntry {
    pub id: String,
    pub workspace_id: String,
    pub claim: String,
    pub command: String,
    #[serde(default)]
    pub covered_paths: Vec<String>,
    #[serde(default)]
    pub covered_hashes: HashMap<String, String>,
    #[serde(default)]
    pub last_exit_code: Option<i32>,
    #[serde(default)]
    pub last_output_excerpt: String,
    pub status: VerificationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
    pub verified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
    #[serde(default)]
    pub source: VerificationSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_run_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceSummary {
    #[serde(default)]
    pub passed_checks: Vec<String>,
    #[serde(default)]
    pub stale_checks: Vec<String>,
    #[serde(default)]
    pub failed_checks: Vec<String>,
    #[serde(default)]
    pub waived_checks: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_warning: Option<String>,
}

impl EvidenceSummary {
    pub fn has_issues(&self) -> bool {
        !self.stale_checks.is_empty() || !self.failed_checks.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.passed_checks.is_empty()
            && self.stale_checks.is_empty()
            && self.failed_checks.is_empty()
            && self.waived_checks.is_empty()
    }

    pub fn total_checks(&self) -> usize {
        self.passed_checks.len()
            + self.stale_checks.len()
            + self.failed_checks.len()
            + self.waived_checks.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EvidenceGateOutcome {
    Allow {
        summary: EvidenceSummary,
    },
    Warn {
        warning: String,
        summary: EvidenceSummary,
    },
    Block {
        reason: String,
        summary: EvidenceSummary,
    },
}

impl EvidenceGateOutcome {
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    pub fn warning_message(&self) -> Option<&str> {
        match self {
            Self::Warn { warning, .. } => Some(warning.as_str()),
            Self::Block { reason, .. } => Some(reason.as_str()),
            Self::Allow { .. } => None,
        }
    }

    pub fn summary(&self) -> &EvidenceSummary {
        match self {
            Self::Allow { summary }
            | Self::Warn { summary, .. }
            | Self::Block { summary, .. } => summary,
        }
    }
}

pub fn normalize_rel_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    loop {
        if let Some(rest) = normalized.strip_prefix("./") {
            normalized = rest.to_string();
        } else if let Some(rest) = normalized.strip_prefix('/') {
            normalized = rest.to_string();
        } else {
            break;
        }
    }
    #[cfg(target_os = "windows")]
    let normalized = normalized.to_lowercase();
    normalized
}

pub fn truncate_output_excerpt(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let trimmed = raw.trim();
    let total = trimmed.chars().count();
    if total <= max_chars {
        return trimmed.to_string();
    }
    if max_chars <= 3 {
        return trimmed.chars().skip(total - max_chars).collect();
    }
    let tail_len = max_chars - 3;
    let tail: String = trimmed.chars().skip(total - tail_len).collect();
    format!("...{tail}")
}

pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|e| format!("Failed to open '{}' for SHA-256 hashing: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed to read '{}' for SHA-256 hashing: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerificationLedger {
    pub workspace_id: String,
    #[serde(default)]
    pub entries: BTreeMap<String, VerificationEntry>,
}

impl VerificationLedger {
    pub fn new(workspace_id: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            entries: BTreeMap::new(),
        }
    }

    pub fn ledger_json_path(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".airlock").join("verification-ledger.json")
    }

    pub fn load_from_json(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| {
            format!(
                "Failed to read verification ledger '{}': {e}",
                path.display()
            )
        })?;
        serde_json::from_str::<Self>(&raw).map_err(|e| {
            format!(
                "Failed to parse verification ledger '{}': {e}",
                path.display()
            )
        })
    }

    pub fn load_for_workspace(workspace_root: &Path, workspace_id: &str) -> Result<Self, String> {
        let path = Self::ledger_json_path(workspace_root);
        if !path.is_file() {
            return Ok(Self::new(workspace_id));
        }
        let mut ledger = Self::load_from_json(&path)?;
        if ledger.workspace_id.trim().is_empty() {
            ledger.workspace_id = workspace_id.to_string();
        }
        Ok(ledger)
    }

    pub fn save_to_json(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create verification ledger directory '{}': {e}",
                    parent.display()
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize verification ledger: {e}"))?;

        let pid = std::process::id();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = path.with_extension(format!("json.{pid}.{nonce}.tmp"));
        fs::write(&tmp_path, &json).map_err(|e| {
            format!(
                "Failed to write temporary verification ledger '{}': {e}",
                tmp_path.display()
            )
        })?;

        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to atomically replace verification ledger '{}': {e}",
                path.display()
            ));
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&VerificationEntry> {
        self.entries.get(id)
    }

    pub fn entries(&self) -> &BTreeMap<String, VerificationEntry> {
        &self.entries
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_verification(
        &mut self,
        workspace_root: &Path,
        id: impl Into<String>,
        claim: impl Into<String>,
        command: impl Into<String>,
        covered_paths: &[String],
        exit_code: Option<i32>,
        output_excerpt: &str,
        git_head: Option<String>,
    ) -> Result<VerificationEntry, String> {
        let id = id.into().trim().to_string();
        if id.is_empty() {
            return Err("Verification entry id cannot be empty".to_string());
        }

        let mut normalized_paths = Vec::new();
        let mut seen = HashSet::new();
        let mut covered_hashes = HashMap::new();

        for raw_path in covered_paths {
            let norm = normalize_rel_path(raw_path);
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            let abs_path = workspace_root.join(&norm);
            let hash = compute_file_sha256(&abs_path)?;
            covered_hashes.insert(norm.clone(), hash);
            normalized_paths.push(norm);
        }

        let status = if exit_code == Some(0) {
            VerificationStatus::Pass
        } else {
            VerificationStatus::Fail
        };

        let command_str = command.into().trim().to_string();
        let inferred_kind = classify_verification_command(&command_str).map(str::to_string);
        let entry = VerificationEntry {
            id: id.clone(),
            workspace_id: self.workspace_id.clone(),
            claim: claim.into().trim().to_string(),
            command: command_str,
            covered_paths: normalized_paths,
            covered_hashes,
            last_exit_code: exit_code,
            last_output_excerpt: truncate_output_excerpt(output_excerpt, MAX_OUTPUT_EXCERPT_CHARS),
            status,
            waiver_reason: None,
            verified_at: chrono::Utc::now().to_rfc3339(),
            git_head,
            source: VerificationSource::Local,
            kind: inferred_kind,
            branch: None,
            ci_run_id: None,
            ci_run_url: None,
            superseded_by: None,
            expires_at: None,
        };

        self.entries.insert(id, entry.clone());
        Ok(entry)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_verification_with_hashes(
        &mut self,
        id: impl Into<String>,
        claim: impl Into<String>,
        command: impl Into<String>,
        covered_paths: Vec<String>,
        covered_hashes: HashMap<String, String>,
        exit_code: Option<i32>,
        output_excerpt: &str,
        git_head: Option<String>,
    ) -> Result<VerificationEntry, String> {
        let id = id.into().trim().to_string();
        if id.is_empty() {
            return Err("Verification entry id cannot be empty".to_string());
        }

        let mut normalized_paths = Vec::new();
        let mut seen = HashSet::new();
        let mut kept_hashes = HashMap::new();

        for raw_path in covered_paths {
            let norm = normalize_rel_path(&raw_path);
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            if let Some(hash) = covered_hashes.get(&norm).or_else(|| covered_hashes.get(&raw_path)) {
                kept_hashes.insert(norm.clone(), hash.clone());
                normalized_paths.push(norm);
            }
        }

        let status = if exit_code == Some(0) {
            VerificationStatus::Pass
        } else {
            VerificationStatus::Fail
        };

        let command_str = command.into().trim().to_string();
        let inferred_kind = classify_verification_command(&command_str).map(str::to_string);
        let entry = VerificationEntry {
            id: id.clone(),
            workspace_id: self.workspace_id.clone(),
            claim: claim.into().trim().to_string(),
            command: command_str,
            covered_paths: normalized_paths,
            covered_hashes: kept_hashes,
            last_exit_code: exit_code,
            last_output_excerpt: truncate_output_excerpt(output_excerpt, MAX_OUTPUT_EXCERPT_CHARS),
            status,
            waiver_reason: None,
            verified_at: chrono::Utc::now().to_rfc3339(),
            git_head,
            source: VerificationSource::Local,
            kind: inferred_kind,
            branch: None,
            ci_run_id: None,
            ci_run_url: None,
            superseded_by: None,
            expires_at: None,
        };

        self.entries.insert(id, entry.clone());
        Ok(entry)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_waived_check(
        &mut self,
        workspace_root: &Path,
        id: impl Into<String>,
        claim: impl Into<String>,
        covered_paths: &[String],
        reason: impl Into<String>,
    ) -> Result<VerificationEntry, String> {
        let id = id.into().trim().to_string();
        if id.is_empty() {
            return Err("Verification entry id cannot be empty".to_string());
        }
        let reason = reason.into().trim().to_string();
        if reason.is_empty() {
            return Err("Waiver reason cannot be empty".to_string());
        }

        if self.entries.contains_key(&id) {
            let mut waived = self.waive_check(&id, &reason)?;
            if !covered_paths.is_empty() {
                let mut changed = false;
                if let Some(entry) = self.entries.get_mut(&id) {
                    let mut existing: HashSet<String> = entry
                        .covered_paths
                        .iter()
                        .map(|p| normalize_rel_path(p))
                        .collect();
                    for raw in covered_paths {
                        let norm = normalize_rel_path(raw);
                        if is_ignored_ledger_path(&norm) || !existing.insert(norm.clone()) {
                            continue;
                        }
                        let abs = workspace_root.join(&norm);
                        if !abs.is_file() {
                            continue;
                        }
                        if let Ok(hash) = compute_file_sha256(&abs) {
                            entry.covered_hashes.insert(norm.clone(), hash);
                            entry.covered_paths.push(norm);
                            changed = true;
                        }
                    }
                    if changed {
                        waived = entry.clone();
                    }
                }
            }
            return Ok(waived);
        }

        let mut normalized_paths = Vec::new();
        let mut seen = HashSet::new();
        let mut covered_hashes = HashMap::new();
        for raw_path in covered_paths {
            let norm = normalize_rel_path(raw_path);
            if is_ignored_ledger_path(&norm) || !seen.insert(norm.clone()) {
                continue;
            }
            let abs_path = workspace_root.join(&norm);
            if !abs_path.is_file() {
                continue;
            }
            if let Ok(hash) = compute_file_sha256(&abs_path) {
                covered_hashes.insert(norm.clone(), hash);
                normalized_paths.push(norm);
            }
        }

        let claim_str = claim.into().trim().to_string();
        let effective_claim = if claim_str.is_empty() {
            format!("[waived] {id}")
        } else {
            claim_str
        };

        let entry = VerificationEntry {
            id: id.clone(),
            workspace_id: self.workspace_id.clone(),
            claim: effective_claim,
            command: "waived:hitl".to_string(),
            covered_paths: normalized_paths,
            covered_hashes,
            last_exit_code: None,
            last_output_excerpt: String::new(),
            status: VerificationStatus::Waived,
            waiver_reason: Some(reason),
            verified_at: chrono::Utc::now().to_rfc3339(),
            git_head: None,
            source: VerificationSource::Waiver,
            kind: None,
            branch: None,
            ci_run_id: None,
            ci_run_url: None,
            superseded_by: None,
            expires_at: None,
        };

        self.entries.insert(id, entry.clone());
        Ok(entry)
    }

    pub fn waive_check(
        &mut self,
        id: &str,
        reason: impl Into<String>,
    ) -> Result<VerificationEntry, String> {
        let reason = reason.into().trim().to_string();
        if reason.is_empty() {
            return Err("Waiver reason cannot be empty".to_string());
        }
        let entry = self
            .entries
            .get_mut(id)
            .ok_or_else(|| format!("Verification entry '{id}' not found"))?;
        entry.status = VerificationStatus::Waived;
        entry.waiver_reason = Some(reason);
        entry.verified_at = chrono::Utc::now().to_rfc3339();
        Ok(entry.clone())
    }

    pub fn refresh_stale_entries(&mut self, workspace_root: &Path) -> Vec<String> {
        let mut staled = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.status != VerificationStatus::Pass {
                continue;
            }
            let mut is_stale = false;
            for rel_path in &entry.covered_paths {
                let expected = entry.covered_hashes.get(rel_path);
                let actual = compute_file_sha256(&workspace_root.join(rel_path)).ok();
                if expected.is_none() || actual.as_deref() != expected.map(String::as_str) {
                    is_stale = true;
                    break;
                }
            }
            if is_stale {
                entry.status = VerificationStatus::Stale;
                staled.push(entry.id.clone());
            }
        }
        staled
    }

    pub fn prune(
        &mut self,
        workspace_root: &Path,
        now: chrono::DateTime<chrono::Utc>,
    ) -> PruneReport {
        let current_head = run_git_capture_fast(workspace_root, &["rev-parse", "--short", "HEAD"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let current_branch =
            run_git_capture_fast(workspace_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s != "HEAD");
        self.prune_with_context(workspace_root, current_head.as_deref(), current_branch.as_deref(), now)
    }

    pub fn prune_with_context(
        &mut self,
        workspace_root: &Path,
        current_head: Option<&str>,
        current_branch: Option<&str>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> PruneReport {
        let mut report = PruneReport::default();

        // Helper: is entry an active failure on the current HEAD with matching disk hashes?
        let is_active_current_fail = |e: &VerificationEntry| -> bool {
            if e.status != VerificationStatus::Fail {
                return false;
            }
            let same_head = match (current_head, e.git_head.as_deref()) {
                (Some(cur), Some(eh)) => cur.starts_with(eh) || eh.starts_with(cur),
                _ => false,
            };
            if !same_head {
                return false;
            }
            if e.covered_paths.is_empty() {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&e.verified_at) {
                    return now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                        < chrono::Duration::hours(24);
                }
                return true;
            }
            e.covered_paths.iter().all(|rel| {
                let expected = e.covered_hashes.get(rel);
                let actual = compute_file_sha256(&workspace_root.join(rel)).ok();
                expected.is_some() && actual.as_deref() == expected.map(String::as_str)
            })
        };

        // 1. Supersession: newer Pass on current HEAD (or matching CI Pass) supersedes older Fail/Stale of same kind.
        let active_passes: Vec<(String, String, Vec<String>, String)> = self
            .entries
            .values()
            .filter(|e| {
                if e.status != VerificationStatus::Pass {
                    return false;
                }
                match current_head {
                    Some(cur) => e
                        .git_head
                        .as_deref()
                        .is_some_and(|eh| cur.starts_with(eh) || eh.starts_with(cur)),
                    None => true,
                }
            })
            .filter_map(|e| {
                let k = e
                    .kind
                    .clone()
                    .or_else(|| classify_verification_command(&e.command).map(str::to_string))?;
                Some((e.id.clone(), k, e.covered_paths.clone(), e.verified_at.clone()))
            })
            .collect();

        let mut superseded_ids = Vec::new();
        for (id, entry) in &self.entries {
            if !matches!(entry.status, VerificationStatus::Fail | VerificationStatus::Stale) {
                continue;
            }
            if is_active_current_fail(entry) {
                continue;
            }
            let entry_kind = entry
                .kind
                .clone()
                .or_else(|| classify_verification_command(&entry.command).map(str::to_string));
            let Some(ek) = entry_kind else { continue };
            let entry_ts = chrono::DateTime::parse_from_rfc3339(&entry.verified_at).ok();
            let superseded = active_passes.iter().any(|(pid, pk, ppaths, pts)| {
                if pid == id || pk != &ek {
                    return false;
                }
                let pass_newer = match (entry_ts, chrono::DateTime::parse_from_rfc3339(pts).ok()) {
                    (Some(et), Some(pt)) => pt >= et,
                    _ => true,
                };
                if !pass_newer {
                    return false;
                }
                ppaths.is_empty() || entry.covered_paths.iter().all(|c| ppaths.contains(c))
            });
            if superseded {
                superseded_ids.push(id.clone());
            }
        }
        for id in superseded_ids {
            self.entries.remove(&id);
            report.superseded_ids.push(id.clone());
            report.pruned_ids.push(id);
        }

        // 2. TTL expiration for explicit expires_at and old Fail/Stale entries on non-current HEAD.
        let mut expired_ids = Vec::new();
        for (id, entry) in &self.entries {
            if let Some(exp_str) = entry.expires_at.as_deref() {
                if let Ok(exp_dt) = chrono::DateTime::parse_from_rfc3339(exp_str) {
                    if exp_dt.with_timezone(&chrono::Utc) <= now {
                        expired_ids.push(id.clone());
                        continue;
                    }
                }
            }
            if !matches!(entry.status, VerificationStatus::Fail | VerificationStatus::Stale) {
                continue;
            }
            if is_active_current_fail(entry) {
                continue;
            }
            let same_head = match (current_head, entry.git_head.as_deref()) {
                (Some(cur), Some(eh)) => cur.starts_with(eh) || eh.starts_with(cur),
                _ => false,
            };
            if !same_head {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&entry.verified_at) {
                    if now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                        > chrono::Duration::days(STALE_FAIL_TTL_DAYS)
                    {
                        expired_ids.push(id.clone());
                    }
                }
            }
        }
        for id in expired_ids {
            self.entries.remove(&id);
            report.expired_ids.push(id.clone());
            report.pruned_ids.push(id);
        }

        // 3. Capacity cap: evict oldest non-active entries first; never evict active current-HEAD Fail.
        if self.entries.len() > MAX_LEDGER_ENTRIES {
            let mut candidates: Vec<(u8, String, String)> = self
                .entries
                .iter()
                .filter(|(_, e)| !is_active_current_fail(e))
                .map(|(id, e)| {
                    let same_head = match (current_head, e.git_head.as_deref()) {
                        (Some(cur), Some(eh)) => cur.starts_with(eh) || eh.starts_with(cur),
                        _ => false,
                    };
                    let same_branch = match (current_branch, e.branch.as_deref()) {
                        (Some(cb), Some(eb)) => cb == eb,
                        _ => true,
                    };
                    let prio = if !same_branch
                        && matches!(e.status, VerificationStatus::Stale | VerificationStatus::Fail)
                    {
                        0
                    } else if !same_head && e.status == VerificationStatus::Pass {
                        1
                    } else if e.status == VerificationStatus::Waived {
                        2
                    } else {
                        3
                    };
                    (prio, e.verified_at.clone(), id.clone())
                })
                .collect();
            candidates.sort();
            for (_, _, id) in candidates {
                if self.entries.len() <= MAX_LEDGER_ENTRIES {
                    break;
                }
                self.entries.remove(&id);
                report.evicted_ids.push(id.clone());
                report.pruned_ids.push(id);
            }
        }

        report
    }

    pub fn import_ci_run(
        &mut self,
        workspace_root: &Path,
        run_id: &str,
        run_url: Option<String>,
        git_head: &str,
        checks: &[CiCheckResult],
    ) -> Result<CiImportReport, String> {
        let trimmed_head = git_head.trim();
        if trimmed_head.is_empty() {
            return Err("git_head cannot be empty for CI import".to_string());
        }
        let local_head = run_git_capture_fast(workspace_root, &["rev-parse", "--short", "HEAD"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let head_matched = local_head
            .as_deref()
            .is_some_and(|lh| lh.starts_with(trimmed_head) || trimmed_head.starts_with(lh));
        let mut report = CiImportReport {
            run_id: run_id.trim().to_string(),
            head_matched,
            ..Default::default()
        };
        if !head_matched {
            return Ok(report);
        }

        let dirty_exists = run_git_capture_fast(workspace_root, &["status", "--porcelain"])
            .is_some_and(|s| !s.trim().is_empty());
        if dirty_exists {
            for chk in checks {
                report.skipped_dirty.push(chk.name.clone());
            }
            return Ok(report);
        }

        let now = chrono::Utc::now();
        for chk in checks {
            let conclusion = chk.conclusion.trim().to_ascii_lowercase();
            let (status, exit_code) = if conclusion == "success" {
                (VerificationStatus::Pass, Some(0))
            } else if matches!(conclusion.as_str(), "failure" | "timed_out") {
                (VerificationStatus::Fail, Some(1))
            } else {
                continue;
            };
            let slug = chk
                .name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
                .trim_matches('-')
                .to_string();
            let id = format!("ci:{slug}");
            let entry = VerificationEntry {
                id: id.clone(),
                workspace_id: self.workspace_id.clone(),
                claim: format!("[ci] {} (#{})", chk.name, run_id.trim()),
                command: format!("ci:run:{}", run_id.trim()),
                covered_paths: Vec::new(),
                covered_hashes: HashMap::new(),
                last_exit_code: exit_code,
                last_output_excerpt: format!("GitHub Actions conclusion: {conclusion}"),
                status,
                waiver_reason: None,
                verified_at: now.to_rfc3339(),
                git_head: Some(trimmed_head.to_string()),
                source: VerificationSource::Ci,
                kind: chk.kind.clone(),
                branch: None,
                ci_run_id: Some(run_id.trim().to_string()),
                ci_run_url: run_url.clone(),
                superseded_by: None,
                expires_at: None,
            };
            self.entries.insert(id.clone(), entry);
            if status == VerificationStatus::Pass {
                report.imported_passed.push(id);
            } else {
                report.imported_failed.push(id);
            }
        }
        report.prune_report = self.prune(workspace_root, now);
        Ok(report)
    }

    pub fn mark_stale_for_paths(&mut self, touched_paths: &[String]) -> Vec<String> {
        let touched_set: HashSet<String> = touched_paths
            .iter()
            .map(|p| normalize_rel_path(p))
            .filter(|p| !p.is_empty())
            .collect();
        if touched_set.is_empty() {
            return Vec::new();
        }

        let mut staled = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.status != VerificationStatus::Pass {
                continue;
            }
            let intersects = entry
                .covered_paths
                .iter()
                .any(|p| touched_set.contains(&normalize_rel_path(p)));
            if intersects {
                entry.status = VerificationStatus::Stale;
                staled.push(entry.id.clone());
            }
        }
        staled
    }

    pub fn summarize(&self) -> EvidenceSummary {
        let mut passed_checks = Vec::new();
        let mut stale_checks = Vec::new();
        let mut failed_checks = Vec::new();
        let mut waived_checks = Vec::new();

        for entry in self.entries.values() {
            match entry.status {
                VerificationStatus::Pass => passed_checks.push(entry.id.clone()),
                VerificationStatus::Stale => stale_checks.push(entry.id.clone()),
                VerificationStatus::Fail => failed_checks.push(entry.id.clone()),
                VerificationStatus::Waived => waived_checks.push((
                    entry.id.clone(),
                    entry.waiver_reason.clone().unwrap_or_default(),
                )),
            }
        }

        let gate_warning = if !failed_checks.is_empty() || !stale_checks.is_empty() {
            let mut parts = Vec::new();
            if !failed_checks.is_empty() {
                parts.push(format!("failed: {}", failed_checks.join(", ")));
            }
            if !stale_checks.is_empty() {
                parts.push(format!("stale: {}", stale_checks.join(", ")));
            }
            Some(format!(
                "[EVIDENCE_WARNING] Unverified checks detected ({}). Re-run verification or waive with a reason.",
                parts.join("; ")
            ))
        } else {
            None
        };

        EvidenceSummary {
            passed_checks,
            stale_checks,
            failed_checks,
            waived_checks,
            gate_warning,
        }
    }

    pub fn evaluate_evidence_gate(&self, strict: bool) -> EvidenceGateOutcome {
        self.evaluate_evidence_gate_for_paths(strict, &[], false)
    }

    pub fn evaluate_evidence_gate_for_paths(
        &self,
        strict: bool,
        required_code_paths: &[String],
        require_coverage: bool,
    ) -> EvidenceGateOutcome {
        let mut summary = self.summarize();
        let mut missing: Vec<String> = Vec::new();

        if require_coverage {
            let mut req_unique: BTreeSet<String> = BTreeSet::new();
            for raw in required_code_paths {
                let norm = normalize_rel_path(raw);
                if is_verifiable_code_path(&norm) {
                    req_unique.insert(norm);
                }
            }
            for req in req_unique {
                let covered = self.entries.values().any(|entry| {
                    matches!(
                        entry.status,
                        VerificationStatus::Pass | VerificationStatus::Waived
                    ) && entry
                        .covered_paths
                        .iter()
                        .any(|cp| normalize_rel_path(cp) == req)
                });
                if !covered {
                    missing.push(req);
                }
            }
        }

        if missing.is_empty() && !summary.has_issues() {
            return EvidenceGateOutcome::Allow { summary };
        }

        let message = if !missing.is_empty() || summary.has_issues() {
            let mut parts = Vec::new();
            if !summary.failed_checks.is_empty() {
                parts.push(format!("failed: {}", summary.failed_checks.join(", ")));
            }
            if !summary.stale_checks.is_empty() {
                parts.push(format!("stale: {}", summary.stale_checks.join(", ")));
            }
            if !missing.is_empty() {
                parts.push(format!("missing evidence for: {}", missing.join(", ")));
            }
            format!(
                "[EVIDENCE_WARNING] Unverified checks detected ({}). Re-run verification or waive with a reason.",
                parts.join("; ")
            )
        } else {
            "[EVIDENCE_WARNING] Unverified checks detected in verification ledger.".to_string()
        };
        summary.gate_warning = Some(message.clone());

        if strict {
            EvidenceGateOutcome::Block {
                reason: message,
                summary,
            }
        } else {
            EvidenceGateOutcome::Warn {
                warning: message,
                summary,
            }
        }
    }
}

pub fn is_verifiable_code_path(rel_path: &str) -> bool {
    if is_ignored_ledger_path(rel_path) {
        return false;
    }
    let norm = normalize_rel_path(rel_path).to_ascii_lowercase();
    let file_name = norm.rsplit('/').next().unwrap_or(&norm);

    if norm.starts_with(".github/workflows/") {
        return true;
    }
    if matches!(
        file_name,
        "cargo.toml"
            | "package.json"
            | "tsconfig.json"
            | "pyproject.toml"
            | "tauri.conf.json"
            | "dockerfile"
            | "makefile"
    ) || file_name.starts_with("vite.config.")
    {
        return true;
    }

    let ext = file_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if matches!(
        ext,
        "md" | "markdown"
            | "txt"
            | "rst"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "svg"
            | "ico"
            | "pdf"
            | "woff2"
            | "ttf"
            | "csv"
            | "lock"
            | "log"
    ) {
        return false;
    }

    matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "pyi"
            | "go"
            | "cs"
            | "java"
            | "kt"
            | "swift"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "vue"
            | "svelte"
            | "css"
            | "scss"
            | "html"
            | "sql"
            | "sh"
            | "ps1"
            | "bash"
            | "zsh"
            | "bat"
            | "cmd"
    )
}

pub fn is_ignored_ledger_path(rel_path: &str) -> bool {
    let norm = normalize_rel_path(rel_path).to_ascii_lowercase();
    if norm.is_empty() {
        return true;
    }
    let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return true;
    }
    if matches!(segments[0], "target" | "dist") {
        return true;
    }
    if norm == "src-tauri/target" || norm.starts_with("src-tauri/target/") {
        return true;
    }
    segments.iter().any(|seg| {
        matches!(
            *seg,
            ".airlock" | ".git" | "node_modules" | "__pycache__" | ".venv" | ".pytest_cache"
        )
    })
}

fn normalize_exec_token(tok: &str) -> String {
    let unquoted = tok.trim_matches(|c| c == '"' || c == '\'');
    let base = unquoted
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(unquoted)
        .to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = base.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    base
}

fn is_inline_env_assignment(tok: &str) -> bool {
    let trimmed = tok.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("$env:") && trimmed.contains('=') {
        return true;
    }
    if let Some((lhs, _)) = trimmed.split_once('=') {
        return !lhs.is_empty()
            && !lhs.starts_with('-')
            && lhs
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    }
    false
}

fn classify_script_name(script: &str) -> Option<&'static str> {
    let lower = script
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("test")
        || lower.contains("e2e")
        || lower.contains("spec")
        || lower.contains("vitest")
        || lower.contains("pytest")
        || lower.contains("jest")
    {
        return Some("test");
    }
    if lower.contains("typecheck") || lower.contains("tsc") || lower.contains("check") {
        return Some("typecheck");
    }
    if lower.contains("lint") || lower.contains("clippy") {
        return Some("lint");
    }
    if lower.contains("build") || lower.contains("compile") {
        return Some("build");
    }
    if lower.contains("audit") {
        return Some("audit");
    }
    None
}

fn classify_segment(segment: &str) -> Option<&'static str> {
    let raw_tokens: Vec<&str> = segment.split_whitespace().collect();
    if raw_tokens.is_empty() {
        return None;
    }

    let mut idx = 0usize;
    loop {
        while idx < raw_tokens.len() && is_inline_env_assignment(raw_tokens[idx]) {
            idx += 1;
        }
        if idx >= raw_tokens.len() {
            return None;
        }
        let head = normalize_exec_token(raw_tokens[idx]);
        if matches!(head.as_str(), "set" | "export") {
            return None;
        }
        if head == "npx" || head == "bunx" {
            idx += 1;
            while idx < raw_tokens.len() && raw_tokens[idx].starts_with('-') {
                idx += 1;
            }
            continue;
        }
        if (head == "uv" || head == "poetry")
            && raw_tokens
                .get(idx + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("run"))
        {
            idx += 2;
            continue;
        }
        if head == "pnpm"
            && raw_tokens
                .get(idx + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("exec"))
        {
            idx += 2;
            continue;
        }
        if matches!(head.as_str(), "python" | "python3" | "py")
            && raw_tokens
                .get(idx + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("-m"))
        {
            idx += 2;
            continue;
        }
        break;
    }

    if idx >= raw_tokens.len() {
        return None;
    }

    let exe = normalize_exec_token(raw_tokens[idx]);
    let rest = &raw_tokens[idx + 1..];

    match exe.as_str() {
        "cargo" => {
            let mut sub_idx = 0usize;
            if rest.first().is_some_and(|t| t.starts_with('+')) {
                sub_idx += 1;
            }
            while sub_idx < rest.len() && rest[sub_idx].starts_with('-') {
                sub_idx += 1;
            }
            let sub = rest.get(sub_idx).map(|s| normalize_exec_token(s));
            match sub.as_deref() {
                Some("test") | Some("t") => Some("test"),
                Some("check") | Some("c") => Some("typecheck"),
                Some("clippy") => Some("lint"),
                Some("build") | Some("b") => Some("build"),
                _ => None,
            }
        }
        "npm" | "pnpm" | "yarn" => {
            let mut sub_idx = 0usize;
            while sub_idx < rest.len() {
                let tok = rest[sub_idx];
                if tok == "--prefix" || tok == "-C" || tok == "--dir" {
                    sub_idx += 2;
                    continue;
                }
                if tok.starts_with('-') {
                    sub_idx += 1;
                    continue;
                }
                break;
            }
            let sub = rest.get(sub_idx).map(|s| {
                s.trim_matches(|c| c == '"' || c == '\'')
                    .to_ascii_lowercase()
            });
            match sub.as_deref() {
                Some("test") | Some("t") => Some("test"),
                Some("run") | Some("run-script") => {
                    rest.get(sub_idx + 1).and_then(|s| classify_script_name(s))
                }
                Some(script) if exe == "pnpm" || exe == "yarn" => classify_script_name(script),
                Some("audit") => Some("audit"),
                Some("lint") => Some("lint"),
                Some("typecheck") => Some("typecheck"),
                Some("build") => Some("build"),
                _ => None,
            }
        }
        "vitest" | "jest" | "pytest" | "mocha" | "playwright" => Some("test"),
        "tsc" | "mypy" | "pyright" | "svelte-check" | "vue-tsc" => Some("typecheck"),
        "eslint" | "ruff" | "flake8" | "biome" => Some("lint"),
        "go" => {
            let sub = rest.first().map(|s| normalize_exec_token(s));
            match sub.as_deref() {
                Some("test") => Some("test"),
                Some("vet") => Some("lint"),
                Some("build") => Some("build"),
                _ => None,
            }
        }
        "dotnet" => {
            let sub = rest.first().map(|s| normalize_exec_token(s));
            match sub.as_deref() {
                Some("test") => Some("test"),
                Some("build") => Some("build"),
                _ => None,
            }
        }
        "rustc" => Some("build"),
        _ => None,
    }
}

pub fn classify_verification_command_with_segment(
    command: &str,
) -> Option<(&'static str, String)> {
    let mut best: Option<(&'static str, u8, String)> = None;
    for chunk in command.split("&&") {
        for seg in chunk.split(';') {
            let core_seg = seg.split('|').next().unwrap_or(seg).trim();
            if let Some(kind) = classify_segment(core_seg) {
                let prio = match kind {
                    "test" => 5,
                    "typecheck" => 4,
                    "lint" => 3,
                    "build" => 2,
                    _ => 1,
                };
                if best.as_ref().is_none_or(|(_, cur, _)| prio > *cur) {
                    best = Some((kind, prio, core_seg.to_string()));
                }
            }
        }
    }
    best.map(|(k, _, seg)| (k, seg))
}

pub fn classify_verification_command(command: &str) -> Option<&'static str> {
    classify_verification_command_with_segment(command).map(|(k, _)| k)
}

pub fn deterministic_check_id(command: &str) -> String {
    let canonical = classify_verification_command_with_segment(command)
        .map(|(_, seg)| seg)
        .unwrap_or_else(|| command.to_string());
    let collapsed = canonical
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();

    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in collapsed.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug = "check".to_string();
    }

    if slug.len() <= 48 {
        format!("cmd:{slug}")
    } else {
        let mut prefix = slug[..40].trim_end_matches('-').to_string();
        if prefix.is_empty() {
            prefix = "check".to_string();
        }
        let digest = Sha256::digest(collapsed.as_bytes());
        let hash6: String = digest
            .iter()
            .take(3)
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("cmd:{prefix}-{hash6}")
    }
}

pub fn build_verification_claim(kind: Option<&str>, command: &str) -> String {
    let collapsed = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let prefix = kind.unwrap_or("verify");
    let raw = format!("[{prefix}] {collapsed}");
    if raw.chars().count() <= 120 {
        raw
    } else {
        let head: String = raw.chars().take(117).collect();
        format!("{head}...")
    }
}

#[derive(Debug, Clone)]
pub struct VerificationRunSnapshot {
    pub workspace_root: PathBuf,
    pub workspace_id: String,
    pub check_id: String,
    pub claim: String,
    pub command: String,
    pub covered_paths: Vec<String>,
    pub covered_hashes: HashMap<String, String>,
    pub git_head: Option<String>,
}

#[derive(Default)]
struct VerificationTrackerInner {
    dirty_paths: Mutex<HashMap<String, BTreeSet<String>>>,
    ledger_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

#[derive(Clone, Default)]
pub struct VerificationTracker {
    inner: Arc<VerificationTrackerInner>,
}

fn run_git_capture_fast(workspace_root: &Path, args: &[&str]) -> Option<String> {
    if !workspace_root.join(".git").exists() {
        return None;
    }
    let out = crate::process_util::build_std_git_command(workspace_root, args, true)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

fn git_dirty_paths_fast(workspace_root: &Path) -> Vec<String> {
    let Some(stdout) = run_git_capture_fast(workspace_root, &["status", "--porcelain"]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let status = &line[..2];
        if status.as_bytes()[0] == b'D' || status.as_bytes()[1] == b'D' {
            continue;
        }
        let raw_path = line[3..].trim();
        let candidate = raw_path
            .rsplit(" -> ")
            .next()
            .unwrap_or(raw_path)
            .trim()
            .trim_matches('"');
        let norm = normalize_rel_path(candidate);
        if !is_ignored_ledger_path(&norm) {
            out.push(norm);
        }
    }
    out
}

impl VerificationTracker {
    fn ledger_lock_for(&self, workspace_root: &Path) -> Arc<Mutex<()>> {
        let canon =
            fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        let raw = canon.to_string_lossy().replace('\\', "/");
        let key = if cfg!(target_os = "windows") {
            raw.to_ascii_lowercase()
        } else {
            raw
        };
        let mut locks = self
            .inner
            .ledger_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn record_mutated_paths(
        &self,
        workspace_root: &Path,
        workspace_id: &str,
        rel_paths: &[String],
    ) {
        let mut seen = HashSet::new();
        let mut filtered = Vec::new();
        for raw in rel_paths {
            let norm = normalize_rel_path(raw);
            if !is_ignored_ledger_path(&norm) && seen.insert(norm.clone()) {
                filtered.push(norm);
            }
        }
        if filtered.is_empty() {
            return;
        }

        {
            let mut dirty = self
                .inner
                .dirty_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let set = dirty.entry(workspace_id.to_string()).or_default();
            for p in &filtered {
                if workspace_root.join(p).is_file() {
                    set.insert(p.clone());
                } else {
                    set.remove(p);
                }
            }
        }

        let lock = self.ledger_lock_for(workspace_root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let ledger_path = VerificationLedger::ledger_json_path(workspace_root);
        if !ledger_path.is_file() {
            return;
        }
        if let Ok(mut ledger) =
            VerificationLedger::load_for_workspace(workspace_root, workspace_id)
        {
            let staled = ledger.mark_stale_for_paths(&filtered);
            if !staled.is_empty() {
                let _ = ledger.save_to_json(&ledger_path);
            }
        }
    }

    pub fn snapshot_for_command(
        &self,
        workspace_root: &Path,
        workspace_id: &str,
        command: &str,
        explicit_paths: Option<&[String]>,
        is_explicit_verify: bool,
    ) -> Option<VerificationRunSnapshot> {
        let kind = classify_verification_command(command);
        if !is_explicit_verify && kind.is_none() {
            return None;
        }

        fn push_candidate(candidates: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
            if candidates.len() >= MAX_AUTO_COVERED_PATHS {
                return;
            }
            let norm = normalize_rel_path(raw);
            if !is_ignored_ledger_path(&norm) && seen.insert(norm.clone()) {
                candidates.push(norm);
            }
        }

        let mut candidates = Vec::new();
        let mut seen = HashSet::new();

        if let Some(explicit) = explicit_paths {
            for p in explicit {
                push_candidate(&mut candidates, &mut seen, p);
            }
        }

        {
            let dirty = self
                .inner
                .dirty_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(set) = dirty.get(workspace_id) {
                for p in set {
                    push_candidate(&mut candidates, &mut seen, p);
                }
            }
        }

        if candidates.len() < MAX_AUTO_COVERED_PATHS {
            for p in git_dirty_paths_fast(workspace_root) {
                push_candidate(&mut candidates, &mut seen, &p);
            }
        }

        let mut covered_paths = Vec::new();
        let mut covered_hashes = HashMap::new();
        for rel in candidates {
            let abs = workspace_root.join(&rel);
            if !abs.is_file() {
                continue;
            }
            if let Ok(hash) = compute_file_sha256(&abs) {
                covered_hashes.insert(rel.clone(), hash);
                covered_paths.push(rel);
            }
        }

        let git_head = run_git_capture_fast(workspace_root, &["rev-parse", "--short", "HEAD"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Some(VerificationRunSnapshot {
            workspace_root: workspace_root.to_path_buf(),
            workspace_id: workspace_id.to_string(),
            check_id: deterministic_check_id(command),
            claim: build_verification_claim(kind, command),
            command: command.trim().to_string(),
            covered_paths,
            covered_hashes,
            git_head,
        })
    }

    pub fn record_run_outcome(
        &self,
        snapshot: &VerificationRunSnapshot,
        exit_code: Option<i32>,
        output_excerpt: &str,
    ) -> Option<VerificationEntry> {
        let lock = self.ledger_lock_for(&snapshot.workspace_root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut ledger = VerificationLedger::load_for_workspace(
            &snapshot.workspace_root,
            &snapshot.workspace_id,
        )
        .unwrap_or_else(|_| VerificationLedger::new(&snapshot.workspace_id));

        if ledger
            .record_verification_with_hashes(
                snapshot.check_id.clone(),
                snapshot.claim.clone(),
                snapshot.command.clone(),
                snapshot.covered_paths.clone(),
                snapshot.covered_hashes.clone(),
                exit_code,
                output_excerpt,
                snapshot.git_head.clone(),
            )
            .is_err()
        {
            return None;
        }

        let _ = ledger.refresh_stale_entries(&snapshot.workspace_root);
        let ledger_path = VerificationLedger::ledger_json_path(&snapshot.workspace_root);
        let _ = ledger.save_to_json(&ledger_path);

        let final_entry = ledger.get(&snapshot.check_id).cloned();
        if final_entry
            .as_ref()
            .is_some_and(|e| e.status == VerificationStatus::Pass)
        {
            let mut dirty = self
                .inner
                .dirty_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(set) = dirty.get_mut(&snapshot.workspace_id) {
                for p in &snapshot.covered_paths {
                    set.remove(p);
                }
                set.retain(|p| snapshot.workspace_root.join(p).is_file());
            }
        }

        final_entry
    }

    pub fn dirty_code_paths(&self, workspace_root: &Path, workspace_id: &str) -> Vec<String> {
        let dirty = self
            .inner
            .dirty_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(set) = dirty.get(workspace_id) else {
            return Vec::new();
        };
        set.iter()
            .filter(|p| is_verifiable_code_path(p) && workspace_root.join(p).is_file())
            .cloned()
            .collect()
    }

    pub fn waive_check_entry(
        &self,
        workspace_root: &Path,
        workspace_id: &str,
        id: &str,
        reason: &str,
        covered_paths: &[String],
    ) -> Result<VerificationEntry, String> {
        let effective_paths: Vec<String> = if covered_paths.is_empty() {
            self.dirty_code_paths(workspace_root, workspace_id)
        } else {
            covered_paths.to_vec()
        };

        let lock = self.ledger_lock_for(workspace_root);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

        let ledger_path = VerificationLedger::ledger_json_path(workspace_root);
        let mut ledger = if ledger_path.is_file() {
            VerificationLedger::load_for_workspace(workspace_root, workspace_id)?
        } else {
            VerificationLedger::new(workspace_id)
        };

        let entry = ledger.record_waived_check(
            workspace_root,
            id,
            format!("[waived] {}", id.trim()),
            &effective_paths,
            reason,
        )?;
        ledger.save_to_json(&ledger_path)?;

        let mut dirty = self
            .inner
            .dirty_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(set) = dirty.get_mut(workspace_id) {
            for p in &entry.covered_paths {
                set.remove(p);
            }
            for p in &effective_paths {
                set.remove(&normalize_rel_path(p));
            }
        }

        Ok(entry)
    }

    pub async fn snapshot_for_command_async(
        &self,
        workspace_root: PathBuf,
        workspace_id: String,
        command: String,
        explicit_paths: Option<Vec<String>>,
        is_explicit_verify: bool,
    ) -> Option<VerificationRunSnapshot> {
        let tracker = self.clone();
        tokio::task::spawn_blocking(move || {
            tracker.snapshot_for_command(
                &workspace_root,
                &workspace_id,
                &command,
                explicit_paths.as_deref(),
                is_explicit_verify,
            )
        })
        .await
        .ok()
        .flatten()
    }

    pub async fn record_run_outcome_async(
        &self,
        snapshot: VerificationRunSnapshot,
        exit_code: Option<i32>,
        output_excerpt: String,
    ) -> Option<VerificationEntry> {
        let tracker = self.clone();
        tokio::task::spawn_blocking(move || {
            tracker.record_run_outcome(&snapshot, exit_code, &output_excerpt)
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_workspace(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "airlock_vledger_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_compute_file_sha256_matches_known_digest_and_errors_when_missing() {
        let ws = make_temp_workspace("sha256");
        let file_path = ws.join("hello.txt");
        fs::write(&file_path, b"hello world").unwrap();

        let digest = compute_file_sha256(&file_path).unwrap();
        assert_eq!(
            digest,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );

        let missing = compute_file_sha256(&ws.join("does-not-exist.txt"));
        assert!(missing.is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_record_verification_pass_fail_and_output_excerpt_truncation() {
        let ws = make_temp_workspace("record_truncate");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/lib.rs"), "pub fn ok() -> bool { true }\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-1");
        let long_output = format!("{}TAIL_MARKER_Ω", "a".repeat(700));
        let entry = ledger
            .record_verification(
                &ws,
                "cargo-test-core",
                "Core unit tests pass",
                "cargo test --lib",
                &[r".\src\lib.rs".to_string(), "src/lib.rs".to_string()],
                Some(0),
                &long_output,
                Some("abc1234".to_string()),
            )
            .unwrap();

        assert_eq!(entry.status, VerificationStatus::Pass);
        assert_eq!(entry.covered_paths, vec!["src/lib.rs".to_string()]);
        assert!(entry.covered_hashes.contains_key("src/lib.rs"));
        assert!(entry.last_output_excerpt.chars().count() <= MAX_OUTPUT_EXCERPT_CHARS);
        assert!(entry.last_output_excerpt.starts_with("..."));
        assert!(entry.last_output_excerpt.ends_with("TAIL_MARKER_Ω"));

        let failed = ledger
            .record_verification(
                &ws,
                "cargo-clippy",
                "Clippy clean",
                "cargo clippy",
                &["src/lib.rs".to_string()],
                Some(101),
                "error: unused variable",
                None,
            )
            .unwrap();
        assert_eq!(failed.status, VerificationStatus::Fail);
        assert_eq!(failed.last_exit_code, Some(101));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_refresh_stale_entries_detects_modified_and_deleted_files() {
        let ws = make_temp_workspace("stale_refresh");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/a.rs"), "pub const A: i32 = 1;\n").unwrap();
        fs::write(ws.join("src/b.rs"), "pub const B: i32 = 2;\n").unwrap();
        fs::write(ws.join("src/c.rs"), "pub const C: i32 = 3;\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-2");
        ledger
            .record_verification(
                &ws,
                "check-a",
                "Module A passes",
                "cargo test a",
                &["src/a.rs".to_string()],
                Some(0),
                "ok",
                None,
            )
            .unwrap();
        ledger
            .record_verification(
                &ws,
                "check-b",
                "Module B passes",
                "cargo test b",
                &["src/b.rs".to_string()],
                Some(0),
                "ok",
                None,
            )
            .unwrap();
        ledger
            .record_verification(
                &ws,
                "check-c",
                "Module C passes",
                "cargo test c",
                &["src/c.rs".to_string()],
                Some(0),
                "ok",
                None,
            )
            .unwrap();

        // No changes yet -> nothing stale
        assert!(ledger.refresh_stale_entries(&ws).is_empty());

        // Modify a.rs and delete b.rs; keep c.rs untouched
        fs::write(ws.join("src/a.rs"), "pub const A: i32 = 42;\n").unwrap();
        fs::remove_file(ws.join("src/b.rs")).unwrap();

        let staled = ledger.refresh_stale_entries(&ws);
        assert_eq!(staled, vec!["check-a".to_string(), "check-b".to_string()]);
        assert_eq!(ledger.get("check-a").unwrap().status, VerificationStatus::Stale);
        assert_eq!(ledger.get("check-b").unwrap().status, VerificationStatus::Stale);
        assert_eq!(ledger.get("check-c").unwrap().status, VerificationStatus::Pass);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_mark_stale_for_paths_marks_only_matching_pass_entries() {
        let ws = make_temp_workspace("mark_stale_paths");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/one.rs"), "fn one() {}\n").unwrap();
        fs::write(ws.join("src/two.rs"), "fn two() {}\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-3");
        ledger
            .record_verification(
                &ws,
                "check-one",
                "One passes",
                "cargo test one",
                &["src/one.rs".to_string()],
                Some(0),
                "ok",
                None,
            )
            .unwrap();
        ledger
            .record_verification(
                &ws,
                "check-two",
                "Two passes",
                "cargo test two",
                &["src/two.rs".to_string()],
                Some(0),
                "ok",
                None,
            )
            .unwrap();

        let staled = ledger.mark_stale_for_paths(&[r".\src\one.rs".to_string()]);
        assert_eq!(staled, vec!["check-one".to_string()]);
        assert_eq!(ledger.get("check-one").unwrap().status, VerificationStatus::Stale);
        assert_eq!(ledger.get("check-two").unwrap().status, VerificationStatus::Pass);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_evidence_gate_soft_warning_vs_strict_blocking_and_waiver() {
        let ws = make_temp_workspace("gate_waiver");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/mod.rs"), "pub fn m() {}\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-4");
        ledger
            .record_verification(
                &ws,
                "unit-tests",
                "Unit tests pass",
                "cargo test",
                &["src/mod.rs".to_string()],
                Some(1),
                "1 failed",
                None,
            )
            .unwrap();

        // Soft gate warns without blocking
        let soft = ledger.evaluate_evidence_gate(false);
        assert!(!soft.is_blocked());
        assert!(matches!(soft, EvidenceGateOutcome::Warn { .. }));
        assert!(soft
            .warning_message()
            .unwrap()
            .contains("[EVIDENCE_WARNING]"));

        // Strict gate blocks
        let strict = ledger.evaluate_evidence_gate(true);
        assert!(strict.is_blocked());
        assert!(matches!(strict, EvidenceGateOutcome::Block { .. }));
        assert_eq!(strict.summary().failed_checks, vec!["unit-tests".to_string()]);

        // Empty waiver reason is rejected
        assert!(ledger.waive_check("unit-tests", "   ").is_err());

        // Valid waiver resolves gate
        let waived = ledger
            .waive_check("unit-tests", "Tracked in CI integration job")
            .unwrap();
        assert_eq!(waived.status, VerificationStatus::Waived);
        assert_eq!(
            waived.waiver_reason.as_deref(),
            Some("Tracked in CI integration job")
        );

        let after_waive = ledger.evaluate_evidence_gate(true);
        assert!(!after_waive.is_blocked());
        assert!(matches!(after_waive, EvidenceGateOutcome::Allow { .. }));
        assert!(after_waive.summary().gate_warning.is_none());
        assert_eq!(
            after_waive.summary().waived_checks,
            vec![(
                "unit-tests".to_string(),
                "Tracked in CI integration job".to_string()
            )]
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_json_export_and_load_roundtrip() {
        let ws = make_temp_workspace("json_roundtrip");
        fs::write(ws.join("README.md"), "# hello\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-5");
        ledger
            .record_verification(
                &ws,
                "doc-check",
                "Docs exist",
                "test -f README.md",
                &["README.md".to_string()],
                Some(0),
                "ok",
                Some("deadbeef".to_string()),
            )
            .unwrap();

        let json_path = VerificationLedger::ledger_json_path(&ws);
        ledger.save_to_json(&json_path).unwrap();
        assert!(json_path.is_file());

        let reloaded = VerificationLedger::load_for_workspace(&ws, "ws-5").unwrap();
        assert_eq!(reloaded.workspace_id, "ws-5");
        assert_eq!(reloaded.entries.len(), 1);
        assert_eq!(
            reloaded.get("doc-check").unwrap().git_head.as_deref(),
            Some("deadbeef")
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_classify_verification_command_and_deterministic_id() {
        assert_eq!(classify_verification_command("cargo test --lib"), Some("test"));
        assert_eq!(
            classify_verification_command("cargo check --manifest-path src-tauri/Cargo.toml"),
            Some("typecheck")
        );
        assert_eq!(
            classify_verification_command("cargo clippy --all-targets -- -D warnings"),
            Some("lint")
        );
        assert_eq!(
            classify_verification_command("CI=1 npm run typecheck"),
            Some("typecheck")
        );
        assert_eq!(
            classify_verification_command("$env:CI=''; npm test"),
            Some("test")
        );
        assert_eq!(
            classify_verification_command(r#"set "CI=" && pnpm run pack:e2e"#),
            Some("test")
        );
        assert_eq!(
            classify_verification_command("npx vitest run src/foo.test.ts"),
            Some("test")
        );
        assert_eq!(
            classify_verification_command("uv run python -m pytest plugins/airlock-notebook"),
            Some("test")
        );
        assert_eq!(
            classify_verification_command("npm run build"),
            Some("build")
        );
        assert_eq!(
            classify_verification_command("npm run ui:audit"),
            Some("audit")
        );

        // Non-verification commands must return None
        assert_eq!(classify_verification_command("echo cargo test"), None);
        assert_eq!(classify_verification_command("git status -s"), None);
        assert_eq!(classify_verification_command("rg -n verification_ledger src-tauri"), None);
        assert_eq!(classify_verification_command("dir"), None);

        // Deterministic IDs normalize whitespace & case, and hash long commands stably
        assert_eq!(
            deterministic_check_id("  Cargo   Test  --lib "),
            deterministic_check_id("cargo test --lib")
        );
        assert_eq!(deterministic_check_id("cargo test --lib"), "cmd:cargo-test-lib");

        let long_a = "cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast -- verification_ledger";
        let long_b = "  CARGO   test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast -- verification_ledger  ";
        let long_c = "cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features semantic-ast -- other_test";
        let id_a = deterministic_check_id(long_a);
        let id_b = deterministic_check_id(long_b);
        let id_c = deterministic_check_id(long_c);
        assert_eq!(id_a, id_b);
        assert_ne!(id_a, id_c);
        assert!(id_a.starts_with("cmd:"));
        assert!(id_a.len() <= 51);
    }

    #[test]
    fn test_tracker_passive_stale_and_anti_toctou() {
        let ws = make_temp_workspace("tracker_anti_toctou");
        fs::create_dir_all(ws.join("src")).unwrap();
        let file_a = ws.join("src/a.rs");
        fs::write(&file_a, "pub fn a() -> i32 { 1 }\n").unwrap();

        let tracker = VerificationTracker::default();
        let ws_id = "ws-tracker";
        let ledger_path = VerificationLedger::ledger_json_path(&ws);

        // 1. Mutating files before any ledger exists must NOT create .airlock/verification-ledger.json
        tracker.record_mutated_paths(&ws, ws_id, &["src/a.rs".to_string()]);
        assert!(!ledger_path.exists());

        // 2. Non-verification commands do not produce a snapshot when not explicit
        assert!(tracker
            .snapshot_for_command(&ws, ws_id, "git status -s", None, false)
            .is_none());

        // 3. Classified verification command captures dirty paths at t=0 and records Pass at t=1
        let snap1 = tracker
            .snapshot_for_command(&ws, ws_id, "cargo test --lib", None, false)
            .expect("cargo test should snapshot");
        assert_eq!(snap1.covered_paths, vec!["src/a.rs".to_string()]);
        let recorded1 = tracker
            .record_run_outcome(&snap1, Some(0), "test result: ok")
            .expect("should record ledger");
        assert_eq!(recorded1.status, VerificationStatus::Pass);
        assert!(ledger_path.is_file());

        // 4. Subsequent mutation flips Pass -> Stale on disk
        fs::write(&file_a, "pub fn a() -> i32 { 2 }\n").unwrap();
        tracker.record_mutated_paths(&ws, ws_id, &["src/a.rs".to_string()]);
        let after_edit = VerificationLedger::load_for_workspace(&ws, ws_id).unwrap();
        assert_eq!(
            after_edit.get(&snap1.check_id).unwrap().status,
            VerificationStatus::Stale
        );

        // 5. Anti-TOCTOU: if file changes between t=0 snapshot and t=1 outcome, record Stale even on exit 0
        let snap2 = tracker
            .snapshot_for_command(&ws, ws_id, "cargo test --lib", None, false)
            .expect("re-run should snapshot");
        fs::write(&file_a, "pub fn a() -> i32 { 3 }\n").unwrap();
        let recorded_toctou = tracker
            .record_run_outcome(&snap2, Some(0), "test result: ok")
            .expect("should record outcome");
        assert_eq!(recorded_toctou.status, VerificationStatus::Stale);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_is_verifiable_code_path_and_coverage_evidence_gate() {
        assert!(is_verifiable_code_path("src-tauri/src/main.rs"));
        assert!(is_verifiable_code_path("src/views/codeair.ts"));
        assert!(is_verifiable_code_path("Cargo.toml"));
        assert!(is_verifiable_code_path(".github/workflows/ci.yml"));
        assert!(!is_verifiable_code_path("README.md"));
        assert!(!is_verifiable_code_path(".gemini/Blueprints/31.md"));
        assert!(!is_verifiable_code_path("assets/logo.png"));
        assert!(!is_verifiable_code_path(".airlock/verification-ledger.json"));
        assert!(!is_verifiable_code_path("src-tauri/target/debug/app.exe"));

        let ws = make_temp_workspace("coverage_gate");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/core.rs"), "pub fn run() -> i32 { 1 }\n").unwrap();
        fs::write(ws.join("README.md"), "# docs\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-cov");

        // Docs-only dirty paths do not block even when require_coverage = true
        let docs_only = ledger.evaluate_evidence_gate_for_paths(
            true,
            &["README.md".to_string()],
            true,
        );
        assert!(!docs_only.is_blocked());

        // Empty ledger + dirty code path blocks when require_coverage = true
        let missing_block = ledger.evaluate_evidence_gate_for_paths(
            true,
            &["src/core.rs".to_string()],
            true,
        );
        assert!(missing_block.is_blocked());
        assert!(missing_block
            .warning_message()
            .unwrap()
            .contains("missing evidence for: src/core.rs"));

        // Waiving via record_waived_check covers src/core.rs and unblocks the gate
        let waived = ledger
            .record_waived_check(
                &ws,
                "ci-deferred",
                "Deferred to GitHub Actions CI",
                &["src/core.rs".to_string()],
                "Rust suite deferred to CI",
            )
            .unwrap();
        assert_eq!(waived.status, VerificationStatus::Waived);
        assert_eq!(waived.covered_paths, vec!["src/core.rs".to_string()]);

        let after_waive = ledger.evaluate_evidence_gate_for_paths(
            true,
            &["src/core.rs".to_string()],
            true,
        );
        assert!(!after_waive.is_blocked());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_compound_command_id_uses_verification_segment() {
        assert_eq!(
            deterministic_check_id("git branch -a && npm run test"),
            deterministic_check_id("npm run test")
        );
        assert_eq!(
            deterministic_check_id("git branch -a && npm run test"),
            "cmd:npm-run-test"
        );
        assert_eq!(
            deterministic_check_id("cargo test --lib | tail -n 20"),
            "cmd:cargo-test-lib"
        );
    }

    #[test]
    fn test_prune_expires_old_failed_and_keeps_active_current_fail() {
        let ws = make_temp_workspace("prune_ttl");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/a.rs"), "pub fn a() {}\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-prune");
        let now = chrono::Utc::now();

        let old_fail = ledger
            .record_verification(
                &ws,
                "cmd:old-fail",
                "[test] old fail",
                "npm test",
                &["src/a.rs".to_string()],
                Some(1),
                "boom",
                Some("old123".to_string()),
            )
            .unwrap();
        assert_eq!(old_fail.status, VerificationStatus::Fail);
        ledger.entries.get_mut("cmd:old-fail").unwrap().verified_at =
            (now - chrono::Duration::days(10)).to_rfc3339();

        ledger
            .record_verification(
                &ws,
                "cmd:active-fail",
                "[test] active fail",
                "cargo test",
                &["src/a.rs".to_string()],
                Some(1),
                "still failing",
                Some("cur456".to_string()),
            )
            .unwrap();

        let report = ledger.prune_with_context(&ws, Some("cur456"), Some("main"), now);
        assert!(report.expired_ids.contains(&"cmd:old-fail".to_string()));
        assert!(!ledger.entries.contains_key("cmd:old-fail"));
        assert!(ledger.entries.contains_key("cmd:active-fail"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_prune_supersedes_older_fail_on_newer_pass_same_kind() {
        let ws = make_temp_workspace("prune_supersede");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/lib.rs"), "pub fn ok() {}\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-sup");
        let now = chrono::Utc::now();

        ledger
            .record_verification(
                &ws,
                "cmd:old-test-fail",
                "[test] old",
                "cargo test --lib",
                &["src/lib.rs".to_string()],
                Some(1),
                "failed",
                Some("old111".to_string()),
            )
            .unwrap();
        ledger.entries.get_mut("cmd:old-test-fail").unwrap().verified_at =
            (now - chrono::Duration::hours(2)).to_rfc3339();

        ledger
            .record_verification(
                &ws,
                "cmd:new-test-pass",
                "[test] new",
                "cargo test",
                &["src/lib.rs".to_string()],
                Some(0),
                "ok",
                Some("cur222".to_string()),
            )
            .unwrap();

        let report = ledger.prune_with_context(&ws, Some("cur222"), Some("main"), now);
        assert!(report.superseded_ids.contains(&"cmd:old-test-fail".to_string()));
        assert!(!ledger.entries.contains_key("cmd:old-test-fail"));
        assert!(ledger.entries.contains_key("cmd:new-test-pass"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_prune_respects_max_entries_and_preserves_active_fail() {
        let ws = make_temp_workspace("prune_cap");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/m.rs"), "pub fn m() {}\n").unwrap();

        let mut ledger = VerificationLedger::new("ws-cap");
        let now = chrono::Utc::now();
        for i in 0..(MAX_LEDGER_ENTRIES + 10) {
            let id = format!("cmd:pass-{i:03}");
            ledger
                .record_verification(
                    &ws,
                    &id,
                    "[test] pass",
                    "cargo test",
                    &["src/m.rs".to_string()],
                    Some(0),
                    "ok",
                    Some("old000".to_string()),
                )
                .unwrap();
        }
        ledger
            .record_verification(
                &ws,
                "cmd:active-fail",
                "[test] active",
                "cargo test",
                &["src/m.rs".to_string()],
                Some(1),
                "fail",
                Some("cur999".to_string()),
            )
            .unwrap();

        let report = ledger.prune_with_context(&ws, Some("cur999"), Some("main"), now);
        assert!(!report.evicted_ids.is_empty());
        assert!(ledger.entries.len() <= MAX_LEDGER_ENTRIES);
        assert!(ledger.entries.contains_key("cmd:active-fail"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_legacy_ledger_json_deserializes_with_defaults() {
        let raw = r#"{
            "id": "cmd:legacy-test",
            "workspace_id": "ws-1",
            "claim": "[test] cargo test",
            "command": "cargo test",
            "covered_paths": [],
            "covered_hashes": {},
            "last_exit_code": 0,
            "last_output_excerpt": "ok",
            "status": "pass",
            "verified_at": "2026-12-01T00:00:00Z"
        }"#;
        let parsed: VerificationEntry = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.source, VerificationSource::Local);
        assert_eq!(parsed.kind, None);
        assert_eq!(parsed.ci_run_id, None);
    }
}
