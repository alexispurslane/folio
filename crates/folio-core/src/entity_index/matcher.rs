//! Merged `LeftmostLongest` whole-word Aho-Corasick dictionary and Pass B plain-prose
//! scanner skipping `[[...]]` tags and screenplay `Character`/`SceneHeading` cues.

use crate::document::{
    Block, BlockData, DocumentMetadata, DocumentSnapshot, EntityCategory, ScriptElementKind,
};
use crate::markdown::{InlineKind, parse_entity_tags, parse_inlines};
use super::script::{canonical_character_name, parse_scene_heading};
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use std::collections::HashMap;
use std::ops::Range;

/// Specification of one entity fed into `EntityDictionary::build`.
#[derive(Debug, Clone)]
pub(crate) struct EntityDictSpec {
    pub entity_idx: usize,
    pub canonical_name: String,
    pub category: EntityCategory,
    pub aliases: Vec<String>,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone)]
struct PatternCandidate {
    entity_idx: usize,
    exact_text: String,
    case_sensitive: bool,
}

#[derive(Debug, Clone)]
struct PatternBucket {
    first_is_word: bool,
    last_is_word: bool,
    candidates: Vec<PatternCandidate>,
}

/// One plain-prose Aho-Corasick match inside a single block (Pass B cached payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProseHitRaw {
    pub entity_idx: usize,
    pub range: Range<usize>,
}

/// Compiled `LeftmostLongest` whole-word Aho-Corasick dictionary with deterministic 64-bit
/// `fingerprint` used as the Pass B `BlockEvalCache` epoch.
pub(crate) struct EntityDictionary {
    automaton: Option<AhoCorasick>,
    buckets: Vec<PatternBucket>,
    fingerprint: u64,
}

#[derive(Default)]
struct DictBuilder {
    key_to_bucket: HashMap<String, usize>,
    pattern_keys: Vec<String>,
    buckets: Vec<PatternBucket>,
}

impl DictBuilder {
    fn insert_variant(&mut self, variant: &str, term: &str, spec: &EntityDictSpec) {
        let fold_key = variant.to_ascii_lowercase();
        let candidate = PatternCandidate {
            entity_idx: spec.entity_idx,
            exact_text: term.to_owned(),
            case_sensitive: spec.case_sensitive,
        };
        if let Some(&b_idx) = self.key_to_bucket.get(&fold_key) {
            let bucket = &mut self.buckets[b_idx];
            let dup = bucket.candidates.iter().any(|c| {
                c.entity_idx == candidate.entity_idx
                    && c.case_sensitive == candidate.case_sensitive
                    && c.exact_text == candidate.exact_text
            });
            if !dup {
                bucket.candidates.push(candidate);
            }
            return;
        }
        let b_idx = self.pattern_keys.len();
        self.key_to_bucket.insert(fold_key.clone(), b_idx);
        self.pattern_keys.push(fold_key);
        let first_is_word = variant.chars().next().is_some_and(is_word_char);
        let last_is_word = variant.chars().next_back().is_some_and(is_word_char);
        self.buckets.push(PatternBucket {
            first_is_word,
            last_is_word,
            candidates: vec![candidate],
        });
    }
}

