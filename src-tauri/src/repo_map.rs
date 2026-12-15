//! BP-21 Pillar 4: Native `.gitignore`-aware repo-map & pre-flight token estimator.

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// Default token budget for the rendered repository map.
pub const DEFAULT_REPO_MAP_MAX_TOKENS: usize = 1500;

const MAX_SOURCE_READ_BYTES: u64 = 256 * 1024;
const MAX_SYMBOLS_PER_FILE: usize = 12;
const MAX_REPO_SYMBOL_CACHE_ENTRIES: usize = 5_000;
const MAX_REF_RANK_CANDIDATES: usize = 128;

#[derive(Debug, Clone)]
struct CachedRepoSymbols {
    mtime_ns: u128,
    len: u64,
    est_tokens: usize,
    symbols: Vec<String>,
}

static REPO_SYMBOL_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedRepoSymbols>>> = OnceLock::new();

fn repo_symbol_cache() -> &'static Mutex<HashMap<PathBuf, CachedRepoSymbols>> {
    REPO_SYMBOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Single file entry included in a [`RepoMapReport`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoMapEntry {
    pub rel_path: String,
    pub bytes: u64,
    pub est_tokens: usize,
    pub symbols: Vec<String>,
}

/// Bounded repository map report with pre-flight token estimates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoMapReport {
    pub total_files_scanned: usize,
    pub included_files: usize,
    pub truncated: bool,
    pub est_tokens: usize,
    pub max_tokens: usize,
    pub rendered: String,
    pub entries: Vec<RepoMapEntry>,
}

/// Fast, deterministic pre-flight token estimator (~4 characters per token).
pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        chars.saturating_add(3) / 4
    }
}

struct ScannedFile {
    rel_path: String,
    abs_path: PathBuf,
    bytes: u64,
    mtime_ns: u128,
    priority: u8,
    ref_score: usize,
}

fn is_ignored_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target"
                | "node_modules"
                | "dist"
                | "build"
                | "__pycache__"
                | "venv"
                | "coverage"
                | "vendor"
        )
}

fn is_sensitive_file(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name == "id_rsa"
        || name == "id_ed25519"
}

fn file_priority(rel_path: &str) -> u8 {
    let lower = rel_path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(lower.as_str());

    if matches!(
        file_name,
        "cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "go.mod"
            | "readme.md"
            | "lib.rs"
            | "main.rs"
            | "mod.rs"
            | "index.ts"
            | "index.tsx"
            | "main.ts"
            | "main.tsx"
            | "app.tsx"
            | "app.ts"
            | "main.py"
            | "app.py"
            | "main.go"
    ) {
        return 0;
    }

    let ext = file_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let in_src = lower.starts_with("src/") || lower.contains("/src/");
    match ext {
        "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi"
        | "go" => {
            if in_src {
                1
            } else {
                2
            }
        }
        "c" | "cc" | "cpp" | "h" | "hpp" | "java" | "kt" | "cs" | "rb" | "php" | "swift"
        | "sh" | "sql" | "css" | "scss" | "html" => 3,
        "md" | "toml" | "json" | "yaml" | "yml" => 4,
        _ => 5,
    }
}

fn is_public_ast_symbol(ext: &str, sym: &crate::semantic::CodeSymbol) -> bool {
    let sig = sym.signature.trim_start();
    match ext {
        "rs" => sym.depth <= 1 && (sig.starts_with("pub ") || sig.starts_with("pub(")),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
            sym.depth <= 1 && sig.starts_with("export ")
        }
        "py" | "pyi" => sym.depth == 0 && !sym.name.starts_with('_'),
        "go" => {
            sym.depth == 0
                && sym
                    .name
                    .chars()
                    .next()
                    .map(|c| c.is_uppercase())
                    .unwrap_or(false)
        }
        _ => sym.depth == 0,
    }
}

fn take_ident(raw: &str) -> Option<&str> {
    let trimmed = raw.trim_start();
    let end = trimmed
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(trimmed.len());
    if end == 0 {
        None
    } else {
        let ident = &trimmed[..end];
        if ident
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic() || c == '_')
            .unwrap_or(false)
        {
            Some(ident)
        } else {
            None
        }
    }
}

