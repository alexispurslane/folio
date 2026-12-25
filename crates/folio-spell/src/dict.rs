//! Tiered FST spellcheck dictionary with Damerau-Levenshtein DFA suggestions.

use fst::{IntoStreamer, Map, MapBuilder, Streamer};
use levenshtein_automata::LevenshteinAutomatonBuilder;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use unicode_normalization::UnicodeNormalization;

/// Bit flag in the FST `u64` value indicating that only capitalized forms are valid
/// (e.g. proper nouns such as `Heidegger`, `Spinoza`, or `Aristotle`).
pub const PROPER_NOUN_ONLY: u64 = 1 << 8;

/// Mask for the 4-bit frequency tier in the FST `u64` value (1 = common core .. 4 = extended).
pub const TIER_MASK: u64 = 0x0F;

/// Borrowed dynamic word sets checked alongside the immutable FST dictionary.
#[derive(Debug, Clone, Copy)]
pub struct CheckContext<'a> {
    pub personal: &'a HashSet<String>,
    pub session_ignore: &'a HashSet<String>,
    pub cited_authors: &'a HashSet<String>,
}

impl CheckContext<'static> {
    pub fn empty() -> Self {
        static EMPTY: OnceLock<HashSet<String>> = OnceLock::new();
        let set = EMPTY.get_or_init(HashSet::new);
        Self {
            personal: set,
            session_ignore: set,
            cited_authors: set,
        }
    }
}

/// Common productive academic/philosophical prefixes accepted on hyphenated compounds
/// (e.g. `quasi-transcendental`, `onto-theology`, `meta-ontology`, `post-structuralist`).
const HYPHEN_PREFIXES: &[&str] = &[
    "anti", "auto", "bi", "bio", "co", "counter", "cross", "cyber", "de", "dis", "eco", "ethno",
    "ex", "extra", "geo", "hemi", "hetero", "homo", "hyper", "hypo", "infra", "inter", "intra",
    "macro", "meta", "micro", "mid", "mini", "mis", "mono", "multi", "neo", "neuro", "non", "omni",
    "onto", "out", "over", "pan", "para", "peri", "philo", "poly", "post", "pre", "pro", "proto",
    "pseudo", "psycho", "quasi", "re", "self", "semi", "socio", "sub", "super", "supra", "tele",
    "theo", "trans", "tri", "ultra", "un", "under", "uni", "ur",
];

/// Immutable tiered spellcheck dictionary backed by a compact `fst::Map<Arc<[u8]>>`.
pub struct SpellDictionary {
    map: Map<Arc<[u8]>>,
}

impl std::fmt::Debug for SpellDictionary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpellDictionary")
            .field("len", &self.map.len())
            .finish()
    }
}

impl SpellDictionary {
    /// Creates an empty dictionary (fallback when no compiled `en.fst` is found on disk).
    pub fn empty() -> Self {
        let builder = MapBuilder::memory();
        let bytes = builder.into_inner().expect("empty FST builds");
        Self {
            map: Map::new(Arc::<[u8]>::from(bytes)).expect("empty FST valid"),
        }
    }

    /// Loads a compiled `en.fst` dictionary directly from raw bytes with zero parsing overhead.
    pub fn from_fst_bytes(bytes: Arc<[u8]>) -> Result<Self, String> {
        let map = Map::new(bytes).map_err(|e| format!("invalid FST dictionary: {e}"))?;
        Ok(Self { map })
    }

