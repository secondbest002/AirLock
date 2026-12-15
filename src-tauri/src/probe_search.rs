//! BP-21 Pillar 3: Zero-index boolean search, AST block-snapping & per-session deduplication.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// ============================================================================
// 1. Boolean Query Parser (`AND`, `OR`, `NOT`, `ext:<ext>`) + Lightweight BM25
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryExpr {
    Term(String),
    Not(Box<QueryExpr>),
    And(Box<QueryExpr>, Box<QueryExpr>),
    Or(Box<QueryExpr>, Box<QueryExpr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BooleanQuery {
    pub raw: String,
    pub expr: Option<QueryExpr>,
    pub extensions: Vec<String>,
    pub positive_terms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    And,
    Or,
    Not,
    LParen,
    RParen,
    Term(String),
}

impl BooleanQuery {
    /// Parse a boolean query string supporting `AND`, `OR`, `NOT`, parentheses,
    /// quoted phrases, and `ext:<ext>` filters (e.g. `"foo AND bar NOT baz ext:rs"`).
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("Search query cannot be empty.".to_string());
        }

        let mut extensions = Vec::new();
        let mut tokens = Vec::new();
        let raw_tokens = tokenize_query(trimmed)?;

        for raw in raw_tokens {
            if let Some(ext_val) = raw
                .strip_prefix("ext:")
                .or_else(|| raw.strip_prefix("EXT:"))
            {
                for part in ext_val.split(',') {
                    let clean = part.trim().trim_start_matches('.').to_ascii_lowercase();
                    if !clean.is_empty() && !extensions.contains(&clean) {
                        extensions.push(clean);
                    }
                }
                continue;
            }

            match raw.as_str() {
                "AND" => tokens.push(Token::And),
                "OR" => tokens.push(Token::Or),
                "NOT" => tokens.push(Token::Not),
                "(" => tokens.push(Token::LParen),
                ")" => tokens.push(Token::RParen),
                _ => {
                    if let Some(neg) = raw.strip_prefix('-') {
                        if !neg.is_empty() {
                            tokens.push(Token::Not);
                            tokens.push(Token::Term(neg.to_ascii_lowercase()));
                            continue;
                        }
                    }
                    tokens.push(Token::Term(raw.to_ascii_lowercase()));
                }
            }
        }

        let expr = if tokens.is_empty() {
            None
        } else {
            let mut parser = TokenParser {
                tokens: &tokens,
                pos: 0,
            };
            let parsed = parser.parse_or()?;
            if parser.pos < parser.tokens.len() {
                return Err(format!(
                    "Unexpected token in query at position {}.",
                    parser.pos
                ));
            }
            Some(parsed)
        };

        let mut positive_terms = Vec::new();
        if let Some(ref root) = expr {
            collect_positive_terms(root, false, &mut positive_terms);
        }

        Ok(Self {
            raw: trimmed.to_string(),
            expr,
            extensions,
            positive_terms,
        })
    }

    /// Check whether a file path matches the `ext:` filters (if any were specified).
    pub fn matches_extension(&self, path: &Path) -> bool {
        if self.extensions.is_empty() {
            return true;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        self.extensions.iter().any(|allowed| allowed == &ext)
    }

    /// Evaluate the boolean expression against `text` (case-insensitive).
    pub fn matches_text(&self, text: &str) -> bool {
        let Some(ref expr) = self.expr else {
            return true;
        };
        let lower = text.to_ascii_lowercase();
        eval_expr(expr, &lower)
    }
}

fn tokenize_query(input: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '(' || ch == ')' {
            out.push(ch.to_string());
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut phrase = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '"' {
                    closed = true;
                    break;
                }
                phrase.push(c);
            }
            if !closed {
                return Err("Unterminated quoted string in search query.".to_string());
            }
            if !phrase.is_empty() {
                out.push(phrase);
            }
            continue;
        }

        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == '(' || c == ')' {
                break;
            }
            word.push(c);
            chars.next();
        }
        if !word.is_empty() {
            out.push(word);
        }
    }

    Ok(out)
}

