//! Markdown-aware prose tokenizer producing exact raw-byte `SpellSpan`s and compact `MiniWord`s.

use crate::dict::{CheckContext, SpellDictionary};
use folio_core::{BlockData, InlineKind, parse_inlines};
use std::ops::Range;

/// One extracted prose word with its exact UTF-8 byte range inside `BlockData::editable_text()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenizedWord {
    pub raw_range: Range<usize>,
    pub text: String,
}

/// One misspelled word inside a prose block, stored in canonical raw byte coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellSpan {
    pub raw_range: Range<usize>,
    pub word: String,
}

/// Compact 4-byte minimap representation of a single prose word for the zoomed-out document map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiniWord {
    /// Clamped character count (`1..=24`) used to size the rounded word pill.
    pub len: u8,
    /// `true` when this word is currently flagged as misspelled.
    pub is_error: bool,
    /// Index of this word inside the block's `SpellSpan` slice when `is_error == true`.
    pub error_idx: u16,
}

/// Returns `true` for prose block variants that should be spellchecked.
pub fn is_prose_block(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Text { .. }
            | BlockData::Heading { .. }
            | BlockData::Quote { .. }
            | BlockData::BulletItem { .. }
            | BlockData::NumberedItem { .. }
    )
}

/// Extracts checkable prose words from `data`, skipping code, math, citations, URLs, DOIs,
/// emails, numbers, Roman numerals, and ALL-CAPS acronyms.
pub fn tokenize_prose_block(data: &BlockData) -> Vec<TokenizedWord> {
    if !is_prose_block(data) {
        return Vec::new();
    }
    let raw = data.editable_text();
    if raw.is_empty() {
        return Vec::new();
    }
    tokenize_prose_str(&raw)
}

/// Tokenizes raw Markdown inline prose text into checkable words with exact byte offsets.
pub fn tokenize_prose_str(raw: &str) -> Vec<TokenizedWord> {
    let inlines = parse_inlines(raw, 0);

    // Build sorted non-overlapping byte intervals to skip (code, math, citations, footnote refs,
    // image syntax, and Markdown link destination `(url)` while still checking link labels).
    let mut skip: Vec<Range<usize>> = Vec::new();
    for sp in &inlines {
        match &sp.kind {
            InlineKind::Code
            | InlineKind::InlineMath { .. }
            | InlineKind::Citation { .. }
            | InlineKind::FootnoteRef { .. }
            | InlineKind::Image { .. } => {
                skip.push(sp.raw_range.clone());
            }
            InlineKind::Link { .. } => {
                if sp.raw_range.start < sp.content_range.start {
                    skip.push(sp.raw_range.start..sp.content_range.start);
                }
                if sp.content_range.end < sp.raw_range.end {
                    skip.push(sp.content_range.end..sp.raw_range.end);
                }
            }
            InlineKind::Strong
            | InlineKind::Emphasis
            | InlineKind::StrongEmphasis
            | InlineKind::Strikethrough => {}
        }
    }
    skip.sort_by_key(|r| (r.start, r.end));

    // Merge overlapping skip intervals from Markdown inline syntax.
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(skip.len());
    for r in skip {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            merged.push(r);
        }
    }

    // Walk allowed prose segments between merged skip intervals, skipping bare URLs/DOIs/emails
    // inside each prose segment without ever swallowing Markdown `[label](url)` link text.
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for s in merged {
        if cursor < s.start {
            scan_prose_segment(raw, cursor, s.start, &mut out);
        }
        cursor = cursor.max(s.end);
    }
    if cursor < raw.len() {
        scan_prose_segment(raw, cursor, raw.len(), &mut out);
    }
    out
}

fn scan_prose_segment(raw: &str, seg_start: usize, seg_end: usize, out: &mut Vec<TokenizedWord>) {
    let slice = &raw[seg_start..seg_end];
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if start < i {
            let chunk = &slice[start..i];
            let trimmed = chunk.trim_matches(|c: char| {
                matches!(
                    c,
                    '(' | ')' | '[' | ']' | '<' | '>' | '"' | ',' | '.' | ';' | ':'
                )
            });
            if !is_url_doi_or_email(trimmed) {
                scan_segment_words(raw, seg_start + start, seg_start + i, out);
            }
        }
    }
}

