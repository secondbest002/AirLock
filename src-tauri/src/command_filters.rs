//! Command-Aware Semantic Log Compression (Blueprint 21 — Pillar 1).
//!
//! Clean-room Rust implementation inspired by Apache-2.0 `rtk-oss` filter patterns.
//! Compresses repetitive passing/boilerplate output for common developer commands
//! while preserving 100% of failure assertions, panics, error diagnostics, and TS error codes.
//! Always fail-open: unexpected formats or internal panics fall back cleanly to raw output.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandFilterKind {
    CargoTest,
    CargoCheckClippy,
    VitestTsc,
    Pytest,
    GoTest,
    GitStatusDiffLog,
    Generic,
}

impl CommandFilterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CargoTest => "cargo_test",
            Self::CargoCheckClippy => "cargo_check_clippy",
            Self::VitestTsc => "vitest_tsc",
            Self::Pytest => "pytest",
            Self::GoTest => "go_test",
            Self::GitStatusDiffLog => "git_status_diff_log",
            Self::Generic => "generic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredTestFailure {
    pub test: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredTestReport {
    pub runner: String,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub failures: Vec<StructuredTestFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilteredOutput {
    pub kind: CommandFilterKind,
    pub text: String,
    pub raw_bytes: usize,
    pub compressed_bytes: usize,
    pub bytes_saved: usize,
    pub filter_applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_test: Option<StructuredTestReport>,
}

fn ansi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("valid ansi regex"))
}

fn cargo_test_ok_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^test\s+.+\s+\.\.\.\s+ok$").expect("valid cargo test ok regex"))
}

fn cargo_test_ignored_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^test\s+.+\s+\.\.\.\s+ignored\b").expect("valid cargo test ignored regex")
    })
}

fn cargo_test_failed_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^test\s+.+\s+\.\.\.\s+FAILED$").expect("valid cargo test failed regex")
    })
}

fn rustc_loc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*-->\s+([^:\s]+:\d+)(?::\d+)?$").expect("valid rustc location regex")
    })
}

fn rustc_lint_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"#\[(?:warn|deny|forbid)\(([^)]+)\)\]").expect("valid rustc lint regex")
    })
}

fn ts_error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\berror\s+TS\d{4}\b").expect("valid ts error regex"))
}

fn git_commit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^commit\s+([0-9a-fA-F]{7,40})\b").expect("valid git commit re"))
}

fn normalize_bin_name(token: &str) -> &str {
    let stripped = token.trim_matches(|c| c == '"' || c == '\'');
    let base = stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(stripped);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(base)
}

fn is_env_assignment(token: &str) -> bool {
    if let Some((key, _)) = token.split_once('=') {
        !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
    } else {
        false
    }
}

