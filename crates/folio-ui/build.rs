//! Compile-time workspace code-quality gate enforced during `cargo clippy`, `cargo check`,
//! `cargo build`, and `cargo test`:
//! 1. Production Rust source files (`crates/*/src/**/*.rs`) must stay within 1,500 lines.
//! 2. Copy-paste code duplication across or within production Rust source files is rejected
//!    when an identical non-trivial Rust token sequence reaches `MIN_CLONE_TOKENS`.

mod wgsl_to_rust;

use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

const MAX_PRODUCTION_FILE_LINES: usize = 1_500;
const MIN_CLONE_TOKENS: usize = 80;
const MIN_CLONE_LINES: usize = 6;

#[derive(Debug, Clone)]
struct SourceFile {
    rel_path: String,
    lines: usize,
    tokens: Vec<Token>,
}

#[derive(Debug, Clone)]
struct Token {
    text: String,
    line: usize,
}

#[derive(Debug, Clone)]
struct CloneReport {
    file_a: String,
    lines_a: (usize, usize),
    file_b: String,
    lines_b: (usize, usize),
    token_count: usize,
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    wgsl_to_rust::generate_document_shader_cpu(&manifest_dir, &out_dir);

    let Some(crates_dir) = manifest_dir.parent() else {
        return;
    };

    let mut rs_files = Vec::new();
    collect_workspace_src_files(crates_dir, &mut rs_files);
    rs_files.sort();

    let mut sources = Vec::with_capacity(rs_files.len());
    let mut length_errors = Vec::new();

    for path in rs_files {
        println!("cargo:rerun-if-changed={}", path.display());
        let rel_path = path
            .strip_prefix(crates_dir)
            .unwrap_or(&path)
            .display()
            .to_string();
        let text = fs::read_to_string(&path).expect("read production .rs file");
        let lines = text.lines().count();
        if lines > MAX_PRODUCTION_FILE_LINES {
            length_errors.push(format!(
                "error: crates/{rel_path} has {lines} lines (max {MAX_PRODUCTION_FILE_LINES})"
            ));
        }
        let tokens = tokenize_production_rust(&text);
        sources.push(SourceFile {
            rel_path,
            lines,
            tokens,
        });
    }

    let clones = detect_token_clones(&sources);

    if length_errors.is_empty() && clones.is_empty() {
        let _total_lines: usize = sources.iter().map(|s| s.lines).sum();
        return;
    }

    for err in &length_errors {
        eprintln!("{err}");
    }
    for clone in &clones {
        eprintln!(
            "error: duplicated code ({} tokens): crates/{}:{}-{} matches crates/{}:{}-{}",
            clone.token_count,
            clone.file_a,
            clone.lines_a.0,
            clone.lines_a.1,
            clone.file_b,
            clone.lines_b.0,
            clone.lines_b.1,
        );
    }
    std::process::exit(1);
}

fn collect_workspace_src_files(crates_dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(crates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let src_dir = entry.path().join("src");
        if src_dir.is_dir() {
            collect_rs_recursive(&src_dir, out);
        }
    }
}

fn collect_rs_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_recursive(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Tokenizes production Rust source into normalized code tokens while skipping comments,
/// `use ...;` imports, outer/inner attributes (`#[...]`), and trailing `#[cfg(test)]` blocks.
fn tokenize_production_rust(src: &str) -> Vec<Token> {
    let prod_src = strip_trailing_cfg_test(src);
    let raw = lex_rust_tokens(prod_src);
    filter_imports_and_attributes(raw)
}

fn strip_trailing_cfg_test(src: &str) -> &str {
    for (idx, _) in src.match_indices("#[cfg(test)]") {
        let before = &src[..idx];
        let at_line_start = before
            .rsplit('\n')
            .next()
            .is_some_and(|prefix| prefix.trim().is_empty());
        if at_line_start && src[idx..].contains("mod tests") {
            return &src[..idx];
        }
    }
    src
}

fn lex_rust_tokens(src: &str) -> Vec<Token> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i = skip_line_comment(bytes, i + 2);
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let (next_i, added_lines) = skip_block_comment(bytes, i + 2);
            line += added_lines;
            i = next_i;
            continue;
        }
        let (tok, next_i, added_lines) = lex_one_token(src, bytes, i, line);
        out.push(tok);
        i = next_i;
        line += added_lines;
    }

    out
}

