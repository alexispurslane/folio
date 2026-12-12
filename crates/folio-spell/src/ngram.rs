//! Lightweight per-document unigram + bigram model and inline word-ghost predictor.

use crate::dict::{CheckContext, SpellDictionary, is_title_case, title_case};
use crate::tokenize::TokenizedWord;
use std::collections::HashMap;
use std::ops::Range;

const MAX_BIGRAM_FOLLOWERS: usize = 8;

/// Whether the inline word ghost completes a prefix or proposes an autocorrection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GhostKind {
    /// Typed prefix extends into `replacement` (`phenomenol` -> `phenomenology`).
    Completion,
    /// Typed misspelled word can be replaced by `replacement` (`hylomoprhism` -> `hylomorphism`).
    Autocorrect,
}

/// Active inline suggestion preview attached to the word right behind the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWordGhost {
    pub block: usize,
    pub word_raw_range: Range<usize>,
    pub typed: String,
    pub replacement: String,
    pub kind: GhostKind,
}

impl ActiveWordGhost {
    /// Returns the muted preview text to draw immediately after the caret.
    pub fn display_ghost_text(&self) -> String {
        match self.kind {
            GhostKind::Completion => self.replacement_text(),
            GhostKind::Autocorrect => format!(" \u{2192} {}", self.replacement),
        }
    }

    /// Returns the completion suffix or autocorrect replacement word without any arrow prefix,
    /// so renderers can draw a font-independent arrow before shaping the word in the prose font.
    pub fn replacement_text(&self) -> String {
        match self.kind {
            GhostKind::Completion => {
                // Preserve exact typed prefix length when displaying the completion suffix.
                let typed_chars = self.typed.chars().count();
                self.replacement.chars().skip(typed_chars).collect()
            }
            GhostKind::Autocorrect => self.replacement.clone(),
        }
    }
}

/// Per-document unigram and top-K bigram frequency table built off the UI thread.
#[derive(Debug, Clone, Default)]
pub struct DocNgramModel {
    unigrams: HashMap<String, (String, u32)>,
    bigrams: HashMap<String, Vec<(String, u32)>>,
}

impl DocNgramModel {
    /// Records a sequence of valid document tokens into unigram and bigram frequency tables.
    pub fn record_tokens<S: AsRef<str>>(&mut self, tokens: &[S]) {
        let mut prev_lower: Option<String> = None;
        for tok in tokens {
            let word = tok.as_ref();
            if word.chars().count() < 2 {
                prev_lower = None;
                continue;
            }
            let lower = word.to_lowercase();
            self.unigrams
                .entry(lower.clone())
                .and_modify(|e| e.1 = e.1.saturating_add(1))
                .or_insert_with(|| (word.to_owned(), 1));

            if let Some(ref prev) = prev_lower {
                let list = self.bigrams.entry(prev.clone()).or_default();
                if let Some(existing) = list.iter_mut().find(|(w, _)| w.eq_ignore_ascii_case(word))
                {
                    existing.1 = existing.1.saturating_add(1);
                } else if list.len() < MAX_BIGRAM_FOLLOWERS {
                    list.push((word.to_owned(), 1));
                } else if let Some(min_slot) = list.iter_mut().min_by_key(|(_, c)| *c)
                    && min_slot.1 <= 1
                {
                    *min_slot = (word.to_owned(), 1);
                }
                list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }
            prev_lower = Some(lower);
        }
    }

    /// Returns ranked followers seen after `prev_word` in the active document.
    pub fn bigram_followers(&self, prev_word: &str) -> Vec<&str> {
        let lower = prev_word.to_lowercase();
        self.bigrams
            .get(&lower)
            .map(|v| v.iter().map(|(w, _)| w.as_str()).collect())
            .unwrap_or_default()
    }

    /// Best bigram follower strictly extending `prefix` (case-insensitive).
    pub fn best_bigram_completion(&self, prev_word: &str, prefix_lower: &str) -> Option<&str> {
        let prev_lower = prev_word.to_lowercase();
        let list = self.bigrams.get(&prev_lower)?;
        list.iter()
            .find(|(w, _)| {
                w.len() > prefix_lower.len() && w.to_lowercase().starts_with(prefix_lower)
            })
            .map(|(w, _)| w.as_str())
    }

