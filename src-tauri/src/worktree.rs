use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeHandle {
    pub run_id: String,
    pub base_repo_root: PathBuf,
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_head: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeDiffSummary {
    pub run_id: String,
    pub branch_name: String,
    pub worktree_path: String,
    pub diff_text: String,
    pub has_changes: bool,
}

fn git_cmd(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

fn run_git_capture(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = git_cmd(cwd)
        .args(args)
        .output()
        .map_err(|e| format!("Gagal menjalankan git {:?}: {e}", args))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("git {:?} gagal: {detail}", args));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn sanitize_run_id(run_id: &str) -> Result<String, String> {
    let trimmed = run_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "run_id '{trimmed}' tidak valid untuk isolasi Git Worktree."
        ));
    }
    Ok(trimmed.to_string())
}

fn ensure_worktree_excluded(base_repo_root: &Path) {
    let Ok(git_dir_raw) = run_git_capture(base_repo_root, &["rev-parse", "--git-common-dir"]) else {
        return;
    };
    let git_dir_trimmed = git_dir_raw.trim();
    if git_dir_trimmed.is_empty() {
        return;
    }
    let git_dir = if Path::new(git_dir_trimmed).is_absolute() {
        PathBuf::from(git_dir_trimmed)
    } else {
        base_repo_root.join(git_dir_trimmed)
    };
    let exclude_path = git_dir.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    if !existing
        .lines()
        .any(|l| l.trim() == ".airlock/worktrees/" || l.trim() == ".airlock/worktrees")
    {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(".airlock/worktrees/\n");
        let _ = std::fs::write(&exclude_path, updated);
    }
}

pub fn create_worktree(base_repo_root: &Path, run_id: &str) -> Result<WorktreeHandle, String> {
    let clean_id = sanitize_run_id(run_id)?;
    let inside = run_git_capture(base_repo_root, &["rev-parse", "--is-inside-work-tree"])?;
    if inside.trim() != "true" {
        return Err("Workspace bukan repositori Git yang valid untuk isolasi worktree.".to_string());
    }
    let base_head = run_git_capture(base_repo_root, &["rev-parse", "HEAD"])?
        .trim()
        .to_string();
    if base_head.is_empty() {
        return Err(
            "Repositori belum memiliki commit (HEAD kosong); isolasi worktree dibatalkan."
                .to_string(),
        );
    }

    ensure_worktree_excluded(base_repo_root);

    let worktrees_parent = base_repo_root.join(".airlock").join("worktrees");
    std::fs::create_dir_all(&worktrees_parent)
        .map_err(|e| format!("Gagal membuat folder .airlock/worktrees: {e}"))?;
    let worktree_path = worktrees_parent.join(&clean_id);
    if worktree_path.exists() {
        return Err(format!(
            "Direktori worktree '{}' sudah ada.",
            worktree_path.display()
        ));
    }

    let branch_name = format!("airlock/run-{clean_id}");
    let wt_str = worktree_path.to_string_lossy().to_string();
    run_git_capture(
        base_repo_root,
        &["worktree", "add", "-b", &branch_name, &wt_str, "HEAD"],
    )?;

    // Best-effort sync of explicitly listed gitignored files from .worktreeinclude
    let _ = sync_worktree_includes(base_repo_root, &worktree_path);

    Ok(WorktreeHandle {
        run_id: clean_id,
        base_repo_root: base_repo_root.to_path_buf(),
        worktree_path,
        branch_name,
        base_head,
    })
}

pub fn get_worktree_diff(handle: &WorktreeHandle) -> Result<WorktreeDiffSummary, String> {
    if !handle.worktree_path.exists() {
        return Err(format!(
            "Worktree '{}' tidak ditemukan di disk.",
            handle.worktree_path.display()
        ));
    }
    // Stage untracked files with intent-to-add (-N) so `git diff <base_head>` captures new files cleanly
    let _ = run_git_capture(&handle.worktree_path, &["add", "-N", "."]);
    let diff_text = run_git_capture(&handle.worktree_path, &["diff", &handle.base_head])?;
    let has_changes = !diff_text.trim().is_empty();
    Ok(WorktreeDiffSummary {
        run_id: handle.run_id.clone(),
        branch_name: handle.branch_name.clone(),
        worktree_path: handle.worktree_path.display().to_string(),
        diff_text,
        has_changes,
    })
}

