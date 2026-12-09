//! Document-wide regex and literal search & replace with Emacs smart-case matching,
//! case-preserving replacement adaptation, capture group expansion, and per-document
//! session ignore tracking.

use crate::{BlockData, DocPos, DocumentBuffer, EditOutcome};
use regex::RegexBuilder;
use std::collections::HashMap;
use std::ops::Range;

/// Escapes all regex metacharacters in `literal` so it matches as plain text inside regex mode.
pub fn escape_regex_literal(literal: &str) -> String {
    regex::escape(literal)
}

/// Normalized search query identity used to key ignored match instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchQueryKey {
    pub pattern: String,
    pub regex_mode: bool,
    pub exact_case: bool,
}

/// Active search & replace query configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub pattern: String,
    pub replacement: String,
    pub regex_mode: bool,
    pub exact_case: bool,
}

impl SearchQuery {
    pub fn key(&self) -> SearchQueryKey {
        SearchQueryKey {
            pattern: self.pattern.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
        }
    }

    /// Returns `true` when this query runs case-insensitively under Emacs smart-case rules:
    /// `exact_case` forces case-sensitive matching; otherwise a pattern with zero deliberate
    /// uppercase literal characters matches case-insensitively.
    pub fn is_case_insensitive(&self) -> bool {
        if self.exact_case {
            return false;
        }
        if self.regex_mode {
            !regex_pattern_has_uppercase_literal(&self.pattern)
        } else {
            !self.pattern.chars().any(char::is_uppercase)
        }
    }
}

/// One non-ignored search match inside a `DocumentBuffer`, including its pre-expanded,
/// case-adapted replacement preview string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub block_idx: usize,
    pub block_id: u64,
    pub raw_range: Range<usize>,
    pub matched_text: String,
    pub expanded_replacement: String,
}

/// One ignored match instance anchored to a block's stable ID, raw byte span, and matched text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredMatch {
    pub block_id: u64,
    pub raw_range: Range<usize>,
    pub matched_text: String,
}

/// Per-document in-memory set of ignored search match instances, keyed by search query.
#[derive(Debug, Clone, Default)]
pub struct SearchIgnoreSet {
    by_query: HashMap<SearchQueryKey, Vec<IgnoredMatch>>,
}

impl SearchIgnoreSet {
    pub fn ignore(
        &mut self,
        key: SearchQueryKey,
        block_id: u64,
        raw_range: Range<usize>,
        matched_text: String,
    ) {
        let entries = self.by_query.entry(key).or_default();
        if entries.iter().any(|e| {
            e.block_id == block_id && e.raw_range == raw_range && e.matched_text == matched_text
        }) {
            return;
        }
        entries.push(IgnoredMatch {
            block_id,
            raw_range,
            matched_text,
        });
    }

    pub fn is_ignored(
        &self,
        key: &SearchQueryKey,
        block_id: u64,
        raw_range: &Range<usize>,
        matched_text: &str,
    ) -> bool {
        self.by_query.get(key).is_some_and(|entries| {
            entries.iter().any(|e| {
                e.block_id == block_id
                    && e.raw_range == *raw_range
                    && e.matched_text == matched_text
            })
        })
    }

    pub fn count_for(&self, key: &SearchQueryKey) -> usize {
        self.by_query.get(key).map_or(0, Vec::len)
    }

    pub fn clear_for(&mut self, key: &SearchQueryKey) {
        self.by_query.remove(key);
    }

    pub fn clear_all(&mut self) {
        self.by_query.clear();
    }

    /// Shifts ignored match byte ranges after an edit inside `block_id`, dropping entries whose
    /// span overlapped the edited region.
    pub fn adjust_for_block_edit(
        &mut self,
        block_id: u64,
        edit_range: Range<usize>,
        replacement_len: usize,
    ) {
        let old_len = edit_range.end.saturating_sub(edit_range.start);
        let delta = replacement_len as isize - old_len as isize;
        for entries in self.by_query.values_mut() {
            entries.retain_mut(|entry| {
                if entry.block_id != block_id {
                    return true;
                }
                if entry.raw_range.end <= edit_range.start {
                    return true;
                }
                if entry.raw_range.start >= edit_range.end {
                    entry.raw_range.start = (entry.raw_range.start as isize + delta) as usize;
                    entry.raw_range.end = (entry.raw_range.end as isize + delta) as usize;
                    return true;
                }
                false
            });
        }
        self.by_query.retain(|_, v| !v.is_empty());
    }
}

fn skip_braced_token(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    if chars.peek() == Some(&'{') {
        chars.next();
        for c in chars.by_ref() {
            if c == '}' {
                break;
            }
        }
    }
}

fn skip_n_hex_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, count: usize) {
    for _ in 0..count {
        if chars.peek().is_some_and(char::is_ascii_hexdigit) {
            chars.next();
        } else {
            break;
        }
    }
}

