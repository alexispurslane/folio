//! Merged `LeftmostLongest` whole-word Aho-Corasick dictionary and Pass B plain-prose
//! scanner skipping `[[...]]` tags and screenplay `Character`/`SceneHeading` cues.

use crate::document::{Block, BlockData, EntityCategory, ScriptElementKind};
use crate::markdown::parse_entity_tags;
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
    /// `Character` / `SceneHeading` blocks, and `[[...]]` entity tag byte ranges.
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
        if block.data.contains_entity_tag_start() {
            let skip: Vec<Range<usize>> = parse_entity_tags(&cow)
                .into_iter()
                .map(|t| t.raw_range)
                .collect();
            self.scan_text(&cow, &skip)
        } else {
            self.scan_text(&cow, &[])
        }
    }
}

fn pattern_variants(term: &str, case_sensitive: bool) -> Vec<String> {
    if case_sensitive || term.is_ascii() {
        return vec![term.to_owned()];
    }
    let mut out = vec![term.to_owned()];
    let lower = term.to_lowercase();
    if !out.contains(&lower) {
        out.push(lower);
    }
    let upper = term.to_uppercase();
    if !out.contains(&upper) {
        out.push(upper);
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
