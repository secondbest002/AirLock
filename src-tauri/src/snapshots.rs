use crate::state::AuditEntry;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const PORTABLE_FLAG_FILE: &str = "portable.flag";
pub const PORTABLE_DATA_DIR_NAME: &str = "airlock-data";
pub const DATA_DIR_ENV_VAR: &str = "AIRLOCK_DATA_DIR";

/// Resolves the Airlock data directory and whether portable/custom-dir mode is active.
///
/// Precedence:
/// 1. `AIRLOCK_DATA_DIR` environment variable (non-empty)
/// 2. `<exe_dir>/airlock-data` when `--portable` is passed, `<exe_dir>/portable.flag` exists,
///    or `<exe_dir>/airlock-data` directory already exists
/// 3. `~/.smart-tauri-hub` (default installed mode)
pub fn resolve_data_dir_with(
    env_override: Option<&str>,
    exe_dir: Option<&Path>,
    force_portable: bool,
    home_dir: Option<&Path>,
) -> (PathBuf, bool) {
    if let Some(custom) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return (PathBuf::from(custom), true);
    }

    if let Some(dir) = exe_dir {
        let portable_dir = dir.join(PORTABLE_DATA_DIR_NAME);
        if force_portable || dir.join(PORTABLE_FLAG_FILE).is_file() || portable_dir.is_dir() {
            return (portable_dir, true);
        }
    }

    let base = home_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    (base.join(".smart-tauri-hub"), false)
}

fn resolve_runtime_data_dir() -> (PathBuf, bool) {
    let env_override = std::env::var(DATA_DIR_ENV_VAR).ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let force_portable = std::env::args().any(|a| a == "--portable");
    let home_dir = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    resolve_data_dir_with(
        env_override.as_deref(),
        exe_dir.as_deref(),
        force_portable,
        home_dir.as_deref(),
    )
}

pub fn default_data_dir() -> PathBuf {
    resolve_runtime_data_dir().0
}