fn run_git_apply_stdin(cwd: &Path, check_only: bool, patch: &str) -> Result<(), String> {
    let mut cmd = git_cmd(cwd);
    cmd.arg("apply");
    if check_only {
        cmd.arg("--check");
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan git apply: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|e| format!("Gagal menulis patch ke stdin git apply: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Gagal menunggu git apply: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "git apply{} gagal (konflik patch): {stderr}",
            if check_only { " --check" } else { "" }
        ));
    }
    Ok(())
}

pub fn discard_worktree(handle: &WorktreeHandle) -> Result<String, String> {
    let wt_str = handle.worktree_path.to_string_lossy().to_string();
    if handle.worktree_path.exists() {
        let _ = run_git_capture(
            &handle.base_repo_root,
            &["worktree", "remove", "--force", &wt_str],
        );
        if handle.worktree_path.exists() {
            let _ = std::fs::remove_dir_all(&handle.worktree_path);
        }
    }
    let _ = run_git_capture(&handle.base_repo_root, &["worktree", "prune"]);
    let _ = run_git_capture(
        &handle.base_repo_root,
        &["branch", "-D", &handle.branch_name],
    );
    Ok(format!(
        "Worktree '{}' (branch '{}') dibersihkan.",
        handle.run_id, handle.branch_name
    ))
}

pub fn merge_worktree_as_patch(handle: &WorktreeHandle) -> Result<String, String> {
    let summary = get_worktree_diff(handle)?;
    if !summary.has_changes {
        let _ = discard_worktree(handle);
        return Ok(format!(
            "Worktree '{}' tidak memiliki perubahan; worktree dibersihkan.",
            handle.run_id
        ));
    }

    // Atomic pre-flight check before touching base_repo_root working tree
    run_git_apply_stdin(&handle.base_repo_root, true, &summary.diff_text)?;
    run_git_apply_stdin(&handle.base_repo_root, false, &summary.diff_text)?;
    let _ = discard_worktree(handle);

    Ok(format!(
        "Perubahan dari worktree '{}' berhasil digabungkan secara atomik ke workspace utama.",
        handle.run_id
    ))
}

pub fn prune_orphan_worktrees(base_repo_root: &Path, active_run_ids: &HashSet<String>) -> usize {
    let worktrees_parent = base_repo_root.join(".airlock").join("worktrees");
    let Ok(entries) = std::fs::read_dir(&worktrees_parent) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if path.join(".airlock-manual").exists() {
            continue;
        }
        let is_active = if cfg!(target_os = "windows") {
            let lower = name.to_ascii_lowercase();
            active_run_ids
                .iter()
                .any(|id| id.to_ascii_lowercase() == lower)
        } else {
            active_run_ids.contains(&name)
        };
        if is_active {
            continue;
        }
        let wt_str = path.to_string_lossy().to_string();
        let _ = run_git_capture(
            base_repo_root,
            &["worktree", "remove", "--force", &wt_str],
        );
        if path.exists() {
            let _ = std::fs::remove_dir_all(&path);
        }
        let branch = format!("airlock/run-{name}");
        let _ = run_git_capture(base_repo_root, &["branch", "-D", &branch]);
        removed += 1;
    }
    if removed > 0 {
        let _ = run_git_capture(base_repo_root, &["worktree", "prune"]);
    }
    removed
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Parses `.worktreeinclude` lines into safe relative paths.
/// Ignores blank lines and `#` comments, rejects path traversal (`..`),
/// absolute paths (POSIX/Windows), and `.git/hooks/*` escape targets.
pub fn parse_worktree_include(content: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.contains('\0') {
            continue;
        }

        let normalized = trimmed.replace('\\', "/");
        if normalized.starts_with('/') || is_windows_drive_path(&normalized) {
            continue;
        }

        let mut clean_parts: Vec<&str> = Vec::new();
        let mut invalid = false;
        for part in normalized.split('/') {
            match part {
                "" | "." => continue,
                ".." => {
                    invalid = true;
                    break;
                }
                seg => clean_parts.push(seg),
            }
        }
        if invalid || clean_parts.is_empty() {
            continue;
        }

        if clean_parts.len() >= 2
            && clean_parts[0].eq_ignore_ascii_case(".git")
            && clean_parts[1].eq_ignore_ascii_case("hooks")
        {
            continue;
        }

        let rel = clean_parts.join("/");
        if seen.insert(rel.clone()) {
            entries.push(rel);
        }
    }

    entries
}

