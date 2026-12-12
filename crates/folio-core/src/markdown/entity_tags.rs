//! Parser for inline `[[Target]]` and `[[Target|Display]]` entity tags.
//!
//! Shares backtick code-span skipping and backslash escape semantics with the inline
//! Markdown scanner so live-preview projection and `EntityIndexWorker` always agree on
//! exact UTF-8 byte spans.

use super::inlines::find_closing_ticks;
use std::ops::Range;

/// Exact UTF-8 byte ranges for one valid `[[Target]]` or `[[Target|Display]]` tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityTagRange {
    pub raw_range: Range<usize>,
    pub target_range: Range<usize>,
    pub display_range: Range<usize>,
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

/// Extracts all valid `[[Target]]` and `[[Target|Display]]` entity tags in `raw` outside
/// backtick code spans and backslash-escaped `\[[` sequences.
pub fn parse_entity_tags(raw: &str) -> Vec<EntityTagRange> {
    if !raw.contains("[[") {
        return Vec::new();
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < len {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i < len {
                    i += raw[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            b'`' => {
                let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                if let Some(close_rel) = find_closing_ticks(bytes, i + tick_count, tick_count) {
                    i = i + tick_count + close_rel + tick_count;
                } else {
                    i += tick_count;
                }
            }
            b'[' if bytes.get(i + 1) == Some(&b'[') => {
                if let Some(tag) = try_parse_entity_tag_at(raw, i) {
                    i = tag.raw_range.end;
                    out.push(tag);
                } else {
                    i += 1;
                }
            }
            _ => {
                i += raw[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }

    out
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
