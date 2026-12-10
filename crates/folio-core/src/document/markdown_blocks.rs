use super::block::{BlockData, parse_image_markdown};
use super::block_text::BlockText;

pub(super) fn split_pipe_row(line: &str) -> Vec<String> {
    let mut trimmed = line.trim();
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if let Some(stripped) = trimmed.strip_suffix('|') {
        trimmed = stripped;
    }
    trimmed.split('|').map(|c| c.trim().to_owned()).collect()
}

pub(super) fn is_gfm_separator_row(line: &str) -> bool {
    let cells = split_pipe_row(line);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty()
                && t.bytes().all(|b| matches!(b, b'-' | b':'))
                && t.bytes().any(|b| b == b'-')
        })
}

pub(super) fn parse_single_line_or_text(line: &str) -> BlockData {
    let trimmed = line.trim();
    if let Some((lvl, body)) = strip_heading_prefix(trimmed) {
        return BlockData::heading(lvl, body);
    }
    if let Some(body) = strip_bullet_prefix(trimmed) {
        return BlockData::bullet_item(body);
    }
    if let Some(body) = strip_numbered_prefix(trimmed) {
        return BlockData::numbered_item(body);
    }
    if let Some(body) = trimmed.strip_prefix("> ") {
        return BlockData::quote(body);
    }
    if let Some((alt, path)) = parse_image_markdown(trimmed) {
        return BlockData::Image {
            alt,
            path,
            raw_edit: None,
        };
    }
    if trimmed == "---" || trimmed == "***" || trimmed == "___" {
        return BlockData::Divider;
    }
    BlockData::text(line)
}

/// Parses a full Markdown document into clean typed Notion-style `BlockData` blocks.
pub fn parse_markdown_to_blocks(md: &str) -> Vec<BlockData> {
    let lines: Vec<&str> = md.lines().collect();
    if lines.is_empty() {
        return vec![BlockData::Text {
            text: BlockText::new(),
        }];
    }

    let mut out: Vec<BlockData> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if trimmed.starts_with(crate::markdown::BIBLIOGRAPHY_START) {
            skip_legacy_bibliography(&lines, &mut i);
            continue;
        }
        if let Some(block) = parse_next_block(&lines, &mut i) {
            out.push(block);
        }
    }

    if out.is_empty() {
        out.push(BlockData::Text {
            text: BlockText::new(),
        });
    }
    out
}

fn skip_legacy_bibliography(lines: &[&str], i: &mut usize) {
    // Skip legacy HTML comment bibliography wrapper blocks; derived bibliography
    // entries are reconciled automatically from inline prose citations on load.
    *i += 1;
    while *i < lines.len()
        && !lines[*i]
            .trim()
            .starts_with(crate::markdown::BIBLIOGRAPHY_END)
    {
        *i += 1;
    }
    if *i < lines.len() {
        *i += 1;
    }
}

fn parse_next_block(lines: &[&str], i: &mut usize) -> Option<BlockData> {
    let raw = lines[*i];
    let trimmed = raw.trim();

    if let Some((ch, fence_len, lang)) = parse_fence_open(trimmed) {
        return Some(parse_fenced_code_block(lines, i, ch, fence_len, lang));
    }
    if let Some(inner) = trimmed
        .strip_prefix("$$")
        .and_then(|s| s.strip_suffix("$$"))
        && trimmed.len() >= 4
    {
        *i += 1;
        return Some(BlockData::latex(inner.trim()));
    }
    if trimmed == "$$" {
        return Some(parse_multiline_latex_block(lines, i));
    }
    if is_thematic_break(trimmed) {
        *i += 1;
        return Some(BlockData::Divider);
    }
    if let Some((level, text)) = strip_heading_prefix(trimmed) {
        *i += 1;
        return Some(BlockData::heading(level, text));
    }
    if *i + 1 < lines.len() && raw.contains('|') && is_gfm_separator_row(lines[*i + 1]) {
        return Some(parse_table_block(lines, i));
    }
    if let Some((alt, path)) = parse_image_markdown(trimmed) {
        *i += 1;
        return Some(BlockData::Image {
            alt,
            path,
            raw_edit: None,
        });
    }
    if let Some(body) = strip_bullet_prefix(trimmed) {
        *i += 1;
        return Some(BlockData::bullet_item(body));
    }
    if let Some(body) = strip_numbered_prefix(trimmed) {
        *i += 1;
        return Some(BlockData::numbered_item(body));
    }
    if trimmed.starts_with('>') {
        return Some(parse_blockquote_block(lines, i));
    }
    Some(parse_paragraph_block(lines, i))
}