fn copy_jailed_include_entry(
    canonical_main: &Path,
    canonical_wt: &Path,
    rel: &str,
) -> Result<bool, String> {
    let src_candidate = canonical_main.join(rel);
    if !src_candidate.exists() {
        return Ok(false);
    }

    let src_meta = std::fs::symlink_metadata(&src_candidate)
        .map_err(|e| format!("Gagal membaca metadata '{}': {e}", rel))?;
    if src_meta.file_type().is_symlink() {
        return Err(format!(
            "Entri .worktreeinclude '{}' adalah symlink dan ditolak demi keamanan.",
            rel
        ));
    }

    let src_canon = std::fs::canonicalize(&src_candidate)
        .map_err(|e| format!("Gagal memverifikasi path sumber '{}': {e}", rel))?;
    if !src_canon.starts_with(canonical_main) {
        return Err(format!(
            "Entri .worktreeinclude '{}' keluar dari root workspace utama.",
            rel
        ));
    }

    if !src_canon.is_file() {
        return Ok(false);
    }

    let dst_candidate = canonical_wt.join(rel);
    if let Some(parent) = dst_candidate.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat direktori tujuan untuk '{}': {e}", rel))?;
        let parent_canon = std::fs::canonicalize(parent)
            .map_err(|e| format!("Gagal memverifikasi direktori tujuan '{}': {e}", rel))?;
        if !parent_canon.starts_with(canonical_wt) {
            return Err(format!(
                "Tujuan .worktreeinclude '{}' keluar dari root worktree.",
                rel
            ));
        }
    }

    if let Ok(dst_meta) = std::fs::symlink_metadata(&dst_candidate) {
        if dst_meta.file_type().is_symlink() {
            return Err(format!(
                "Target '{}' di worktree adalah symlink dan ditolak demi keamanan.",
                rel
            ));
        }
    }

    std::fs::copy(&src_canon, &dst_candidate)
        .map_err(|e| format!("Gagal menyalin '{}' ke worktree: {e}", rel))?;
    Ok(true)
}

/// Copies gitignored files explicitly listed in `<main_root>/.worktreeinclude`
/// into `<worktree_root>` with strict jail and symlink checks.
pub fn sync_worktree_includes(
    main_root: &Path,
    worktree_root: &Path,
) -> Result<Vec<String>, String> {
    let include_file = main_root.join(".worktreeinclude");
    if !include_file.is_file() {
        return Ok(Vec::new());
    }

    let content = std::fs::read_to_string(&include_file)
        .map_err(|e| format!("Gagal membaca .worktreeinclude: {e}"))?;
    let entries = parse_worktree_include(&content);
    if entries.is_empty() {
        return Ok(Vec::new());
    }

    let canonical_main = std::fs::canonicalize(main_root)
        .map_err(|e| format!("Gagal memverifikasi main_root: {e}"))?;
    let canonical_wt = std::fs::canonicalize(worktree_root)
        .map_err(|e| format!("Gagal memverifikasi worktree_root: {e}"))?;

    let mut copied = Vec::new();
    for rel in entries {
        if copy_jailed_include_entry(&canonical_main, &canonical_wt, &rel)? {
            copied.push(rel);
        }
    }
    Ok(copied)
}

/// Deterministically maps a worktree slug to a local dev port in
/// `[base_port, base_port + 999]` (saturating at `u16::MAX`) using SHA-256.
pub fn hash_port(slug: &str, base_port: u16) -> u16 {
    let digest = Sha256::digest(slug.as_bytes());
    let hash_u16 = u16::from_be_bytes([digest[0], digest[1]]);
    base_port.saturating_add(hash_u16 % 1000)
}