impl EntityDictionary {
    /// Builds a deterministic `EntityDictionary` from `specs`.
    pub(crate) fn build(specs: &[EntityDictSpec]) -> Self {
        let mut fingerprint = fnv1a_init();
        let mut builder = DictBuilder::default();

        for spec in specs {
            fnv1a_str(&mut fingerprint, &spec.canonical_name);
            fnv1a_byte(&mut fingerprint, spec.category as u8);
            fnv1a_byte(&mut fingerprint, u8::from(spec.case_sensitive));
            fnv1a_byte(&mut fingerprint, 0x1f);

            let mut terms: Vec<&str> = Vec::with_capacity(1 + spec.aliases.len());
            terms.push(spec.canonical_name.as_str());
            for alias in &spec.aliases {
                terms.push(alias.as_str());
            }

            for raw_term in terms {
                let term = raw_term.trim();
                if term.is_empty() {
                    continue;
                }
                fnv1a_str(&mut fingerprint, term);
                fnv1a_byte(&mut fingerprint, 0x1e);

                for variant in pattern_variants(term, spec.case_sensitive) {
                    builder.insert_variant(&variant, term, spec);
                }
            }
        }

        // Order exact-case candidates before case-insensitive candidates inside each bucket.
        for bucket in &mut builder.buckets {
            bucket.candidates.sort_by(|a, b| {
                b.case_sensitive
                    .cmp(&a.case_sensitive)
                    .then_with(|| a.entity_idx.cmp(&b.entity_idx))
            });
        }

        let fp = if builder.pattern_keys.is_empty() {
            0
        } else if fingerprint == 0 {
            1
        } else {
            fingerprint
        };

        let automaton = if builder.pattern_keys.is_empty() {
            None
        } else {
            AhoCorasickBuilder::new()
                .match_kind(MatchKind::LeftmostLongest)
                .ascii_case_insensitive(true)
                .build(&builder.pattern_keys)
                .ok()
        };

        Self {
            automaton,
            buckets: builder.buckets,
            fingerprint: fp,
        }
    }

    pub(crate) fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.automaton.is_none()
    }

    /// Scans `text` for whole-word plain-prose hits, skipping any match overlapping `skip_ranges`.
    pub(crate) fn scan_text(&self, text: &str, skip_ranges: &[Range<usize>]) -> Vec<ProseHitRaw> {
        let Some(ac) = &self.automaton else {
            return Vec::new();
        };
        if text.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for m in ac.find_iter(text) {
            let start = m.start();
            let end = m.end();
            if overlaps_any(start, end, skip_ranges) {
                continue;
            }
            let bucket = &self.buckets[m.pattern().as_usize()];
            if !check_word_boundaries(text, start, end, bucket.first_is_word, bucket.last_is_word) {
                continue;
            }
            let matched = &text[start..end];
            let chosen = bucket.candidates.iter().find(|cand| {
                if cand.case_sensitive {
                    matched == cand.exact_text
                } else {
                    true
                }
            });
            if let Some(cand) = chosen {
                hits.push(ProseHitRaw {
                    entity_idx: cand.entity_idx,
                    range: start..end,
                });
            }
        }
        hits
    }

    /// Evaluates one block for Pass B, skipping non-inline-markdown blocks, screenplay
    /// `Character` / `SceneHeading` blocks, `[[...]]` entity tags, inline code, inline math,
    /// images, citations, footnote refs, and link URLs.
    pub(crate) fn eval_block(&self, block: &Block) -> Vec<ProseHitRaw> {
        if self.is_empty() || !block.data.supports_inline_markdown() {
            return Vec::new();
        }
        if matches!(
            block.data,
            BlockData::Script {
                kind: ScriptElementKind::Character | ScriptElementKind::SceneHeading,
                ..
            }
        ) {
            return Vec::new();
        }
        let cow = block.data.editable_text();
        if cow.is_empty() {
            return Vec::new();
        }
        let skip = collect_non_prose_skip_ranges(&cow);
        self.scan_text(&cow, &skip)
    }
}

fn collect_non_prose_skip_ranges(text: &str) -> Vec<Range<usize>> {
    if !text
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'`' | b'$' | b'[' | b':'))
    {
        return Vec::new();
    }
    let mut skip = Vec::new();
    let bytes = text.as_bytes();
    for span in parse_inlines(text, 0) {
        match span.kind {
            InlineKind::Code
            | InlineKind::InlineMath { .. }
            | InlineKind::Image { .. }
            | InlineKind::Citation { .. }
            | InlineKind::FootnoteRef { .. }
            | InlineKind::EntityTag { .. } => skip.push(span.raw_range),
            InlineKind::Link { .. } => {
                if bytes.get(span.raw_range.start) == Some(&b'[')
                    && span.content_range.end < span.raw_range.end
                {
                    skip.push(span.content_range.end..span.raw_range.end);
                } else {
                    skip.push(span.raw_range);
                }
            }
            InlineKind::Strong
            | InlineKind::Emphasis
            | InlineKind::StrongEmphasis
            | InlineKind::Strikethrough
            | InlineKind::Underline => {}
        }
    }
    skip
}

