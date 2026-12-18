//! BP-21 Pillar 2: In-process structural AST search & safe rewrite (tree-sitter + similar).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use similar::TextDiff;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StructuralMatch {
    pub rel_path: String,
    pub line: usize,
    pub end_line: usize,
    pub matched_text: String,
    pub captures: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RewriteFilePreview {
    pub rel_path: String,
    pub match_count: usize,
    pub unified_diff: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StructuralRewriteReport {
    pub dry_run: bool,
    pub files_matched: usize,
    pub total_matches: usize,
    pub previews: Vec<RewriteFilePreview>,
}

/// Planned single-file structural rewrite with original & rewritten contents
/// for transactional pre-flight validation, snapshot recording, and atomic commit.
#[derive(Debug, Clone)]
pub struct PlannedFileRewrite {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub original: String,
    pub new_content: String,
    pub match_count: usize,
    pub unified_diff: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternPart {
    Literal(String),
    SingleVar(String),
    VariadicVar(Option<String>),
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    parts: Vec<PatternPart>,
    starts_with_quote: bool,
}

#[derive(Debug, Clone)]
struct RawMatch {
    start_byte: usize,
    end_byte: usize,
    captures: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExcludedKind {
    Comment,
    StringLiteral,
}

#[derive(Debug, Clone, Copy)]
struct ExcludedSpan {
    start: usize,
    end: usize,
    kind: ExcludedKind,
}

/// Search files under `root_dir` for structural pattern matches using `$VAR` (single expr/ident)
/// and `$$$` / `$$$NAME` (variadic multi-arg) metavariables while skipping comments and strings.
pub fn structural_search(
    root_dir: &Path,
    pattern: &str,
    ext_filter: Option<&str>,
    max_results: usize,
) -> Result<Vec<StructuralMatch>, String> {
    let compiled = CompiledPattern::parse(pattern)?;
    let files = collect_candidate_files(root_dir, ext_filter)?;
    let mut results = Vec::new();

    for (rel_path, abs_path) in files {
        let Ok(content) = fs::read_to_string(&abs_path) else {
            continue;
        };
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let raw_matches = find_matches_in_source(&compiled, ext, &content);
        if raw_matches.is_empty() {
            continue;
        }
        let line_starts = compute_line_starts(&content);
        for m in raw_matches {
            let line = byte_offset_to_line(&line_starts, m.start_byte);
            let end_offset = if m.end_byte > m.start_byte {
                m.end_byte - 1
            } else {
                m.start_byte
            };
            let end_line = byte_offset_to_line(&line_starts, end_offset);
            results.push(StructuralMatch {
                rel_path: rel_path.clone(),
                line,
                end_line,
                matched_text: content[m.start_byte..m.end_byte].to_string(),
                captures: m.captures,
            });
            if max_results > 0 && results.len() >= max_results {
                return Ok(results);
            }
        }
    }

    Ok(results)
}

/// Rewrite structural pattern matches under `root_dir` using `replacement` template.
/// Produces unified diff previews via `similar::TextDiff`; when `dry_run == false`,
/// writes updated files atomically.
pub fn structural_rewrite(
    root_dir: &Path,
    pattern: &str,
    replacement: &str,
    ext_filter: Option<&str>,
    dry_run: bool,
) -> Result<StructuralRewriteReport, String> {
    let compiled = CompiledPattern::parse(pattern)?;
    let files = collect_candidate_files(root_dir, ext_filter)?;

    let mut previews = Vec::new();
    let mut total_matches = 0usize;

    for (rel_path, abs_path) in files {
        let Ok(content) = fs::read_to_string(&abs_path) else {
            continue;
        };
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let raw_matches = find_matches_in_source(&compiled, ext, &content);
        if raw_matches.is_empty() {
            continue;
        }

        let new_content = apply_rewrites(&content, &raw_matches, replacement);
        if new_content == content {
            continue;
        }

        let unified_diff = TextDiff::from_lines(&content, &new_content)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{}", rel_path), &format!("b/{}", rel_path))
            .to_string();

        if !dry_run {
            atomic_write_file(&abs_path, &new_content)?;
        }

        let match_count = raw_matches.len();
        total_matches += match_count;
        previews.push(RewriteFilePreview {
            rel_path,
            match_count,
            unified_diff,
        });
    }

    Ok(StructuralRewriteReport {
        dry_run,
        files_matched: previews.len(),
        total_matches,
        previews,
    })
}

/// Plans structural rewrites under `root_dir` without modifying any file on disk.
/// Callers can validate paths, record rollback snapshots, and commit atomically.
pub fn plan_structural_rewrite(
    root_dir: &Path,
    pattern: &str,
    replacement: &str,
    ext_filter: Option<&str>,
    max_files: usize,
) -> Result<Vec<PlannedFileRewrite>, String> {
    let compiled = CompiledPattern::parse(pattern)?;
    let files = collect_candidate_files(root_dir, ext_filter)?;
    let mut planned = Vec::new();

    for (rel_path, abs_path) in files {
        let Ok(content) = fs::read_to_string(&abs_path) else {
            continue;
        };
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let raw_matches = find_matches_in_source(&compiled, ext, &content);
        if raw_matches.is_empty() {
            continue;
        }

        let new_content = apply_rewrites(&content, &raw_matches, replacement);
        if new_content == content {
            continue;
        }

        let unified_diff = TextDiff::from_lines(&content, &new_content)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{}", rel_path), &format!("b/{}", rel_path))
            .to_string();

        planned.push(PlannedFileRewrite {
            rel_path,
            abs_path,
            original: content,
            new_content,
            match_count: raw_matches.len(),
            unified_diff,
        });

        if max_files > 0 && planned.len() >= max_files {
            break;
        }
    }

    Ok(planned)
}

impl CompiledPattern {
    fn parse(pattern: &str) -> Result<Self, String> {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return Err("Structural pattern cannot be empty.".to_string());
        }

        let bytes = trimmed.as_bytes();
        let mut parts = Vec::new();
        let mut lit_buf = String::new();
        let mut i = 0usize;

        while i < bytes.len() {
            if bytes[i] == b'$' {
                if bytes[i..].starts_with(b"$$$") {
                    if !lit_buf.is_empty() {
                        parts.push(PatternPart::Literal(std::mem::take(&mut lit_buf)));
                    }
                    i += 3;
                    let name_start = i;
                    while i < bytes.len() && is_metavar_char(bytes[i], i == name_start) {
                        i += 1;
                    }
                    let name = if i > name_start {
                        Some(trimmed[name_start..i].to_string())
                    } else {
                        None
                    };
                    parts.push(PatternPart::VariadicVar(name));
                    continue;
                }

                if i + 1 < bytes.len() && is_metavar_char(bytes[i + 1], true) {
                    if !lit_buf.is_empty() {
                        parts.push(PatternPart::Literal(std::mem::take(&mut lit_buf)));
                    }
                    i += 1;
                    let name_start = i;
                    while i < bytes.len() && is_metavar_char(bytes[i], i == name_start) {
                        i += 1;
                    }
                    let name = trimmed[name_start..i].to_string();
                    parts.push(PatternPart::SingleVar(name));
                    continue;
                }
            }

            let ch = trimmed[i..].chars().next().unwrap();
            lit_buf.push(ch);
            i += ch.len_utf8();
        }

        if !lit_buf.is_empty() {
            parts.push(PatternPart::Literal(lit_buf));
        }

        if parts.is_empty() {
            return Err("Structural pattern produced no tokens.".to_string());
        }

        let starts_with_quote = matches!(
            trimmed.as_bytes().first().copied(),
            Some(b'"') | Some(b'\'') | Some(b'`')
        );

        Ok(Self {
            parts,
            starts_with_quote,
        })
    }
}

fn is_metavar_char(b: u8, first: bool) -> bool {
    if first {
        b.is_ascii_uppercase() || b == b'_'
    } else {
        b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_matches_in_source(
    pattern: &CompiledPattern,
    ext: &str,
    source: &str,
) -> Vec<RawMatch> {
    let prefilter_anchor = pattern
        .parts
        .iter()
        .filter_map(|part| match part {
            PatternPart::Literal(s) => Some(s.as_str()),
            _ => None,
        })
        .flat_map(|lit| lit.split_whitespace())
        .filter(|tok| !tok.is_empty())
        .max_by_key(|tok| tok.len());
    if let Some(anchor) = prefilter_anchor {
        if !source.contains(anchor) {
            return Vec::new();
        }
    }

    let ctx = SourceAstContext::build(ext, source);
    let mut matches = Vec::new();
    let bytes = source.as_bytes();
    let mut pos = 0usize;

    let first_lit = match pattern.parts.first() {
        Some(PatternPart::Literal(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    let mut next_anchor_byte = if first_lit.is_none() {
        prefilter_anchor.and_then(|anchor| source.find(anchor))
    } else {
        None
    };

    while pos < bytes.len() {
        if let Some(lit) = first_lit {
            let anchor = lit.split_whitespace().next().unwrap_or(lit);
            if !anchor.is_empty() {
                if let Some(rel) = source[pos..].find(anchor) {
                    pos += rel;
                } else {
                    break;
                }
            }
        } else {
            if let Some(anchor) = prefilter_anchor {
                let valid = match next_anchor_byte {
                    Some(idx) if idx >= pos => true,
                    _ => {
                        next_anchor_byte = source[pos..].find(anchor).map(|rel| pos + rel);
                        next_anchor_byte.is_some()
                    }
                };
                if !valid {
                    break;
                }
            }
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
        }

        if !ctx.is_excluded(pos, pattern.starts_with_quote) {
            if let Some((end_byte, captures)) = try_match_at(source, pos, &pattern.parts) {
                if end_byte > pos
                    && check_word_boundaries(bytes, pos, end_byte, &pattern.parts)
                    && !ctx.match_overlaps_comment(pos, end_byte)
                    && ctx.is_ast_boundary_aligned(pos, end_byte)
                {
                    matches.push(RawMatch {
                        start_byte: pos,
                        end_byte,
                        captures,
                    });
                    pos = end_byte;
                    continue;
                }
            }
        }

        // Advance to the next candidate boundary (or by one UTF-8 character).
        if first_lit.is_none() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
            while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
        } else {
            let step = source[pos..].chars().next().map_or(1, |c| c.len_utf8());
            pos += step;
        }
    }

    matches
}

fn check_word_boundaries(
    bytes: &[u8],
    start: usize,
    end: usize,
    parts: &[PatternPart],
) -> bool {
    let starts_ident = match parts.first() {
        Some(PatternPart::Literal(s)) => s.as_bytes().first().copied().is_some_and(is_ident_byte),
        Some(PatternPart::SingleVar(_)) => true,
        _ => false,
    };
    if starts_ident && start > 0 && is_ident_byte(bytes[start - 1]) {
        return false;
    }

    let ends_ident = match parts.last() {
        Some(PatternPart::Literal(s)) => s.as_bytes().last().copied().is_some_and(is_ident_byte),
        Some(PatternPart::SingleVar(_)) => true,
        _ => false,
    };
    !(ends_ident && end < bytes.len() && is_ident_byte(bytes[end]))
}

fn try_match_at(
    source: &str,
    start: usize,
    parts: &[PatternPart],
) -> Option<(usize, BTreeMap<String, String>)> {
    let mut captures = BTreeMap::new();
    let end = match_parts(source, start, parts, 0, &mut captures)?;
    Some((end, captures))
}

fn match_parts(
    source: &str,
    pos: usize,
    parts: &[PatternPart],
    idx: usize,
    captures: &mut BTreeMap<String, String>,
) -> Option<usize> {
    if idx >= parts.len() {
        return Some(pos);
    }

    match &parts[idx] {
        PatternPart::Literal(lit) => {
            let next_pos = match_literal(source, pos, lit)?;
            match_parts(source, next_pos, parts, idx + 1, captures)
        }
        PatternPart::SingleVar(name) => {
            let ws_skipped = skip_inline_ws(source, pos);
            let next_lit = match parts.get(idx + 1) {
                Some(PatternPart::Literal(s)) => Some(s.as_str()),
                _ => None,
            };

            let end_expr = if let Some(delim) = next_lit {
                scan_single_expr_until(source, ws_skipped, delim)?
            } else {
                scan_standalone_single_expr(source, ws_skipped)?
            };

            let captured = source[ws_skipped..end_expr].trim().to_string();
            if captured.is_empty() {
                return None;
            }
            if let Some(existing) = captures.get(name) {
                if existing != &captured {
                    return None;
                }
                return match_parts(source, end_expr, parts, idx + 1, captures);
            }

            captures.insert(name.clone(), captured);
            let res = match_parts(source, end_expr, parts, idx + 1, captures);
            if res.is_none() {
                captures.remove(name);
            }
            res
        }
        PatternPart::VariadicVar(opt_name) => {
            let next_lit = match parts.get(idx + 1) {
                Some(PatternPart::Literal(s)) => Some(s.as_str()),
                _ => None,
            };
            let end_var = if let Some(delim) = next_lit {
                scan_variadic_until(source, pos, delim)?
            } else {
                // Without a trailing delimiter, match until end of line.
                let bytes = source.as_bytes();
                let mut cursor = pos;
                while cursor < bytes.len() && bytes[cursor] != b'\n' {
                    cursor += 1;
                }
                cursor
            };

            let captured = source[pos..end_var].trim().to_string();
            let key = opt_name
                .clone()
                .unwrap_or_else(|| "$$$".to_string());
            if let Some(existing) = captures.get(&key) {
                if existing != &captured {
                    return None;
                }
                return match_parts(source, end_var, parts, idx + 1, captures);
            }

            captures.insert(key.clone(), captured);
            let res = match_parts(source, end_var, parts, idx + 1, captures);
            if res.is_none() {
                captures.remove(&key);
            }
            res
        }
    }
}

fn match_literal(source: &str, pos: usize, lit: &str) -> Option<usize> {
    let s_bytes = source.as_bytes();
    let l_bytes = lit.as_bytes();
    let mut si = pos;
    let mut li = 0usize;

    while li < l_bytes.len() {
        if l_bytes[li].is_ascii_whitespace() {
            while li < l_bytes.len() && l_bytes[li].is_ascii_whitespace() {
                li += 1;
            }
            let ws_start = si;
            while si < s_bytes.len() && s_bytes[si].is_ascii_whitespace() {
                si += 1;
            }
            // Allow optional whitespace around punctuation, require >=1 whitespace between ident tokens.
            let prev_ident = ws_start > pos && is_ident_byte(s_bytes[ws_start - 1]);
            let next_ident = si < s_bytes.len() && is_ident_byte(s_bytes[si]);
            if prev_ident && next_ident && si == ws_start {
                return None;
            }
            continue;
        }

        if si >= s_bytes.len() || s_bytes[si] != l_bytes[li] {
            return None;
        }
        si += 1;
        li += 1;
    }

    Some(si)
}

fn skip_inline_ws(source: &str, mut pos: usize) -> usize {
    let bytes = source.as_bytes();
    while pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
        pos += 1;
    }
    pos
}

fn scan_single_expr_until(source: &str, start: usize, delim: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut depth_paren = 0usize;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut in_string: Option<u8> = None;

    while i < bytes.len() {
        if in_string.is_none()
            && depth_paren == 0
            && depth_bracket == 0
            && depth_brace == 0
        {
            if i > start && match_literal(source, i, delim).is_some() {
                return Some(i);
            }
            // A single metavariable cannot cross top-level commas, semicolons, or unmatched closers.
            if matches!(bytes[i], b',' | b';' | b')' | b']' | b'}' | b'\n') {
                return None;
            }
        }

        let b = bytes[i];
        if let Some(q) = in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_string = None;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' | b'`' => in_string = Some(b),
            b'\'' => {
                // Distinguish Rust lifetimes (`'a`) from char/JS string literals.
                if i + 2 < bytes.len()
                    && bytes[i + 1] != b'\''
                    && (bytes[i + 2] == b'\'' || (bytes[i + 1] == b'\\' && i + 3 < bytes.len()))
                {
                    in_string = Some(b'\'');
                }
            }
            b'(' => depth_paren += 1,
            b')' => depth_paren = depth_paren.saturating_sub(1),
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }

    None
}

fn scan_standalone_single_expr(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if start >= bytes.len() {
        return None;
    }

    let mut i = start;
    // Allow leading unary operators like `&`, `*`, `!`, `-`.
    while i < bytes.len() && matches!(bytes[i], b'&' | b'*' | b'!' | b'-') {
        i += 1;
    }
    if i >= bytes.len() || !is_ident_byte(bytes[i]) {
        return None;
    }
    while i < bytes.len() && is_ident_byte(bytes[i]) {
        i += 1;
    }

    // Consume chained field/path access or balanced call/index suffixes.
    loop {
        if i + 1 < bytes.len() && &bytes[i..i + 2] == b"::" {
            i += 2;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
        } else if i < bytes.len() && bytes[i] == b'.' && i + 1 < bytes.len() && is_ident_byte(bytes[i + 1]) {
            i += 1;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
        } else if i < bytes.len() && matches!(bytes[i], b'(' | b'[') {
            let open = bytes[i];
            let close = if open == b'(' { b')' } else { b']' };
            let mut depth = 1usize;
            i += 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == open {
                    depth += 1;
                } else if bytes[i] == close {
                    depth -= 1;
                }
                i += 1;
            }
            if depth > 0 {
                return None;
            }
        } else {
            break;
        }
    }

    if i > start { Some(i) } else { None }
}

fn scan_variadic_until(source: &str, start: usize, delim: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut depth_paren = 0usize;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut in_string: Option<u8> = None;

    while i < bytes.len() {
        if in_string.is_none()
            && depth_paren == 0
            && depth_bracket == 0
            && depth_brace == 0
            && match_literal(source, i, delim).is_some()
        {
            return Some(i);
        }

        let b = bytes[i];
        if let Some(q) = in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_string = None;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' | b'`' => in_string = Some(b),
            b'(' => depth_paren += 1,
            b')' => {
                if depth_paren == 0 {
                    return None;
                }
                depth_paren -= 1;
            }
            b'[' => depth_bracket += 1,
            b']' => {
                if depth_bracket == 0 {
                    return None;
                }
                depth_bracket -= 1;
            }
            b'{' => depth_brace += 1,
            b'}' => {
                if depth_brace == 0 {
                    return None;
                }
                depth_brace -= 1;
            }
            _ => {}
        }
        i += 1;
    }

    None
}

fn apply_rewrites(source: &str, matches: &[RawMatch], replacement: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;

    for m in matches {
        if m.start_byte < cursor || m.end_byte > source.len() {
            continue;
        }
        out.push_str(&source[cursor..m.start_byte]);
        out.push_str(&render_replacement(replacement, &m.captures));
        cursor = m.end_byte;
    }
    out.push_str(&source[cursor..]);
    out
}

fn render_replacement(template: &str, captures: &BTreeMap<String, String>) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'$' {
            if bytes[i..].starts_with(b"$$$") {
                let start = i + 3;
                let mut end = start;
                while end < bytes.len() && is_metavar_char(bytes[end], end == start) {
                    end += 1;
                }
                let key = if end > start {
                    &template[start..end]
                } else {
                    "$$$"
                };
                if let Some(val) = captures.get(key) {
                    out.push_str(val);
                    i = end;
                    continue;
                }
            } else if i + 1 < bytes.len() && is_metavar_char(bytes[i + 1], true) {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && is_metavar_char(bytes[end], end == start) {
                    end += 1;
                }
                let key = &template[start..end];
                if let Some(val) = captures.get(key) {
                    out.push_str(val);
                    i = end;
                    continue;
                }
            }
        }

        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn collect_candidate_files(
    root_dir: &Path,
    ext_filter: Option<&str>,
) -> Result<Vec<(String, PathBuf)>, String> {
    if !root_dir.exists() {
        return Err(format!(
            "Root directory does not exist: {}",
            root_dir.display()
        ));
    }

    let allowed_exts: Vec<String> = ext_filter
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut files = Vec::new();
    let walker = WalkBuilder::new(root_dir)
        .hidden(true)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if !path.is_file() || crate::tools_extra::is_binary_extension(path) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.len() > crate::tools_extra::MAX_TEXT_FILE_BYTES {
                continue;
            }
        }
        if !allowed_exts.is_empty() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if !allowed_exts.iter().any(|allowed| allowed == &ext) {
                continue;
            }
        }
        let rel = path
            .strip_prefix(root_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, path.to_path_buf()));
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn compute_line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn byte_offset_to_line(line_starts: &[usize], offset: usize) -> usize {
    match line_starts.binary_search(&offset) {
        Ok(idx) => idx + 1,
        Err(idx) => idx.max(1),
    }
}

fn atomic_write_file(target: &Path, content: &str) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_name = format!(
        ".{}.airlock_rewrite.{}.tmp",
        file_name,
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);

    fs::write(&tmp_path, content.as_bytes())
        .map_err(|e| format!("Failed writing temp file '{}': {}", tmp_path.display(), e))?;

    if let Err(rename_err) = fs::rename(&tmp_path, target) {
        // Fallback for platforms/filesystems where replacing an existing file via rename fails.
        let write_res = fs::write(target, content.as_bytes());
        let _ = fs::remove_file(&tmp_path);
        write_res.map_err(|e| {
            format!(
                "Atomic rename failed ({}) and fallback write failed for '{}': {}",
                rename_err,
                target.display(),
                e
            )
        })?;
    }

    Ok(())
}

// ============================================================================
// AST / Lexical Context (tree-sitter when `semantic-ast` enabled, lexical fallback otherwise)
// ============================================================================

struct SourceAstContext {
    excluded: Vec<ExcludedSpan>,
    #[cfg(feature = "semantic-ast")]
    tree: Option<tree_sitter::Tree>,
}

impl SourceAstContext {
    fn build(ext: &str, source: &str) -> Self {
        #[cfg(feature = "semantic-ast")]
        {
            if let Some(tree) = parse_with_tree_sitter(ext, source) {
                let mut excluded = Vec::new();
                collect_ast_excluded_spans(tree.root_node(), &mut excluded);
                excluded.sort_by_key(|s| s.start);
                return Self {
                    excluded,
                    tree: Some(tree),
                };
            }
            let excluded = scan_lexical_excluded_spans(ext, source);
            Self {
                excluded,
                tree: None,
            }
        }

        #[cfg(not(feature = "semantic-ast"))]
        {
            let excluded = scan_lexical_excluded_spans(ext, source);
            Self { excluded }
        }
    }

    fn is_excluded(&self, byte_pos: usize, allow_string_start: bool) -> bool {
        for span in &self.excluded {
            if span.start > byte_pos {
                break;
            }
            if byte_pos >= span.start && byte_pos < span.end {
                if span.kind == ExcludedKind::StringLiteral && allow_string_start && byte_pos == span.start {
                    return false;
                }
                return true;
            }
        }
        false
    }

    fn match_overlaps_comment(&self, start: usize, end: usize) -> bool {
        for span in &self.excluded {
            if span.start >= end {
                break;
            }
            if span.kind == ExcludedKind::Comment && span.end > start && span.start < end {
                return true;
            }
        }
        false
    }

    #[cfg(feature = "semantic-ast")]
    fn is_ast_boundary_aligned(&self, start: usize, end: usize) -> bool {
        let Some(ref tree) = self.tree else {
            return true;
        };
        let root = tree.root_node();
        if let Some(leaf_start) = root.descendant_for_byte_range(start, start) {
            if leaf_start.child_count() == 0 && leaf_start.start_byte() < start {
                return false;
            }
        }
        if end > start {
            if let Some(leaf_end) = root.descendant_for_byte_range(end - 1, end - 1) {
                if leaf_end.child_count() == 0 && leaf_end.end_byte() > end {
                    return false;
                }
            }
        }
        true
    }

    #[cfg(not(feature = "semantic-ast"))]
    fn is_ast_boundary_aligned(&self, _start: usize, _end: usize) -> bool {
        true
    }
}

#[cfg(feature = "semantic-ast")]
thread_local! {
    static AST_PARSER: std::cell::RefCell<tree_sitter::Parser> =
        std::cell::RefCell::new(tree_sitter::Parser::new());
}

#[cfg(feature = "semantic-ast")]
fn parse_with_tree_sitter(ext: &str, source: &str) -> Option<tree_sitter::Tree> {
    let ts_lang: tree_sitter::Language = match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "js" | "jsx" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "py" | "pyi" => tree_sitter_python::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        _ => return None,
    };
    AST_PARSER.with(|cell| {
        let mut parser = cell.borrow_mut();
        parser.set_language(&ts_lang).ok()?;
        parser.parse(source, None)
    })
}

#[cfg(feature = "semantic-ast")]
fn collect_ast_excluded_spans(node: tree_sitter::Node<'_>, out: &mut Vec<ExcludedSpan>) {
    let kind = node.kind();
    if matches!(
        kind,
        "line_comment" | "block_comment" | "comment" | "doc_comment"
    ) {
        out.push(ExcludedSpan {
            start: node.start_byte(),
            end: node.end_byte(),
            kind: ExcludedKind::Comment,
        });
        return;
    }
    if matches!(
        kind,
        "string_literal"
            | "raw_string_literal"
            | "byte_string_literal"
            | "raw_byte_string_literal"
            | "char_literal"
            | "string"
            | "template_string"
            | "interpreted_string_literal"
            | "rune_literal"
    ) {
        out.push(ExcludedSpan {
            start: node.start_byte(),
            end: node.end_byte(),
            kind: ExcludedKind::StringLiteral,
        });
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_ast_excluded_spans(child, out);
    }
}

/// Lightweight lexical fallback for comments & strings when `semantic-ast` is disabled
/// or the file extension is not a tree-sitter supported language.
fn scan_lexical_excluded_spans(ext: &str, source: &str) -> Vec<ExcludedSpan> {
    let is_python = matches!(
        ext.trim_start_matches('.').to_ascii_lowercase().as_str(),
        "py" | "pyi" | "sh" | "bash" | "yaml" | "yml" | "toml"
    );
    let bytes = source.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        // Line comment (`//` or `#` for Python/shell)
        if !is_python && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(ExcludedSpan {
                start,
                end: i,
                kind: ExcludedKind::Comment,
            });
            continue;
        }
        if is_python && bytes[i] == b'#' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(ExcludedSpan {
                start,
                end: i,
                kind: ExcludedKind::Comment,
            });
            continue;
        }
        // Block comment (`/* ... */`)
        if !is_python && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            spans.push(ExcludedSpan {
                start,
                end: i,
                kind: ExcludedKind::Comment,
            });
            continue;
        }
        // Double-quoted or backtick string
        if bytes[i] == b'"' || bytes[i] == b'`' {
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            spans.push(ExcludedSpan {
                start,
                end: i,
                kind: ExcludedKind::StringLiteral,
            });
            continue;
        }

        i += 1;
    }

    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "airlock_ast_rewrite_{}_{}_{}",
                prefix,
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(&full, content).expect("write test file");
            full
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_metavariable_capture_single_and_variadic() {
        let dir = TestTempDir::new("metavar");
        dir.write(
            "src/sample.rs",
            r#"
fn demo() {
    let a = state.resolve_workspace(req.id);
    let b = state.resolve_workspace(get_alias("main"));
    emit_event("boot", 1, true);
    emit_event();
}
"#,
        );

        let single_matches =
            structural_search(&dir.path, "state.resolve_workspace($ARG)", Some("rs"), 20)
                .expect("single search");
        assert_eq!(single_matches.len(), 2);
        assert_eq!(single_matches[0].captures.get("ARG").map(String::as_str), Some("req.id"));
        assert_eq!(
            single_matches[1].captures.get("ARG").map(String::as_str),
            Some("get_alias(\"main\")")
        );

        let variadic_matches =
            structural_search(&dir.path, "emit_event($$$)", Some("rs"), 20)
                .expect("variadic search");
        assert_eq!(variadic_matches.len(), 2);
        assert_eq!(
            variadic_matches[0].captures.get("$$$").map(String::as_str),
            Some("\"boot\", 1, true")
        );
        assert_eq!(
            variadic_matches[1].captures.get("$$$").map(String::as_str),
            Some("")
        );
    }

    #[test]
    fn test_ignores_comments_and_string_literals() {
        let dir = TestTempDir::new("ignore_comments_strings");
        dir.write(
            "src/main.rs",
            r#"
// legacy_call(fake_arg_in_line_comment)
/* legacy_call(fake_arg_in_block_comment) */
fn run() {
    let s = "legacy_call(fake_arg_in_string)";
    let real = legacy_call(actual_arg);
    println!("{}", s);
}
"#,
        );

        let matches =
            structural_search(&dir.path, "legacy_call($X)", Some("rs"), 10).expect("search");
        assert_eq!(matches.len(), 1, "should only match real code, got: {:?}", matches);
        assert_eq!(matches[0].captures.get("X").map(String::as_str), Some("actual_arg"));
        assert_eq!(matches[0].matched_text, "legacy_call(actual_arg)");
    }

    #[test]
    fn test_dry_run_unified_diff_does_not_modify_file() {
        let dir = TestTempDir::new("dry_run");
        let original = "fn work() {\n    old_api(alpha, beta);\n}\n";
        let file_path = dir.write("src/work.rs", original);

        let report = structural_rewrite(
            &dir.path,
            "old_api($FIRST, $SECOND)",
            "new_api($SECOND, $FIRST)",
            Some("rs"),
            true,
        )
        .expect("dry run rewrite");

        assert!(report.dry_run);
        assert_eq!(report.files_matched, 1);
        assert_eq!(report.total_matches, 1);
        assert_eq!(report.previews.len(), 1);
        assert!(report.previews[0].unified_diff.contains("-    old_api(alpha, beta);"));
        assert!(report.previews[0].unified_diff.contains("+    new_api(beta, alpha);"));

        let on_disk = fs::read_to_string(&file_path).expect("read after dry run");
        assert_eq!(on_disk, original, "dry_run must not modify file on disk");
    }

    #[test]
    fn test_apply_rewrite_updates_file_atomically() {
        let dir = TestTempDir::new("apply_rewrite");
        let original = concat!(
            "// keep_comment: trace_log(a, b)\n",
            "fn handle() {\n",
            "    let msg = \"trace_log(x, y)\";\n",
            "    trace_log(ctx, 42, true);\n",
            "    println!(\"{}\", msg);\n",
            "}\n",
        );
        let file_path = dir.write("src/handle.rs", original);

        let report = structural_rewrite(
            &dir.path,
            "trace_log($$$ARGS)",
            "tracing::debug!($$$ARGS)",
            Some("rs"),
            false,
        )
        .expect("apply rewrite");

        assert!(!report.dry_run);
        assert_eq!(report.files_matched, 1);
        assert_eq!(report.total_matches, 1);

        let updated = fs::read_to_string(&file_path).expect("read updated file");
        assert!(updated.contains("// keep_comment: trace_log(a, b)"));
        assert!(updated.contains("let msg = \"trace_log(x, y)\";"));
        assert!(updated.contains("tracing::debug!(ctx, 42, true);"));
    }
}
