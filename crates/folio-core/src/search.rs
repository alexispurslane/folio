//! Document-wide regex and literal search & replace with Emacs smart-case matching,
//! case-preserving replacement adaptation, capture group expansion, and per-document
//! session ignore tracking.

use crate::{
    Block, BlockContentChange, BlockData, DocPos, DocumentBuffer, EditOutcome, ScriptElementKind,
};
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Range};
use std::sync::{Arc, Mutex};

/// Compact 32-bit block-kind bitmask used to scope search & replace to specific prose or
/// screenplay block types in O(1) before scanning block text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockKindMask(u32);

impl BlockKindMask {
    pub const TEXT: Self = Self(1 << 0);
    pub const HEADINGS: Self = Self(1 << 1);
    pub const QUOTES: Self = Self(1 << 2);
    pub const CODE: Self = Self(1 << 3);
    pub const LISTS: Self = Self(1 << 4);
    pub const TABLES: Self = Self(1 << 5);
    pub const COMMENTS: Self = Self(1 << 6);
    pub const SCENE_HEADINGS: Self = Self(1 << 7);
    pub const ACTION: Self = Self(1 << 8);
    pub const CHARACTERS: Self = Self(1 << 9);
    pub const PARENTHETICALS: Self = Self(1 << 10);
    pub const DIALOGUE: Self = Self(1 << 11);
    pub const TRANSITIONS: Self = Self(1 << 12);
    pub const SHOTS: Self = Self(1 << 13);

    pub const ALL_PROSE: Self = Self(
        Self::TEXT.0
            | Self::HEADINGS.0
            | Self::QUOTES.0
            | Self::CODE.0
            | Self::LISTS.0
            | Self::TABLES.0
            | Self::COMMENTS.0,
    );

    pub const ALL_SCRIPT: Self = Self(
        Self::SCENE_HEADINGS.0
            | Self::ACTION.0
            | Self::CHARACTERS.0
            | Self::PARENTHETICALS.0
            | Self::DIALOGUE.0
            | Self::TRANSITIONS.0
            | Self::SHOTS.0,
    );

    pub const ALL: Self = Self(Self::ALL_PROSE.0 | Self::ALL_SCRIPT.0);

    #[inline]
    pub const fn bits(&self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    #[inline]
    pub const fn is_all(&self) -> bool {
        (self.0 & Self::ALL.0) == Self::ALL.0
    }

    #[inline]
    pub const fn includes_comments(&self) -> bool {
        (self.0 & Self::COMMENTS.0) != 0
    }

    #[inline]
    pub const fn matches_block(&self, data: &BlockData) -> bool {
        let bit = match data {
            BlockData::Text { .. } => Self::TEXT.0,
            BlockData::Heading { .. } => Self::HEADINGS.0,
            BlockData::Quote { .. } | BlockData::Callout { .. } => Self::QUOTES.0,
            BlockData::Code { .. } | BlockData::Latex { .. } => Self::CODE.0,
            BlockData::BulletItem { .. } | BlockData::NumberedItem { .. } => Self::LISTS.0,
            BlockData::Table { .. } => Self::TABLES.0,
            BlockData::Script { kind, .. } => match kind {
                ScriptElementKind::SceneHeading => Self::SCENE_HEADINGS.0,
                ScriptElementKind::Action => Self::ACTION.0,
                ScriptElementKind::Character => Self::CHARACTERS.0,
                ScriptElementKind::Parenthetical => Self::PARENTHETICALS.0,
                ScriptElementKind::Dialogue => Self::DIALOGUE.0,
                ScriptElementKind::Transition => Self::TRANSITIONS.0,
                ScriptElementKind::Shot => Self::SHOTS.0,
            },
            BlockData::Divider
            | BlockData::DocumentMetadata(_)
            | BlockData::Image { .. }
            | BlockData::Video { .. }
            | BlockData::Transclusion { .. }
            | BlockData::BibliographyEntry { .. } => return false,
        };
        (self.0 & bit) != 0
    }
}

impl Default for BlockKindMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl BitOr for BlockKindMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for BlockKindMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for BlockKindMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for BlockKindMask {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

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
    pub block_kind_mask: BlockKindMask,
}

/// Active search & replace query configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub pattern: String,
    pub replacement: String,
    pub regex_mode: bool,
    pub exact_case: bool,
    pub block_kind_mask: BlockKindMask,
}