fn skip_named_group_header(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    if chars.peek() != Some(&'?') {
        return;
    }
    let mut clone = chars.clone();
    clone.next(); // '?'
    let is_named = match clone.peek() {
        Some('P') => {
            clone.next();
            clone.peek() == Some(&'<')
        }
        Some('<') => true,
        _ => false,
    };
    if !is_named {
        return;
    }
    chars.next(); // '?'
    if chars.peek() == Some(&'P') {
        chars.next();
    }
    if chars.peek() == Some(&'<') {
        chars.next();
        for c in chars.by_ref() {
            if c == '>' {
                break;
            }
        }
    }
}

fn skip_regex_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, in_quote: &mut bool) {
    let Some(esc) = chars.next() else {
        return;
    };
    match esc {
        'Q' => *in_quote = true,
        'p' | 'P' => skip_braced_token(chars),
        'x' => {
            if chars.peek() == Some(&'{') {
                skip_braced_token(chars);
            } else {
                skip_n_hex_digits(chars, 2);
            }
        }
        'u' => {
            if chars.peek() == Some(&'{') {
                skip_braced_token(chars);
            } else {
                skip_n_hex_digits(chars, 4);
            }
        }
        'U' => {
            if chars.peek() == Some(&'{') {
                skip_braced_token(chars);
            } else {
                skip_n_hex_digits(chars, 8);
            }
        }
        _ => {}
    }
}

/// Reports whether a regex pattern contains any deliberate uppercase literal character outside
/// shorthand escapes (`\D`, `\S`, `\W`, `\B`, `\A`, `\Z`), hex escapes, Unicode classes, and
/// named capture group headers (`(?P<name>...)` / `(?<name>...)`).
pub fn regex_pattern_has_uppercase_literal(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut in_quote = false;
    while let Some(ch) = chars.next() {
        if in_quote {
            if ch == '\\' && chars.peek() == Some(&'E') {
                chars.next();
                in_quote = false;
                continue;
            }
            if ch.is_uppercase() {
                return true;
            }
            continue;
        }
        if ch == '\\' {
            skip_regex_escape(&mut chars, &mut in_quote);
            continue;
        }
        if ch == '(' {
            skip_named_group_header(&mut chars);
            continue;
        }
        if ch.is_uppercase() {
            return true;
        }
    }
    false
}

fn replacement_template_has_uppercase_literal(template: &str) -> bool {
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '$' {
            match chars.peek() {
                Some('$') => {
                    chars.next();
                }
                Some('{') => skip_braced_token(&mut chars),
                Some(c) if c.is_ascii_alphanumeric() || *c == '_' => {
                    while chars
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                    {
                        chars.next();
                    }
                }
                _ => {}
            }
            continue;
        }
        if ch.is_uppercase() {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchedCaseShape {
    AllUpper,
    TitleCase,
    Capitalized,
    Other,
}

fn classify_matched_case(matched: &str) -> MatchedCaseShape {
    let mut cased_count = 0usize;
    let mut all_upper = true;
    let mut first_cased_upper = false;
    let mut word_count_with_cased = 0usize;
    let mut all_words_capitalized = true;
    let mut in_word = false;

    for ch in matched.chars() {
        let is_cased = ch.is_uppercase() || ch.is_lowercase();
        if !is_cased {
            if !ch.is_alphanumeric() {
                in_word = false;
            }
            continue;
        }
        if cased_count == 0 {
            first_cased_upper = ch.is_uppercase();
        }
        cased_count += 1;
        if !ch.is_uppercase() {
            all_upper = false;
        }
        if !in_word {
            word_count_with_cased += 1;
            if !ch.is_uppercase() {
                all_words_capitalized = false;
            }
            in_word = true;
        } else if ch.is_uppercase() {
            all_words_capitalized = false;
        }
    }

    if cased_count >= 2 && all_upper {
        MatchedCaseShape::AllUpper
    } else if word_count_with_cased >= 2 && all_words_capitalized {
        MatchedCaseShape::TitleCase
    } else if first_cased_upper {
        MatchedCaseShape::Capitalized
    } else {
        MatchedCaseShape::Other
    }
}

fn capitalize_first_cased(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut done = false;
    for ch in s.chars() {
        if !done && (ch.is_lowercase() || ch.is_uppercase()) {
            for up in ch.to_uppercase() {
                out.push(up);
            }
            done = true;
        } else {
            out.push(ch);
        }
    }
    out
}

fn title_case_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_word = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if !in_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                in_word = true;
            } else {
                out.push(ch);
            }
        } else {
            in_word = false;
            out.push(ch);
        }
    }
    out
}

/// Adapts an expanded replacement's casing to mirror `matched` (Emacs `case-replace` semantics)
/// when search ran case-insensitively and `replacement_template` has no explicit uppercase literal.
pub fn adapt_replacement_case(
    matched: &str,
    replacement_template: &str,
    expanded: &str,
    case_insensitive: bool,
) -> String {
    if !case_insensitive || replacement_template_has_uppercase_literal(replacement_template) {
        return expanded.to_owned();
    }
    match classify_matched_case(matched) {
        MatchedCaseShape::AllUpper => expanded.to_uppercase(),
        MatchedCaseShape::TitleCase => title_case_words(expanded),
        MatchedCaseShape::Capitalized => capitalize_first_cased(expanded),
        MatchedCaseShape::Other => expanded.to_owned(),
    }
}

