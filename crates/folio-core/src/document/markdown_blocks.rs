use super::block::{BlockData, CalloutKind, parse_image_markdown};
use super::block_text::BlockText;
use super::flags::{
    AnnotatedBlock, BlockAnnotations, consume_leading_annotations, is_folio_annotation_line,
    is_multiline_folio_comment_open,
};
use super::md_escape::{
    split_escaped_pipe_row, unescape_quote_markdown, unescape_text_markdown,
};
use super::metadata::split_leading_frontmatter;
use super::script_md::{
    BlockDirective, is_folio_block_line, parse_bib_block_body, parse_folio_block_line,
    parse_script_block_body, parse_text_block_body,
};
use super::transclusion::parse_transclusion_markdown;
use super::video_md::parse_video_markdown;
use crate::block_eval::BlockEvalPool;

/// Minimum UTF-8 byte length before `parse_markdown_to_blocks` fans out across worker threads.
const PARALLEL_MD_MIN_BYTES: usize = 128 * 1024;

pub(super) fn split_pipe_row(line: &str) -> Vec<String> {
    split_escaped_pipe_row(line)
}

pub(super) fn is_gfm_separator_row(line: &str) -> bool {
    let mut trimmed = line.trim();
    if !trimmed.contains('-') {
        return false;
    }
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if let Some(stripped) = trimmed.strip_suffix('|') {
        trimmed = stripped;
    }
    let mut any_cell = false;
    for cell in trimmed.split('|') {
        let t = cell.trim();
        if t.is_empty()
            || !t.bytes().all(|b| matches!(b, b'-' | b':'))
            || !t.bytes().any(|b| b == b'-')
        {
            return false;
        }
        any_cell = true;
    }
    any_cell
}

