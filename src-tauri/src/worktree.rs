use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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
        if active_run_ids.contains(&name) {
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
}