impl SearchQuery {
    pub fn key(&self) -> SearchQueryKey {
        SearchQueryKey {
            pattern: self.pattern.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
            block_kind_mask: self.block_kind_mask,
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

/// Compact 12-byte non-ignored search match span used by parallel search workers and caches.
/// Full matched text and expanded replacement strings are resolved lazily for the focused match
/// or computed per block in `Replace` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchMatchSpan {
    pub block_idx: u32,
    pub start: u32,
    pub end: u32,
}

impl SearchMatchSpan {
    pub fn raw_range(self) -> Range<usize> {
        (self.start as usize)..(self.end as usize)
    }
}

/// Thread-safe compiled search query ready to scan blocks in parallel without re-compiling regexes.
#[derive(Debug, Clone)]
pub struct CompiledSearchPattern {
    regex: Regex,
    case_insensitive: bool,
    regex_mode: bool,
    query_key: SearchQueryKey,
}

impl CompiledSearchPattern {
    /// Compiles `query` into a thread-safe matcher. Returns `Ok(None)` when `query.pattern` is empty.
    pub fn compile(query: &SearchQuery) -> Result<Option<Self>, String> {
        if query.pattern.is_empty() {
            return Ok(None);
        }
        let case_insensitive = query.is_case_insensitive();
        let effective_pattern = if query.regex_mode {
            query.pattern.clone()
        } else {
            regex::escape(&query.pattern)
        };
        let regex = RegexBuilder::new(&effective_pattern)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|err| format_regex_error(&err))?;
        Ok(Some(Self {
            regex,
            case_insensitive,
            regex_mode: query.regex_mode,
            query_key: query.key(),
        }))
    }

    pub fn is_case_insensitive(&self) -> bool {
        self.case_insensitive
    }

    pub fn query_key(&self) -> &SearchQueryKey {
        &self.query_key
    }

    /// Scans a single block using fast `find_iter` (no capture allocations) and filters ignored hits.
    pub fn find_block_spans(&self, block: &Block, ignores: &SearchIgnoreSet) -> Vec<(u32, u32)> {
        if block.transclusion_id.is_some()
            || !self.query_key.block_kind_mask.matches_block(&block.data)
        {
            return Vec::new();
        }
        let text = block.data.editable_text();
        let mut out = Vec::new();
        for m in self.regex.find_iter(&text) {
            let raw_range = m.start()..m.end();
            if ignores.is_ignored(&self.query_key, block.id, &raw_range, m.as_str()) {
                continue;
            }
            if let (Ok(s), Ok(e)) = (u32::try_from(raw_range.start), u32::try_from(raw_range.end)) {
                out.push((s, e));
            }
        }
        out
    }

    /// Computes case-adapted expanded replacement strings aligned 1:1 with `spans` for `block`.
    pub fn compute_block_replacements(
        &self,
        block: &Block,
        spans: &[(u32, u32)],
        replacement_template: &str,
    ) -> Vec<String> {
        if block.transclusion_id.is_some()
            || spans.is_empty()
            || !self.query_key.block_kind_mask.matches_block(&block.data)
        {
            return Vec::new();
        }
        let text = block.data.editable_text();
        let needs_captures = self.regex_mode && replacement_template.contains('$');
        if !needs_captures {
            return spans
                .iter()
                .map(|&(s, e)| {
                    let matched = text.get((s as usize)..(e as usize)).unwrap_or("");
                    adapt_replacement_case(
                        matched,
                        replacement_template,
                        replacement_template,
                        self.case_insensitive,
                    )
                })
                .collect();
        }

        let mut out = Vec::with_capacity(spans.len());
        let mut span_cursor = 0usize;
        let mut scratch = String::new();
        for caps in self.regex.captures_iter(&text) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            while span_cursor < spans.len() && (spans[span_cursor].0 as usize) < m.start() {
                out.push(replacement_template.to_owned());
                span_cursor += 1;
            }
            if span_cursor >= spans.len() {
                break;
            }
            if (spans[span_cursor].0 as usize) == m.start()
                && (spans[span_cursor].1 as usize) == m.end()
            {
                scratch.clear();
                caps.expand(replacement_template, &mut scratch);
                out.push(adapt_replacement_case(
                    m.as_str(),
                    replacement_template,
                    &scratch,
                    self.case_insensitive,
                ));
                span_cursor += 1;
            }
        }
        while out.len() < spans.len() {
            out.push(replacement_template.to_owned());
        }
        out
    }

