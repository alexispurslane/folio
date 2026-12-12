//! Markdown-aware prose tokenizer producing exact raw-byte `SpellSpan`s and compact `MiniWord`s.

use crate::dict::{CheckContext, SpellDictionary};
use crate::script_lints::{ScriptLintKind, SpellIssueKind};
use folio_core::{BlockData, InlineKind, parse_inlines};
use std::ops::Range;

/// One extracted prose word with its exact UTF-8 byte range inside `BlockData::editable_text()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenizedWord {
    pub raw_range: Range<usize>,
    pub text: String,
}

/// One misspelled word or screenplay hygiene lint inside a block, stored in canonical raw byte coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellSpan {
    pub raw_range: Range<usize>,
    pub word: String,
    pub kind: SpellIssueKind,
    pub quick_fix: Option<String>,
}

impl SpellSpan {
    /// Creates a standard dictionary misspelling span with no screenplay quick-fix.
    pub fn spelling(raw_range: Range<usize>, word: String) -> Self {
        Self {
            raw_range,
            word,
            kind: SpellIssueKind::Spelling,
            quick_fix: None,
        }
    }

    /// Creates a screenplay hygiene lint span with an optional one-click quick-fix replacement.
    pub fn script_lint(
        raw_range: Range<usize>,
        word: String,
        lint: ScriptLintKind,
        quick_fix: Option<String>,
    ) -> Self {
        Self {
            raw_range,
            word,
            kind: SpellIssueKind::ScriptLint(lint),
            quick_fix,
        }
    }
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
            | BlockData::Callout { .. }
            | BlockData::BulletItem { .. }
            | BlockData::NumberedItem { .. }
            | BlockData::Script { .. }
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
    let mut out = Vec::new();
    visit_prose_tokens(raw, &mut |raw_range, word| {
        out.push(TokenizedWord {
            raw_range,
            text: word.to_owned(),
        });
    });
    out
}

/// Zero-allocation streaming prose tokenizer invoking `on_token(raw_range, word_slice)` for each
/// checkable prose word in document order.
pub(crate) fn visit_prose_tokens<F>(raw: &str, on_token: &mut F)
where
    F: FnMut(Range<usize>, &str),
{
    if raw.is_empty() {
        return;
    }
    // Only code, math, citations, footnote refs, images, and links produce skip intervals.
    // Plain prose without any of `` ` $ [ ! `` needs no inline Markdown AST pass.
    let may_have_skip_syntax = raw
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'`' | b'$' | b'[' | b'!'));
    if !may_have_skip_syntax {
        scan_prose_segment(raw, 0, raw.len(), on_token);
        return;
    }

    let merged = collect_merged_skip_intervals(raw);
    let mut cursor = 0usize;
    for s in merged {
        if cursor < s.start {
            scan_prose_segment(raw, cursor, s.start, on_token);
        }
        cursor = cursor.max(s.end);
    }
    if cursor < raw.len() {
        scan_prose_segment(raw, cursor, raw.len(), on_token);
    }
}