fn strip_rust_visibility(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix("pub ") {
        Some(rest.trim_start())
    } else if let Some(rest) = trimmed.strip_prefix("pub(") {
        let close = rest.find(')')?;
        Some(rest[close + 1..].trim_start())
    } else {
        None
    }
}

fn extract_symbols_lightweight(ext: &str, content: &str) -> Vec<String> {
    fn push_unique_symbol(out: &mut Vec<String>, kind: &str, name: &str) {
        if out.len() >= MAX_SYMBOLS_PER_FILE {
            return;
        }
        let label = format!("{kind} {name}");
        if !out.contains(&label) {
            out.push(label);
        }
    }

    let mut out = Vec::new();

    for line in content.lines() {
        if out.len() >= MAX_SYMBOLS_PER_FILE {
            break;
        }
        match ext {
            "rs" => {
                let Some(mut rest) = strip_rust_visibility(line) else {
                    continue;
                };
                for prefix in ["async ", "unsafe ", "extern \"C\" "] {
                    if let Some(next) = rest.strip_prefix(prefix) {
                        rest = next.trim_start();
                    }
                }
                if let Some(next) = rest.strip_prefix("const fn ") {
                    if let Some(name) = take_ident(next) {
                        push_unique_symbol(&mut out, "fn", name);
                    }
                    continue;
                }
                for (kw, kind) in [
                    ("fn ", "fn"),
                    ("struct ", "struct"),
                    ("enum ", "enum"),
                    ("trait ", "trait"),
                    ("type ", "type"),
                    ("const ", "const"),
                    ("static ", "static"),
                    ("mod ", "mod"),
                ] {
                    if let Some(next) = rest.strip_prefix(kw) {
                        if let Some(name) = take_ident(next) {
                            push_unique_symbol(&mut out, kind, name);
                        }
                        break;
                    }
                }
            }
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                let Some(mut rest) = line.trim_start().strip_prefix("export ") else {
                    continue;
                };
                rest = rest.trim_start();
                for prefix in ["default ", "declare ", "async ", "abstract "] {
                    if let Some(next) = rest.strip_prefix(prefix) {
                        rest = next.trim_start();
                    }
                }
                for (kw, kind) in [
                    ("function ", "fn"),
                    ("class ", "class"),
                    ("interface ", "interface"),
                    ("type ", "type"),
                    ("enum ", "enum"),
                    ("const ", "const"),
                    ("let ", "let"),
                    ("var ", "var"),
                ] {
                    if let Some(next) = rest.strip_prefix(kw) {
                        if let Some(name) = take_ident(next) {
                            push_unique_symbol(&mut out, kind, name);
                        }
                        break;
                    }
                }
            }
            "py" | "pyi" => {
                if line.starts_with(' ') || line.starts_with('\t') {
                    continue;
                }
                let rest = if let Some(next) = line.strip_prefix("async def ") {
                    Some(("fn", next))
                } else if let Some(next) = line.strip_prefix("def ") {
                    Some(("fn", next))
                } else {
                    line.strip_prefix("class ").map(|next| ("class", next))
                };
                if let Some((kind, next)) = rest {
                    if let Some(name) = take_ident(next) {
                        if !name.starts_with('_') {
                            push_unique_symbol(&mut out, kind, name);
                        }
                    }
                }
            }
            "go" => {
                if line.starts_with(' ') || line.starts_with('\t') {
                    continue;
                }
                if let Some(mut next) = line.strip_prefix("func ") {
                    next = next.trim_start();
                    if let Some(after_lparen) = next.strip_prefix('(') {
                        if let Some(close) = after_lparen.find(')') {
                            next = after_lparen[close + 1..].trim_start();
                        }
                    }
                    if let Some(name) = take_ident(next) {
                        if name
                            .chars()
                            .next()
                            .map(|c| c.is_uppercase())
                            .unwrap_or(false)
                        {
                            push_unique_symbol(&mut out, "fn", name);
                        }
                    }
                } else if let Some(next) = line.strip_prefix("type ") {
                    if let Some(name) = take_ident(next) {
                        if name
                            .chars()
                            .next()
                            .map(|c| c.is_uppercase())
                            .unwrap_or(false)
                        {
                            push_unique_symbol(&mut out, "type", name);
                        }
                    }
                }
            }
            _ => break,
        }
    }

    out
}