/// Builds shared build-cache and deterministic port environment variables
/// (`CARGO_TARGET_DIR` and `AIRLOCK_WORKTREE_PORT`) for a parallel worktree agent.
pub fn build_shared_cache_env(
    main_root: &Path,
    slug: &str,
    base_port: u16,
) -> BTreeMap<String, String> {
    let target_dir = if main_root.join("src-tauri").join("Cargo.toml").is_file() {
        main_root.join("src-tauri").join("target")
    } else {
        main_root.join("target")
    };

    let mut env = BTreeMap::new();
    env.insert(
        "CARGO_TARGET_DIR".to_string(),
        target_dir.to_string_lossy().to_string(),
    );
    env.insert(
        "AIRLOCK_WORKTREE_PORT".to_string(),
        hash_port(slug, base_port).to_string(),
    );
    env
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeHookStage {
    PostStart,
    PreMerge,
    PostMerge,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLifecycleConfig {
    #[serde(default, alias = "post-start")]
    pub post_start: Vec<String>,
    #[serde(default, alias = "pre-merge")]
    pub pre_merge: Vec<String>,
    #[serde(default, alias = "post-merge")]
    pub post_merge: Vec<String>,
}

/// Optionally loads `.airlock/worktree-hooks.json` from `main_root`.
pub fn load_worktree_lifecycle_config(
    main_root: &Path,
) -> Result<Option<WorktreeLifecycleConfig>, String> {
    let config_path = main_root.join(".airlock").join("worktree-hooks.json");
    if !config_path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&config_path)
        .map_err(|e| format!("Gagal membaca .airlock/worktree-hooks.json: {e}"))?;
    let parsed: WorktreeLifecycleConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("Format JSON .airlock/worktree-hooks.json tidak valid: {e}"))?;
    Ok(Some(parsed))
}

