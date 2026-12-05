use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_OUTPUT_EXCERPT_CHARS: usize = 512;
pub const LEDGER_RELATIVE_PATH: &str = ".airlock/verification-ledger.json";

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

        let tmp_path = path.with_extension("json.tmp");
        fs::write(&tmp_path, &json).map_err(|e| {
            format!(
                "Failed to write temporary verification ledger '{}': {e}",
                tmp_path.display()
            )
        })?;

        if fs::rename(&tmp_path, path).is_err() {
            let _ = fs::remove_file(&tmp_path);
            fs::write(path, &json).map_err(|e| {
                format!(
                    "Failed to write verification ledger '{}': {e}",
                    path.display()
                )
            })?;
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

        let entry = VerificationEntry {
            id: id.clone(),
            workspace_id: self.workspace_id.clone(),
            claim: claim.into().trim().to_string(),
            command: command.into().trim().to_string(),
            covered_paths: normalized_paths,
            covered_hashes,
            last_exit_code: exit_code,
            last_output_excerpt: truncate_output_excerpt(output_excerpt, MAX_OUTPUT_EXCERPT_CHARS),
            status,
            waiver_reason: None,
            verified_at: chrono::Utc::now().to_rfc3339(),
            git_head,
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
        let summary = self.summarize();
        if !summary.has_issues() {
            return EvidenceGateOutcome::Allow { summary };
        }
        let message = summary.gate_warning.clone().unwrap_or_else(|| {
            "[EVIDENCE_WARNING] Unverified checks detected in verification ledger.".to_string()
        });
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
}