fn skip_line_comment(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_block_comment(bytes: &[u8], mut i: usize) -> (usize, usize) {
    let mut depth = 1usize;
    let mut added = 0usize;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'\n' {
            added += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            continue;
        }
        i += 1;
    }
    (i, added)
}

fn lex_one_token(src: &str, bytes: &[u8], start: usize, line: usize) -> (Token, usize, usize) {
    let b = bytes[start];

    if b == b'"' {
        let (end, added) = skip_quoted(bytes, start + 1, b'"');
        return (
            Token {
                text: src[start..end].to_owned(),
                line,
            },
            end,
            added,
        );
    }

    if b == b'r'
        && let Some((end, added)) = try_skip_raw_string(bytes, start)
    {
        return (
            Token {
                text: src[start..end].to_owned(),
                line,
            },
            end,
            added,
        );
    }

    if b == b'\''
        && let Some((end, added)) = try_skip_char_literal(bytes, start)
    {
        return (
            Token {
                text: src[start..end].to_owned(),
                line,
            },
            end,
            added,
        );
    }

    if b.is_ascii_alphabetic() || b == b'_' {
        let mut end = start + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        return (
            Token {
                text: src[start..end].to_owned(),
                line,
            },
            end,
            0,
        );
    }

    if b.is_ascii_digit() {
        let mut end = start + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'.')
        {
            end += 1;
        }
        return (
            Token {
                text: src[start..end].to_owned(),
                line,
            },
            end,
            0,
        );
    }

    let ch_len = src[start..].chars().next().map_or(1, char::len_utf8);
    let end = start + ch_len;
    (
        Token {
            text: src[start..end].to_owned(),
            line,
        },
        end,
        0,
    )
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> (usize, usize) {
    let mut added = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'\n' {
                added += 1;
            }
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            added += 1;
        }
        if bytes[i] == quote {
            return (i + 1, added);
        }
        i += 1;
    }
    (i, added)
}

fn try_skip_raw_string(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start + 1;
    let mut hashes = 0usize;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    let mut added = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            added += 1;
        }
        if bytes[i] == b'"' && has_n_hashes(bytes, i + 1, hashes) {
            return Some((i + 1 + hashes, added));
        }
        i += 1;
    }
    Some((i, added))
}

fn has_n_hashes(bytes: &[u8], start: usize, count: usize) -> bool {
    if start + count > bytes.len() {
        return false;
    }
    bytes[start..start + count].iter().all(|&b| b == b'#')
}

fn try_skip_char_literal(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if start + 2 >= bytes.len() {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let (end, added) = skip_quoted(bytes, start + 1, b'\'');
        return Some((end, added));
    }
    if bytes[start + 2] == b'\'' {
        return Some((start + 3, 0));
    }
    None
}

fn filter_imports_and_attributes(raw: Vec<Token>) -> Vec<Token> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i].text == "#" && is_attribute_start(&raw, i) {
            i = skip_bracket_group(&raw, i + 1);
            continue;
        }
        if is_use_statement_start(&raw, i) {
            i = skip_until_semicolon(&raw, i);
            continue;
        }
        out.push(raw[i].clone());
        i += 1;
    }
    out
}

fn is_attribute_start(raw: &[Token], i: usize) -> bool {
    if i + 1 >= raw.len() {
        return false;
    }
    if raw[i + 1].text == "[" {
        return true;
    }
    raw[i + 1].text == "!" && raw.get(i + 2).is_some_and(|t| t.text == "[")
}

