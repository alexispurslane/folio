//! Pure Rust source quality-gate lexer, `#[cfg(test)]` stripper, production line counter,
//! and token-based clone detector shared by `crates/folio-ui/build.rs` and integration tests.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

pub const MAX_PRODUCTION_FILE_LINES: usize = 1_500;
pub const MIN_CLONE_TOKENS: usize = 80;
pub const MIN_CLONE_LINES: usize = 6;

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub rel_path: String,
    pub tokens: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneReport {
    pub file_a: String,
    pub lines_a: (usize, usize),
    pub file_b: String,
    pub lines_b: (usize, usize),
    pub token_count: usize,
}

/// Returns the production line count checked against `MAX_PRODUCTION_FILE_LINES`, excluding
/// line spans occupied by `#[cfg(test)]` items.
pub fn count_production_lines(src: &str) -> usize {
    let total_lines = src.lines().count();
    if total_lines == 0 {
        return 0;
    }
    let raw = lex_rust_tokens(src);
    let (_, test_spans) = filter_production_tokens(raw);
    if test_spans.is_empty() {
        return total_lines;
    }
    (1..=total_lines)
        .filter(|&line| !test_spans.iter().any(|&(s, e)| line >= s && line <= e))
        .count()
}

/// Tokenizes production Rust source into normalized code tokens while skipping comments,
/// `use ...;` imports, outer/inner attributes (`#[...]`), and any `#[cfg(test)]` items.
pub fn tokenize_production_rust(src: &str) -> Vec<Token> {
    let raw = lex_rust_tokens(src);
    filter_production_tokens(raw).0
}