fn detect_segment_filter(segment: &str) -> CommandFilterKind {
    let lower = segment.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens.is_empty() {
        return CommandFilterKind::Generic;
    }

    let mut idx = 0;
    while idx < tokens.len() {
        let tok = tokens[idx];
        if is_env_assignment(tok)
            || matches!(tok, "sudo" | "env" | "time" | "npx" | "pnpx" | "bunx")
        {
            idx += 1;
            continue;
        }
        break;
    }
    if idx >= tokens.len() {
        return CommandFilterKind::Generic;
    }

    let bin = normalize_bin_name(tokens[idx]);
    let rest = &tokens[idx + 1..];

    match bin {
        "cargo" => {
            let mut sub_idx = 0;
            while sub_idx < rest.len() {
                let arg = rest[sub_idx];
                if arg.starts_with('+') {
                    sub_idx += 1;
                    continue;
                }
                if arg.starts_with('-') {
                    sub_idx += 1;
                    if matches!(arg, "--manifest-path" | "-p" | "--package" | "--color" | "-Z")
                        && sub_idx < rest.len()
                    {
                        sub_idx += 1;
                    }
                    continue;
                }
                return match arg {
                    "test" | "nextest" => CommandFilterKind::CargoTest,
                    "check" | "clippy" => CommandFilterKind::CargoCheckClippy,
                    _ => CommandFilterKind::Generic,
                };
            }
            CommandFilterKind::Generic
        }
        "vitest" | "jest" | "tsc" => CommandFilterKind::VitestTsc,
        "pytest" | "py.test" => CommandFilterKind::Pytest,
        "python" | "python3" | "py" | "uv" | "poetry" => {
            if rest.iter().any(|t| matches!(*t, "pytest" | "py.test")) {
                CommandFilterKind::Pytest
            } else {
                CommandFilterKind::Generic
            }
        }
        "go" => {
            if rest.first().copied() == Some("test") {
                CommandFilterKind::GoTest
            } else {
                CommandFilterKind::Generic
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            if rest.iter().any(|t| {
                matches!(
                    *t,
                    "test" | "vitest" | "jest" | "tsc" | "typecheck" | "type-check" | "check-types"
                )
            }) {
                CommandFilterKind::VitestTsc
            } else {
                CommandFilterKind::Generic
            }
        }
        "git" => {
            let mut sub_idx = 0;
            while sub_idx < rest.len() {
                let arg = rest[sub_idx];
                if arg.starts_with('-') {
                    sub_idx += 1;
                    if matches!(arg, "-c" | "--git-dir" | "--work-tree" | "--namespace")
                        && sub_idx < rest.len()
                    {
                        sub_idx += 1;
                    }
                    continue;
                }
                return match arg {
                    "status" | "diff" | "log" | "show" => CommandFilterKind::GitStatusDiffLog,
                    _ => CommandFilterKind::Generic,
                };
            }
            CommandFilterKind::Generic
        }
        _ => CommandFilterKind::Generic,
    }
}

/// Detects which semantic log filter applies to a shell command string.
pub fn detect_command_filter(command: &str) -> CommandFilterKind {
    // Split chained shell commands (`&&`, `||`, `;`, `|`) and pick the first non-generic match
    // scanning from the last segment backward (handles `cd repo && cargo test`), with fallback forward.
    let normalized = command
        .replace("&&", "\n")
        .replace("||", "\n")
        .replace([';', '|'], "\n");

    let segments: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    for seg in segments.iter().rev() {
        let kind = detect_segment_filter(seg);
        if kind != CommandFilterKind::Generic {
            return kind;
        }
    }

    CommandFilterKind::Generic
}

fn strip_ansi_and_split(raw: &str) -> Vec<String> {
    let cleaned = ansi_re().replace_all(raw, "");
    cleaned
        .split('\n')
        .map(|line| {
            let no_cr = line.strip_suffix('\r').unwrap_or(line);
            let final_seg = no_cr.rsplit('\r').next().unwrap_or("");
            final_seg.trim_end().to_string()
        })
        .collect()
}

fn filter_cargo_test(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    let ok_re = cargo_test_ok_re();
    let ignored_re = cargo_test_ignored_re();
    let failed_re = cargo_test_failed_re();

    let mut passed_count = 0usize;
    let mut ignored_count = 0usize;
    let mut failed_count = 0usize;
    let mut in_failures_block = false;
    let mut preserved: Vec<String> = Vec::new();

    for line in &lines {
        let trimmed = line.trim();

        if in_failures_block {
            preserved.push(line.clone());
            if trimmed.starts_with("test result:") {
                in_failures_block = false;
            }
            continue;
        }

        if trimmed == "failures:" {
            in_failures_block = true;
            preserved.push(line.clone());
            continue;
        }

        if ok_re.is_match(trimmed) {
            passed_count += 1;
            continue;
        }

        if ignored_re.is_match(trimmed) {
            ignored_count += 1;
            continue;
        }

        if failed_re.is_match(trimmed) {
            failed_count += 1;
            preserved.push(line.clone());
            continue;
        }

        if trimmed.starts_with("test result:")
            || trimmed.starts_with("error:")
            || trimmed.starts_with("error[")
        {
            preserved.push(line.clone());
        }
    }

    if passed_count == 0 && ignored_count == 0 {
        return None;
    }

    let mut out = Vec::with_capacity(preserved.len() + 2);
    out.push(format!(
        "[cargo_test: {passed_count} passed, {failed_count} failed, {ignored_count} ignored (passing lines collapsed)]"
    ));
    out.extend(preserved);
    Some(out.join("\n"))
}

struct WarningGroup {
    lint: String,
    location: String,
    message: String,
    count: usize,
}

enum DiagBlock {
    None,
    Error,
    Warning {
        message: String,
        location: Option<String>,
        lint: Option<String>,
    },
}

fn flush_warning(
    block: &mut DiagBlock,
    groups: &mut Vec<WarningGroup>,
    index: &mut HashMap<(String, String), usize>,
    total: &mut usize,
) {
    let prev = std::mem::replace(block, DiagBlock::None);
    if let DiagBlock::Warning {
        message,
        location,
        lint,
    } = prev
    {
        let loc = location.unwrap_or_else(|| "unknown:0".to_string());
        let rule = lint.unwrap_or_else(|| message.clone());
        let key = (rule.clone(), loc.clone());
        *total += 1;
        if let Some(&pos) = index.get(&key) {
            groups[pos].count += 1;
        } else {
            let pos = groups.len();
            index.insert(key, pos);
            groups.push(WarningGroup {
                lint: rule,
                location: loc,
                message,
                count: 1,
            });
        }
    }
}

fn is_cargo_warning_summary(trimmed: &str) -> bool {
    trimmed.starts_with("warning: `") && trimmed.contains("generated")
}

fn filter_cargo_check_clippy(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    let loc_re = rustc_loc_re();
    let lint_re = rustc_lint_re();

    let mut block = DiagBlock::None;
    let mut error_lines: Vec<String> = Vec::new();
    let mut summary_lines: Vec<String> = Vec::new();
    let mut groups: Vec<WarningGroup> = Vec::new();
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    let mut total_warnings = 0usize;

    for line in &lines {
        let trimmed = line.trim();

        if is_cargo_warning_summary(trimmed) {
            flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
            summary_lines.push(line.clone());
            continue;
        }

        if trimmed.starts_with("Finished ") {
            flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
            summary_lines.push(line.clone());
            continue;
        }

        if trimmed.starts_with("error: could not compile")
            || trimmed.starts_with("error: aborting due to")
        {
            flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
            summary_lines.push(line.clone());
            continue;
        }

        if trimmed.starts_with("error:") || trimmed.starts_with("error[") {
            flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
            block = DiagBlock::Error;
            error_lines.push(line.clone());
            continue;
        }

        if trimmed.starts_with("warning:") || trimmed.starts_with("warning[") {
            flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
            let msg = trimmed
                .split_once(": ")
                .map(|(_, m)| m.trim().to_string())
                .unwrap_or_else(|| trimmed.to_string());
            block = DiagBlock::Warning {
                message: msg,
                location: None,
                lint: None,
            };
            continue;
        }

        match &mut block {
            DiagBlock::Error => {
                if trimmed.is_empty() {
                    error_lines.push(String::new());
                } else {
                    error_lines.push(line.clone());
                }
            }
            DiagBlock::Warning { location, lint, .. } => {
                if trimmed.is_empty() {
                    flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);
                } else {
                    if location.is_none() {
                        if let Some(cap) = loc_re.captures(line) {
                            *location = Some(cap[1].to_string());
                        }
                    }
                    if lint.is_none() {
                        if let Some(cap) = lint_re.captures(line) {
                            *lint = Some(cap[1].to_string());
                        }
                    }
                }
            }
            DiagBlock::None => {}
        }
    }

    flush_warning(&mut block, &mut groups, &mut index, &mut total_warnings);

    if total_warnings == 0 {
        return None;
    }

    let mut out: Vec<String> = Vec::new();
    if !error_lines.is_empty() {
        while error_lines.last().is_some_and(|l| l.is_empty()) {
            error_lines.pop();
        }
        out.extend(error_lines);
    }

    out.push(format!(
        "[cargo_check_clippy: {} warnings grouped into {} unique entries]",
        total_warnings,
        groups.len()
    ));
    for g in &groups {
        if g.count > 1 {
            out.push(format!(
                "warning[{}] ({}x) at {}: {}",
                g.lint, g.count, g.location, g.message
            ));
        } else {
            out.push(format!(
                "warning[{}] at {}: {}",
                g.lint, g.location, g.message
            ));
        }
    }

    out.extend(summary_lines);
    Some(out.join("\n"))
}