    /// Loads a compiled `en.fst` dictionary file from disk.
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read(path)
            .map_err(|e| format!("failed to read dictionary {}: {e}", path.display()))?;
        Self::from_fst_bytes(Arc::from(raw))
    }

    /// Resolves and loads the default bundled `en.fst` dictionary from `FOLIO_DICT_DIR`,
    /// `$XDG_DATA_HOME/folio/en.fst`, or `./share/folio/en.fst`.
    pub fn load_default() -> Option<Self> {
        for candidate in candidate_system_dict_paths() {
            if candidate.is_file()
                && let Ok(dict) = Self::load_from_file(&candidate)
            {
                return Some(dict);
            }
        }
        None
    }

    /// Builds an in-memory `SpellDictionary` from `(word, packed_value)` pairs (used in tests).
    pub fn from_entries<I, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = (S, u64)>,
        S: AsRef<str>,
    {
        let mut merged: HashMap<String, u64> = HashMap::new();
        for (w, val) in entries {
            let key = normalize_key(w.as_ref());
            if key.is_empty() {
                continue;
            }
            merged
                .entry(key)
                .and_modify(|prev| {
                    let prev_tier = *prev & TIER_MASK;
                    let next_tier = val & TIER_MASK;
                    let proper = (*prev & PROPER_NOUN_ONLY) & (val & PROPER_NOUN_ONLY);
                    *prev = prev_tier.min(next_tier) | proper;
                })
                .or_insert(val);
        }
        let mut sorted: Vec<(String, u64)> = merged.into_iter().collect();
        sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

        let mut builder = MapBuilder::memory();
        for (k, v) in sorted {
            builder.insert(k.as_bytes(), v).expect("sorted FST insert");
        }
        let bytes = builder.into_inner().expect("FST finish");
        Self {
            map: Map::new(Arc::<[u8]>::from(bytes)).expect("valid FST"),
        }
    }

    /// Returns `true` when the dictionary contains zero entries.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Returns the number of word keys stored in the FST.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Looks up the raw packed tier/flag value for an already-normalized lowercase key.
    pub fn raw_value(&self, lower_key: &str) -> Option<u64> {
        self.map.get(lower_key.as_bytes())
    }

    /// Returns `true` if `word` is accepted by the FST, personal list, session ignore list,
    /// cited author surnames, possessive rules, or hyphenated compound rules.
    pub fn check_word(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        if word.is_empty() {
            return true;
        }
        let cleaned = strip_soft_hyphens(word);
        if cleaned.is_empty() {
            return true;
        }
        let normalized = normalize_manual_hyphens(&cleaned);
        if self.check_exact_or_possessive(&normalized, ctx) {
            return true;
        }
        // Hyphenated compounds: valid when every non-empty component is valid (or a
        // recognized productive prefix like `quasi-`, `onto-`, `meta-`, `non-`),
        // or when leading parts represent a literary stutter of a valid final word
        // (e.g. `i-it's`, `w-what`, `th-that`, `s-s-sorry`, `I-I'm`).
        if normalized.contains('-') {
            let parts: Vec<&str> = normalized.split('-').collect();
            if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty()) {
                let last_idx = parts.len() - 1;
                let all_ok = parts.iter().enumerate().all(|(i, part)| {
                    self.check_exact_or_possessive(part, ctx)
                        || (i < last_idx && is_hyphen_prefix(part))
                });
                if all_ok || self.check_stuttered_hyphenated(&normalized, &parts, ctx) {
                    return true;
                }
            }
        }
        false
    }

    /// Returns `true` when `word` is accepted as a single non-hyphenated dictionary word
    /// (including possessives, personal/ignore lists, cited authors, and soft-hyphen stripping).
    pub(crate) fn check_exact_or_possessive_word(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        if word.is_empty() {
            return true;
        }
        let cleaned = strip_soft_hyphens(word);
        cleaned.is_empty() || self.check_exact_or_possessive(&cleaned, ctx)
    }

    /// Returns `true` when a manually hyphenated token is valid as an atomic compound
    /// (exact dictionary/personal/session/cited-author match such as `Merleau-Ponty`,
    /// or literary stuttering hyphenation such as `th-that` or `s-s-sorry`).
    pub(crate) fn check_atomic_hyphenated(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        let cleaned = strip_soft_hyphens(word);
        let normalized = normalize_manual_hyphens(&cleaned);
        if self.check_exact_or_possessive(&normalized, ctx) {
            return true;
        }
        let parts: Vec<&str> = normalized.split('-').collect();
        parts.len() >= 2
            && parts.iter().all(|p| !p.is_empty())
            && self.check_stuttered_hyphenated(&normalized, &parts, ctx)
    }

    fn check_stuttered_hyphenated(
        &self,
        full_word: &str,
        parts: &[&str],
        ctx: &CheckContext<'_>,
    ) -> bool {
        let Some(&final_part) = parts.last() else {
            return false;
        };
        let full_starts_upper = full_word.chars().next().is_some_and(char::is_uppercase);
        let final_valid = self.check_exact_or_possessive(final_part, ctx)
            || (full_starts_upper && self.check_exact_or_possessive(&title_case(final_part), ctx));
        if !final_valid {
            return false;
        }
        let final_lower = normalize_key(final_part);
        let final_len = final_lower.chars().count();
        parts[..parts.len() - 1].iter().all(|part| {
            let p = normalize_key(part);
            let p_len = p.chars().count();
            (1..=4).contains(&p_len)
                && p.chars().all(char::is_alphabetic)
                && (p_len < final_len || final_len == 1)
                && final_lower.starts_with(&p)
        })
    }

    fn check_exact_or_possessive(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        if self.check_single(word, ctx) {
            return true;
        }
        // Strip English possessive `'s` / `’s` or trailing plural possessive `'`.
        if let Some(stem) = strip_possessive(word)
            && !stem.is_empty()
            && self.check_single(stem, ctx)
        {
            return true;
        }
        false
    }

    fn check_single(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        if word.is_ascii() && word.len() <= 64 {
            return self.check_single_ascii(word, ctx);
        }
        let norm = normalize_word_entry(word);
        let lower = norm.to_lowercase();

        // 1. Personal dictionary and session ignore list (matching straight or curly apostrophes).
        if set_contains_word(ctx.personal, &norm, &lower)
            || set_contains_word(ctx.session_ignore, &norm, &lower)
        {
            return true;
        }

        let starts_upper = norm.chars().next().is_some_and(char::is_uppercase);

        // 2. Cited author surnames from the active document (accepted when capitalized).
        if starts_upper && ctx.cited_authors.contains(&lower) {
            return true;
        }

        // 3. Exact NFC lowercase lookup in the FST.
        if let Some(val) = self.map.get(lower.as_bytes())
            && ((val & PROPER_NOUN_ONLY) == 0 || starts_upper)
        {
            return true;
        }

        // 4. Accent-folded lookup when the token contains non-ASCII diacritics.
        if !lower.is_ascii() {
            let folded = strip_diacritics(&lower);
            if folded != lower
                && let Some(val) = self.map.get(folded.as_bytes())
                && ((val & PROPER_NOUN_ONLY) == 0 || starts_upper)
            {
                return true;
            }
        }

        false
    }

    /// Zero-allocation fast path for pure ASCII tokens `<= 64` bytes (already NFC with no curly
    /// apostrophes), avoiding three heap `String` allocations per word across million-word sweeps.
    fn check_single_ascii(&self, word: &str, ctx: &CheckContext<'_>) -> bool {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return true;
        }
        let bytes = trimmed.as_bytes();
        let mut lower_buf = [0u8; 64];
        for (dst, &b) in lower_buf.iter_mut().zip(bytes) {
            *dst = b.to_ascii_lowercase();
        }
        let lower = std::str::from_utf8(&lower_buf[..bytes.len()]).expect("ascii");

        if set_contains_word(ctx.personal, trimmed, lower)
            || set_contains_word(ctx.session_ignore, trimmed, lower)
        {
            return true;
        }

        let starts_upper = bytes[0].is_ascii_uppercase();
        if starts_upper && ctx.cited_authors.contains(lower) {
            return true;
        }

        self.map
            .get(&lower_buf[..bytes.len()])
            .is_some_and(|val| (val & PROPER_NOUN_ONLY) == 0 || starts_upper)
    }

    /// Returns up to `max_results` ranked spelling suggestions for `word` using a bounded
    /// Damerau-Levenshtein DFA over the FST plus personal words, cited authors, and split words.
    pub fn suggest(&self, word: &str, max_results: usize, ctx: &CheckContext<'_>) -> Vec<String> {
        if max_results == 0 || word.is_empty() {
            return Vec::new();
        }
        let cleaned = strip_soft_hyphens(word);
        if cleaned.is_empty() {
            return Vec::new();
        }
        let norm = normalize_apostrophes(&cleaned);
        let lower = norm.to_lowercase();
        let word_chars: Vec<char> = lower.chars().collect();
        let query = SuggestQuery {
            lower: &lower,
            word_chars: &word_chars,
            input_title: is_title_case(&norm),
            input_all_upper: norm.chars().count() > 1
                && norm.chars().all(|c| !c.is_alphabetic() || c.is_uppercase()),
        };

        // Candidate: (display_string, score)
        let mut best_by_lower: HashMap<String, (String, u32)> = HashMap::new();

        // 1. Capitalization-only fix (e.g. `heidegger` -> `Heidegger`).
        if let Some(val) = self.map.get(lower.as_bytes())
            && (val & PROPER_NOUN_ONLY) != 0
        {
            consider_candidate(&mut best_by_lower, &lower, title_case(&lower), 10);
        }
        if ctx.cited_authors.contains(&lower) {
            consider_candidate(&mut best_by_lower, &lower, title_case(&lower), 10);
        }

        // 2 & 3. Damerau-Levenshtein distance-1 and distance-2 DFAs over the FST.
        if word_chars.len() <= 40 && !self.map.is_empty() {
            let d1_count = self.collect_dfa_distance1(&query, &mut best_by_lower);
            if (d1_count < max_results * 2 || word_chars.len() >= 6) && word_chars.len() >= 3 {
                self.collect_dfa_distance2(&query, &mut best_by_lower);
            }
        }

        // 4. Personal dictionary and cited author candidates within Damerau-Levenshtein <= 2.
        for pw in ctx.personal {
            let pl = pw.to_lowercase();
            let dist = damerau_levenshtein(&word_chars, &pl);
            if dist > 0 && dist <= 2 {
                let score = score_candidate(&word_chars, &pl, dist as u32, 1, false);
                consider_candidate(&mut best_by_lower, &pl, pw.clone(), score);
            }
        }
        for author in ctx.cited_authors {
            let dist = damerau_levenshtein(&word_chars, author);
            if dist > 0 && dist <= 2 {
                let score =
                    score_candidate(&word_chars, author, dist as u32, 2, !query.input_title);
                consider_candidate(&mut best_by_lower, author, title_case(author), score);
            }
        }

        // 5. Missing-space split suggestion (e.g. `alot` -> `a lot`, `ofthe` -> `of the`).
        if word_chars.len() >= 4 && word_chars.len() <= 24 {
            self.collect_split_suggestions(&query, &mut best_by_lower);
        }

        let mut ranked: Vec<(String, u32)> = best_by_lower.into_values().collect();
        ranked.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(max_results);
        ranked.into_iter().map(|(s, _)| s).collect()
    }

    fn collect_dfa_distance1(
        &self,
        q: &SuggestQuery<'_>,
        best_by_lower: &mut HashMap<String, (String, u32)>,
    ) -> usize {
        let dfa1 = dfa_builder_1().build_dfa(q.lower);
        let mut stream = self.map.search(&dfa1).into_stream();
        let mut d1_count = 0usize;
        while let Some((k_bytes, val)) = stream.next() {
            let Ok(cand) = std::str::from_utf8(k_bytes) else {
                continue;
            };
            if cand == q.lower {
                continue;
            }
            let tier = (val & TIER_MASK) as u32;
            let proper_only = (val & PROPER_NOUN_ONLY) != 0;
            let score = score_candidate(q.word_chars, cand, 1, tier, proper_only && !q.input_title);
            let display = format_suggestion(cand, proper_only, q.input_title, q.input_all_upper);
            consider_candidate(best_by_lower, cand, display, score);
            d1_count += 1;
            if d1_count >= 512 {
                break;
            }
        }
        d1_count
    }

    fn collect_dfa_distance2(
        &self,
        q: &SuggestQuery<'_>,
        best_by_lower: &mut HashMap<String, (String, u32)>,
    ) {
        let dfa2 = dfa_builder_2().build_dfa(q.lower);
        let mut stream2 = self.map.search(&dfa2).into_stream();
        let mut d2_count = 0usize;
        while let Some((k_bytes, val)) = stream2.next() {
            let Ok(cand) = std::str::from_utf8(k_bytes) else {
                continue;
            };
            if cand == q.lower || best_by_lower.contains_key(cand) {
                continue;
            }
            let dist = damerau_levenshtein(q.word_chars, cand);
            if dist > 2 {
                continue;
            }
            let tier = (val & TIER_MASK) as u32;
            let proper_only = (val & PROPER_NOUN_ONLY) != 0;
            let score = score_candidate(
                q.word_chars,
                cand,
                dist as u32,
                tier,
                proper_only && !q.input_title,
            );
            let display = format_suggestion(cand, proper_only, q.input_title, q.input_all_upper);
            consider_candidate(best_by_lower, cand, display, score);
            d2_count += 1;
            if d2_count >= 768 {
                break;
            }
        }
    }

    fn collect_split_suggestions(
        &self,
        q: &SuggestQuery<'_>,
        best_by_lower: &mut HashMap<String, (String, u32)>,
    ) {
        for split_idx in 1..q.word_chars.len() {
            let byte_split = q
                .lower
                .char_indices()
                .nth(split_idx)
                .map(|(b, _)| b)
                .unwrap_or(q.lower.len());
            let left = &q.lower[..byte_split];
            let right = &q.lower[byte_split..];
            let (Some(vl), Some(vr)) = (
                self.map.get(left.as_bytes()),
                self.map.get(right.as_bytes()),
            ) else {
                continue;
            };
            let tl = vl & TIER_MASK;
            let tr = vr & TIER_MASK;
            if tl != 1 || tr != 1 || (vl & PROPER_NOUN_ONLY) != 0 || (vr & PROPER_NOUN_ONLY) != 0 {
                continue;
            }
            let joined = format!("{left} {right}");
            let display = if q.input_title {
                title_case(&joined)
            } else {
                joined.clone()
            };
            consider_candidate(best_by_lower, &joined, display, 1_550);
        }
    }

    /// Finds the highest-priority dictionary word strictly extending `prefix` (O(log N) range scan).
    pub fn best_prefix_completion(&self, prefix: &str, max_tier: u8) -> Option<String> {
        let lower = normalize_apostrophes(prefix).to_lowercase();
        if lower.chars().count() < 3 || self.map.is_empty() {
            return None;
        }
        let upper = prefix_upper_bound(lower.as_bytes());
        let mut range = self.map.range().ge(lower.as_bytes());
        if let Some(ref u) = upper {
            range = range.lt(u.as_slice());
        }
        let mut stream = range.into_stream();
        let mut best: Option<(String, u32)> = None;
        let mut scanned = 0usize;
        while let Some((k_bytes, val)) = stream.next() {
            scanned += 1;
            if scanned > 384 {
                break;
            }
            let tier = (val & TIER_MASK) as u8;
            if tier > max_tier {
                continue;
            }
            let Ok(cand) = std::str::from_utf8(k_bytes) else {
                continue;
            };
            if cand.len() <= lower.len() || cand.contains('\'') {
                continue;
            }
            let proper_only = (val & PROPER_NOUN_ONLY) != 0;
            // Prefer lowest tier (common words), then concise completions.
            let score = (tier as u32) * 100 + (cand.len() as u32);
            if best.as_ref().is_none_or(|b| score < b.1) {
                let display = if proper_only {
                    title_case(cand)
                } else {
                    cand.to_owned()
                };
                best = Some((display, score));
            }
        }
        best.map(|(s, _)| s)
    }
}