pub fn lex_rust_tokens(src: &str) -> Vec<Token> {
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

fn make_token(src: &str, start: usize, end: usize, line: usize, added: usize) -> (Token, usize, usize) {
    (
        Token {
            text: src[start..end].to_owned(),
            line,
            end_line: line + added,
        },
        end,
        added,
    )
}

fn try_lex_string_or_char(
    src: &str,
    bytes: &[u8],
    start: usize,
    line: usize,
) -> Option<(Token, usize, usize)> {
    let b = bytes[start];
    if b == b'"' {
        let (end, added) = skip_quoted(bytes, start + 1, b'"');
        return Some(make_token(src, start, end, line, added));
    }
    if (b == b'b' || b == b'c') && bytes.get(start + 1) == Some(&b'"') {
        let (end, added) = skip_quoted(bytes, start + 2, b'"');
        return Some(make_token(src, start, end, line, added));
    }
    if b == b'r'
        && let Some((end, added)) = try_skip_raw_string(bytes, start + 1)
    {
        return Some(make_token(src, start, end, line, added));
    }
    if (b == b'b' || b == b'c')
        && bytes.get(start + 1) == Some(&b'r')
        && let Some((end, added)) = try_skip_raw_string(bytes, start + 2)
    {
        return Some(make_token(src, start, end, line, added));
    }
    if b == b'b'
        && bytes.get(start + 1) == Some(&b'\'')
        && let Some((end, added)) = try_skip_char_literal(src, bytes, start + 1)
    {
        return Some(make_token(src, start, end, line, added));
    }
    if b == b'\''
        && let Some((end, added)) = try_skip_char_literal(src, bytes, start)
    {
        return Some(make_token(src, start, end, line, added));
    }
    None
}

fn lex_one_token(src: &str, bytes: &[u8], start: usize, line: usize) -> (Token, usize, usize) {
    if let Some(lit) = try_lex_string_or_char(src, bytes, start, line) {
        return lit;
    }

    let b = bytes[start];
    if b.is_ascii_alphabetic() || b == b'_' {
        let mut end = start + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        return make_token(src, start, end, line, 0);
    }

    if b.is_ascii_digit() {
        let mut end = start + 1;
        let mut seen_dot = false;
        while end < bytes.len() {
            let cur = bytes[end];
            if cur.is_ascii_alphanumeric() || cur == b'_' {
                end += 1;
            } else if cur == b'.'
                && !seen_dot
                && bytes.get(end + 1).is_some_and(u8::is_ascii_digit)
            {
                seen_dot = true;
                end += 1;
            } else {
                break;
            }
        }
        return make_token(src, start, end, line, 0);
    }

    let ch_len = src[start..].chars().next().map_or(1, char::len_utf8);
    make_token(src, start, start + ch_len, line, 0)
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

fn try_skip_raw_string(bytes: &[u8], mut i: usize) -> Option<(usize, usize)> {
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

fn try_skip_char_literal(src: &str, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if start + 1 >= bytes.len() {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let (end, added) = skip_quoted(bytes, start + 1, b'\'');
        return Some((end, added));
    }
    let ch = src[start + 1..].chars().next()?;
    if ch == '\'' || ch == '\n' {
        return None;
    }
    let close = start + 1 + ch.len_utf8();
    if close < bytes.len() && bytes[close] == b'\'' {
        return Some((close + 1, 0));
    }
    None
}

fn filter_production_tokens(raw: Vec<Token>) -> (Vec<Token>, Vec<(usize, usize)>) {
    let mut out = Vec::with_capacity(raw.len());
    let mut test_spans = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i].text == "#" && is_attribute_start(&raw, i) {
            if is_cfg_test_outer_attr(&raw, i) {
                let start_line = raw[i].line;
                let next_i = skip_cfg_test_item(&raw, i);
                let end_line = next_i
                    .checked_sub(1)
                    .and_then(|idx| raw.get(idx))
                    .map_or(start_line, |t| t.end_line);
                test_spans.push((start_line, end_line));
                i = next_i;
                continue;
            }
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
    (out, test_spans)
}

fn is_cfg_test_outer_attr(raw: &[Token], i: usize) -> bool {
    let expected = ["#", "[", "cfg", "(", "test", ")", "]"];
    raw.get(i..i + expected.len())
        .is_some_and(|slice| slice.iter().zip(expected).all(|(tok, pat)| tok.text == pat))
}

fn skip_cfg_test_item(raw: &[Token], mut i: usize) -> usize {
    // Skip `#[cfg(test)]` and any stacked outer attributes attached to the same item.
    while i < raw.len() && raw[i].text == "#" && raw.get(i + 1).is_some_and(|t| t.text == "[") {
        i = skip_bracket_group(raw, i + 1);
    }
    let needs_semicolon = item_requires_semicolon(raw, i);
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while i < raw.len() {
        match raw[i].text.as_str() {
            "{" => brace_depth += 1,
            "}" => {
                brace_depth = brace_depth.saturating_sub(1);
                if !needs_semicolon && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    return i + 1;
                }
            }
            "(" => paren_depth += 1,
            ")" => paren_depth = paren_depth.saturating_sub(1),
            "[" => bracket_depth += 1,
            "]" => bracket_depth = bracket_depth.saturating_sub(1),
            ";" if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    i
}

fn item_requires_semicolon(raw: &[Token], mut j: usize) -> bool {
    if raw.get(j).is_some_and(|t| t.text == "pub") {
        j += 1;
        if raw.get(j).is_some_and(|t| t.text == "(") {
            while j < raw.len() && raw[j].text != ")" {
                j += 1;
            }
            j += 1;
        }
    }
    match raw.get(j).map(|t| t.text.as_str()) {
        Some("use" | "static" | "type") => true,
        Some("const") => {
            let next = raw.get(j + 1).map(|t| t.text.as_str());
            let after_next = raw.get(j + 2).map(|t| t.text.as_str());
            !matches!(next, Some("fn")) && !(next == Some("unsafe") && after_next == Some("fn"))
        }
        _ => false,
    }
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
        return !raw.get(i + 1).is_some_and(|t| t.text == "<");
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
        && !raw.get(j + 1).is_some_and(|t| t.text == "<")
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

pub fn detect_token_clones(sources: &[SourceFile]) -> Vec<CloneReport> {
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