fn filter_vitest_tsc(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    let ts_re = ts_error_re();

    let mut passed_collapsed = 0usize;
    let mut noise_stripped = 0usize;
    let mut ts_errors_seen = 0usize;
    let mut preserved: Vec<String> = Vec::new();
    let mut last_blank = false;

    for line in &lines {
        let trimmed = line.trim();

        if trimmed.starts_with("✓ ")
            || trimmed.starts_with("√ ")
            || trimmed.starts_with("PASS ")
        {
            passed_collapsed += 1;
            continue;
        }

        if ts_re.is_match(line) {
            ts_errors_seen += 1;
            preserved.push(line.clone());
            last_blank = false;
            continue;
        }

        // Strip pure underline/squiggly lines from pretty tsc output when TS errors are present.
        if !trimmed.is_empty() && trimmed.chars().all(|c| c == '~' || c == '^') {
            noise_stripped += 1;
            continue;
        }

        if trimmed.is_empty() {
            if !last_blank && !preserved.is_empty() {
                preserved.push(String::new());
                last_blank = true;
            } else {
                noise_stripped += 1;
            }
            continue;
        }

        preserved.push(line.clone());
        last_blank = false;
    }

    while preserved.last().is_some_and(|l| l.is_empty()) {
        preserved.pop();
    }

    if passed_collapsed == 0 && (noise_stripped == 0 || ts_errors_seen == 0) {
        return None;
    }

    let mut out = Vec::with_capacity(preserved.len() + 1);
    if passed_collapsed > 0 {
        out.push(format!(
            "[vitest_tsc: {passed_collapsed} passed test entries collapsed]"
        ));
    }
    out.extend(preserved);
    Some(out.join("\n"))
}

fn is_lockfile_path(path: &str) -> bool {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    matches!(
        base,
        "Cargo.lock"
            | "package-lock.json"
            | "uv.lock"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "poetry.lock"
    )
}

fn extract_diff_path(header: &str) -> String {
    let last = header.split_whitespace().last().unwrap_or(header);
    last.strip_prefix("b/")
        .or_else(|| last.strip_prefix("a/"))
        .unwrap_or(last)
        .to_string()
}

fn filter_git_diff(lines: &[String]) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;

    let mut idx = 0;
    while idx < lines.len() && !lines[idx].starts_with("diff --git ") {
        out.push(lines[idx].clone());
        idx += 1;
    }

    while idx < lines.len() {
        let header = &lines[idx];
        let path = extract_diff_path(header);
        idx += 1;

        let section_start = idx;
        while idx < lines.len() && !lines[idx].starts_with("diff --git ") {
            idx += 1;
        }
        let body = &lines[section_start..idx];

        if is_lockfile_path(&path) {
            let mut added = 0usize;
            let mut removed = 0usize;
            for line in body {
                if line.starts_with('+') && !line.starts_with("+++") {
                    added += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    removed += 1;
                }
            }
            out.push(format!(
                "diff --git {path}: [lockfile compressed: +{added}/-{removed} lines]"
            ));
            changed = true;
        } else {
            out.push(header.clone());
            for line in body {
                if line.starts_with("index ") {
                    changed = true;
                    continue;
                }
                out.push(line.clone());
            }
        }
    }

    if changed {
        Some(out.join("\n"))
    } else {
        None
    }
}

fn filter_git_status(lines: &[String]) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut removed_hints = 0usize;
    let mut last_blank = false;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("(use \"git ") && trimmed.ends_with(')') {
            removed_hints += 1;
            continue;
        }
        if trimmed.is_empty() {
            if !last_blank && !out.is_empty() {
                out.push(String::new());
                last_blank = true;
            }
            continue;
        }
        out.push(line.clone());
        last_blank = false;
    }

    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }

    if removed_hints > 0 {
        Some(out.join("\n"))
    } else {
        None
    }
}

fn filter_git_log(lines: &[String]) -> Option<String> {
    let has_diffstat = lines.iter().any(|l| l.contains('|'))
        && lines.iter().any(|l| {
            let t = l.trim();
            t.contains("files changed") || t.contains("file changed")
        });
    let is_git_show = lines.iter().any(|l| {
        l.starts_with("diff --cc ") || l.starts_with("diff --combined ")
    });
    if has_diffstat || is_git_show {
        return None;
    }

    let commit_re = git_commit_re();
    let mut out: Vec<String> = Vec::new();
    let mut idx = 0;
    let mut compacted = 0usize;

    while idx < lines.len() {
        if let Some(cap) = commit_re.captures(&lines[idx]) {
            let short_hash: String = cap[1].chars().take(8).collect();
            idx += 1;
            let mut author = String::new();
            let mut date = String::new();
            let mut subject = String::new();

            while idx < lines.len() && !commit_re.is_match(&lines[idx]) {
                let line = &lines[idx];
                let trimmed = line.trim();
                if let Some(a) = trimmed.strip_prefix("Author:") {
                    let a_trim = a.trim();
                    author = a_trim
                        .split('<')
                        .next()
                        .unwrap_or(a_trim)
                        .trim()
                        .to_string();
                } else if let Some(d) = trimmed.strip_prefix("Date:") {
                    date = d.trim().to_string();
                } else if !trimmed.is_empty()
                    && !trimmed.starts_with("Merge:")
                    && subject.is_empty()
                {
                    subject = trimmed.to_string();
                }
                idx += 1;
            }

            if !author.is_empty() || !date.is_empty() {
                compacted += 1;
                out.push(format!("{short_hash} | {author} | {date} | {subject}"));
            }
        } else {
            idx += 1;
        }
    }

    if compacted > 0 {
        Some(out.join("\n"))
    } else {
        None
    }
}

fn filter_git_status_diff_log(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    if lines.iter().any(|l| l.starts_with("diff --git ")) {
        return filter_git_diff(&lines);
    }
    if lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with("On branch ")
            || t.starts_with("Changes not staged for commit:")
            || t.starts_with("Changes to be committed:")
            || t.starts_with("Untracked files:")
    }) {
        return filter_git_status(&lines);
    }
    if lines.iter().any(|l| git_commit_re().is_match(l)) {
        return filter_git_log(&lines);
    }
    None
}

fn filter_pytest(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    let has_pytest_marker = lines.iter().any(|l| {
        let t = l.trim();
        t.contains("test session starts")
            || t.starts_with("FAILED ")
            || (t.starts_with("===") && t.ends_with("===") && (t.contains("passed") || t.contains("failed")))
    });
    if !has_pytest_marker {
        return None;
    }

    let mut out: Vec<String> = Vec::new();
    let mut in_failures = false;
    let mut passed_dropped = 0usize;

    for line in &lines {
        let t = line.trim();
        if t.starts_with("=== FAILURES ===") || t.starts_with("=== ERRORS ===") || t.starts_with("=== short test summary info ===") {
            in_failures = true;
            out.push(line.clone());
            continue;
        }
        if t.starts_with("===") && t.ends_with("===") && (t.contains("passed") || t.contains("failed") || t.contains("error")) {
            in_failures = false;
            out.push(line.clone());
            continue;
        }
        if in_failures || t.starts_with("FAILED ") || t.starts_with("ERROR ") || t.starts_with("E   ") {
            out.push(line.clone());
        } else if t.contains(" PASSED") {
            passed_dropped += 1;
        }
    }

    if out.is_empty() && passed_dropped == 0 {
        return None;
    }
    if passed_dropped > 0 {
        out.insert(0, format!("[pytest: {passed_dropped} passing test lines omitted]"));
    }
    Some(out.join("\n"))
}