pub(super) fn parse_single_line_or_text(line: &str) -> BlockData {
    let lead_trimmed = line.trim_start();
    let trimmed = lead_trimmed.trim_end();
    if let Some((lvl, body)) = strip_heading_prefix(lead_trimmed) {
        return BlockData::heading(lvl, body);
    }
    if let Some(body) = strip_bullet_prefix(lead_trimmed) {
        return BlockData::bullet_item(body);
    }
    if let Some(body) = strip_numbered_prefix(lead_trimmed) {
        return BlockData::numbered_item(body);
    }
    if let Some(body) = lead_trimmed.strip_prefix("> ") {
        if let Some((kind, rest)) = parse_gfm_callout_marker(body) {
            return BlockData::callout(kind, rest);
        }
        return BlockData::quote(body);
    }
    if let Some(target) = parse_transclusion_markdown(trimmed) {
        return BlockData::Transclusion { target };
    }
    if let Some((caption, path)) = parse_video_markdown(trimmed) {
        return BlockData::Video {
            caption,
            path,
            raw_edit: None,
        };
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

/// Parses a full Markdown document into clean typed Notion-style `BlockData` blocks,
/// automatically fanning out across `available_parallelism()` threads on large documents.
pub fn parse_markdown_to_blocks(md: &str) -> Vec<BlockData> {
    parse_markdown_to_annotated_blocks(md)
        .into_iter()
        .map(|b| b.data)
        .collect()
}

/// Parses a full Markdown document sequentially into `BlockData` blocks.
pub fn parse_markdown_to_blocks_sequential(md: &str) -> Vec<BlockData> {
    parse_markdown_to_annotated_blocks_sequential(md)
        .into_iter()
        .map(|b| b.data)
        .collect()
}

/// Parses a full Markdown document into [`AnnotatedBlock`]s (typed blocks plus structured
/// `<!-- folio:flags ... -->` and `<!-- folio:comment ... -->` annotations), fanning out
/// across `available_parallelism()` threads on large documents.
pub fn parse_markdown_to_annotated_blocks(md: &str) -> Vec<AnnotatedBlock> {
    let (leading_meta, body_md) = split_leading_frontmatter(md);
    let worker_count = parallel_worker_count(body_md.len());
    if worker_count <= 1 {
        return parse_markdown_to_annotated_blocks_sequential(md);
    }
    let chunks = split_markdown_safe_chunks(body_md, worker_count);
    if chunks.len() <= 1 {
        return parse_markdown_to_annotated_blocks_sequential(md);
    }

    let owned_chunks: Vec<String> = chunks.into_iter().map(str::to_owned).collect();
    let per_chunk: Vec<Vec<AnnotatedBlock>> = BlockEvalPool::global()
        .map_parallel(owned_chunks, |slice| parse_markdown_slice_annotated(&slice));

    let total: usize = per_chunk.iter().map(Vec::len).sum::<usize>() + usize::from(leading_meta.is_some());
    if total == 0 {
        return vec![AnnotatedBlock::plain(BlockData::Text {
            text: BlockText::new(),
        })];
    }
    let mut out = Vec::with_capacity(total);
    if let Some(meta_block) = leading_meta {
        out.push(meta_block);
    }
    for chunk in per_chunk {
        out.extend(chunk);
    }
    out
}

/// Parses a full Markdown document sequentially into [`AnnotatedBlock`]s.
pub fn parse_markdown_to_annotated_blocks_sequential(md: &str) -> Vec<AnnotatedBlock> {
    let (leading_meta, body_md) = split_leading_frontmatter(md);
    let mut out = Vec::new();
    if let Some(meta_block) = leading_meta {
        out.push(meta_block);
    }
    out.extend(parse_markdown_slice_annotated(body_md));
    if out.is_empty() {
        out.push(AnnotatedBlock::plain(BlockData::Text {
            text: BlockText::new(),
        }));
    }
    out
}

pub(super) fn parallel_worker_count(byte_len: usize) -> usize {
    if byte_len < PARALLEL_MD_MIN_BYTES {
        return 1;
    }
    let avail = BlockEvalPool::global().worker_count();
    avail.min((byte_len / (PARALLEL_MD_MIN_BYTES / 2)).max(1))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DelimScanState {
    Normal,
    Fence { ch: u8, len: usize },
    Latex,
    LegacyBib,
    FolioComment,
}

/// Splits `md` into up to `target_chunks` byte slices strictly at top-level blank lines outside
/// fenced code blocks, multi-line `$$` math blocks, and legacy bibliography comment wrappers.
pub(super) fn split_markdown_safe_chunks(md: &str, target_chunks: usize) -> Vec<&str> {
    if target_chunks <= 1 || md.len() < PARALLEL_MD_MIN_BYTES {
        return vec![md];
    }

    let approx_step = (md.len() / target_chunks).max(1);
    let mut next_target = approx_step;
    let mut splits = Vec::with_capacity(target_chunks);
    let mut state = DelimScanState::Normal;
    let bytes = md.as_bytes();
    let mut line_start = 0usize;

    while line_start < bytes.len() {
        let nl_rel = bytes[line_start..].iter().position(|&b| b == b'\n');
        let line_end = match nl_rel {
            Some(rel) => line_start + rel,
            None => bytes.len(),
        };
        let next_start = if nl_rel.is_some() {
            line_end + 1
        } else {
            bytes.len()
        };
        let raw_line = &md[line_start..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();

        if state == DelimScanState::Normal && line.is_empty() {
            if next_start >= next_target && next_start < bytes.len() {
                splits.push(next_start);
                next_target = next_start.saturating_add(approx_step);
                if splits.len() + 1 >= target_chunks {
                    break;
                }
            }
        } else {
            state = advance_delim_state(state, trimmed);
        }

        line_start = next_start;
    }

    if splits.is_empty() {
        return vec![md];
    }
    let mut out = Vec::with_capacity(splits.len() + 1);
    let mut start = 0usize;
    for split in splits {
        out.push(&md[start..split]);
        start = split;
    }
    if start < md.len() {
        out.push(&md[start..]);
    }
    out
}

#[inline]
fn advance_delim_state(state: DelimScanState, trimmed: &str) -> DelimScanState {
    match state {
        DelimScanState::Normal => enter_delim_state(trimmed),
        DelimScanState::Fence { ch, len } => {
            if is_fence_close(trimmed, ch, len) {
                DelimScanState::Normal
            } else {
                state
            }
        }
        DelimScanState::Latex => {
            if trimmed == "$$" {
                DelimScanState::Normal
            } else {
                state
            }
        }
        DelimScanState::LegacyBib => {
            if trimmed.starts_with(crate::markdown::BIBLIOGRAPHY_END) {
                DelimScanState::Normal
            } else {
                state
            }
        }
        DelimScanState::FolioComment => {
            if trimmed == "-->" {
                DelimScanState::Normal
            } else {
                state
            }
        }
    }
}

#[inline]
fn enter_delim_state(trimmed: &str) -> DelimScanState {
    let Some(&first) = trimmed.as_bytes().first() else {
        return DelimScanState::Normal;
    };
    match first {
        b'`' | b'~' => {
            if let Some((ch, len, _)) = parse_fence_open(trimmed) {
                DelimScanState::Fence { ch, len }
            } else {
                DelimScanState::Normal
            }
        }
        b'$' if trimmed == "$$" => DelimScanState::Latex,
        b'<' if trimmed.starts_with(crate::markdown::BIBLIOGRAPHY_START) => {
            DelimScanState::LegacyBib
        }
        b'<' if is_multiline_folio_comment_open(trimmed) => DelimScanState::FolioComment,
        _ => DelimScanState::Normal,
    }
}

pub(super) fn parse_markdown_slice_annotated(md: &str) -> Vec<AnnotatedBlock> {
    if md.is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = md.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<AnnotatedBlock> = Vec::with_capacity(lines.len() / 2);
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
        let (annotations, block_directive) = consume_leading_directives(&lines, &mut i);
        if let Some(directive) = block_directive {
            let block = match directive {
                BlockDirective::Script { kind, dual } => {
                    parse_script_block_body(&lines, &mut i, kind, dual)
                }
                BlockDirective::Bib(cite_key) => parse_bib_block_body(&lines, &mut i, cite_key),
                BlockDirective::Text => parse_text_block_body(&lines, &mut i),
            };
            out.push(AnnotatedBlock::annotated(block, annotations));
            continue;
        }
        if !annotations.is_empty() && (i >= lines.len() || lines[i].trim().is_empty()) {
            out.push(AnnotatedBlock::annotated(
                BlockData::Text {
                    text: BlockText::new(),
                },
                annotations,
            ));
            continue;
        }
        if i < lines.len()
            && let Some(block) = parse_next_block(&lines, &mut i)
        {
            out.push(AnnotatedBlock::annotated(block, annotations));
        }
    }

    out
}

fn consume_leading_directives(
    lines: &[&str],
    i: &mut usize,
) -> (BlockAnnotations, Option<BlockDirective>) {
    let mut ann = BlockAnnotations::default();
    let mut block_directive = None;
    while *i < lines.len() {
        let trimmed = lines[*i].trim();
        if is_folio_annotation_line(trimmed) {
            let prev = *i;
            let parsed = consume_leading_annotations(lines, i);
            ann.merge_from(&parsed);
            if *i == prev {
                break;
            }
            continue;
        }
        if block_directive.is_none()
            && let Some(parsed) = parse_folio_block_line(trimmed)
        {
            block_directive = Some(parsed);
            *i += 1;
            continue;
        }
        break;
    }
    (ann, block_directive)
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
        return Some(parse_fenced_code_block(
            lines,
            i,
            ch,
            fence_len,
            lang.to_owned(),
        ));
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
    let lead_trimmed = raw.trim_start();
    if let Some((level, text)) = strip_heading_prefix(lead_trimmed) {
        *i += 1;
        return Some(BlockData::heading(level, text));
    }
    if *i + 1 < lines.len() && raw.contains('|') && is_gfm_separator_row(lines[*i + 1]) {
        return Some(parse_table_block(lines, i));
    }
    if let Some(target) = parse_transclusion_markdown(trimmed) {
        *i += 1;
        return Some(BlockData::Transclusion { target });
    }
    if let Some((caption, path)) = parse_video_markdown(trimmed) {
        *i += 1;
        return Some(BlockData::Video {
            caption,
            path,
            raw_edit: None,
        });
    }
    if let Some((alt, path)) = parse_image_markdown(trimmed) {
        *i += 1;
        return Some(BlockData::Image {
            alt,
            path,
            raw_edit: None,
        });
    }
    if let Some(body) = strip_bullet_prefix(lead_trimmed) {
        *i += 1;
        return Some(BlockData::bullet_item(body));
    }
    if let Some(body) = strip_numbered_prefix(lead_trimmed) {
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
    let tex = lines[tex_start..*i].join("\n");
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
    let start = *i;
    while *i < lines.len() && lines[*i].trim().starts_with('>') {
        *i += 1;
    }
    let slice = &lines[start..*i];
    let first_body = strip_quote_prefix(slice[0].trim_start());
    if let Some((kind, first_rest)) = parse_gfm_callout_marker(first_body) {
        let body = join_quote_rest(first_rest, &slice[1..]);
        return BlockData::callout(kind, body);
    }
    if slice.len() == 1 {
        return BlockData::quote(unescape_quote_markdown(first_body).as_ref());
    }
    let mut joined = unescape_quote_markdown(first_body).into_owned();
    for raw in &slice[1..] {
        joined.push(' ');
        joined.push_str(strip_quote_prefix(raw.trim_start()));
    }
    BlockData::quote(joined)
}

/// Parses a GFM alert header (`[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`)
/// at the start of a blockquote line, returning `(kind, trailing_body_text)`.
pub(super) fn parse_gfm_callout_marker(s: &str) -> Option<(CalloutKind, &str)> {
    let trimmed = s.trim_start();
    let rest = trimmed.strip_prefix("[!")?;
    let close = rest.find(']')?;
    let kind = CalloutKind::from_gfm_tag(&rest[..close])?;
    let after = &rest[close + 1..];
    if after.is_empty() {
        Some((kind, ""))
    } else if after.as_bytes()[0].is_ascii_whitespace() {
        Some((kind, after.trim_start()))
    } else {
        None
    }
}

fn join_quote_rest(first_rest: &str, tail_lines: &[&str]) -> String {
    let mut body = String::new();
    if !first_rest.is_empty() {
        body.push_str(first_rest);
    }
    for raw in tail_lines {
        let piece = strip_quote_prefix(raw.trim_start());
        if piece.is_empty() {
            continue;
        }
        if !body.is_empty() {
            body.push(' ');
        }
        body.push_str(piece);
    }
    body
}

fn strip_quote_prefix(trimmed: &str) -> &str {
    trimmed
        .strip_prefix("> ")
        .or_else(|| trimmed.strip_prefix('>'))
        .unwrap_or(trimmed)
}

fn parse_paragraph_block(lines: &[&str], i: &mut usize) -> BlockData {
    let start = *i;
    *i += 1;
    while *i < lines.len() && !is_paragraph_boundary(lines, *i) {
        *i += 1;
    }
    let slice = &lines[start..*i];
    if slice.len() == 1 {
        return BlockData::text(unescape_text_markdown(slice[0]).as_ref());
    }
    let first = unescape_text_markdown(slice[0]);
    let total_len: usize =
        first.len() + slice[1..].iter().map(|s| s.len()).sum::<usize>() + slice.len() - 1;
    let mut joined = String::with_capacity(total_len);
    joined.push_str(&first);
    for line in &slice[1..] {
        joined.push(' ');
        joined.push_str(line);
    }
    BlockData::text(joined)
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
        || is_folio_annotation_line(t)
        || is_folio_block_line(t)
        || (idx + 1 < lines.len() && l.contains('|') && is_gfm_separator_row(lines[idx + 1]))
}

pub(super) fn strip_heading_prefix(s: &str) -> Option<(u8, &str)> {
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

pub(super) fn strip_bullet_prefix(s: &str) -> Option<&str> {
    s.strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
}

pub(super) fn strip_numbered_prefix(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    s[digits..].strip_prefix(". ")
}

pub(super) fn is_thematic_break(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !ch.is_ascii() {
            return false;
        }
        let b = ch as u8;
        if !matches!(b, b'-' | b'*' | b'_') {
            return false;
        }
        match marker {
            None => marker = Some(b),
            Some(m) if m != b => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

pub(super) fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, &str)> {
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
    Some((first, count, info))
}

pub(super) fn is_fence_close(trimmed: &str, ch: u8, open_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= open_len && trimmed[count..].trim().is_empty()
}