    /// Materializes a single full `SearchMatch` (with matched text and adapted replacement preview)
    /// for the currently focused span in O(single block) time.
    pub fn resolve_focused_match(
        &self,
        block: &Block,
        block_idx: usize,
        span: SearchMatchSpan,
        replacement_template: &str,
    ) -> Option<SearchMatch> {
        let range = span.raw_range();
        let text = block.data.editable_text();
        let matched = text.get(range.clone())?.to_owned();
        let repls =
            self.compute_block_replacements(block, &[(span.start, span.end)], replacement_template);
        let expanded_replacement = repls.into_iter().next().unwrap_or_default();
        Some(SearchMatch {
            block_idx,
            block_id: block.id,
            raw_range: range,
            matched_text: matched,
            expanded_replacement,
        })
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

    pub fn is_empty(&self) -> bool {
        self.by_query.is_empty()
    }

    /// Drops every ignored match anchored to `block_id` after that block is removed or replaced.
    pub fn remove_block(&mut self, block_id: u64) {
        for entries in self.by_query.values_mut() {
            entries.retain(|entry| entry.block_id != block_id);
        }
        self.by_query.retain(|_, v| !v.is_empty());
    }

    /// Applies ordered `DocumentBuffer` text-edit and block-removal changes to all stored ignores.
    pub fn apply_content_changes(&mut self, changes: &[BlockContentChange]) {
        for change in changes {
            match *change {
                BlockContentChange::TextEdit {
                    block_id,
                    byte_start,
                    byte_end,
                    inserted_len,
                } => self.adjust_for_block_edit(block_id, byte_start..byte_end, inserted_len),
                BlockContentChange::BlockRemoved { block_id } => self.remove_block(block_id),
            }
        }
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

/// Thread-safe single-owner store of per-document `SearchIgnoreSet`s shared between the UI and
/// `SearchWorker`, automatically shifted and pruned on every `DocumentEvent` content change.
#[derive(Debug, Default)]
pub struct SearchIgnoreStore {
    by_doc: Mutex<HashMap<u64, Arc<SearchIgnoreSet>>>,
}

impl SearchIgnoreStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one ignored match instance for `(doc_id, key)`.
    pub fn ignore_match(&self, doc_id: u64, key: SearchQueryKey, matched: &SearchMatch) {
        if let Ok(mut map) = self.by_doc.lock() {
            let arc = map
                .entry(doc_id)
                .or_insert_with(|| Arc::new(SearchIgnoreSet::default()));
            Arc::make_mut(arc).ignore(
                key,
                matched.block_id,
                matched.raw_range.clone(),
                matched.matched_text.clone(),
            );
        }
    }

    /// Clears all ignored matches for `(doc_id, key)`.
    pub fn clear_for(&self, doc_id: u64, key: &SearchQueryKey) {
        if let Ok(mut map) = self.by_doc.lock()
            && let Some(arc) = map.get_mut(&doc_id)
        {
            let set = Arc::make_mut(arc);
            set.clear_for(key);
            if set.is_empty() {
                map.remove(&doc_id);
            }
        }
    }

    /// Replaces the stored ignore set for `doc_id`.
    pub fn set_doc_ignores(&self, doc_id: u64, ignores: Arc<SearchIgnoreSet>) {
        if let Ok(mut map) = self.by_doc.lock() {
            if ignores.is_empty() {
                map.remove(&doc_id);
            } else {
                map.insert(doc_id, ignores);
            }
        }
    }

    /// Removes all stored ignores for a closed document.
    pub fn remove_doc(&self, doc_id: u64) {
        if let Ok(mut map) = self.by_doc.lock() {
            map.remove(&doc_id);
        }
    }

    /// Applies ordered `DocumentBuffer` content changes to `doc_id`'s ignore set, dropping dead
    /// block entries and shifting surviving spans after intra-block edits.
    pub fn apply_content_changes(&self, doc_id: u64, changes: &[BlockContentChange]) {
        if changes.is_empty() {
            return;
        }
        if let Ok(mut map) = self.by_doc.lock()
            && let Some(arc) = map.get_mut(&doc_id)
        {
            let set = Arc::make_mut(arc);
            set.apply_content_changes(changes);
            if set.is_empty() {
                map.remove(&doc_id);
            }
        }
    }

    /// Returns the number of ignored matches stored for `(doc_id, key)`.
    pub fn count_for(&self, doc_id: u64, key: &SearchQueryKey) -> usize {
        self.by_doc
            .lock()
            .ok()
            .and_then(|map| map.get(&doc_id).map(|set| set.count_for(key)))
            .unwrap_or(0)
    }

    /// Returns an immutable `Arc<SearchIgnoreSet>` snapshot for `doc_id`.
    pub fn snapshot_for(&self, doc_id: u64) -> Arc<SearchIgnoreSet> {
        self.by_doc
            .lock()
            .ok()
            .and_then(|map| map.get(&doc_id).cloned())
            .unwrap_or_else(|| Arc::new(SearchIgnoreSet::default()))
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
        if block.transclusion_id.is_some()
            || !query.block_kind_mask.matches_block(&block.data)
        {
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
    if m.block_idx >= doc.block_count()
        || crate::markdown::is_managed_bibliography_heading(doc, m.block_idx)
    {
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

/// Applies precomputed `(block_idx, block_id, raw_range, replacement)` tuples in reverse
/// document order as a single atomic undoable step when replacements do not split blocks.
pub fn apply_precomputed_replacements(
    doc: &mut DocumentBuffer,
    items: &[(usize, u64, Range<usize>, String)],
    ignores: &mut SearchIgnoreSet,
    cursor_before: DocPos,
) -> (usize, Option<EditOutcome>) {
    if items.is_empty() {
        return (0, None);
    }
    let managed_bib_heading = doc
        .bibliography_entry_indices()
        .first()
        .and_then(|&first| first.checked_sub(1))
        .filter(|&idx| crate::markdown::is_managed_bibliography_heading(doc, idx));
    let mut ordered: Vec<&(usize, u64, Range<usize>, String)> = items
        .iter()
        .filter(|(b, id, range, _)| {
            Some(*b) != managed_bib_heading
                && *b < doc.block_count()
                && doc.block(*b).id == *id
                && range.end <= doc.block_text_len(*b)
        })
        .collect();
    if ordered.is_empty() {
        return (0, None);
    }
    ordered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.start.cmp(&a.2.start)));

    let needs_structural_split = ordered.iter().any(|(b, _, _, repl)| {
        repl.contains('\n') && !doc.block(*b).data.allows_internal_newlines()
    });
    if needs_structural_split {
        let mut count = 0usize;
        let mut last_outcome = None;
        for (b, id, range, repl) in ordered {
            let start = DocPos::new(*b, range.start);
            let end = DocPos::new(*b, range.end);
            let out = doc.replace_range(start..end, repl, cursor_before);
            ignores.adjust_for_block_edit(*id, range.clone(), repl.len());
            count += 1;
            last_outcome = Some(out);
        }
        return (count, last_outcome);
    }

    let batch: Vec<(usize, Range<usize>, String)> = ordered
        .iter()
        .map(|(b, _, range, repl)| (*b, range.clone(), repl.clone()))
        .collect();
    let count = batch.len();
    let outcome = doc.apply_text_replacements(&batch, cursor_before);
    for (_, id, range, repl) in ordered {
        ignores.adjust_for_block_edit(*id, range.clone(), repl.len());
    }
    (count, Some(outcome))
}

/// Replaces all provided matches in reverse document order as a single atomic undoable step
/// when replacements do not split blocks.
pub fn replace_all_search_matches(
    doc: &mut DocumentBuffer,
    matches: &[SearchMatch],
    ignores: &mut SearchIgnoreSet,
    cursor_before: DocPos,
) -> (usize, Option<EditOutcome>) {
    let items: Vec<(usize, u64, Range<usize>, String)> = matches
        .iter()
        .map(|m| {
            (
                m.block_idx,
                m.block_id,
                m.raw_range.clone(),
                m.expanded_replacement.clone(),
            )
        })
        .collect();
    apply_precomputed_replacements(doc, &items, ignores, cursor_before)
}