fn filter_go_test(raw_output: &str) -> Option<String> {
    let lines = strip_ansi_and_split(raw_output);
    let has_go_marker = lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with("--- PASS:")
            || t.starts_with("--- FAIL:")
            || t.starts_with("ok  \t")
            || t.starts_with("FAIL\t")
            || t == "PASS"
            || t == "FAIL"
    });
    if !has_go_marker {
        return None;
    }

    let mut out: Vec<String> = Vec::new();
    let mut pass_dropped = 0usize;
    let mut in_fail_block = false;

    for line in &lines {
        let t = line.trim();
        if t.starts_with("=== RUN ") {
            in_fail_block = false;
            continue;
        }
        if t.starts_with("--- PASS:") {
            pass_dropped += 1;
            in_fail_block = false;
            continue;
        }
        if t.starts_with("--- FAIL:") {
            in_fail_block = true;
            out.push(line.clone());
            continue;
        }
        if t.starts_with("ok  \t") || t.starts_with("FAIL\t") || t == "PASS" || t == "FAIL" || in_fail_block {
            out.push(line.clone());
        }
    }

    if out.is_empty() && pass_dropped == 0 {
        return None;
    }
    if pass_dropped > 0 {
        out.insert(0, format!("[go test: {pass_dropped} passing test lines omitted]"));
    }
    Some(out.join("\n"))
}

fn parse_duration_secs_to_ms(secs_str: &str) -> Option<u64> {
    secs_str
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| (v * 1000.0).round() as u64)
}

fn truncate_summary(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{head}...")
    }
}

fn parse_cargo_test_report(lines: &[String]) -> Option<StructuredTestReport> {
    static RESULT_RE: OnceLock<Regex> = OnceLock::new();
    let result_re = RESULT_RE.get_or_init(|| {
        Regex::new(
            r"test result:\s+\w+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored;.*?finished in\s+([0-9.]+)s",
        )
        .expect("valid cargo result regex")
    });
    static STDOUT_HDR_RE: OnceLock<Regex> = OnceLock::new();
    let stdout_hdr_re = STDOUT_HDR_RE.get_or_init(|| {
        Regex::new(r"^----\s+(.+?)\s+stdout\s+----$").expect("valid cargo stdout header regex")
    });
    static PANIC_LOC_RE: OnceLock<Regex> = OnceLock::new();
    let panic_loc_re = PANIC_LOC_RE.get_or_init(|| {
        Regex::new(r"at\s+([^\s:]+:\d+(?::\d+)?)").expect("valid panic loc regex")
    });

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut duration_ms = 0u64;
    let mut matched_summary = false;

    for line in lines {
        let t = line.trim();
        if let Some(cap) = result_re.captures(t) {
            matched_summary = true;
            passed += cap[1].parse::<usize>().unwrap_or(0);
            failed += cap[2].parse::<usize>().unwrap_or(0);
            skipped += cap[3].parse::<usize>().unwrap_or(0);
            if let Some(ms) = parse_duration_secs_to_ms(&cap[4]) {
                duration_ms = duration_ms.saturating_add(ms);
            }
        }
    }

    if !matched_summary {
        return None;
    }

    let mut failures: Vec<StructuredTestFailure> = Vec::new();
    let mut idx = 0usize;
    while idx < lines.len() {
        let t = lines[idx].trim();
        if let Some(cap) = stdout_hdr_re.captures(t) {
            let test_name = cap[1].trim().to_string();
            let mut location: Option<String> = None;
            let mut summary_parts: Vec<String> = Vec::new();
            idx += 1;
            while idx < lines.len() {
                let lt = lines[idx].trim();
                if lt.is_empty()
                    || stdout_hdr_re.is_match(lt)
                    || lt == "failures:"
                    || lt.starts_with("test result:")
                {
                    if lt.is_empty() && summary_parts.is_empty() {
                        idx += 1;
                        continue;
                    }
                    if stdout_hdr_re.is_match(lt) || lt == "failures:" || lt.starts_with("test result:") {
                        break;
                    }
                }
                if location.is_none() {
                    if let Some(loc_cap) = panic_loc_re.captures(lt) {
                        location = Some(loc_cap[1].to_string());
                    }
                }
                if !lt.is_empty() && !lt.starts_with("note: run with `RUST_BACKTRACE") && summary_parts.len() < 3 {
                    summary_parts.push(lt.to_string());
                }
                idx += 1;
            }
            let summary = if summary_parts.is_empty() {
                "Test failed".to_string()
            } else {
                truncate_summary(&summary_parts.join(" | "), 240)
            };
            failures.push(StructuredTestFailure {
                test: test_name,
                location,
                summary,
            });
            continue;
        }
        idx += 1;
    }

    // Fallback: if failed > 0 but no stdout blocks were present, scan `test <name> ... FAILED`
    if failures.is_empty() && failed > 0 {
        for line in lines {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("test ") {
                if let Some(name) = rest.strip_suffix(" ... FAILED") {
                    failures.push(StructuredTestFailure {
                        test: name.trim().to_string(),
                        location: None,
                        summary: "FAILED".to_string(),
                    });
                }
            }
        }
    }

    Some(StructuredTestReport {
        runner: "cargo_test".to_string(),
        passed,
        failed,
        skipped,
        duration_ms: Some(duration_ms),
        failures,
    })
}