struct SuggestQuery<'a> {
    lower: &'a str,
    word_chars: &'a [char],
    input_title: bool,
    input_all_upper: bool,
}

fn consider_candidate(
    map: &mut HashMap<String, (String, u32)>,
    cand_lower: &str,
    display: String,
    score: u32,
) {
    map.entry(cand_lower.to_owned())
        .and_modify(|e| {
            if score < e.1 {
                *e = (display.clone(), score);
            }
        })
        .or_insert((display, score));
}

/// Returns executable-relative `en.fst` locations for portable tarballs and macOS `.app` bundles.
pub fn candidate_dict_paths_for_exe(exe_path: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(exe_dir) = exe_path.parent() {
        if let Some(prefix) = exe_dir.parent() {
            paths.push(prefix.join("share").join("folio").join("en.fst"));
            paths.push(prefix.join("Resources").join("en.fst"));
        }
        paths.push(exe_dir.join("en.fst"));
    }
    paths
}

/// Candidate paths checked by `SpellDictionary::load_default`.
pub fn candidate_system_dict_paths() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        vec![PathBuf::from("share/folio/en.fst")]
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut paths = Vec::new();
        if let Ok(dir) = std::env::var("FOLIO_DICT_DIR")
            && !dir.is_empty()
        {
            paths.push(PathBuf::from(dir).join("en.fst"));
        }
        if let Ok(exe) = std::env::current_exe() {
            paths.extend(candidate_dict_paths_for_exe(&exe));
        }
        if let Some(data_dir) = dirs::data_local_dir() {
            paths.push(data_dir.join("folio").join("en.fst"));
        }
        paths.push(PathBuf::from("share/folio/en.fst"));
        paths
    }
}