fn is_searchable_block(data: &BlockData) -> bool {
    !matches!(
        data,
        BlockData::Divider | BlockData::Image { .. } | BlockData::BibliographyEntry { .. }
    )
}

/// Finds all non-ignored matches across editable blocks of `doc`.
pub fn find_document_matches(
    doc: &DocumentBuffer,
    query: &SearchQuery,
    ignores: &SearchIgnoreSet,
) -> Result<Vec<SearchMatch>, String> {
    if query.pattern.is_empty() {
        return Ok(Vec::new());
    }
    let case_insensitive = query.is_case_insensitive();
    let effective_pattern = if query.regex_mode {
        query.pattern.clone()
    } else {
        regex::escape(&query.pattern)
    };
    let re = RegexBuilder::new(&effective_pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|err| format_regex_error(&err))?;

    let key = query.key();
    let mut matches = Vec::new();
    for (block_idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        if !is_searchable_block(&block.data) {
            continue;
        }
        let text = block.data.editable_text();
        for caps in re.captures_iter(&text) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            let raw_range = m.start()..m.end();
            let matched_text = m.as_str();
            if ignores.is_ignored(&key, block.id, &raw_range, matched_text) {
                continue;
            }
            let mut expanded = String::new();
            if query.regex_mode {
                caps.expand(&query.replacement, &mut expanded);
            } else {
                expanded.push_str(&query.replacement);
            }
            let expanded_replacement = adapt_replacement_case(
                matched_text,
                &query.replacement,
                &expanded,
                case_insensitive,
            );
            matches.push(SearchMatch {
                block_idx,
                block_id: block.id,
                raw_range,
                matched_text: matched_text.to_owned(),
                expanded_replacement,
            });
        }
    }
    Ok(matches)
}

fn format_regex_error(err: &regex::Error) -> String {
    let raw = err.to_string();
    let first_line = raw
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("error:"))
        .or_else(|| raw.lines().next())
        .unwrap_or("invalid regular expression");
    first_line.trim().to_owned()
}

/// Replaces one match with `replacement_text` (supporting manual preview edits) and shifts any
/// ignored match spans in the same block.
pub fn replace_search_match(
    doc: &mut DocumentBuffer,
    m: &SearchMatch,
    replacement_text: &str,
    ignores: &mut SearchIgnoreSet,
    cursor_before: DocPos,
) -> Option<EditOutcome> {
    if m.block_idx >= doc.block_count() {
        return None;
    }
    let block = doc.block(m.block_idx);
    if block.id != m.block_id || m.raw_range.end > block.data.editable_len() {
        return None;
    }
    let start = DocPos::new(m.block_idx, m.raw_range.start);
    let end = DocPos::new(m.block_idx, m.raw_range.end);
    let outcome = doc.replace_range(start..end, replacement_text, cursor_before);
    ignores.adjust_for_block_edit(m.block_id, m.raw_range.clone(), replacement_text.len());
    Some(outcome)
}

/// Replaces all provided matches in reverse document order as a single atomic undoable step
/// when replacements do not split blocks.
pub fn replace_all_search_matches(
    doc: &mut DocumentBuffer,
    matches: &[SearchMatch],
    ignores: &mut SearchIgnoreSet,
    cursor_before: DocPos,
) -> (usize, Option<EditOutcome>) {
    if matches.is_empty() {
        return (0, None);
    }
    let mut ordered: Vec<&SearchMatch> = matches
        .iter()
        .filter(|m| {
            m.block_idx < doc.block_count()
                && doc.block(m.block_idx).id == m.block_id
                && m.raw_range.end <= doc.block_text_len(m.block_idx)
        })
        .collect();
    if ordered.is_empty() {
        return (0, None);
    }
    // Sort strictly reverse by (block_idx, raw_range.start) so earlier spans never shift under us.
    ordered.sort_by(|a, b| {
        b.block_idx
            .cmp(&a.block_idx)
            .then_with(|| b.raw_range.start.cmp(&a.raw_range.start))
    });

    let needs_structural_split = ordered.iter().any(|m| {
        m.expanded_replacement.contains('\n')
            && !doc.block(m.block_idx).data.allows_internal_newlines()
    });
    if needs_structural_split {
        let mut count = 0usize;
        let mut last_outcome = None;
        for m in ordered {
            if let Some(out) =
                replace_search_match(doc, m, &m.expanded_replacement, ignores, cursor_before)
            {
                count += 1;
                last_outcome = Some(out);
            }
        }
        return (count, last_outcome);
    }

    let batch: Vec<(usize, Range<usize>, String)> = ordered
        .iter()
        .map(|m| {
            (
                m.block_idx,
                m.raw_range.clone(),
                m.expanded_replacement.clone(),
            )
        })
        .collect();
    let count = batch.len();
    let outcome = doc.apply_text_replacements(&batch, cursor_before);
    for m in ordered {
        ignores.adjust_for_block_edit(
            m.block_id,
            m.raw_range.clone(),
            m.expanded_replacement.len(),
        );
    }
    (count, Some(outcome))
}