fn parse_vitest_jest_report(command: &str, lines: &[String]) -> Option<StructuredTestReport> {
    static NUM_WORD_RE: OnceLock<Regex> = OnceLock::new();
    let num_word_re = NUM_WORD_RE.get_or_init(|| {
        Regex::new(r"(\d+)\s+(failed|passed|skipped|todo)\b").expect("valid vitest/jest count regex")
    });
    static DURATION_RE: OnceLock<Regex> = OnceLock::new();
    let duration_re = DURATION_RE.get_or_init(|| {
        Regex::new(r"(?:Duration|Time:)\s+([0-9.]+)\s*(ms|s)\b").expect("valid vitest/jest duration regex")
    });
    static LOC_RE: OnceLock<Regex> = OnceLock::new();
    let loc_re = LOC_RE.get_or_init(|| {
        Regex::new(r"([^\s():]+\.(?:[cm]?[jt]sx?):\d+(?::\d+)?)").expect("valid js loc regex")
    });

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut duration_ms: Option<u64> = None;
    let mut matched_summary = false;

    for line in lines {
        let t = line.trim();
        if t.starts_with("Tests ") || t.starts_with("Tests:") {
            let mut line_matched = false;
            for cap in num_word_re.captures_iter(t) {
                let n = cap[1].parse::<usize>().unwrap_or(0);
                match &cap[2] {
                    "passed" => {
                        passed = n;
                        line_matched = true;
                    }
                    "failed" => {
                        failed = n;
                        line_matched = true;
                    }
                    "skipped" | "todo" => {
                        skipped += n;
                        line_matched = true;
                    }
                    _ => {}
                }
            }
            if line_matched {
                matched_summary = true;
            }
        } else if duration_ms.is_none() {
            if let Some(cap) = duration_re.captures(t) {
                if let Ok(val) = cap[1].parse::<f64>() {
                    if val.is_finite() && val >= 0.0 {
                        duration_ms = Some(if &cap[2] == "ms" {
                            val.round() as u64
                        } else {
                            (val * 1000.0).round() as u64
                        });
                    }
                }
            }
        }
    }

    if !matched_summary {
        return None;
    }

    let mut failures: Vec<StructuredTestFailure> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        let maybe_test = t
            .strip_prefix("FAIL ")
            .or_else(|| t.strip_prefix("× "))
            .or_else(|| t.strip_prefix("✕ "))
            .or_else(|| t.strip_prefix("● "));
        if let Some(test_name) = maybe_test {
            let name_clean = test_name.trim();
            if name_clean.is_empty() || (t.starts_with("FAIL ") && !name_clean.contains('>') && lines.iter().any(|l| l.trim().starts_with("× ") || l.trim().starts_with("✕ ") || l.trim().starts_with("● "))) {
                continue;
            }
            let mut location = loc_re.captures(t).map(|c| c[1].to_string());
            let mut summary = String::new();
            for next in lines.iter().skip(idx + 1).take(6) {
                let nt = next.trim();
                if nt.is_empty() {
                    continue;
                }
                if location.is_none() {
                    if let Some(c) = loc_re.captures(nt) {
                        location = Some(c[1].to_string());
                    }
                }
                if summary.is_empty()
                    && (nt.contains("Error") || nt.contains("Expected") || nt.contains("Received") || nt.starts_with("→"))
                {
                    summary = truncate_summary(nt, 240);
                }
            }
            if summary.is_empty() {
                summary = "Test failed".to_string();
            }
            failures.push(StructuredTestFailure {
                test: name_clean.to_string(),
                location,
                summary,
            });
        }
    }

    let runner = if command.to_ascii_lowercase().contains("jest") {
        "jest"
    } else {
        "vitest"
    };

    Some(StructuredTestReport {
        runner: runner.to_string(),
        passed,
        failed,
        skipped,
        duration_ms,
        failures,
    })
}

fn parse_pytest_report(lines: &[String]) -> Option<StructuredTestReport> {
    static COUNT_RE: OnceLock<Regex> = OnceLock::new();
    let count_re = COUNT_RE.get_or_init(|| {
        Regex::new(r"(\d+)\s+(failed|passed|skipped|xfailed|error|errors)\b").expect("valid pytest count regex")
    });
    static TIME_RE: OnceLock<Regex> = OnceLock::new();
    let time_re = TIME_RE.get_or_init(|| {
        Regex::new(r"\bin\s+([0-9.]+)s\b").expect("valid pytest time regex")
    });

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut duration_ms: Option<u64> = None;
    let mut matched_summary = false;

    for line in lines.iter().rev() {
        let t = line.trim();
        if t.starts_with('=') && t.ends_with('=') && t.contains(" in ") {
            let mut hit = false;
            for cap in count_re.captures_iter(t) {
                let n = cap[1].parse::<usize>().unwrap_or(0);
                match &cap[2] {
                    "passed" => {
                        passed = n;
                        hit = true;
                    }
                    "failed" | "error" | "errors" => {
                        failed += n;
                        hit = true;
                    }
                    "skipped" | "xfailed" => {
                        skipped += n;
                        hit = true;
                    }
                    _ => {}
                }
            }
            if hit {
                matched_summary = true;
                if let Some(tc) = time_re.captures(t) {
                    duration_ms = parse_duration_secs_to_ms(&tc[1]);
                }
                break;
            }
        }
    }

    if !matched_summary {
        return None;
    }

    let mut failures: Vec<StructuredTestFailure> = Vec::new();
    for line in lines {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("FAILED ") {
            let (test_part, summary_part) = match rest.split_once(" - ") {
                Some((a, b)) => (a.trim(), truncate_summary(b, 240)),
                None => (rest.trim(), "FAILED".to_string()),
            };
            let location = test_part.split("::").next().map(str::to_string);
            failures.push(StructuredTestFailure {
                test: test_part.to_string(),
                location,
                summary: summary_part,
            });
        }
    }

    Some(StructuredTestReport {
        runner: "pytest".to_string(),
        passed,
        failed,
        skipped,
        duration_ms,
        failures,
    })
}

fn parse_go_test_report(lines: &[String]) -> Option<StructuredTestReport> {
    static PKG_TIME_RE: OnceLock<Regex> = OnceLock::new();
    let pkg_time_re = PKG_TIME_RE.get_or_init(|| {
        Regex::new(r"^(?:ok\s+|FAIL\s+)\S+\s+([0-9.]+)s\b").expect("valid go test pkg time regex")
    });
    static GO_LOC_RE: OnceLock<Regex> = OnceLock::new();
    let go_loc_re = GO_LOC_RE.get_or_init(|| {
        Regex::new(r"([^\s:]+_test\.go:\d+):\s*(.+)").expect("valid go loc regex")
    });

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut total_ms = 0u64;
    let mut has_time = false;
    let mut failures: Vec<StructuredTestFailure> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("--- PASS:") {
            passed += 1;
        } else if t.starts_with("--- SKIP:") {
            skipped += 1;
        } else if let Some(rest) = t.strip_prefix("--- FAIL:") {
            failed += 1;
            let test_name = rest
                .split_whitespace()
                .next()
                .unwrap_or("unknown")
                .to_string();
            let mut location: Option<String> = None;
            let mut summary = String::new();
            for next in lines.iter().skip(idx + 1).take(6) {
                let nt = next.trim();
                if nt.starts_with("--- ") || nt.starts_with("=== ") || nt.starts_with("FAIL\t") {
                    break;
                }
                if let Some(cap) = go_loc_re.captures(nt) {
                    location = Some(cap[1].to_string());
                    summary = truncate_summary(&cap[2], 240);
                    break;
                }
            }
            if summary.is_empty() {
                summary = "FAIL".to_string();
            }
            failures.push(StructuredTestFailure {
                test: test_name,
                location,
                summary,
            });
        } else if let Some(cap) = pkg_time_re.captures(t) {
            if let Some(ms) = parse_duration_secs_to_ms(&cap[1]) {
                total_ms = total_ms.saturating_add(ms);
                has_time = true;
            }
        }
    }

    if passed == 0 && failed == 0 && skipped == 0 && !has_time {
        return None;
    }

    Some(StructuredTestReport {
        runner: "go_test".to_string(),
        passed,
        failed,
        skipped,
        duration_ms: if has_time { Some(total_ms) } else { None },
        failures,
    })
}