fn dfa_builder_1() -> &'static LevenshteinAutomatonBuilder {
    static B1: OnceLock<LevenshteinAutomatonBuilder> = OnceLock::new();
    B1.get_or_init(|| LevenshteinAutomatonBuilder::new(1, true))
}

fn dfa_builder_2() -> &'static LevenshteinAutomatonBuilder {
    static B2: OnceLock<LevenshteinAutomatonBuilder> = OnceLock::new();
    B2.get_or_init(|| LevenshteinAutomatonBuilder::new(2, true))
}

fn score_candidate(
    input_chars: &[char],
    cand: &str,
    dist: u32,
    tier: u32,
    case_mismatch_proper: bool,
) -> u32 {
    let cand_chars: Vec<char> = cand.chars().collect();
    let first_mismatch = if input_chars.first() == cand_chars.first() {
        0
    } else {
        110
    };
    let len_diff = input_chars.len().abs_diff(cand_chars.len()) as u32;
    let common_prefix = input_chars
        .iter()
        .zip(cand_chars.iter())
        .take_while(|(a, b)| a == b)
        .count() as u32;
    let prefix_bonus = (common_prefix.min(4)) * 12;
    let proper_penalty = if case_mismatch_proper { 220 } else { 0 };
    // Adjacent transposition bonus (same length, exact character swap like `teh` -> `the`).
    let transposition_bonus = if dist == 1 && is_single_transposition(input_chars, &cand_chars) {
        60
    } else {
        0
    };
    (dist * 1_000 + tier * 110 + first_mismatch + len_diff * 25 + proper_penalty)
        .saturating_sub(prefix_bonus + transposition_bonus)
}