struct TokenParser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> TokenParser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> Result<QueryExpr, String> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = QueryExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<QueryExpr, String> {
        let mut left = self.parse_not()?;
        loop {
            if matches!(self.peek(), Some(Token::And)) {
                self.next();
                let right = self.parse_not()?;
                left = QueryExpr::And(Box::new(left), Box::new(right));
            } else if matches!(
                self.peek(),
                Some(Token::Term(_)) | Some(Token::Not) | Some(Token::LParen)
            ) {
                // Implicit AND between adjacent terms / subexpressions (e.g., `foo NOT bar`).
                let right = self.parse_not()?;
                left = QueryExpr::And(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<QueryExpr, String> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            let inner = self.parse_not()?;
            return Ok(QueryExpr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<QueryExpr, String> {
        match self.next() {
            Some(Token::Term(t)) => Ok(QueryExpr::Term(t.clone())),
            Some(Token::LParen) => {
                let inner = self.parse_or()?;
                match self.next() {
                    Some(Token::RParen) => Ok(inner),
                    _ => Err("Missing closing ')' in boolean query.".to_string()),
                }
            }
            _ => Err("Expected search term or '(' in boolean query.".to_string()),
        }
    }
}

fn eval_expr(expr: &QueryExpr, lower_text: &str) -> bool {
    match expr {
        QueryExpr::Term(term) => lower_text.contains(term.as_str()),
        QueryExpr::Not(inner) => !eval_expr(inner, lower_text),
        QueryExpr::And(a, b) => eval_expr(a, lower_text) && eval_expr(b, lower_text),
        QueryExpr::Or(a, b) => eval_expr(a, lower_text) || eval_expr(b, lower_text),
    }
}

fn collect_positive_terms(expr: &QueryExpr, negated: bool, out: &mut Vec<String>) {
    match expr {
        QueryExpr::Term(t) => {
            if !negated && !out.contains(t) {
                out.push(t.clone());
            }
        }
        QueryExpr::Not(inner) => collect_positive_terms(inner, !negated, out),
        QueryExpr::And(a, b) | QueryExpr::Or(a, b) => {
            collect_positive_terms(a, negated, out);
            collect_positive_terms(b, negated, out);
        }
    }
}

/// Lightweight BM25 scoring over a set of documents (`k1 = 1.2`, `b = 0.75`).
pub fn bm25_score(
    term_freqs: &HashMap<String, usize>,
    doc_len: usize,
    avg_doc_len: f64,
    total_docs: usize,
    doc_freqs: &HashMap<String, usize>,
) -> f64 {
    if total_docs == 0 || doc_len == 0 || avg_doc_len <= 0.0 {
        return 0.0;
    }
    const K1: f64 = 1.2;
    const B: f64 = 0.75;

    let n = total_docs as f64;
    let dl = doc_len as f64;
    let mut score = 0.0;

    for (term, &tf_usize) in term_freqs {
        if tf_usize == 0 {
            continue;
        }
        let tf = tf_usize as f64;
        let df = *doc_freqs.get(term).unwrap_or(&1) as f64;
        let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.0);
        let denom = tf + K1 * (1.0 - B + B * (dl / avg_doc_len));
        score += idf * ((tf * (K1 + 1.0)) / denom);
    }

    score
}

fn count_term_occurrences(lower_text: &str, term: &str) -> usize {
    if term.is_empty() {
        return 0;
    }
    lower_text.match_indices(term).count()
}

// ============================================================================
// 2. AST Block-Snapping (`snap_line_to_ast_block`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnappedBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
    pub sha256: String,
}

/// Snap a 1-based `target_line` to its enclosing AST function/struct/impl/class node
/// via `tree-sitter` (when `semantic-ast` is enabled and the extension is supported),
/// falling back cleanly to a line window capped by `max_lines`.
pub fn snap_line_to_ast_block(
    path: &Path,
    source: &str,
    target_line: usize,
    max_lines: usize,
) -> SnappedBlock {
    let line_cap = max_lines.max(1);
    let line_ranges = compute_line_byte_ranges(source);
    if line_ranges.is_empty() {
        return SnappedBlock {
            start_line: 1,
            end_line: 1,
            start_byte: 0,
            end_byte: 0,
            text: String::new(),
            sha256: sha256_hex(""),
        };
    }

    let total_lines = line_ranges.len();
    let clamped_target = target_line.clamp(1, total_lines);

    #[cfg(feature = "semantic-ast")]
    let (start_line, end_line) = if let Some((ast_start, ast_end)) =
        find_enclosing_ast_block_lines(path, source, &line_ranges, clamped_target)
    {
        clamp_window_inside_bounds(clamped_target, ast_start, ast_end, line_cap)
    } else {
        fallback_line_window(clamped_target, total_lines, line_cap)
    };

    #[cfg(not(feature = "semantic-ast"))]
    let (start_line, end_line) = {
        let _ = path;
        fallback_line_window(clamped_target, total_lines, line_cap)
    };

    let start_byte = line_ranges[start_line - 1].0;
    let end_byte = line_ranges[end_line - 1].1;
    let text = source[start_byte..end_byte].to_string();
    let sha256 = sha256_hex(&text);

    SnappedBlock {
        start_line,
        end_line,
        start_byte,
        end_byte,
        text,
        sha256,
    }
}

fn compute_line_byte_ranges(source: &str) -> Vec<(usize, usize)> {
    if source.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (idx, b) in source.bytes().enumerate() {
        if b == b'\n' {
            let end = if idx > start && source.as_bytes()[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            ranges.push((start, end));
            start = idx + 1;
        }
    }
    if start < source.len() {
        ranges.push((start, source.len()));
    }
    ranges
}

fn clamp_window_inside_bounds(
    target_line: usize,
    bound_start: usize,
    bound_end: usize,
    max_lines: usize,
) -> (usize, usize) {
    let span = bound_end.saturating_sub(bound_start) + 1;
    if span <= max_lines {
        return (bound_start, bound_end);
    }
    let half = max_lines / 2;
    let mut start = target_line.saturating_sub(half).max(bound_start);
    let mut end = (start + max_lines - 1).min(bound_end);
    if end.saturating_sub(start) + 1 < max_lines {
        start = end.saturating_sub(max_lines - 1).max(bound_start);
        end = (start + max_lines - 1).min(bound_end);
    }
    (start, end)
}

fn fallback_line_window(
    target_line: usize,
    total_lines: usize,
    max_lines: usize,
) -> (usize, usize) {
    clamp_window_inside_bounds(target_line, 1, total_lines, max_lines)
}

#[cfg(feature = "semantic-ast")]
fn find_enclosing_ast_block_lines(
    path: &Path,
    source: &str,
    line_ranges: &[(usize, usize)],
    target_line: usize,
) -> Option<(usize, usize)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())?;
    let ts_lang: tree_sitter::Language = match ext.as_str() {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "js" | "jsx" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "py" | "pyi" => tree_sitter_python::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        _ => return None,
    };

    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_lang).ok()?;
    let tree = parser.parse(source, None)?;