pub fn is_portable_mode() -> bool {
    resolve_runtime_data_dir().1
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RestorePoint {
    pub id: String,
    pub name: String,
    pub workspace_id: String,
    pub workspace_alias: String,
    pub workspace_root: String,
    pub created_at: String,
    #[serde(default)]
    pub audit_watermark_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotStore {
    pub snapshots_dir: Option<PathBuf>,
    pub audit_file: Option<PathBuf>,
    pub restore_points_file: Option<PathBuf>,
}

impl SnapshotStore {
    pub fn new_none() -> Self {
        Self {
            snapshots_dir: None,
            audit_file: None,
            restore_points_file: None,
        }
    }

    pub fn new_persistent(data_dir: PathBuf) -> Self {
        Self {
            snapshots_dir: Some(data_dir.join("snapshots")),
            audit_file: Some(data_dir.join("audit_history.json")),
            restore_points_file: Some(data_dir.join("restore_points.json")),
        }
    }

    pub fn is_persistent(&self) -> bool {
        self.snapshots_dir.is_some()
    }

    pub fn save_blob(&self, content: &str) -> Option<String> {
        let dir = self.snapshots_dir.as_ref()?;
        if std::fs::create_dir_all(dir).is_err() {
            return None;
        }
        let digest = Sha256::digest(content.as_bytes());
        let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let blob_path = dir.join(format!("{hash}.blob"));
        if !blob_path.exists() {
            let pid = std::process::id();
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp_path = dir.join(format!("{hash}.{pid}.{nonce}.blob.tmp"));
            if std::fs::write(&tmp_path, content).is_err() {
                return None;
            }
            if std::fs::rename(&tmp_path, &blob_path).is_err() {
                let _ = std::fs::remove_file(&tmp_path);
                if !blob_path.exists() {
                    return None;
                }
            }
        }
        Some(hash)
    }

    pub fn load_blob(&self, hash: &str) -> Option<String> {
        let dir = self.snapshots_dir.as_ref()?;
        let clean_hash = hash.trim();
        if clean_hash.is_empty() || !clean_hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        std::fs::read_to_string(dir.join(format!("{clean_hash}.blob"))).ok()
    }

    pub fn save_audit_entries(&self, entries: &[AuditEntry]) {
        let Some(path) = &self.audit_file else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let start = entries.len().saturating_sub(200);
        let slice = &entries[start..];
        let Ok(json_str) = serde_json::to_string_pretty(slice) else {
            return;
        };
        let pid = std::process::id();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = path.with_extension(format!("json.{pid}.{nonce}.tmp"));
        if std::fs::write(&tmp_path, &json_str).is_ok()
            && std::fs::rename(&tmp_path, path).is_err()
        {
            let _ = std::fs::remove_file(&tmp_path);
        }
    }

    pub fn load_audit_entries(&self) -> Vec<AuditEntry> {
        let Some(path) = &self.audit_file else {
            return Vec::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<AuditEntry>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_restore_points(&self, points: &[RestorePoint]) {
        let Some(path) = &self.restore_points_file else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let start = points.len().saturating_sub(50);
        let slice = &points[start..];
        let Ok(json_str) = serde_json::to_string_pretty(slice) else {
            return;
        };
        let pid = std::process::id();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = path.with_extension(format!("json.{pid}.{nonce}.tmp"));
        if std::fs::write(&tmp_path, &json_str).is_ok()
            && std::fs::rename(&tmp_path, path).is_err()
        {
            let _ = std::fs::remove_file(&tmp_path);
        }
    }

    pub fn load_restore_points(&self) -> Vec<RestorePoint> {
        let Some(path) = &self.restore_points_file else {
            return Vec::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<RestorePoint>>(&raw).ok())
            .unwrap_or_default()
    }
}

/// Metadata for a transactional Shadow-Git workspace checkpoint (Blueprint 29 Tier 2.2).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShadowCheckpoint {
    pub id: String,
    pub tree_sha: String,
    pub label: String,
    pub created_at: String,
}

/// Isolated bare Shadow-Git store located under `<data_dir>/shadow-git/<workspace_id>.git`.
///
/// Captures fast `write-tree` + `commit-tree` workspace checkpoints without ever touching
/// the user's real `.git/` directory, staging index, or commit history.
#[derive(Debug, Clone)]
pub struct ShadowGitStore {
    pub shadow_git_dir: PathBuf,
    pub work_tree: PathBuf,
}

impl ShadowGitStore {
    pub fn for_workspace(data_dir: &Path, workspace_id: &str, work_tree: PathBuf) -> Self {
        let safe_id: String = workspace_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let slug = if safe_id.is_empty() {
            "default".to_string()
        } else {
            safe_id
        };
        Self {
            shadow_git_dir: data_dir.join("shadow-git").join(format!("{slug}.git")),
            work_tree,
        }
    }

    fn git_cmd(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new("git");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let git_dir_str = crate::workspace::clean_path_string(&self.shadow_git_dir);
        let work_tree_str = crate::workspace::clean_path_string(&self.work_tree);
        let index_str = crate::workspace::clean_path_string(&self.shadow_git_dir.join("index"));
        // Enforce byte-exact line endings on Windows/macOS/Linux during shadow checkpoint & rollback
        cmd.args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"])
            .env("GIT_DIR", git_dir_str)
            .env("GIT_WORK_TREE", work_tree_str)
            .env("GIT_INDEX_FILE", index_str)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("GIT_AUTHOR_NAME", "AirLock Shadow")
            .env("GIT_AUTHOR_EMAIL", "shadow@airlock.local")
            .env("GIT_COMMITTER_NAME", "AirLock Shadow")
            .env("GIT_COMMITTER_EMAIL", "shadow@airlock.local");
        cmd
    }

    fn run_git(&self, args: &[&str]) -> Result<String, String> {
        let out = self
            .git_cmd()
            .args(args)
            .output()
            .map_err(|e| format!("Gagal menjalankan git untuk ShadowGitStore: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!("Shadow-Git gagal (`git {}`): {detail}", args.join(" ")));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub fn init_if_needed(&self) -> Result<(), String> {
        if !self.shadow_git_dir.join("HEAD").exists() {
            if let Some(parent) = self.shadow_git_dir.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Gagal membuat folder shadow-git: {e}"))?;
            }
            let dir_str = crate::workspace::clean_path_string(&self.shadow_git_dir);
            let mut init_cmd = std::process::Command::new("git");
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                init_cmd.creation_flags(0x08000000);
            }
            let out = init_cmd
                .args(["init", "--bare", &dir_str])
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map_err(|e| format!("Gagal init shadow-git bare repo: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "git init --bare gagal: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        let exclude_path = self.shadow_git_dir.join("info").join("exclude");
        if let Some(parent) = exclude_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let exclude_rules = "\
.git/
.airlock/
target/
node_modules/
dist/
build/
.next/
__pycache__/
.env
.env.*
.venv/
";
        let _ = std::fs::write(&exclude_path, exclude_rules);
        Ok(())
    }

    pub fn capture_checkpoint(&self, label: &str) -> Result<ShadowCheckpoint, String> {
        self.init_if_needed()?;
        self.run_git(&["add", "-A"])?;
        let tree_sha = self.run_git(&["write-tree"])?.trim().to_string();
        if tree_sha.is_empty() {
            return Err("Shadow-Git write-tree menghasilkan SHA kosong.".to_string());
        }

        let parent_opt = self
            .run_git(&["rev-parse", "--verify", "refs/heads/shadow"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let clean_label = if label.trim().is_empty() {
            "shadow checkpoint"
        } else {
            label.trim()
        };

        let commit_sha = if let Some(parent) = parent_opt.as_deref() {
            self.run_git(&["commit-tree", &tree_sha, "-p", parent, "-m", clean_label])?
                .trim()
                .to_string()
        } else {
            self.run_git(&["commit-tree", &tree_sha, "-m", clean_label])?
                .trim()
                .to_string()
        };

        self.run_git(&["update-ref", "refs/heads/shadow", &commit_sha])?;
        let created_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        Ok(ShadowCheckpoint {
            id: commit_sha,
            tree_sha,
            label: clean_label.to_string(),
            created_at,
        })
    }

    pub fn list_checkpoints(&self, limit: usize) -> Result<Vec<ShadowCheckpoint>, String> {
        if !self.shadow_git_dir.join("HEAD").exists() {
            return Ok(Vec::new());
        }
        if self
            .run_git(&["rev-parse", "--verify", "refs/heads/shadow"])
            .is_err()
        {
            return Ok(Vec::new());
        }
        let max_n = limit.clamp(1, 50).to_string();
        let raw = self.run_git(&[
            "log",
            "--format=%H|%T|%ci|%s",
            "-n",
            &max_n,
            "refs/heads/shadow",
        ])?;
        let mut items = Vec::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.splitn(4, '|').collect();
            if parts.len() == 4 {
                items.push(ShadowCheckpoint {
                    id: parts[0].to_string(),
                    tree_sha: parts[1].to_string(),
                    created_at: parts[2].to_string(),
                    label: parts[3].to_string(),
                });
            }
        }
        Ok(items)
    }

    pub fn diff_checkpoint(&self, target: Option<&str>) -> Result<String, String> {
        self.init_if_needed()?;
        let ref_spec = target
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("refs/heads/shadow");
        if !ref_spec
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~' | '^'))
        {
            return Err("Target checkpoint Shadow-Git mengandung karakter tidak valid.".to_string());
        }
        let resolved = self
            .run_git(&["rev-parse", "--verify", &format!("{ref_spec}^{{commit}}")])?
            .trim()
            .to_string();
        // Refresh shadow index to include untracked files in diff
        self.run_git(&["add", "-A"])?;
        let stat = self.run_git(&["diff", "--cached", "--stat", &resolved])?;
        let patch = self.run_git(&["diff", "--cached", "--unified=2", &resolved])?;
        if stat.trim().is_empty() && patch.trim().is_empty() {
            return Ok(format!("Tidak ada perubahan sejak shadow checkpoint {resolved}."));
        }
        let mut lines: Vec<&str> = patch.lines().collect();
        let truncated = lines.len() > 120;
        if truncated {
            lines.truncate(120);
        }
        let mut out = format!(
            "SHADOW_DIFF vs {}\n{}\n{}",
            &resolved[..resolved.len().min(12)],
            stat.trim(),
            lines.join("\n")
        );
        if truncated {
            out.push_str("\n... [diff dipotong pada 120 baris]");
        }
        Ok(out)
    }

    pub fn rollback_checkpoint(&self, target: &str) -> Result<String, String> {
        self.init_if_needed()?;
        let clean = target.trim();
        if clean.is_empty()
            || !clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~' | '^'))
        {
            return Err("Parameter 'target' (shadow checkpoint SHA) wajib diisi dan valid.".to_string());
        }
        let resolved = self
            .run_git(&["rev-parse", "--verify", &format!("{clean}^{{commit}}")])?
            .trim()
            .to_string();

        // Restore all tracked files to exact checkpoint tree, then clean untracked shell artifacts
        // while strictly preserving real .git/, .airlock/, target/, node_modules/, env files, venv, and build outputs.
        self.run_git(&["read-tree", "--reset", "-u", &resolved])?;
        let cleaned = self.run_git(&[
            "clean",
            "-fd",
            "-e",
            ".git",
            "-e",
            ".airlock",
            "-e",
            "target",
            "-e",
            "node_modules",
            "-e",
            "dist",
            "-e",
            "build",
            "-e",
            ".next",
            "-e",
            "__pycache__",
            "-e",
            ".env",
            "-e",
            ".env.*",
            "-e",
            ".venv",
        ])?;
        Ok(format!(
            "SHADOW_ROLLBACK_OK: {}\n{}",
            &resolved[..resolved.len().min(12)],
            if cleaned.trim().is_empty() {
                "Workspace dikembalikan ke state checkpoint (0 file untracked dihapus)."
            } else {
                cleaned.trim()
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_snapshot_store_blob_and_audit_roundtrip() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_snapshot_store_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let store = SnapshotStore::new_persistent(temp_dir.clone());
        let original = "fn main() {\n    println!(\"hello\");\n}\n";
        let hash = store.save_blob(original).expect("blob hash should be saved");
        assert_eq!(store.load_blob(&hash).as_deref(), Some(original));

        let entry = AuditEntry {
            id: "aud-test-1".to_string(),
            timestamp: "10:00:00".to_string(),
            source: "WebMCP".to_string(),
            tool_name: "surgical_edit".to_string(),
            target_path: Some("src/main.rs".to_string()),
            summary: "Updated main".to_string(),
            diff_text: Some("-a\n+b\n".to_string()),
            can_revert: true,
            reverted: false,
            tokens_saved: 150,
            original_content: None,
            original_blob_hash: Some(hash.clone()),
            file_existed_before: true,
            post_edit_hash: Some("deadbeef".to_string()),
            group_id: Some("turn-1".to_string()),
            move_from_path: None,
            workspace_id: None,
            workspace_alias: None,
            workspace_root: None,
            pack_id: None,
        };

        store.save_audit_entries(&[entry]);
        let loaded = store.load_audit_entries();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "aud-test-1");
        assert_eq!(loaded[0].original_blob_hash.as_deref(), Some(hash.as_str()));
        assert_eq!(loaded[0].post_edit_hash.as_deref(), Some("deadbeef"));
        assert_eq!(loaded[0].group_id.as_deref(), Some("turn-1"));
        assert!(loaded[0].file_existed_before);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_resolve_data_dir_portable_modes() {
        let temp_root = std::env::temp_dir().join("smart_mcp_portable_resolve_test");
        let _ = fs::remove_dir_all(&temp_root);
        let exe_dir = temp_root.join("app");
        let home_dir = temp_root.join("home");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&home_dir).unwrap();

        // 1. Default installed mode -> home/.smart-tauri-hub
        let (path, portable) = resolve_data_dir_with(None, Some(&exe_dir), false, Some(&home_dir));
        assert_eq!(path, home_dir.join(".smart-tauri-hub"));
        assert!(!portable);

        // 2. CLI --portable flag -> exe_dir/airlock-data
        let (path, portable) = resolve_data_dir_with(None, Some(&exe_dir), true, Some(&home_dir));
        assert_eq!(path, exe_dir.join(PORTABLE_DATA_DIR_NAME));
        assert!(portable);

        // 3. portable.flag marker file -> exe_dir/airlock-data
        fs::write(exe_dir.join(PORTABLE_FLAG_FILE), "").unwrap();
        let (path, portable) = resolve_data_dir_with(None, Some(&exe_dir), false, Some(&home_dir));
        assert_eq!(path, exe_dir.join(PORTABLE_DATA_DIR_NAME));
        assert!(portable);
        let _ = fs::remove_file(exe_dir.join(PORTABLE_FLAG_FILE));

        // 4. Existing airlock-data directory -> exe_dir/airlock-data
        fs::create_dir_all(exe_dir.join(PORTABLE_DATA_DIR_NAME)).unwrap();
        let (path, portable) = resolve_data_dir_with(None, Some(&exe_dir), false, Some(&home_dir));
        assert_eq!(path, exe_dir.join(PORTABLE_DATA_DIR_NAME));
        assert!(portable);

        // 5. AIRLOCK_DATA_DIR env override takes highest precedence
        let custom_dir = temp_root.join("custom-data");
        let custom_str = custom_dir.to_string_lossy().to_string();
        let (path, portable) =
            resolve_data_dir_with(Some(&custom_str), Some(&exe_dir), false, Some(&home_dir));
        assert_eq!(path, custom_dir);
        assert!(portable);

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn test_shadow_git_checkpoint_diff_and_rollback() {
        let temp_root = std::env::temp_dir().join("smart_mcp_shadow_git_test");
        let _ = fs::remove_dir_all(&temp_root);
        let data_dir = temp_root.join("data");
        let ws_dir = temp_root.join("workspace");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();

        fs::write(ws_dir.join("hello.txt"), "v1\n").unwrap();
        let store = ShadowGitStore::for_workspace(&data_dir, "ws-test", ws_dir.clone());
        let cp = store.capture_checkpoint("before shell mutation").unwrap();
        assert!(!cp.id.is_empty());
        assert!(!cp.tree_sha.is_empty());

        let list = store.list_checkpoints(10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, cp.id);

        // Mutate existing file and create an untracked file (simulating shell side-effects)
        fs::write(ws_dir.join("hello.txt"), "v2-broken\n").unwrap();
        fs::write(ws_dir.join("generated.tmp"), "junk\n").unwrap();

        let diff = store.diff_checkpoint(Some(&cp.id)).unwrap();
        assert!(diff.contains("hello.txt"));
        assert!(diff.contains("generated.tmp"));

        // Rollback must restore hello.txt AND remove generated.tmp without touching real .git
        let rb = store.rollback_checkpoint(&cp.id).unwrap();
        assert!(rb.contains("SHADOW_ROLLBACK_OK"));
        assert_eq!(fs::read_to_string(ws_dir.join("hello.txt")).unwrap(), "v1\n");
        assert!(!ws_dir.join("generated.tmp").exists());

        let _ = fs::remove_dir_all(&temp_root);
    }
}