fn is_single_transposition(a: &[char], b: &[char]) -> bool {
    if a.len() != b.len() || a.len() < 2 {
        return false;
    }
    let diffs: Vec<usize> = a
        .iter()
        .zip(b.iter())
        .enumerate()
        .filter_map(|(i, (x, y))| (x != y).then_some(i))
        .collect();
    diffs.len() == 2
        && diffs[1] == diffs[0] + 1
        && a[diffs[0]] == b[diffs[1]]
        && a[diffs[1]] == b[diffs[0]]
}

fn format_suggestion(
    cand_lower: &str,
    proper_only: bool,
    input_title: bool,
    input_all_upper: bool,
) -> String {
    if proper_only {
        title_case(cand_lower)
    } else if input_all_upper {
        cand_lower.to_uppercase()
    } else if input_title {
        title_case(cand_lower)
    } else {
        cand_lower.to_owned()
    }
}

pub(crate) fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            for u in first.to_uppercase() {
                out.push(u);
            }
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

pub(crate) fn is_title_case(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_uppercase() && chars.any(char::is_lowercase)
}

pub(crate) fn normalize_apostrophes(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains(['\u{2019}', '\u{2018}', '\u{02BC}']) {
        std::borrow::Cow::Owned(s.replace(['\u{2019}', '\u{2018}', '\u{02BC}'], "'"))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// Normalizes a user-supplied dictionary or ignore entry: trims whitespace, converts
/// typographic apostrophes (`’`, `‘`, `ʼ`) to ASCII `'`, and normalizes Unicode to NFC
/// while preserving letter casing.
pub fn normalize_word_entry(word: &str) -> String {
    normalize_apostrophes(word.trim()).nfc().collect()
}

fn set_contains_word(set: &HashSet<String>, norm: &str, lower: &str) -> bool {
    if set.is_empty() {
        return false;
    }
    if set.contains(norm) || set.contains(lower) {
        return true;
    }
    if norm.contains('\'') {
        let curly = norm.replace('\'', "\u{2019}");
        let curly_lower = lower.replace('\'', "\u{2019}");
        return set.contains(&curly) || set.contains(&curly_lower);
    }
    false
}

pub(crate) fn normalize_key(s: &str) -> String {
    normalize_apostrophes(s)
        .nfc()
        .collect::<String>()
        .to_lowercase()
}

fn strip_diacritics(s: &str) -> String {
    s.nfd()
        .filter(|&c| !('\u{0300}'..='\u{036F}').contains(&c))
        .collect()
}

fn strip_possessive(word: &str) -> Option<&str> {
    for suffix in ["'s", "\u{2019}s", "'S", "\u{2019}S"] {
        if let Some(stem) = word.strip_suffix(suffix) {
            return Some(stem);
        }
    }
    for suffix in ["'", "\u{2019}"] {
        if let Some(stem) = word.strip_suffix(suffix)
            && stem.ends_with(['s', 'S'])
        {
            return Some(stem);
        }
    }
    None
}

/// Returns `true` for manual hyphen characters (`-`, Unicode hyphen `‐`, non-breaking hyphen `‑`).
pub(crate) fn is_manual_hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{2011}')
}

/// Removes invisible Unicode soft hyphens (`U+00AD`) without allocating when none are present.
pub(crate) fn strip_soft_hyphens(s: &str) -> Cow<'_, str> {
    if !s.contains('\u{00AD}') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.chars().filter(|&c| c != '\u{00AD}').collect())
}