fn collect_merged_skip_intervals(raw: &str) -> Vec<Range<usize>> {
    let inlines = parse_inlines(raw, 0);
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
            InlineKind::Link { .. }
            | InlineKind::EntityTag { .. }
            | InlineKind::Underline => {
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
    merged
}

fn scan_prose_segment<F>(raw: &str, seg_start: usize, seg_end: usize, on_token: &mut F)
where
    F: FnMut(Range<usize>, &str),
{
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
                scan_segment_words(raw, seg_start + start, seg_start + i, on_token);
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
    if !is_prose_block(data) {
        return (Vec::new(), Vec::new());
    }
    let raw = data.editable_text();
    if raw.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut spans = Vec::new();
    let mut mini = Vec::new();
    let empty_dict = dict.is_empty();

    visit_prose_tokens(&raw, &mut |raw_range, word| {
        let len = word.chars().count().clamp(1, 24) as u8;
        let ok = empty_dict || dict.check_word(word, ctx);
        if ok {
            mini.push(MiniWord {
                len,
                is_error: false,
                error_idx: 0,
            });
        } else {
            let err_idx = spans.len().min(u16::MAX as usize) as u16;
            spans.push(SpellSpan::spelling(raw_range, word.to_owned()));
            mini.push(MiniWord {
                len,
                is_error: true,
                error_idx: err_idx,
            });
        }
    });
    (spans, mini)
}

/// Zero-allocation fast path checking only misspelled `SpellSpan`s for `data` without building
/// `MiniWord` pills or allocating strings for valid words.
pub(crate) fn check_block_spans_only(
    data: &BlockData,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) -> Vec<SpellSpan> {
    if !is_prose_block(data) || dict.is_empty() {
        return Vec::new();
    }
    let raw = data.editable_text();
    if raw.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    visit_prose_tokens(&raw, &mut |raw_range, word| {
        if !dict.check_word(word, ctx) {
            spans.push(SpellSpan::spelling(raw_range, word.to_owned()));
        }
    });
    spans
}

/// Visits every valid dictionary word in `data` in document order (used by `DocNgramModel`).
pub(crate) fn visit_valid_words<F>(
    data: &BlockData,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
    on_valid: &mut F,
) where
    F: FnMut(&str),
{
    if !is_prose_block(data) || dict.is_empty() {
        return;
    }
    let raw = data.editable_text();
    if raw.is_empty() {
        return;
    }
    visit_prose_tokens(&raw, &mut |_range, word| {
        if dict.check_word(word, ctx) {
            on_valid(word);
        }
    });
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
    let raw = data.editable_text();
    if raw.is_empty() {
        return None;
    }
    let mut prev: Option<String> = None;
    let mut found: Option<(Option<String>, TokenizedWord)> = None;
    visit_prose_tokens(&raw, &mut |raw_range, word| {
        if found.is_some() {
            return;
        }
        if raw_range.end == raw_offset {
            found = Some((
                prev.take(),
                TokenizedWord {
                    raw_range,
                    text: word.to_owned(),
                },
            ));
        } else if raw_range.end < raw_offset {
            prev = Some(word.to_owned());
        }
    });
    found
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn is_url_doi_or_email(s: &str) -> bool {
    if s.len() < 4 {
        return false;
    }
    let b = s.as_bytes();
    // Fast skip: URLs, DOIs, and emails always contain one of `:`, `.`, or `@`.
    if !b.iter().any(|&ch| matches!(ch, b':' | b'.' | b'@')) {
        return false;
    }
    if starts_with_ignore_ascii_case(s, "http://")
        || starts_with_ignore_ascii_case(s, "https://")
        || starts_with_ignore_ascii_case(s, "ftp://")
        || starts_with_ignore_ascii_case(s, "www.")
        || starts_with_ignore_ascii_case(s, "doi:")
        || starts_with_ignore_ascii_case(s, "mailto:")
        || s.contains("://")
    {
        return true;
    }
    // Bare DOI like `10.48550/arXiv.2305.10403`
    if s.starts_with("10.")
        && let Some(slash) = s.find('/')
        && slash >= 7
        && b[3..slash].iter().all(u8::is_ascii_digit)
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

fn scan_segment_words<F>(raw: &str, seg_start: usize, seg_end: usize, on_token: &mut F)
where
    F: FnMut(Range<usize>, &str),
{
    let slice = &raw[seg_start..seg_end];
    if slice.is_ascii() {
        scan_segment_words_ascii(slice, seg_start, on_token);
        return;
    }
    scan_segment_words_unicode(slice, seg_start, on_token);
}

fn scan_segment_words_ascii<F>(slice: &str, seg_start: usize, on_token: &mut F)
where
    F: FnMut(Range<usize>, &str),
{
    let bytes = slice.as_bytes();
    let mut idx = 0usize;

    while idx < bytes.len() {
        if !is_ascii_word_body(bytes[idx]) {
            idx += 1;
            continue;
        }
        let start_idx = idx;
        let mut has_digit = false;
        let mut has_underscore = false;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b.is_ascii_alphabetic() {
                idx += 1;
            } else if b.is_ascii_digit() {
                has_digit = true;
                idx += 1;
            } else if b == b'_' {
                has_underscore = true;
                idx += 1;
            } else if matches!(b, b'\'' | b'-')
                && idx + 1 < bytes.len()
                && bytes[idx + 1].is_ascii_alphanumeric()
            {
                idx += 1;
            } else {
                break;
            }
        }

        let mut lo = start_idx;
        let mut hi = idx;
        while lo < hi && !bytes[lo].is_ascii_alphabetic() {
            lo += 1;
        }
        while hi > lo && !bytes[hi - 1].is_ascii_alphabetic() {
            hi -= 1;
        }
        if lo >= hi || has_digit || has_underscore {
            continue;
        }

        let word = &slice[lo..hi];
        if !should_skip_word(word) {
            on_token((seg_start + lo)..(seg_start + hi), word);
        }
    }
}

fn scan_segment_words_unicode<F>(slice: &str, seg_start: usize, on_token: &mut F)
where
    F: FnMut(Range<usize>, &str),
{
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
        if !should_skip_word(word) {
            on_token((seg_start + rel_start)..(seg_start + rel_end), word);
        }
    }
}

fn is_ascii_word_body(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_body_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn should_skip_word(word: &str) -> bool {
    let mut char_count = 0usize;
    let mut alpha_count = 0usize;
    let mut all_alpha_upper = true;
    let mut has_internal_upper = false;
    let mut has_lower = false;
    let mut has_joiner = false;

    for (i, c) in word.chars().enumerate() {
        char_count += 1;
        if matches!(c, '-' | '\'' | '\u{2019}') {
            has_joiner = true;
        }
        if c.is_alphabetic() {
            alpha_count += 1;
            if c.is_uppercase() {
                if i > 0 {
                    has_internal_upper = true;
                }
            } else {
                all_alpha_upper = false;
                if c.is_lowercase() {
                    has_lower = true;
                }
            }
        }
    }
    if char_count <= 1 {
        return true;
    }
    // Skip ALL-CAPS acronyms (e.g. HTTP, XDG, CUA, MLA, WGSL) and Roman numerals (XIV, VIII).
    if alpha_count >= 2 && all_alpha_upper {
        return true;
    }
    // Skip CamelCase / PascalCase code identifiers with internal uppercase (e.g. `SharedSpellCache`).
    !has_joiner && has_internal_upper && has_lower
}