/// Fail-open structured test runner parser for `cargo test`, `vitest`/`jest`, `pytest`, and `go test`.
pub fn parse_structured_test_report(
    command: &str,
    raw_output: &str,
) -> Option<StructuredTestReport> {
    if raw_output.trim().is_empty() {
        return None;
    }
    let kind = detect_command_filter(command);
    let attempt = catch_unwind(AssertUnwindSafe(|| {
        let lines = strip_ansi_and_split(raw_output);
        match kind {
            CommandFilterKind::CargoTest => parse_cargo_test_report(&lines),
            CommandFilterKind::VitestTsc => parse_vitest_jest_report(command, &lines),
            CommandFilterKind::Pytest => parse_pytest_report(&lines),
            CommandFilterKind::GoTest => parse_go_test_report(&lines),
            _ => None,
        }
    }));
    attempt.ok().flatten()
}

fn apply_filter_inner(kind: CommandFilterKind, raw_output: &str) -> Option<String> {
    match kind {
        CommandFilterKind::CargoTest => filter_cargo_test(raw_output),
        CommandFilterKind::CargoCheckClippy => filter_cargo_check_clippy(raw_output),
        CommandFilterKind::VitestTsc => filter_vitest_tsc(raw_output),
        CommandFilterKind::Pytest => filter_pytest(raw_output),
        CommandFilterKind::GoTest => filter_go_test(raw_output),
        CommandFilterKind::GitStatusDiffLog => filter_git_status_diff_log(raw_output),
        CommandFilterKind::Generic => None,
    }
}