    /// Best document unigram strictly extending `prefix` (preferring recurring or long terms).
    pub fn best_unigram_completion(&self, prefix_lower: &str) -> Option<&str> {
        let mut best: Option<(&str, u32)> = None;
        for (k, (display, count)) in &self.unigrams {
            if k.len() > prefix_lower.len()
                && k.starts_with(prefix_lower)
                && (*count >= 2 || k.chars().count() >= 7)
            {
                let score = count.saturating_mul(100) + (k.len() as u32);
                if best.is_none_or(|b| score > b.1) {
                    best = Some((display.as_str(), score));
                }
            }
        }
        best.map(|(s, _)| s)
    }
}

/// Default number of typed characters before inline ghost completions or autocorrections appear.
pub const DEFAULT_GHOST_MIN_CHARS: usize = 3;
/// Minimum configurable character threshold for inline ghost suggestions.
pub const MIN_GHOST_MIN_CHARS: usize = 1;
/// Maximum configurable character threshold for inline ghost suggestions.
pub const MAX_GHOST_MIN_CHARS: usize = 12;

/// Inputs identifying the word ending at the caret for inline ghost prediction.
#[derive(Debug, Clone, Copy)]
pub struct WordGhostInput<'a> {
    pub block: usize,
    pub prev_word: Option<&'a str>,
    pub typed_word: &'a TokenizedWord,
    pub min_chars: usize,
}

/// Predicts an inline ghost completion or autocorrection for the word ending at the caret.
///
/// Priority:
/// 1. Document bigram completion (when `prev_word` + `prefix` matches a document phrase).
/// 2. Document unigram completion (when `typed` is unfinished or extends a recurring term).
/// 3. FST prefix completion (when `typed` is not yet a valid word and reaches `min_chars`).
/// 4. Autocorrect suggestion via Damerau-Levenshtein DFA (when `typed` is misspelled).
pub fn predict_word_ghost(
    input: WordGhostInput<'_>,
    dict: &SpellDictionary,
    ngrams: &DocNgramModel,
    ctx: &CheckContext<'_>,
) -> Option<ActiveWordGhost> {
    let WordGhostInput {
        block,
        prev_word,
        typed_word,
        min_chars,
    } = input;
    let typed = typed_word.text.as_str();
    let char_len = typed.chars().count();
    let min_chars = min_chars.clamp(MIN_GHOST_MIN_CHARS, MAX_GHOST_MIN_CHARS);
    if char_len < min_chars {
        return None;
    }

    let lower = typed.to_lowercase();
    let is_valid = !dict.is_empty() && dict.check_word(typed, ctx);
    let preserve_case = |cand: &str| -> String {
        if is_title_case(typed) {
            title_case(cand)
        } else {
            cand.to_owned()
        }
    };

    // 1. Document bigram completion (fires on unfinished words, or non-Tier-1 words with strong phrase match).
    if let Some(prev) = prev_word
        && let Some(comp) = ngrams.best_bigram_completion(prev, &lower)
        && (!is_valid || dict.raw_value(&lower).is_none_or(|v| (v & 0x0F) > 1))
    {
        return Some(ActiveWordGhost {
            block,
            word_raw_range: typed_word.raw_range.clone(),
            typed: typed.to_owned(),
            replacement: preserve_case(comp),
            kind: GhostKind::Completion,
        });
    }

    // Avoid flickering completion ghosts on already-complete valid dictionary words.
    if is_valid {
        return None;
    }

    // 2. Document unigram completion for unfinished words already used in this manuscript.
    if let Some(comp) = ngrams.best_unigram_completion(&lower) {
        return Some(ActiveWordGhost {
            block,
            word_raw_range: typed_word.raw_range.clone(),
            typed: typed.to_owned(),
            replacement: preserve_case(comp),
            kind: GhostKind::Completion,
        });
    }

    // 3. FST dictionary prefix completion (for unfinished prefixes meeting `min_chars`).
    if let Some(comp) = dict.best_prefix_completion(typed, 5) {
        return Some(ActiveWordGhost {
            block,
            word_raw_range: typed_word.raw_range.clone(),
            typed: typed.to_owned(),
            replacement: preserve_case(&comp),
            kind: GhostKind::Completion,
        });
    }

    // 4. Autocorrect top suggestion via Damerau-Levenshtein DFA (`hylomoprhism`, `teh`, `recieve`).
    let top = dict.suggest(typed, 1, ctx).into_iter().next()?;
    if top == typed {
        return None;
    }
    Some(ActiveWordGhost {
        block,
        word_raw_range: typed_word.raw_range.clone(),
        typed: typed.to_owned(),
        replacement: top,
        kind: GhostKind::Autocorrect,
    })
}