fn normalize_manual_hyphens(s: &str) -> Cow<'_, str> {
    if !s.contains(['\u{2010}', '\u{2011}']) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(
        s.chars()
            .map(|c| if is_manual_hyphen(c) { '-' } else { c })
            .collect(),
    )
}

pub(crate) fn is_hyphen_prefix(part: &str) -> bool {
    if part.is_ascii() && part.len() <= 16 {
        let mut buf = [0u8; 16];
        for (dst, &b) in buf.iter_mut().zip(part.as_bytes()) {
            *dst = b.to_ascii_lowercase();
        }
        let lower = std::str::from_utf8(&buf[..part.len()]).expect("ascii");
        return HYPHEN_PREFIXES.binary_search(&lower).is_ok();
    }
    let lower = part.to_lowercase();
    HYPHEN_PREFIXES.binary_search(&lower.as_str()).is_ok()
}

fn prefix_upper_bound(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut bound = prefix.to_vec();
    while let Some(last) = bound.pop() {
        if last < u8::MAX {
            bound.push(last + 1);
            return Some(bound);
        }
    }
    None
}

/// Optimal String Alignment (restricted Damerau-Levenshtein) distance for small candidate ranking.
pub(crate) fn damerau_levenshtein(a: &[char], b_str: &str) -> usize {
    let b: Vec<char> = b_str.chars().collect();
    let n = a.len();
    let m = b.len();
    if n.abs_diff(m) > 3 {
        return n.abs_diff(m);
    }
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev2 = vec![0usize; m + 1];
    let mut prev1: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];

    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            curr[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    prev1[m]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_dict_paths_cover_unix_tarball_macos_bundle_and_flat_layout() {
        let paths =
            candidate_dict_paths_for_exe(Path::new("/Applications/Folio.app/Contents/MacOS/folio"));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/Applications/Folio.app/Contents/share/folio/en.fst"),
                PathBuf::from("/Applications/Folio.app/Contents/Resources/en.fst"),
                PathBuf::from("/Applications/Folio.app/Contents/MacOS/en.fst"),
            ]
        );
    }
}