fn parse_fenced_code_block(
    lines: &[&str],
    i: &mut usize,
    ch: u8,
    fence_len: usize,
    lang: String,
) -> BlockData {
    *i += 1;
    let code_start = *i;
    while *i < lines.len() && !is_fence_close(lines[*i].trim(), ch, fence_len) {
        *i += 1;
    }
    let code = lines[code_start..*i].join("\n");
    if *i < lines.len() {
        *i += 1;
    }
    BlockData::code(lang, code)
}

fn parse_multiline_latex_block(lines: &[&str], i: &mut usize) -> BlockData {
    *i += 1;
    let tex_start = *i;
    while *i < lines.len() && lines[*i].trim() != "$$" {
        *i += 1;
    }
    let tex = lines[tex_start..*i].join("\n").trim().to_owned();
    if *i < lines.len() {
        *i += 1;
    }
    BlockData::latex(tex)
}

fn parse_table_block(lines: &[&str], i: &mut usize) -> BlockData {
    let headers = split_pipe_row(lines[*i]);
    let cols = headers.len().max(1);
    *i += 2;
    let mut rows = Vec::new();
    while *i < lines.len() && lines[*i].contains('|') && !lines[*i].trim().is_empty() {
        let mut cells = split_pipe_row(lines[*i]);
        cells.resize(cols, String::new());
        rows.push(cells);
        *i += 1;
    }
    BlockData::Table {
        headers,
        rows,
        raw_edit: None,
    }
}

fn parse_blockquote_block(lines: &[&str], i: &mut usize) -> BlockData {
    let mut q_lines = Vec::new();
    while *i < lines.len() && lines[*i].trim().starts_with('>') {
        let t = lines[*i].trim();
        let body = t
            .strip_prefix("> ")
            .or_else(|| t.strip_prefix('>'))
            .unwrap_or(t);
        q_lines.push(body);
        *i += 1;
    }
    BlockData::quote(q_lines.join(" "))
}

fn parse_paragraph_block(lines: &[&str], i: &mut usize) -> BlockData {
    let mut para = Vec::new();
    while *i < lines.len() {
        let l = lines[*i];
        if is_paragraph_boundary(lines, *i) {
            break;
        }
        para.push(l);
        *i += 1;
    }
    BlockData::text(para.join(" "))
}

fn is_paragraph_boundary(lines: &[&str], idx: usize) -> bool {
    let l = lines[idx];
    let t = l.trim();
    t.is_empty()
        || parse_fence_open(t).is_some()
        || t == "$$"
        || (t.starts_with("$$") && t.ends_with("$$") && t.len() >= 4)
        || is_thematic_break(t)
        || strip_heading_prefix(t).is_some()
        || strip_bullet_prefix(t).is_some()
        || strip_numbered_prefix(t).is_some()
        || t.starts_with('>')
        || (idx + 1 < lines.len() && l.contains('|') && is_gfm_separator_row(lines[idx + 1]))
}

fn strip_heading_prefix(s: &str) -> Option<(u8, &str)> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &s[hashes..];
    if rest.is_empty() {
        Some((hashes as u8, ""))
    } else if let Some(after) = rest.strip_prefix(' ') {
        Some((hashes as u8, after))
    } else {
        None
    }
}

fn strip_bullet_prefix(s: &str) -> Option<&str> {
    s.strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
}

fn strip_numbered_prefix(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    s[digits..].strip_prefix(". ")
}

fn is_thematic_break(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let no_space: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    no_space.len() >= 3
        && (no_space.bytes().all(|b| b == b'-')
            || no_space.bytes().all(|b| b == b'*')
            || no_space.bytes().all(|b| b == b'_'))
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, String)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count, info.to_owned()))
}

fn is_fence_close(trimmed: &str, ch: u8, open_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= open_len && trimmed[count..].trim().is_empty()
}