/// Compresses command output using a command-aware semantic filter with fail-open guarantees.
///
/// If the command is unrecognized, the output does not match expected structure, compression
/// would not save bytes, or an unexpected panic occurs inside a filter, the original `raw_output`
/// is returned untouched with `filter_applied = false`.
pub fn compress_command_output(
    command: &str,
    raw_output: &str,
    full_log_rel_path: Option<&str>,
) -> FilteredOutput {
    let kind = detect_command_filter(command);
    let raw_bytes = raw_output.len();
    let structured_test = parse_structured_test_report(command, raw_output);

    if raw_output.is_empty() || kind == CommandFilterKind::Generic {
        return FilteredOutput {
            kind,
            text: raw_output.to_string(),
            raw_bytes,
            compressed_bytes: raw_bytes,
            bytes_saved: 0,
            filter_applied: false,
            structured_test,
        };
    }

    let attempt = catch_unwind(AssertUnwindSafe(|| apply_filter_inner(kind, raw_output)));
    let filtered = match attempt {
        Ok(Some(text)) if text.len() < raw_bytes => text,
        _ => {
            return FilteredOutput {
                kind,
                text: raw_output.to_string(),
                raw_bytes,
                compressed_bytes: raw_bytes,
                bytes_saved: 0,
                filter_applied: false,
                structured_test,
            };
        }
    };

    let final_text = match full_log_rel_path.map(str::trim).filter(|p| !p.is_empty()) {
        Some(rel_path) => format!("{filtered}\n[FULL_LOG: {rel_path}]"),
        None => filtered,
    };

    let compressed_bytes = final_text.len();
    let bytes_saved = raw_bytes.saturating_sub(compressed_bytes);

    FilteredOutput {
        kind,
        text: final_text,
        raw_bytes,
        compressed_bytes,
        bytes_saved,
        filter_applied: true,
        structured_test,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_command_filter_variants() {
        assert_eq!(detect_command_filter("cargo test"), CommandFilterKind::CargoTest);
        assert_eq!(
            detect_command_filter("cd src-tauri && RUST_BACKTRACE=1 cargo test --lib jobs"),
            CommandFilterKind::CargoTest
        );
        assert_eq!(
            detect_command_filter("cargo clippy --all-targets -- -D warnings"),
            CommandFilterKind::CargoCheckClippy
        );
        assert_eq!(
            detect_command_filter("cargo check --workspace"),
            CommandFilterKind::CargoCheckClippy
        );
        assert_eq!(
            detect_command_filter("npx vitest run"),
            CommandFilterKind::VitestTsc
        );
        assert_eq!(
            detect_command_filter("npm run typecheck"),
            CommandFilterKind::VitestTsc
        );
        assert_eq!(
            detect_command_filter("tsc --noEmit"),
            CommandFilterKind::VitestTsc
        );
        assert_eq!(
            detect_command_filter("git -C repo diff HEAD~1"),
            CommandFilterKind::GitStatusDiffLog
        );
        assert_eq!(
            detect_command_filter("git status"),
            CommandFilterKind::GitStatusDiffLog
        );
        assert_eq!(
            detect_command_filter("git log -n 10"),
            CommandFilterKind::GitStatusDiffLog
        );
        assert_eq!(
            detect_command_filter("echo hello world"),
            CommandFilterKind::Generic
        );
    }

    #[test]
    fn test_cargo_test_compresses_passing_and_preserves_failures_verbatim() {
        let mut raw = String::from("running 12 tests\n");
        for i in 0..10 {
            raw.push_str(&format!("test module::passing_case_{i} ... ok\n"));
        }
        raw.push_str("test module::ignored_case ... ignored\n");
        raw.push_str("test module::failing_case ... FAILED\n\n");
        raw.push_str("failures:\n\n");
        raw.push_str("---- module::failing_case stdout ----\n");
        raw.push_str("thread 'module::failing_case' panicked at src/lib.rs:42:9:\n");
        raw.push_str("assertion `left == right` failed\n");
        raw.push_str("  left: 10\n");
        raw.push_str(" right: 20\n\n");
        raw.push_str("failures:\n");
        raw.push_str("    module::failing_case\n\n");
        raw.push_str("test result: FAILED. 10 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.14s\n");

        let out = compress_command_output(
            "cargo test --lib",
            &raw,
            Some(".airlock/logs/job-1.log"),
        );

        assert_eq!(out.kind, CommandFilterKind::CargoTest);
        assert!(out.filter_applied);
        assert!(out.bytes_saved > 0);
        assert!(out.text.contains("10 passed, 1 failed, 1 ignored"));
        assert!(!out.text.contains("test module::passing_case_0 ... ok"));
        assert!(out.text.contains("test module::failing_case ... FAILED"));
        assert!(out.text.contains("assertion `left == right` failed"));
        assert!(out.text.contains("left: 10"));
        assert!(out.text.contains("right: 20"));
        assert!(out.text.contains("test result: FAILED. 10 passed; 1 failed; 1 ignored"));
        assert!(out.text.contains("[FULL_LOG: .airlock/logs/job-1.log]"));
    }

    #[test]
    fn test_cargo_check_clippy_groups_warnings_and_preserves_errors_verbatim() {
        let raw = "\
    Checking demo v0.1.0 (/tmp/demo)
warning: redundant clone
  --> src/service.rs:45:18
   |
45 |     let s = name.clone();
   |                  ^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#redundant_clone
   = note: `#[warn(clippy::redundant_clone)]` on by default

warning: redundant clone
  --> src/service.rs:45:18
   |
45 |     let s = name.clone();
   |                  ^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#redundant_clone
   = note: `#[warn(clippy::redundant_clone)]` on by default

error[E0308]: mismatched types
  --> src/service.rs:90:5
   |
90 |     \"bad\"
   |     ^^^^^ expected `usize`, found `&str`
   |
   = note: expected type `usize`
              found reference `&'static str`

warning: `demo` (lib) generated 2 warnings
error: could not compile `demo` (lib) due to 1 previous error; 2 warnings emitted
";

        let out = compress_command_output(
            "cargo clippy --all-targets",
            raw,
            Some(".airlock/logs/clippy.log"),
        );

        assert_eq!(out.kind, CommandFilterKind::CargoCheckClippy);
        assert!(out.filter_applied);
        assert!(out.bytes_saved > 0);
        assert!(out.text.contains("warning[clippy::redundant_clone] (2x) at src/service.rs:45: redundant clone"));
        assert!(!out.text.contains("for further information visit"));
        // Error diagnostic and its note box must remain intact.
        assert!(out.text.contains("error[E0308]: mismatched types"));
        assert!(out.text.contains("expected `usize`, found `&str`"));
        assert!(out.text.contains("= note: expected type `usize`"));
        assert!(out.text.contains("[FULL_LOG: .airlock/logs/clippy.log]"));
    }

    #[test]
    fn test_cargo_check_preserves_error_context_across_blank_lines() {
        let raw = "\
warning: unused variable: `x`
  --> src/lib.rs:3:9
   |
3  |     let x = 1;
   |         ^ help: if this is intentional, prefix it with an underscore: `_x`
   |
   = note: `#[warn(unused_variables)]` on by default

error[E0425]: cannot find value `missing` in this scope
  --> src/lib.rs:10:5
   |
10 |     missing
   |     ^^^^^^^ not found in this scope

note: linker error details preserved after blank line
help: consider importing `crate::missing`
thread 'main' panicked at src/lib.rs:10:5

Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.42s
";
        let out = compress_command_output("cargo check", raw, None);
        assert_eq!(out.kind, CommandFilterKind::CargoCheckClippy);
        assert!(out.filter_applied);
        assert!(out.text.contains("note: linker error details preserved after blank line"));
        assert!(out.text.contains("help: consider importing `crate::missing`"));
        assert!(out.text.contains("thread 'main' panicked at src/lib.rs:10:5"));
        assert!(out.text.contains("Finished `dev` profile"));
    }

    #[test]
    fn test_vitest_tsc_compresses_passing_files_and_preserves_diffs_and_ts_codes() {
        let mut raw = String::new();
        for i in 0..8 {
            raw.push_str(&format!(" ✓ src/components/file_{i}.test.ts (6 tests) 10ms\n"));
        }
        raw.push_str(" FAIL  src/components/broken.test.ts > renders header\n");
        raw.push_str("AssertionError: expected 'Old' to be 'New'\n");
        raw.push_str("- Expected\n+ Received\n- New\n+ Old\n");
        raw.push_str("src/components/broken.ts(14,7): error TS2345: Argument of type 'string' is not assignable to parameter of type 'number'.\n");
        raw.push_str(" Test Files  1 failed | 8 passed (9)\n");

        let out = compress_command_output(
            "npx vitest run",
            &raw,
            Some(".airlock/logs/vitest.log"),
        );

        assert_eq!(out.kind, CommandFilterKind::VitestTsc);
        assert!(out.filter_applied);
        assert!(out.bytes_saved > 0);
        assert!(out.text.contains("8 passed test entries collapsed"));
        assert!(!out.text.contains("file_0.test.ts"));
        assert!(out.text.contains("AssertionError: expected 'Old' to be 'New'"));
        assert!(out.text.contains("error TS2345:"));
        assert!(out.text.contains("[FULL_LOG: .airlock/logs/vitest.log]"));
    }

    #[test]
    fn test_git_diff_compresses_lockfiles_and_compacts_hunk_headers() {
        let raw = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -10,6 +10,7 @@ fn main() -> Result<(), Box<dyn std::error::Error>> {
     println!(\"hello\");
+    println!(\"world\");
 }
diff --git a/Cargo.lock b/Cargo.lock
index 3333333..4444444 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,6 +1,8 @@
 [[package]]
 name = \"demo\"
-version = \"0.1.0\"
+version = \"0.2.0\"
+checksum = \"abcdef1234567890\"
+dependencies = [\"serde\"]
diff --git a/package-lock.json b/package-lock.json
index 5555555..6666666 100644
--- a/package-lock.json
+++ b/package-lock.json
@@ -1,4 +1,5 @@
-  \"version\": \"1.0.0\",
+  \"version\": \"1.1.0\",
+  \"lockfileVersion\": 3,
diff --git a/uv.lock b/uv.lock
index 7777777..8888888 100644
--- a/uv.lock
+++ b/uv.lock
@@ -1,3 +1,3 @@
-version = \"0.9.0\"
+version = \"0.9.1\"
";

        let out = compress_command_output(
            "git diff",
            raw,
            Some(".airlock/logs/diff.log"),
        );

        assert_eq!(out.kind, CommandFilterKind::GitStatusDiffLog);
        assert!(out.filter_applied);
        assert!(out.bytes_saved > 0);
        assert!(out.text.contains("@@ -10,6 +10,7 @@ fn main() -> Result<(), Box<dyn std::error::Error>> {\n"));
        assert!(!out.text.contains("index 1111111..2222222"));
        assert!(out.text.contains("Cargo.lock: [lockfile compressed: +3/-1 lines]"));
        assert!(out.text.contains("package-lock.json: [lockfile compressed: +2/-1 lines]"));
        assert!(out.text.contains("uv.lock: [lockfile compressed: +1/-1 lines]"));
        assert!(out.text.contains("[FULL_LOG: .airlock/logs/diff.log]"));
    }

    #[test]
    fn test_git_status_and_log_compression() {
        let status_raw = "\
On branch feat/bp-21
Changes not staged for commit:
  (use \"git add <file>...\" to update what will be committed)
  (use \"git restore <file>...\" to discard changes in working directory)
\tmodified:   src-tauri/src/command_filters.rs
";
        let status_out = compress_command_output("git status", status_raw, None);
        assert!(status_out.filter_applied);
        assert!(status_out.bytes_saved > 0);
        assert!(!status_out.text.contains("use \"git add"));
        assert!(status_out.text.contains("modified:   src-tauri/src/command_filters.rs"));

        let log_raw = "\
commit 1234567890abcdef1234567890abcdef12345678
Author: AirLock Dev <dev@example.com>
Date:   Sat Dec 5 10:00:00 2026 +0800

    feat: implement command filters
";
        let log_out = compress_command_output("git log -n 1", log_raw, None);
        assert!(log_out.filter_applied);
        assert!(log_out.bytes_saved > 0);
        assert!(log_out.text.contains("12345678 | AirLock Dev | Sat Dec 5 10:00:00 2026 +0800 | feat: implement command filters"));

        let show_stat_raw = "\
commit 1234567890abcdef1234567890abcdef12345678
Author: AirLock Dev <dev@example.com>
Date:   Sat Dec 5 10:00:00 2026 +0800

    feat: implement command filters

 src-tauri/src/command_filters.rs | 12 ++++++++----
 1 file changed, 8 insertions(+), 4 deletions(-)
";
        let show_stat_out = compress_command_output("git show --stat", show_stat_raw, None);
        assert!(!show_stat_out.filter_applied);
        assert_eq!(show_stat_out.text, show_stat_raw);
    }

    #[test]
    fn test_fail_open_on_unexpected_format_and_generic_commands() {
        let weird_cargo = "unexpected custom runner output line 1\nline 2 without test markers\n";
        let out = compress_command_output(
            "cargo test",
            weird_cargo,
            Some(".airlock/logs/raw.log"),
        );
        assert_eq!(out.kind, CommandFilterKind::CargoTest);
        assert!(!out.filter_applied);
        assert_eq!(out.text, weird_cargo);
        assert_eq!(out.bytes_saved, 0);
        assert!(!out.text.contains("[FULL_LOG:"));

        let generic_out = compress_command_output("echo hello", "hello\n", Some(".airlock/logs/g.log"));
        assert_eq!(generic_out.kind, CommandFilterKind::Generic);
        assert!(!generic_out.filter_applied);
        assert_eq!(generic_out.text, "hello\n");
        assert_eq!(generic_out.bytes_saved, 0);
        assert!(generic_out.structured_test.is_none());
    }

    #[test]
    fn test_structured_test_report_parsers_all_runners() {
        // 1. cargo test
        let cargo_raw = "\
running 3 tests
test foo::ok_one ... ok
test foo::ignored_one ... ignored
test foo::fail_one ... FAILED

failures:

---- foo::fail_one stdout ----
thread 'foo::fail_one' panicked at src/foo.rs:42:9:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.25s
";
        let cargo_rep = parse_structured_test_report("cargo test --lib", cargo_raw).unwrap();
        assert_eq!(cargo_rep.runner, "cargo_test");
        assert_eq!(cargo_rep.passed, 1);
        assert_eq!(cargo_rep.failed, 1);
        assert_eq!(cargo_rep.skipped, 1);
        assert_eq!(cargo_rep.duration_ms, Some(250));
        assert_eq!(cargo_rep.failures.len(), 1);
        assert_eq!(cargo_rep.failures[0].test, "foo::fail_one");
        assert_eq!(cargo_rep.failures[0].location.as_deref(), Some("src/foo.rs:42:9"));

        // 2. vitest
        let vitest_raw = "\
 FAIL  src/math.test.ts > adds numbers
AssertionError: expected 3 to be 4
 ❯ src/math.test.ts:12:5

 Tests  1 failed | 9 passed (10)
 Duration  1.42s
";
        let vitest_rep = parse_structured_test_report("npx vitest run", vitest_raw).unwrap();
        assert_eq!(vitest_rep.runner, "vitest");
        assert_eq!(vitest_rep.passed, 9);
        assert_eq!(vitest_rep.failed, 1);
        assert_eq!(vitest_rep.duration_ms, Some(1420));
        assert_eq!(vitest_rep.failures.len(), 1);
        assert_eq!(vitest_rep.failures[0].location.as_deref(), Some("src/math.test.ts:12:5"));

        // 3. pytest
        let pytest_raw = "\
=== short test summary info ===
FAILED tests/test_api.py::test_auth - AssertionError: expected 200
=== 1 failed, 5 passed, 1 skipped in 0.85s ===
";
        let pytest_rep = parse_structured_test_report("python -m pytest -q", pytest_raw).unwrap();
        assert_eq!(pytest_rep.runner, "pytest");
        assert_eq!(pytest_rep.passed, 5);
        assert_eq!(pytest_rep.failed, 1);
        assert_eq!(pytest_rep.skipped, 1);
        assert_eq!(pytest_rep.duration_ms, Some(850));
        assert_eq!(pytest_rep.failures[0].test, "tests/test_api.py::test_auth");

        // 4. go test
        let go_raw = "\
=== RUN   TestAlpha
--- PASS: TestAlpha (0.00s)
=== RUN   TestBeta
--- FAIL: TestBeta (0.01s)
    beta_test.go:18: expected 42, got 0
FAIL\tgithub.com/example/pkg\t0.150s
";
        let go_rep = parse_structured_test_report("go test ./...", go_raw).unwrap();
        assert_eq!(go_rep.runner, "go_test");
        assert_eq!(go_rep.passed, 1);
        assert_eq!(go_rep.failed, 1);
        assert_eq!(go_rep.duration_ms, Some(150));
        assert_eq!(go_rep.failures[0].test, "TestBeta");
        assert_eq!(go_rep.failures[0].location.as_deref(), Some("beta_test.go:18"));
    }
}
