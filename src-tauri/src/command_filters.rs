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
    GitStatusDiffLog,
    Generic,
}

impl CommandFilterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CargoTest => "cargo_test",
            Self::CargoCheckClippy => "cargo_check_clippy",
            Self::VitestTsc => "vitest_tsc",
            Self::GitStatusDiffLog => "git_status_diff_log",
            Self::Generic => "generic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilteredOutput {
    pub kind: CommandFilterKind,
    pub text: String,
    pub raw_bytes: usize,
    pub compressed_bytes: usize,
    pub bytes_saved: usize,
    pub filter_applied: bool,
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

fn git_hunk_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(@@\s+-\d+(?:,\d+)?\s+\+\d+(?:,\d+)?\s+@@)(.*)$").expect("valid git hunk re")
    })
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
        "vitest" | "tsc" => CommandFilterKind::VitestTsc,
        "npm" | "pnpm" | "yarn" | "bun" => {
            if rest.iter().any(|t| {
                matches!(
                    *t,
                    "test" | "vitest" | "tsc" | "typecheck" | "type-check" | "check-types"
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
                    block = DiagBlock::None;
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
            DiagBlock::None => {
                if trimmed.starts_with("Finished ") {
                    summary_lines.push(line.clone());
                }
            }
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
    let hunk_re = git_hunk_re();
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
                if let Some(cap) = hunk_re.captures(line) {
                    if !cap[2].trim().is_empty() {
                        out.push(cap[1].to_string());
                        changed = true;
                        continue;
                    }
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

fn apply_filter_inner(kind: CommandFilterKind, raw_output: &str) -> Option<String> {
    match kind {
        CommandFilterKind::CargoTest => filter_cargo_test(raw_output),
        CommandFilterKind::CargoCheckClippy => filter_cargo_check_clippy(raw_output),
        CommandFilterKind::VitestTsc => filter_vitest_tsc(raw_output),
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

    if raw_output.is_empty() || kind == CommandFilterKind::Generic {
        return FilteredOutput {
            kind,
            text: raw_output.to_string(),
            raw_bytes,
            compressed_bytes: raw_bytes,
            bytes_saved: 0,
            filter_applied: false,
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
        assert!(out.text.contains("@@ -10,6 +10,7 @@\n"));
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
    }
}