    let (line_start, line_end) = line_ranges[target_line - 1];
    // Pick the first non-whitespace byte on the target line for accurate inner-node lookup.
    let probe_byte = source[line_start..line_end]
        .bytes()
        .position(|b| !b.is_ascii_whitespace())
        .map(|rel| line_start + rel)
        .unwrap_or(line_start);

    let mut node = tree
        .root_node()
        .descendant_for_byte_range(probe_byte, probe_byte)?;

    loop {
        if is_enclosing_block_kind(&ext, node.kind()) {
            let start_line = node.start_position().row + 1;
            let end_line = (node.end_position().row + 1).min(line_ranges.len());
            if start_line <= target_line && target_line <= end_line {
                return Some((start_line, end_line));
            }
        }
        match node.parent() {
            Some(parent) => node = parent,
            None => break,
        }
    }

    None
}

#[cfg(feature = "semantic-ast")]
fn is_enclosing_block_kind(ext: &str, kind: &str) -> bool {
    match ext {
        "rs" => matches!(
            kind,
            "function_item"
                | "struct_item"
                | "enum_item"
                | "trait_item"
                | "impl_item"
                | "mod_item"
        ),
        "ts" | "mts" | "cts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => matches!(
            kind,
            "function_declaration"
                | "method_definition"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "type_alias_declaration"
                | "arrow_function"
        ),
        "py" | "pyi" => matches!(
            kind,
            "function_definition" | "class_definition" | "decorated_definition"
        ),
        "go" => matches!(
            kind,
            "function_declaration" | "method_declaration" | "type_declaration"
        ),
        _ => false,
    }
}

fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}

// ============================================================================
// 3. Per-Session Deduplication Cache (`SessionBlockCache`)
// ============================================================================

#[derive(Debug, Default, Clone)]
pub struct SessionBlockCache {
    /// Maps normalized `rel_path` -> (`start_byte` -> `sha256`).
    seen: HashMap<String, HashMap<usize, String>>,
}

impl SessionBlockCache {
    pub fn new() -> Self {
        Self {
            seen: HashMap::new(),
        }
    }

    /// Return either the full block text (recording it in the cache) or a 1-line
    /// `[UNCHANGED_IN_SESSION: <path>:L<start>-L<end> (hash: <short8>)]` stub if the
    /// exact `(rel_path, start_byte, sha256)` was already returned in this session.
    /// Set `force_full = true` to bypass deduplication while refreshing the cache.
    pub fn render_or_dedup(
        &mut self,
        rel_path: &str,
        block: &SnappedBlock,
        force_full: bool,
    ) -> (String, bool) {
        let norm_path = normalize_rel_path(rel_path);
        let entry = self.seen.entry(norm_path.clone()).or_default();

        if !force_full {
            if let Some(prev_hash) = entry.get(&block.start_byte) {
                if prev_hash == &block.sha256 {
                    let short8 = &block.sha256[..block.sha256.len().min(8)];
                    let stub = format!(
                        "[UNCHANGED_IN_SESSION: {}:L{}-L{} (hash: {})]",
                        norm_path, block.start_line, block.end_line, short8
                    );
                    return (stub, true);
                }
            }
        }

        entry.insert(block.start_byte, block.sha256.clone());
        (block.text.clone(), false)
    }

    /// Invalidate all cached blocks for a single modified file path.
    pub fn invalidate_path(&mut self, rel_path: &str) -> usize {
        let norm_path = normalize_rel_path(rel_path);
        self.seen.remove(&norm_path).map_or(0, |m| m.len())
    }

    /// Invalidate all cached blocks for a batch of modified file paths.
    pub fn invalidate_paths(&mut self, rel_paths: &[String]) -> usize {
        let mut removed = 0usize;
        for path in rel_paths {
            removed += self.invalidate_path(path);
        }
        removed
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }

    pub fn len(&self) -> usize {
        self.seen.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn normalize_rel_path(rel_path: &str) -> String {
    rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

// ============================================================================
// 4. End-to-End Zero-Index Probe Search Pipeline
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeSearchHit {
    pub rel_path: String,
    pub score: f64,
    pub matched_lines: Vec<usize>,
    pub block: SnappedBlock,
    pub rendered: String,
    pub deduplicated: bool,
}

struct CandidateDoc {
    rel_path: String,
    abs_path: PathBuf,
    doc_len: usize,
    term_freqs: HashMap<String, usize>,
    matched_lines: Vec<usize>,
}

/// Run a zero-index boolean + BM25 search across `root_dir`, snap each top hit to its
/// enclosing AST block, and apply optional `SessionBlockCache` deduplication.
pub fn probe_search(
    root_dir: &Path,
    query_str: &str,
    max_results: usize,
    max_block_lines: usize,
    mut cache: Option<&mut SessionBlockCache>,
    force_full: bool,
) -> Result<Vec<ProbeSearchHit>, String> {
    if !root_dir.exists() {
        return Err(format!(
            "Root directory does not exist: {}",
            root_dir.display()
        ));
    }

    let query = BooleanQuery::parse(query_str)?;
    let mut docs = Vec::new();
    let mut doc_freqs: HashMap<String, usize> = HashMap::new();
    let mut total_tokens = 0usize;

    let walker = WalkBuilder::new(root_dir)
        .hidden(true)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if !path.is_file() || !query.matches_extension(path) {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        if !query.matches_text(&content) {
            continue;
        }

        let lower = content.to_ascii_lowercase();
        let doc_len = lower.split_whitespace().count().max(1);
        total_tokens += doc_len;

        let mut term_freqs = HashMap::new();
        let mut seen_in_doc = HashSet::new();
        for term in &query.positive_terms {
            let tf = count_term_occurrences(&lower, term);
            if tf > 0 {
                term_freqs.insert(term.clone(), tf);
                if seen_in_doc.insert(term.clone()) {
                    *doc_freqs.entry(term.clone()).or_insert(0) += 1;
                }
            }
        }

        let matched_lines = find_best_matching_lines(&content, &query.positive_terms);
        let rel_path = path
            .strip_prefix(root_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");

        docs.push(CandidateDoc {
            rel_path,
            abs_path: path.to_path_buf(),
            doc_len,
            term_freqs,
            matched_lines,
        });
    }

    if docs.is_empty() {
        return Ok(Vec::new());
    }

    let total_docs = docs.len();
    let avg_doc_len = total_tokens as f64 / total_docs as f64;

    let mut scored: Vec<(f64, CandidateDoc)> = docs
        .into_iter()
        .map(|doc| {
            let score = bm25_score(
                &doc.term_freqs,
                doc.doc_len,
                avg_doc_len,
                total_docs,
                &doc_freqs,
            );
            (score, doc)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.rel_path.cmp(&b.1.rel_path))
    });

    if max_results > 0 && scored.len() > max_results {
        scored.truncate(max_results);
    }

    let mut hits = Vec::with_capacity(scored.len());
    for (score, doc) in scored {
        let Ok(content) = fs::read_to_string(&doc.abs_path) else {
            continue;
        };
        let target_line = doc.matched_lines.first().copied().unwrap_or(1);
        let block = snap_line_to_ast_block(&doc.abs_path, &content, target_line, max_block_lines);
        let (rendered, deduplicated) = if let Some(ref mut c) = cache {
            c.render_or_dedup(&doc.rel_path, &block, force_full)
        } else {
            (block.text.clone(), false)
        };
        hits.push(ProbeSearchHit {
            rel_path: doc.rel_path,
            score,
            matched_lines: doc.matched_lines,
            block,
            rendered,
            deduplicated,
        });
    }

    Ok(hits)
}

fn find_best_matching_lines(content: &str, positive_terms: &[String]) -> Vec<usize> {
    if positive_terms.is_empty() {
        return vec![1];
    }
    let mut scored_lines: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let hits = positive_terms
            .iter()
            .filter(|t| lower.contains(t.as_str()))
            .count();
        if hits > 0 {
            scored_lines.push((hits, idx + 1));
        }
    }
    scored_lines.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored_lines.into_iter().take(5).map(|(_, l)| l).collect()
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
                "airlock_probe_search_{}_{}_{}",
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
    fn test_boolean_query_and_or_not_ext() {
        let q = BooleanQuery::parse("foo AND bar NOT baz ext:rs").expect("parse query");
        assert_eq!(q.extensions, vec!["rs".to_string()]);
        assert_eq!(q.positive_terms, vec!["foo".to_string(), "bar".to_string()]);
        assert!(q.matches_extension(Path::new("src/lib.rs")));
        assert!(!q.matches_extension(Path::new("src/app.ts")));
        assert!(q.matches_text("fn foo() { bar(); }"));
        assert!(!q.matches_text("fn foo() { bar(); baz(); }"));
        assert!(!q.matches_text("fn foo() {}"));

        let q_or = BooleanQuery::parse("(alpha OR beta) NOT gamma").expect("parse OR query");
        assert!(q_or.matches_text("only beta here"));
        assert!(q_or.matches_text("alpha is present"));
        assert!(!q_or.matches_text("alpha and gamma"));
    }

    #[test]
    fn test_bm25_ranking_prefers_dense_relevant_document() {
        let dir = TestTempDir::new("bm25_rank");
        dir.write(
            "src/dense.rs",
            "fn token_guard() { token_guard(); token_guard(); }\n",
        );
        dir.write(
            "src/sparse.rs",
            &format!(
                "fn other() {{\n{}\n    let _ = token_guard();\n}}\n",
                "    let filler = 1;\n".repeat(40)
            ),
        );
        dir.write("src/ignored.ts", "function token_guard() {}\n");

        let hits = probe_search(&dir.path, "token_guard ext:rs", 10, 40, None, false)
            .expect("probe search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].rel_path, "src/dense.rs");
        assert_eq!(hits[1].rel_path, "src/sparse.rs");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn test_ast_block_snapping_captures_whole_function() {
        let source = concat!(
            "pub struct Config {\n",
            "    pub timeout_ms: u64,\n",
            "}\n",
            "\n",
            "pub fn compute_budget(tokens: usize) -> usize {\n",
            "    let overhead = 128;\n",
            "    let target = tokens.saturating_sub(overhead);\n",
            "    target.max(64)\n",
            "}\n",
            "\n",
            "pub fn trailing() -> bool {\n",
            "    true\n",
            "}\n",
        );

        // Line 7 is `let target = tokens.saturating_sub(overhead);` inside `compute_budget`.
        let block = snap_line_to_ast_block(Path::new("src/budget.rs"), source, 7, 30);

        #[cfg(feature = "semantic-ast")]
        {
            assert_eq!(block.start_line, 5);
            assert_eq!(block.end_line, 9);
            assert!(block.text.starts_with("pub fn compute_budget"));
            assert!(block.text.ends_with('}'));
        }

        // Invariant valid in both AST and fallback modes: byte slice matches text and sha256 is 64 hex chars.
        assert_eq!(&source[block.start_byte..block.end_byte], block.text);
        assert_eq!(block.sha256.len(), 64);
        assert!(block.text.contains("tokens.saturating_sub(overhead)"));
    }

    #[test]
    fn test_session_dedup_stub_force_full_and_invalidation() {
        let source = "fn greet() {\n    println!(\"hello\");\n}\n";
        let block = snap_line_to_ast_block(Path::new("src/greet.rs"), source, 2, 20);
        let mut cache = SessionBlockCache::new();

        // First request returns full block.
        let (first, dedup1) = cache.render_or_dedup("src/greet.rs", &block, false);
        assert!(!dedup1);
        assert_eq!(first, block.text);
        assert_eq!(cache.len(), 1);

        // Second request for unchanged block returns 1-line stub.
        let (second, dedup2) = cache.render_or_dedup("src/greet.rs", &block, false);
        assert!(dedup2);
        let expected_short = &block.sha256[..8];
        assert_eq!(
            second,
            format!(
                "[UNCHANGED_IN_SESSION: src/greet.rs:L{}-L{} (hash: {})]",
                block.start_line, block.end_line, expected_short
            )
        );

        // Escape hatch `force_full = true` returns full block again.
        let (forced, dedup3) = cache.render_or_dedup("src/greet.rs", &block, true);
        assert!(!dedup3);
        assert_eq!(forced, block.text);

        // Invalidating the edited path forces full output on next normal request.
        let removed = cache.invalidate_paths(&["src\\greet.rs".to_string()]);
        assert_eq!(removed, 1);
        assert!(cache.is_empty());

        let (after_invalidation, dedup4) = cache.render_or_dedup("src/greet.rs", &block, false);
        assert!(!dedup4);
        assert_eq!(after_invalidation, block.text);
    }
}