fn skip_bracket_group(raw: &[Token], mut i: usize) -> usize {
    if raw.get(i).is_some_and(|t| t.text == "!") {
        i += 1;
    }
    if !raw.get(i).is_some_and(|t| t.text == "[") {
        return i;
    }
    let mut depth = 0usize;
    while i < raw.len() {
        if raw[i].text == "[" {
            depth += 1;
        } else if raw[i].text == "]" {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    i
}

fn is_use_statement_start(raw: &[Token], i: usize) -> bool {
    if raw[i].text == "use" {
        return true;
    }
    if raw[i].text != "pub" {
        return false;
    }
    let mut j = i + 1;
    if raw.get(j).is_some_and(|t| t.text == "(") {
        while j < raw.len() && raw[j].text != ")" {
            j += 1;
        }
        j += 1;
    }
    raw.get(j).is_some_and(|t| t.text == "use")
}

fn skip_until_semicolon(raw: &[Token], mut i: usize) -> usize {
    while i < raw.len() {
        if raw[i].text == ";" {
            return i + 1;
        }
        i += 1;
    }
    i
}

fn detect_token_clones(sources: &[SourceFile]) -> Vec<CloneReport> {
    let mut seen: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    let mut reports = Vec::new();
    let mut covered_until: Vec<usize> = vec![0; sources.len()];

    for (fi, file) in sources.iter().enumerate() {
        if file.tokens.len() < MIN_CLONE_TOKENS {
            continue;
        }
        let max_start = file.tokens.len() - MIN_CLONE_TOKENS;
        let mut ti = 0usize;
        while ti <= max_start {
            let hash = hash_window(&file.tokens[ti..ti + MIN_CLONE_TOKENS]);
            let matched = seen
                .get(&hash)
                .and_then(|hits| find_exact_match(sources, hits, fi, ti));

            if let Some((orig_fi, orig_ti)) = matched
                && ti >= covered_until[fi]
            {
                let ext = extend_match(
                    &sources[orig_fi].tokens,
                    orig_ti,
                    &file.tokens,
                    ti,
                    orig_fi == fi,
                );
                let line_a_start = sources[orig_fi].tokens[orig_ti].line;
                let line_a_end = sources[orig_fi].tokens[orig_ti + ext - 1].line;
                let line_b_start = file.tokens[ti].line;
                let line_b_end = file.tokens[ti + ext - 1].line;
                let span_lines = (line_b_end + 1).saturating_sub(line_b_start);
                if span_lines >= MIN_CLONE_LINES {
                    reports.push(CloneReport {
                        file_a: sources[orig_fi].rel_path.clone(),
                        lines_a: (line_a_start, line_a_end),
                        file_b: file.rel_path.clone(),
                        lines_b: (line_b_start, line_b_end),
                        token_count: ext,
                    });
                }
                covered_until[fi] = ti + ext;
                ti += ext;
                continue;
            }

            seen.entry(hash).or_default().push((fi, ti));
            ti += 1;
        }
    }

    reports
}

fn hash_window(window: &[Token]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for tok in window {
        tok.text.hash(&mut hasher);
    }
    hasher.finish()
}

fn find_exact_match(
    sources: &[SourceFile],
    hits: &[(usize, usize)],
    fi: usize,
    ti: usize,
) -> Option<(usize, usize)> {
    let needle = &sources[fi].tokens[ti..ti + MIN_CLONE_TOKENS];
    for &(orig_fi, orig_ti) in hits {
        if orig_fi == fi && orig_ti + MIN_CLONE_TOKENS > ti {
            continue;
        }
        let cand = &sources[orig_fi].tokens[orig_ti..orig_ti + MIN_CLONE_TOKENS];
        if tokens_equal(cand, needle) {
            return Some((orig_fi, orig_ti));
        }
    }
    None
}

fn tokens_equal(a: &[Token], b: &[Token]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.text == y.text)
}

fn extend_match(
    a: &[Token],
    a_start: usize,
    b: &[Token],
    b_start: usize,
    same_file: bool,
) -> usize {
    let mut len = MIN_CLONE_TOKENS;
    let max_a = if same_file {
        b_start.saturating_sub(a_start)
    } else {
        a.len().saturating_sub(a_start)
    };
    let max_b = b.len().saturating_sub(b_start);
    let limit = max_a.min(max_b);
    while len < limit && a[a_start + len].text == b[b_start + len].text {
        len += 1;
    }
    len
}