fn extract_public_symbols(ext: &str, content: &str) -> Vec<String> {
    let ext_lower = ext.trim_start_matches('.').to_ascii_lowercase();
    if let Some(ast_syms) = crate::semantic::extract_ast_symbols(&ext_lower, content) {
        let mut out = Vec::new();
        for sym in &ast_syms {
            if is_public_ast_symbol(&ext_lower, sym) {
                let label = format!("{} {}", sym.kind, sym.qualified_name);
                if !out.contains(&label) {
                    out.push(label);
                    if out.len() >= MAX_SYMBOLS_PER_FILE {
                        break;
                    }
                }
            }
        }
        if out.is_empty() {
            for sym in &ast_syms {
                if sym.depth == 0 {
                    let label = format!("{} {}", sym.kind, sym.qualified_name);
                    if !out.contains(&label) {
                        out.push(label);
                        if out.len() >= MAX_SYMBOLS_PER_FILE {
                            break;
                        }
                    }
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    extract_symbols_lightweight(&ext_lower, content)
}

fn build_entry(file: &ScannedFile) -> RepoMapEntry {
    if let Ok(guard) = repo_symbol_cache().lock() {
        if let Some(cached) = guard.get(&file.abs_path) {
            if cached.mtime_ns == file.mtime_ns && cached.len == file.bytes {
                return RepoMapEntry {
                    rel_path: file.rel_path.clone(),
                    bytes: file.bytes,
                    est_tokens: cached.est_tokens,
                    symbols: cached.symbols.clone(),
                };
            }
        }
    }

    let ext = file
        .abs_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    let mut est_tokens = (file.bytes as usize).saturating_add(3) / 4;
    let mut symbols = Vec::new();

    if file.bytes > 0 && file.bytes <= MAX_SOURCE_READ_BYTES && !is_sensitive_file(&file.rel_path) {
        if let Ok(raw_bytes) = fs::read(&file.abs_path) {
            let sample_len = raw_bytes.len().min(1024);
            let is_binary = raw_bytes[..sample_len].contains(&0);
            if !is_binary {
                if let Ok(text) = std::str::from_utf8(&raw_bytes) {
                    est_tokens = estimate_tokens(text);
                    if !ext.is_empty() {
                        symbols = extract_public_symbols(ext, text);
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = repo_symbol_cache().lock() {
        if guard.len() >= MAX_REPO_SYMBOL_CACHE_ENTRIES && !guard.contains_key(&file.abs_path) {
            guard.clear();
        }
        guard.insert(
            file.abs_path.clone(),
            CachedRepoSymbols {
                mtime_ns: file.mtime_ns,
                len: file.bytes,
                est_tokens,
                symbols: symbols.clone(),
            },
        );
    }

    RepoMapEntry {
        rel_path: file.rel_path.clone(),
        bytes: file.bytes,
        est_tokens,
        symbols,
    }
}

fn extract_symbol_ident(label: &str) -> Option<&str> {
    let raw = label.split_whitespace().last()?;
    let ident = raw
        .rsplit(|c| c == ':' || c == '.')
        .next()
        .unwrap_or(raw)
        .trim();
    if ident.len() >= 3
        && ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        Some(ident)
    } else {
        None
    }
}

fn accumulate_cross_file_refs(
    file_idx: usize,
    text: &str,
    sym_to_defs: &HashMap<String, Vec<usize>>,
    ref_scores: &mut [usize],
) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut seen_in_file: HashSet<&str> = HashSet::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if i - start >= 3 {
                let tok = &text[start..i];
                if let Some(defs) = sym_to_defs.get(tok) {
                    if seen_in_file.insert(tok) {
                        for &def_idx in defs {
                            if def_idx != file_idx {
                                ref_scores[def_idx] = ref_scores[def_idx].saturating_add(1);
                            }
                        }
                    }
                }
            }
        } else {
            i += 1;
        }
    }
}

fn apply_cross_file_ref_boost(scanned: &mut [ScannedFile]) {
    let candidate_indices: Vec<usize> = scanned
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.priority <= 2
                && f.bytes > 0
                && f.bytes <= MAX_SOURCE_READ_BYTES
                && !is_sensitive_file(&f.rel_path)
        })
        .take(MAX_REF_RANK_CANDIDATES)
        .map(|(idx, _)| idx)
        .collect();

    if candidate_indices.len() < 2 {
        return;
    }

    let mut sym_to_defs: HashMap<String, Vec<usize>> = HashMap::new();
    for &idx in &candidate_indices {
        let entry = build_entry(&scanned[idx]);
        for label in &entry.symbols {
            if let Some(ident) = extract_symbol_ident(label) {
                let defs = sym_to_defs.entry(ident.to_string()).or_default();
                if !defs.contains(&idx) {
                    defs.push(idx);
                }
            }
        }
    }

    if sym_to_defs.is_empty() {
        return;
    }

    let mut ref_scores = vec![0usize; scanned.len()];
    for &idx in &candidate_indices {
        if let Ok(raw_bytes) = fs::read(&scanned[idx].abs_path) {
            let sample_len = raw_bytes.len().min(1024);
            if raw_bytes[..sample_len].contains(&0) {
                continue;
            }
            if let Ok(text) = std::str::from_utf8(&raw_bytes) {
                accumulate_cross_file_refs(idx, text, &sym_to_defs, &mut ref_scores);
            }
        }
    }

    for &idx in &candidate_indices {
        scanned[idx].ref_score = ref_scores[idx];
    }
}

fn render_entry_line(entry: &RepoMapEntry) -> String {
    if entry.symbols.is_empty() {
        format!(
            "- {} ({}B, ~{}t)",
            entry.rel_path, entry.bytes, entry.est_tokens
        )
    } else {
        format!(
            "- {} ({}B, ~{}t): {}",
            entry.rel_path,
            entry.bytes,
            entry.est_tokens,
            entry.symbols.join(", ")
        )
    }
}

fn format_header(included: usize, total: usize, max_tokens: usize, truncated: bool) -> String {
    let suffix = if truncated { " [truncated]" } else { "" };
    format!("# Repo Map ({included}/{total} files, budget: {max_tokens}t){suffix}\n")
}

fn format_footer(omitted: usize, max_tokens: usize) -> String {
    format!("... {omitted} more files omitted (max_tokens={max_tokens})\n")
}

/// Builds a `.gitignore`-aware, deterministically ordered repository map bounded to `max_tokens`.
pub fn build_repo_map(root_dir: &Path, max_tokens: usize) -> Result<RepoMapReport, String> {
    if !root_dir.exists() {
        return Err(format!(
            "Direktori workspace tidak ditemukan: {}",
            root_dir.display()
        ));
    }
    if !root_dir.is_dir() {
        return Err(format!(
            "Path bukan direktori workspace: {}",
            root_dir.display()
        ));
    }

    let mut builder = WalkBuilder::new(root_dir);
    builder
        .hidden(true)
        .ignore(true)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                return !is_ignored_dir(&name);
            }
            true
        });

    let mut scanned = Vec::new();
    for result in builder.build() {
        let Ok(entry) = result else {
            continue;
        };
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let abs_path = entry.into_path();
        let Ok(rel) = abs_path.strip_prefix(root_dir) else {
            continue;
        };
        let rel_path = rel.to_string_lossy().replace('\\', "/");
        if rel_path.is_empty() {
            continue;
        }
        let (bytes, mtime_ns) = fs::metadata(&abs_path)
            .map(|m| (m.len(), file_mtime_ns(&m)))
            .unwrap_or((0, 0));
        let priority = file_priority(&rel_path);
        scanned.push(ScannedFile {
            rel_path,
            abs_path,
            bytes,
            mtime_ns,
            priority,
            ref_score: 0,
        });
    }

    scanned.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    if max_tokens > 0 {
        apply_cross_file_ref_boost(&mut scanned);
        scanned.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.ref_score.cmp(&a.ref_score))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
    }

    let total_files_scanned = scanned.len();
    let mut included_entries = Vec::new();
    let mut body = String::new();
    let mut truncated = false;

    if max_tokens == 0 {
        truncated = total_files_scanned > 0;
    } else {
        for item in &scanned {
            let entry = build_entry(item);
            let line = render_entry_line(&entry);
            let next_included = included_entries.len() + 1;
            let remaining_after = total_files_scanned.saturating_sub(next_included);
            let would_truncate = remaining_after > 0;

            let mut candidate = String::with_capacity(body.len() + line.len() + 160);
            candidate.push_str(&format_header(
                next_included,
                total_files_scanned,
                max_tokens,
                would_truncate,
            ));
            candidate.push_str(&body);
            candidate.push_str(&line);
            candidate.push('\n');
            if would_truncate {
                candidate.push_str(&format_footer(remaining_after, max_tokens));
            }

            if estimate_tokens(&candidate) > max_tokens {
                truncated = true;
                break;
            }

            body.push_str(&line);
            body.push('\n');
            included_entries.push(entry);
        }
    }

    let included_files = included_entries.len();
    let omitted = total_files_scanned.saturating_sub(included_files);
    if omitted > 0 {
        truncated = true;
    }

    let rendered = if max_tokens == 0 {
        String::new()
    } else {
        let mut out = format_header(included_files, total_files_scanned, max_tokens, truncated);
        out.push_str(&body);
        if truncated {
            out.push_str(&format_footer(omitted, max_tokens));
        }
        if estimate_tokens(&out) > max_tokens {
            let max_chars = max_tokens.saturating_mul(4);
            out = out.chars().take(max_chars).collect();
        }
        out
    };

    let est_tokens = estimate_tokens(&rendered);

    Ok(RepoMapReport {
        total_files_scanned,
        included_files,
        truncated,
        est_tokens,
        max_tokens,
        rendered,
        entries: included_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "airlock_repo_map_{label}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_estimate_tokens_deterministic() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("a"), 1);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        let sample = "pub fn build_repo_map(root_dir: &Path, max_tokens: usize)";
        assert_eq!(estimate_tokens(sample), estimate_tokens(sample));
    }

    #[test]
    fn test_respects_gitignore_and_skips_hidden_dirs() {
        let dir = fresh_temp_dir("gitignore");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("ignored_dir")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(dir.join(".airlock")).unwrap();

        fs::write(dir.join(".gitignore"), "ignored_dir/\n*.generated.rs\n").unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn active_fn() {}\n").unwrap();
        fs::write(dir.join("src/foo.generated.rs"), "pub fn gen_fn() {}\n").unwrap();
        fs::write(dir.join("ignored_dir/skip.rs"), "pub fn skipped() {}\n").unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dir.join("target/debug/out.rs"), "pub fn target_fn() {}\n").unwrap();
        fs::write(dir.join("node_modules/pkg/index.js"), "export const x = 1;\n").unwrap();
        fs::write(dir.join(".airlock/HANDOFF.md"), "# handoff\n").unwrap();

        let report = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        let paths: Vec<&str> = report.entries.iter().map(|e| e.rel_path.as_str()).collect();

        assert_eq!(paths, vec!["src/lib.rs"]);
        assert_eq!(report.total_files_scanned, 1);
        assert_eq!(report.included_files, 1);
        assert!(!report.truncated);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_extracts_rust_and_ts_symbols() {
        let dir = fresh_temp_dir("symbols");
        fs::create_dir_all(dir.join("src")).unwrap();

        fs::write(
            dir.join("src/lib.rs"),
            r#"
pub struct RepoIndex {
    pub count: usize,
}

pub fn build_index(limit: usize) -> usize {
    private_helper(limit)
}

fn private_helper(x: usize) -> usize {
    x + 1
}
"#,
        )
        .unwrap();

        fs::write(
            dir.join("src/client.ts"),
            r#"
export interface ClientConfig {
    endpoint: string;
}

export class HubClient {
    connect() {}
}

export function createClient(cfg: ClientConfig): HubClient {
    return new HubClient();
}

function internalOnly() {}
"#,
        )
        .unwrap();

        let report = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        let rs_entry = report
            .entries
            .iter()
            .find(|e| e.rel_path == "src/lib.rs")
            .expect("src/lib.rs entry");
        let ts_entry = report
            .entries
            .iter()
            .find(|e| e.rel_path == "src/client.ts")
            .expect("src/client.ts entry");

        let rs_joined = rs_entry.symbols.join(" | ");
        assert!(rs_joined.contains("RepoIndex"), "got: {rs_joined}");
        assert!(rs_joined.contains("build_index"), "got: {rs_joined}");
        assert!(!rs_joined.contains("private_helper"), "got: {rs_joined}");

        let ts_joined = ts_entry.symbols.join(" | ");
        assert!(ts_joined.contains("ClientConfig"), "got: {ts_joined}");
        assert!(ts_joined.contains("HubClient"), "got: {ts_joined}");
        assert!(ts_joined.contains("createClient"), "got: {ts_joined}");
        assert!(!ts_joined.contains("internalOnly"), "got: {ts_joined}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_strict_max_tokens_truncation() {
        let dir = fresh_temp_dir("truncation");
        fs::create_dir_all(dir.join("src")).unwrap();
        for idx in 0..20 {
            fs::write(
                dir.join(format!("src/module_{idx:02}.rs")),
                format!("pub fn exported_handler_{idx:02}(input: &str) -> usize {{ input.len() }}\n"),
            )
            .unwrap();
        }

        let budget = 80;
        let report = build_repo_map(&dir, budget).unwrap();

        assert_eq!(report.total_files_scanned, 20);
        assert!(report.truncated);
        assert!(report.included_files < report.total_files_scanned);
        assert!(report.included_files > 0);
        assert_eq!(report.max_tokens, budget);
        assert!(
            report.est_tokens <= budget,
            "est_tokens {} exceeded budget {}",
            report.est_tokens,
            budget
        );
        assert_eq!(report.est_tokens, estimate_tokens(&report.rendered));
        assert!(report.rendered.contains("more files omitted"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_deterministic_ordering_and_entrypoint_priority() {
        let dir = fresh_temp_dir("deterministic");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("docs")).unwrap();

        fs::write(dir.join("docs/notes.txt"), "misc notes\n").unwrap();
        fs::write(dir.join("src/zeta.rs"), "pub fn zeta() {}\n").unwrap();
        fs::write(dir.join("src/alpha.rs"), "pub fn alpha() {}\n").unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn entry() {}\n").unwrap();
        fs::write(dir.join("README.md"), "# Project\n").unwrap();

        let first = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        let second = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        assert_eq!(first, second);

        let paths: Vec<&str> = first.entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "README.md",
                "src/lib.rs",
                "src/alpha.rs",
                "src/zeta.rs",
                "docs/notes.txt",
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_symbol_cache_reuses_and_invalidates_on_change() {
        let dir = fresh_temp_dir("symbol_cache");
        fs::create_dir_all(dir.join("src")).unwrap();
        let file_path = dir.join("src/cached_mod.rs");
        fs::write(&file_path, "pub fn initial_symbol() {}\n").unwrap();

        let first = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        assert_eq!(first.entries.len(), 1);
        assert!(first.entries[0]
            .symbols
            .iter()
            .any(|s| s.contains("initial_symbol")));

        let warm = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        assert_eq!(first, warm);

        fs::write(
            &file_path,
            "pub fn updated_symbol_with_different_len() {}\n",
        )
        .unwrap();
        let refreshed = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        assert!(refreshed.entries[0]
            .symbols
            .iter()
            .any(|s| s.contains("updated_symbol_with_different_len")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cross_file_reference_frequency_boosts_core_module() {
        let dir = fresh_temp_dir("ref_boost");
        fs::create_dir_all(dir.join("src")).unwrap();

        fs::write(
            dir.join("src/alpha.rs"),
            "pub fn run_alpha(k: SharedKernel) { let _ = k; }\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/beta.rs"),
            "pub fn run_beta(k: SharedKernel) { let _ = k; }\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/zeta_core.rs"),
            "pub struct SharedKernel { pub id: u64 }\n",
        )
        .unwrap();

        let report = build_repo_map(&dir, DEFAULT_REPO_MAP_MAX_TOKENS).unwrap();
        let paths: Vec<&str> = report.entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["src/zeta_core.rs", "src/alpha.rs", "src/beta.rs"]
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