/// Resolves lifecycle hook commands for the requested stage, rejecting execution
/// if AirLock's guardrail policy does not allow shell commands.
pub fn resolve_hooks_for_stage(
    config: &WorktreeLifecycleConfig,
    stage: WorktreeHookStage,
    guardrail_allows_shell: bool,
) -> Result<Vec<String>, String> {
    let raw_hooks = match stage {
        WorktreeHookStage::PostStart => &config.post_start,
        WorktreeHookStage::PreMerge => &config.pre_merge,
        WorktreeHookStage::PostMerge => &config.post_merge,
    };

    let hooks: Vec<String> = raw_hooks
        .iter()
        .map(|cmd| cmd.trim().to_string())
        .filter(|cmd| !cmd.is_empty())
        .collect();

    if hooks.is_empty() {
        return Ok(Vec::new());
    }

    if !guardrail_allows_shell {
        return Err(format!(
            "Eksekusi lifecycle hook worktree ({:?}) ditolak oleh guardrail karena shell tidak diizinkan.",
            stage
        ));
    }

    Ok(hooks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_worktree_create_diff_atomic_merge_and_discard() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_worktree_e2e_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        run_git_capture(&temp_dir, &["init"]).unwrap();
        run_git_capture(&temp_dir, &["config", "user.email", "test@airlock.local"]).unwrap();
        run_git_capture(&temp_dir, &["config", "user.name", "AirLock Test"]).unwrap();
        std::fs::write(temp_dir.join("README.md"), "initial\n").unwrap();
        run_git_capture(&temp_dir, &["add", "README.md"]).unwrap();
        run_git_capture(&temp_dir, &["commit", "-m", "init"]).unwrap();

        // Create 2 parallel isolated worktrees
        let wt_a = create_worktree(&temp_dir, "run_alpha").unwrap();
        let wt_b = create_worktree(&temp_dir, "run_beta").unwrap();
        assert!(wt_a.worktree_path.is_dir());
        assert!(wt_b.worktree_path.is_dir());

        // Edit different files in parallel without conflict
        std::fs::write(wt_a.worktree_path.join("alpha.txt"), "hello from alpha\n").unwrap();
        std::fs::write(wt_b.worktree_path.join("beta.txt"), "hello from beta\n").unwrap();

        let diff_a = get_worktree_diff(&wt_a).unwrap();
        assert!(diff_a.has_changes);
        assert!(diff_a.diff_text.contains("hello from alpha"));

        // Merge alpha atomically into base repo
        merge_worktree_as_patch(&wt_a).unwrap();
        assert_eq!(
            std::fs::read_to_string(temp_dir.join("alpha.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "hello from alpha\n"
        );
        assert!(!wt_a.worktree_path.exists());

        // Discard beta cleanly
        discard_worktree(&wt_b).unwrap();
        assert!(!temp_dir.join("beta.txt").exists());
        assert!(!wt_b.worktree_path.exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_parse_worktree_include_filters_comments_traversal_and_git_hooks() {
        let content = r#"
# Local environment and cargo overrides
.env.local
./.env.local
src-tauri/.cargo/config.toml
nested\win\path.txt

# Unsafe entries that must be rejected
../outside.env
foo/../../secret.txt
..\windows_traversal.env
/etc/passwd
\Windows\System32\drivers\etc\hosts
C:\Users\dev\.env
D:/secrets/token.txt
.git/hooks/pre-commit
./.GIT/Hooks/post-checkout
.git/hooks
"#;

        let parsed = parse_worktree_include(content);
        assert_eq!(
            parsed,
            vec![
                ".env.local".to_string(),
                "src-tauri/.cargo/config.toml".to_string(),
                "nested/win/path.txt".to_string(),
            ]
        );
    }

    #[test]
    fn test_sync_worktree_includes_copies_gitignored_files() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_worktree_include_sync_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        run_git_capture(&temp_dir, &["init"]).unwrap();
        run_git_capture(&temp_dir, &["config", "user.email", "test@airlock.local"]).unwrap();
        run_git_capture(&temp_dir, &["config", "user.name", "AirLock Test"]).unwrap();
        std::fs::write(
            temp_dir.join(".gitignore"),
            ".env.local\nsrc-tauri/.cargo/config.toml\n",
        )
        .unwrap();
        std::fs::write(
            temp_dir.join(".worktreeinclude"),
            "# Sync gitignored dev config\n.env.local\nsrc-tauri/.cargo/config.toml\nmissing.optional\n../escape.env\n.git/hooks/pre-commit\n",
        )
        .unwrap();
        std::fs::write(temp_dir.join("README.md"), "init\n").unwrap();
        run_git_capture(&temp_dir, &["add", ".gitignore", ".worktreeinclude", "README.md"])
            .unwrap();
        run_git_capture(&temp_dir, &["commit", "-m", "init"]).unwrap();

        // Create gitignored files in main_root
        std::fs::write(temp_dir.join(".env.local"), "API_MODE=local\n").unwrap();
        let cargo_cfg_dir = temp_dir.join("src-tauri").join(".cargo");
        std::fs::create_dir_all(&cargo_cfg_dir).unwrap();
        std::fs::write(cargo_cfg_dir.join("config.toml"), "[build]\njobs = 4\n").unwrap();

        // create_worktree invokes sync_worktree_includes automatically (best-effort)
        let wt = create_worktree(&temp_dir, "run_include_sync").unwrap();
        assert_eq!(
            std::fs::read_to_string(wt.worktree_path.join(".env.local")).unwrap(),
            "API_MODE=local\n"
        );
        assert_eq!(
            std::fs::read_to_string(
                wt.worktree_path
                    .join("src-tauri")
                    .join(".cargo")
                    .join("config.toml")
            )
            .unwrap(),
            "[build]\njobs = 4\n"
        );

        // Calling sync_worktree_includes directly returns the synced relative paths
        let synced = sync_worktree_includes(&temp_dir, &wt.worktree_path).unwrap();
        assert_eq!(
            synced,
            vec![
                ".env.local".to_string(),
                "src-tauri/.cargo/config.toml".to_string(),
            ]
        );

        // Gitignored synced files must not pollute worktree diff
        let diff = get_worktree_diff(&wt).unwrap();
        assert!(!diff.has_changes);

        discard_worktree(&wt).unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_hash_port_determinism_and_range() {
        let base = 4000u16;
        let p1 = hash_port("feat-worktree-alpha", base);
        let p2 = hash_port("feat-worktree-alpha", base);

        assert_eq!(p1, p2);
        assert!(p1 >= base && p1 < base + 1000);

        let distinct_ports: std::collections::HashSet<u16> = [
            "feat-worktree-alpha",
            "feat-worktree-beta",
            "feat-worktree-gamma",
            "feat-worktree-delta",
            "feat-worktree-epsilon",
            "feat-worktree-zeta",
            "feat-worktree-eta",
            "feat-worktree-theta",
        ]
        .iter()
        .map(|slug| {
            let p = hash_port(slug, base);
            assert!(p >= base && p < base + 1000);
            p
        })
        .collect();
        assert!(distinct_ports.len() >= 5);

        // Cross-check against explicit SHA-256 formula
        let digest = Sha256::digest(b"feat-worktree-alpha");
        let expected = base + (u16::from_be_bytes([digest[0], digest[1]]) % 1000);
        assert_eq!(p1, expected);

        // Saturating behavior near u16::MAX
        assert_eq!(hash_port("edge-slug", u16::MAX), u16::MAX);
    }

    #[test]
    fn test_build_shared_cache_env_sets_target_dir_and_port() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_worktree_cache_env_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        // Non-Tauri layout -> <main_root>/target
        let env_root = build_shared_cache_env(&temp_dir, "agent-1", 5000);
        assert_eq!(
            env_root.get("CARGO_TARGET_DIR").unwrap(),
            &temp_dir.join("target").to_string_lossy().to_string()
        );
        assert_eq!(
            env_root.get("AIRLOCK_WORKTREE_PORT").unwrap(),
            &hash_port("agent-1", 5000).to_string()
        );

        // Tauri layout (src-tauri/Cargo.toml exists) -> <main_root>/src-tauri/target
        let src_tauri = temp_dir.join("src-tauri");
        std::fs::create_dir_all(&src_tauri).unwrap();
        std::fs::write(src_tauri.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

        let env_tauri = build_shared_cache_env(&temp_dir, "agent-1", 5000);
        assert_eq!(
            env_tauri.get("CARGO_TARGET_DIR").unwrap(),
            &src_tauri.join("target").to_string_lossy().to_string()
        );
        assert_eq!(
            env_tauri.get("AIRLOCK_WORKTREE_PORT").unwrap(),
            &hash_port("agent-1", 5000).to_string()
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_worktree_lifecycle_hooks_and_guardrail_gate() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_worktree_hooks_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let airlock_dir = temp_dir.join(".airlock");
        std::fs::create_dir_all(&airlock_dir).unwrap();

        // Missing config returns Ok(None)
        assert_eq!(load_worktree_lifecycle_config(&temp_dir).unwrap(), None);

        std::fs::write(
            airlock_dir.join("worktree-hooks.json"),
            r#"{
                "post-start": ["  npm ci  ", ""],
                "pre-merge": ["cargo test"],
                "post-merge": []
            }"#,
        )
        .unwrap();

        let cfg = load_worktree_lifecycle_config(&temp_dir)
            .unwrap()
            .expect("config should load");

        // Allowed when guardrail permits shell
        assert_eq!(
            resolve_hooks_for_stage(&cfg, WorktreeHookStage::PostStart, true).unwrap(),
            vec!["npm ci".to_string()]
        );
        assert_eq!(
            resolve_hooks_for_stage(&cfg, WorktreeHookStage::PreMerge, true).unwrap(),
            vec!["cargo test".to_string()]
        );

        // Rejected when guardrail blocks shell and hooks exist
        let err = resolve_hooks_for_stage(&cfg, WorktreeHookStage::PostStart, false).unwrap_err();
        assert!(err.contains("guardrail"));
        assert!(resolve_hooks_for_stage(&cfg, WorktreeHookStage::PreMerge, false).is_err());

        // Empty stage succeeds even when shell is disallowed
        assert!(resolve_hooks_for_stage(&cfg, WorktreeHookStage::PostMerge, false)
            .unwrap()
            .is_empty());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
