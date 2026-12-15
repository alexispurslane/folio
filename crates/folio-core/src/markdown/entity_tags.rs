//! Parser for inline `[[Target]]` and `[[Target|Display]]` entity tags.
//!
//! Shares backtick code-span skipping and backslash escape semantics with the inline
//! Markdown scanner so live-preview projection and `EntityIndexWorker` always agree on
//! exact UTF-8 byte spans.

use super::InlineKind;
use super::inlines::parse_inlines;
use std::borrow::Cow;
use std::ops::Range;

/// Exact UTF-8 byte ranges for one valid `[[Target]]` or `[[Target|Display]]` tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityTagRange {
    pub raw_range: Range<usize>,
    pub target_range: Range<usize>,
    pub display_range: Range<usize>,
}

/// Active `[[query` entity autocomplete trigger immediately preceding the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityTrigger {
    pub block_idx: usize,
    pub replace_range: Range<usize>,
    pub query: String,
}

/// Detects an active `[[query` entity autocomplete trigger immediately preceding `cursor_in_block`.
///
/// Rejects triggers inside backtick code spans, backslash-escaped `\[[`, or queries containing
/// closing `]`, nested `[`, pipe `|`, backtick, or newlines. Consumes an immediately-following
/// auto-closed `]]` inside `replace_range`.
pub fn detect_active_entity_trigger(
    block_text: &str,
    cursor_in_block: usize,
) -> Option<EntityTrigger> {
    let cursor = cursor_in_block.min(block_text.len());
    if !block_text.is_char_boundary(cursor) {
        return None;
    }
    let before = &block_text[..cursor];
    let open = before.rfind("[[")?;

    // Reject backslash-escaped `\[[` (odd number of preceding backslashes).
    let backslashes = before[..open]
        .bytes()
        .rev()
        .take_while(|&b| b == b'\\')
        .count();
    if backslashes % 2 == 1 {
        return None;
    }

    // Reject triggers inside open inline code or math spans (respecting backslash escapes and
    // multi-backtick code delimiters).
    if crate::document::in_open_code_or_math_span(&before[..open]) {
        return None;
    }

    let query = &before[open + 2..];
    if query.len() > 80
        || query.contains(']')
        || query.contains('[')
        || query.contains('|')
        || query.contains('`')
        || query.contains('\n')
        || query.contains('\r')
    {
        return None;
    }

    let mut replace_end = cursor;
    if block_text[cursor..].starts_with("]]") {
        replace_end += 2;
    }
    Some(EntityTrigger {
        block_idx: 0,
        replace_range: open..replace_end,
        query: query.to_owned(),
    })
}

/// Attempts to parse a valid `[[Target]]` or `[[Target|Display]]` tag starting exactly at
/// byte offset `start` in `raw`.
///
/// Rejects empty trimmed targets, empty trimmed display labels (when `|` is present),
/// embedded newlines (`\n` / `\r`), nested brackets (`[` / `]`), and unclosed tags.
pub fn try_parse_entity_tag_at(raw: &str, start: usize) -> Option<EntityTagRange> {
    let bytes = raw.as_bytes();
    if bytes.get(start) != Some(&b'[') || bytes.get(start + 1) != Some(&b'[') {
        return None;
    }
    let inner_start = start + 2;
    let mut j = inner_start;
    let close_start = loop {
        if j + 1 >= bytes.len() {
            return None;
        }
        match bytes[j] {
            b'\n' | b'\r' | b'[' => return None,
            b']' if bytes[j + 1] == b']' => break j,
            b']' => return None,
            _ => j += 1,
        }
    };

    let inner = &raw[inner_start..close_start];
    let (target_range, display_range) = if let Some(pipe_rel) = inner.find('|') {
        let t = trimmed_byte_range(raw, inner_start, inner_start + pipe_rel)?;
        let d = trimmed_byte_range(raw, inner_start + pipe_rel + 1, close_start)?;
        (t, d)
    } else {
        let t = trimmed_byte_range(raw, inner_start, close_start)?;
        (t.clone(), t)
    };

    Some(EntityTagRange {
        raw_range: start..(close_start + 2),
        target_range,
        display_range,
    })
}

/// Extracts all valid `[[Target]]` and `[[Target|Display]]` entity tags in `raw` using the
/// shared [`parse_inlines`] scanner so live-preview projection, indexing, rename, and export
/// always observe the exact same tag set across escapes, code spans, math, links, images, and
/// citations.
pub fn parse_entity_tags(raw: &str) -> Vec<EntityTagRange> {
    if !raw.contains("[[") {
        return Vec::new();
    }
    parse_inlines(raw, 0)
        .into_iter()
        .filter_map(|span| match span.kind {
            InlineKind::EntityTag { .. } => try_parse_entity_tag_at(raw, span.raw_range.start),
            _ => None,
        })
        .collect()
}

fn trimmed_byte_range(raw: &str, start: usize, end: usize) -> Option<Range<usize>> {
    let slice = raw.get(start..end)?;
    let trimmed_start = slice.len() - slice.trim_start().len();
    let after_start = &slice[trimmed_start..];
    let trimmed_len = after_start.trim_end().len();
    if trimmed_len == 0 {
        return None;
    }
    let abs_start = start + trimmed_start;
    Some(abs_start..(abs_start + trimmed_len))
}

/// Replaces every valid `[[Target]]` or `[[Target|Display]]` entity tag in `raw` with its
/// display text so external formats (such as Fountain and Final Draft) receive clean prose
/// instead of raw bracket markup that collides with Fountain `[[note]]` syntax.
pub fn strip_entity_tags_to_display(raw: &str) -> Cow<'_, str> {
    if !raw.contains("[[") {
        return Cow::Borrowed(raw);
    }
    let tags = parse_entity_tags(raw);
    if tags.is_empty() {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut pos = 0usize;
    for tag in tags {
        out.push_str(&raw[pos..tag.raw_range.start]);
        out.push_str(&raw[tag.display_range]);
        pos = tag.raw_range.end;
    }
    out.push_str(&raw[pos..]);
    Cow::Owned(out)
}