/// Checks a prose block and returns its misspelled `SpellSpan`s and compact `MiniWord` pills.
pub fn check_block_spelling(
    data: &BlockData,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) -> (Vec<SpellSpan>, Vec<MiniWord>) {
    let tokens = tokenize_prose_block(data);
    if tokens.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut spans = Vec::new();
    let mut mini = Vec::with_capacity(tokens.len());

    for tok in tokens {
        let len = tok.text.chars().count().clamp(1, 24) as u8;
        let ok = dict.is_empty() || dict.check_word(&tok.text, ctx);
        if ok {
            mini.push(MiniWord {
                len,
                is_error: false,
                error_idx: 0,
            });
        } else {
            let err_idx = spans.len().min(u16::MAX as usize) as u16;
            spans.push(SpellSpan {
                raw_range: tok.raw_range,
                word: tok.text,
            });
            mini.push(MiniWord {
                len,
                is_error: true,
                error_idx: err_idx,
            });
        }
    }
    (spans, mini)
}

/// If `raw_offset` lies right at the end of a checkable prose word (with no trailing letters),
/// returns `(previous_word, current_word)` for inline ghost completion / autocorrection.
pub fn word_ending_at(
    data: &BlockData,
    raw_offset: usize,
) -> Option<(Option<String>, TokenizedWord)> {
    if !is_prose_block(data) || raw_offset == 0 {
        return None;
    }
    let tokens = tokenize_prose_block(data);
    let pos = tokens.iter().position(|t| t.raw_range.end == raw_offset)?;
    let prev = pos.checked_sub(1).map(|i| tokens[i].text.clone());
    Some((prev, tokens[pos].clone()))
}

fn is_url_doi_or_email(s: &str) -> bool {
    if s.len() < 4 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("www.")
        || lower.starts_with("doi:")
        || lower.starts_with("mailto:")
        || lower.contains("://")
    {
        return true;
    }
    // Bare DOI like `10.48550/arXiv.2305.10403`
    if lower.starts_with("10.")
        && let Some(slash) = lower.find('/')
        && slash >= 7
        && lower[3..slash].bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    // Email address `local@domain.tld`
    if let Some(at) = s.find('@')
        && at > 0
        && s[at + 1..].contains('.')
        && !s.starts_with("[@")
    {
        return true;
    }
    false
}

fn scan_segment_words(raw: &str, seg_start: usize, seg_end: usize, out: &mut Vec<TokenizedWord>) {
    let slice = &raw[seg_start..seg_end];
    let mut idx = 0usize;
    let chars: Vec<(usize, char)> = slice.char_indices().collect();

    while idx < chars.len() {
        if !is_word_body_char(chars[idx].1) {
            idx += 1;
            continue;
        }
        let start_idx = idx;
        let mut has_digit = false;
        let mut has_underscore = false;
        while idx < chars.len() {
            let c = chars[idx].1;
            if c.is_alphabetic() {
                idx += 1;
            } else if c.is_ascii_digit() {
                has_digit = true;
                idx += 1;
            } else if c == '_' {
                has_underscore = true;
                idx += 1;
            } else if matches!(c, '\'' | '\u{2019}' | '-')
                && idx + 1 < chars.len()
                && chars[idx + 1].1.is_alphanumeric()
            {
                idx += 1;
            } else {
                break;
            }
        }

        // Trim any leading/trailing non-letter joiners.
        let mut lo = start_idx;
        let mut hi = idx;
        while lo < hi && !chars[lo].1.is_alphabetic() {
            lo += 1;
        }
        while hi > lo && !chars[hi - 1].1.is_alphabetic() {
            hi -= 1;
        }
        if lo >= hi || has_digit || has_underscore {
            continue;
        }

        let rel_start = chars[lo].0;
        let rel_end = if hi < chars.len() {
            chars[hi].0
        } else {
            slice.len()
        };
        let word = &slice[rel_start..rel_end];
        if should_skip_word(word) {
            continue;
        }
        out.push(TokenizedWord {
            raw_range: (seg_start + rel_start)..(seg_start + rel_end),
            text: word.to_owned(),
        });
    }
}

fn is_word_body_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn should_skip_word(word: &str) -> bool {
    let char_count = word.chars().count();
    if char_count <= 1 {
        return true;
    }
    // Skip ALL-CAPS acronyms (e.g. HTTP, XDG, CUA, MLA, WGSL) and Roman numerals (XIV, VIII).
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase()) {
        return true;
    }
    // Skip CamelCase / PascalCase code identifiers with internal uppercase (e.g. `SharedSpellCache`).
    if !word.contains('-')
        && !word.contains('\'')
        && !word.contains('\u{2019}')
        && word.chars().skip(1).any(char::is_uppercase)
        && word.chars().any(char::is_lowercase)
    {
        return true;
    }
    false
}