fn title_case_words(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    let mut at_word_start = true;
    for ch in term.chars() {
        if !ch.is_alphabetic() {
            out.push(ch);
            at_word_start = true;
        } else if at_word_start {
            for up in ch.to_uppercase() {
                out.push(up);
            }
            at_word_start = false;
        } else {
            for lo in ch.to_lowercase() {
                out.push(lo);
            }
        }
    }
    out
}

fn pattern_variants(term: &str, case_sensitive: bool) -> Vec<String> {
    if case_sensitive || term.is_ascii() {
        return vec![term.to_owned()];
    }
    let mut out = vec![term.to_owned()];
    for candidate in [term.to_lowercase(), term.to_uppercase(), title_case_words(term)] {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

#[inline]
pub(crate) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[inline]
fn check_word_boundaries(
    text: &str,
    start: usize,
    end: usize,
    first_is_word: bool,
    last_is_word: bool,
) -> bool {
    let prev_ok = !first_is_word
        || text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
    if !prev_ok {
        return false;
    }
    !last_is_word
        || text[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_word_char(c))
}

#[inline]
fn overlaps_any(start: usize, end: usize, skip_ranges: &[Range<usize>]) -> bool {
    for r in skip_ranges {
        if r.start >= end {
            break;
        }
        if start < r.end {
            return true;
        }
    }
    false
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv1a_init() -> u64 {
    FNV_OFFSET_BASIS
}

#[inline]
fn fnv1a_byte(hash: &mut u64, byte: u8) {
    *hash ^= u64::from(byte);
    *hash = hash.wrapping_mul(FNV_PRIME);
}

#[inline]
fn fnv1a_str(hash: &mut u64, s: &str) {
    for &b in s.as_bytes() {
        fnv1a_byte(hash, b);
    }
}

/// Single-entity `O(viewport)` matcher used by Entity Focus Pass to dim non-matching blocks
/// across screenplay dialogue turns, scene headings, `[[Target|Display]]` tags, and plain-prose
/// mentions (including `aliases` and `case_sensitive` from `DocumentMetadata::entities`).
pub struct EntityFocusMatcher {
    dict: EntityDictionary,
    case_sensitive: bool,
    exact_terms: Vec<String>,
    lower_terms: Vec<String>,
    upper_script_keys: Vec<String>,
}

impl EntityFocusMatcher {
    /// Builds a matcher for `canonical_name`, enriching it with `aliases` and `case_sensitive`
    /// from `doc`'s leading `DocumentMetadata` block when present.
    pub fn from_snapshot(doc: &DocumentSnapshot, canonical_name: &str) -> Self {
        let meta = (doc.block_count() > 0).then(|| &doc.block(0).data).and_then(|d| match d {
            BlockData::DocumentMetadata(m) => Some(m.as_ref()),
            _ => None,
        });
        Self::new(canonical_name, meta)
    }

    /// Builds a matcher for `canonical_name` using optional `metadata` for aliases and case rules.
    pub fn new(canonical_name: &str, metadata: Option<&DocumentMetadata>) -> Self {
        let trimmed = canonical_name.trim();
        let meta_entry = metadata.and_then(|m| find_metadata_entity(m, trimmed));
        let (canon, aliases, case_sensitive) = match meta_entry {
            Some(e) => (
                e.canonical_name.trim().to_owned(),
                e.aliases.clone(),
                e.case_sensitive,
            ),
            None => (trimmed.to_owned(), Vec::new(), false),
        };
        let mut exact_terms = Vec::with_capacity(1 + aliases.len());
        let mut lower_terms = Vec::with_capacity(1 + aliases.len());
        let mut upper_script_keys = Vec::with_capacity(1 + aliases.len());
        for raw in std::iter::once(canon.as_str()).chain(aliases.iter().map(String::as_str)) {
            let t = raw.trim();
            if t.is_empty() {
                continue;
            }
            exact_terms.push(t.to_owned());
            lower_terms.push(t.to_lowercase());
            let (up, _) = canonical_character_name(t);
            if !up.is_empty() && !upper_script_keys.contains(&up) {
                upper_script_keys.push(up);
            }
        }
        let dict = if canon.is_empty() {
            EntityDictionary::build(&[])
        } else {
            EntityDictionary::build(&[EntityDictSpec {
                entity_idx: 0,
                canonical_name: canon,
                category: EntityCategory::Character,
                aliases,
                case_sensitive,
            }])
        };
        Self {
            dict,
            case_sensitive,
            exact_terms,
            lower_terms,
            upper_script_keys,
        }
    }

    fn matches_name(&self, candidate: &str) -> bool {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.case_sensitive {
            self.exact_terms.iter().any(|t| t == trimmed)
        } else {
            let low = trimmed.to_lowercase();
            self.lower_terms.iter().any(|t| t == &low)
        }
    }

    /// Returns `true` when `doc.block(block_idx)` belongs to this entity via screenplay turn,
    /// scene heading, `[[Entity]]` tag, or whole-word plain-prose mention.
    pub fn matches_block(&self, doc: &DocumentSnapshot, block_idx: usize) -> bool {
        if block_idx >= doc.block_count() || self.exact_terms.is_empty() {
            return false;
        }
        let blk = doc.block(block_idx);
        if let Some(speaker) = speaker_turn_canonical_name(doc, block_idx)
            && self.upper_script_keys.iter().any(|k| k == &speaker)
        {
            return true;
        }
        if matches!(
            blk.data,
            BlockData::Script {
                kind: ScriptElementKind::SceneHeading,
                ..
            }
        ) {
            let raw = blk.data.editable_text();
            let (_, loc, _) = parse_scene_heading(&raw);
            if !loc.is_empty() && self.upper_script_keys.iter().any(|k| k == &loc) {
                return true;
            }
        }
        if blk.data.contains_entity_tag_start() {
            let raw = blk.data.editable_text();
            for tag in parse_entity_tags(&raw) {
                if let Some(target) = raw.get(tag.target_range)
                    && self.matches_name(target)
                {
                    return true;
                }
            }
        }
        !self.dict.eval_block(blk).is_empty()
    }
}

fn find_metadata_entity<'a>(
    meta: &'a DocumentMetadata,
    trimmed: &str,
) -> Option<&'a crate::document::EntityEntry> {
    let needle = trimmed.to_lowercase();
    meta.entities.iter().find(|e| {
        e.canonical_name.trim() == trimmed
            || (!e.case_sensitive && e.canonical_name.trim().to_lowercase() == needle)
            || e.aliases.iter().any(|a| {
                let at = a.trim();
                (e.case_sensitive && at == trimmed)
                    || (!e.case_sensitive && at.to_lowercase() == needle)
            })
    })
}

/// Returns the canonical uppercase speaker name for the dialogue turn containing `block_idx`
/// (`Character`, `Parenthetical`, or `Dialogue`), or `None` outside a dialogue turn.
pub fn speaker_turn_canonical_name(doc: &DocumentSnapshot, block_idx: usize) -> Option<String> {
    if block_idx >= doc.block_count() {
        return None;
    }
    let data = &doc.block(block_idx).data;
    match data {
        BlockData::Script {
            kind: ScriptElementKind::Character,
            ..
        } => {
            let raw = data.editable_text();
            let (canon, _) = canonical_character_name(&raw);
            (!canon.is_empty()).then_some(canon)
        }
        BlockData::Script {
            kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
            ..
        } => {
            let mut cur = block_idx;
            while cur > 0 {
                cur -= 1;
                match &doc.block(cur).data {
                    BlockData::Script {
                        kind: ScriptElementKind::Character,
                        ..
                    } => {
                        let raw = doc.block(cur).data.editable_text();
                        let (canon, _) = canonical_character_name(&raw);
                        return (!canon.is_empty()).then_some(canon);
                    }
                    BlockData::Script {
                        kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
                        ..
                    } => continue,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}
