//! Independent naive Search & Replace reference engine (zero calls to `folio_core::search`).
//!
//! Tracks active query, mode, Emacs smart-case, capture expansion, case-adapted replacement
//! previews, and per-document ignored match instances keyed by stable naive block UIDs so
//! ignores stay coherent across block moves, insertions, deletions, and intra-block edits.

use crate::model::ModelBlock;
use folio_core::{BlockKindMask, BlockType};
use folio_ui::app::{SearchPanelMode, SearchScopeChoice};
use regex::RegexBuilder;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy)]
pub struct SearchPreset {
    pub pattern: &'static str,
    pub replacement: &'static str,
    pub regex_mode: bool,
    /// Independent oracle ground truth: whether `pattern` contains a deliberate uppercase literal
    /// in regex mode (never calls `folio_core::regex_pattern_has_uppercase_literal`).
    pub has_regex_upper: bool,
    /// Independent oracle ground truth: whether `replacement` contains a deliberate uppercase
    /// literal outside capture references.
    pub has_repl_upper: bool,
}

/// Curated query regimes covering smart-case, capture groups, literal metacharacters, and invalid regex.
pub const SEARCH_PRESETS: &[SearchPreset] = &[
    // 0: lowercase smart-case word -> case-insensitive + case-preserving replacement
    SearchPreset {
        pattern: r"\bpart\b",
        replacement: "piece",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 1: uppercase smart-case word -> case-sensitive + unchanged replacement casing
    SearchPreset {
        pattern: r"\bPart\b",
        replacement: "piece",
        regex_mode: true,
        has_regex_upper: true,
        has_repl_upper: false,
    },
    // 2: regex capture groups (numbered)
    SearchPreset {
        pattern: r"(\d+)-([a-z]+)",
        replacement: "$2(#$1)",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 3: literal mode with regex metacharacters and literal `$1`
    SearchPreset {
        pattern: "a.b",
        replacement: "$1-ok",
        regex_mode: false,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 4: invalid regex syntax -> error state, zero matches, clean recovery
    SearchPreset {
        pattern: "[unclosed",
        replacement: "broken",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
];

pub const PREVIEW_OVERRIDES: &[&str] = &["CustomOne", "edited_span", ""];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NaiveMatch {
    pub block_idx: usize,
    pub block_uid: u64,
    pub raw_range: Range<usize>,
    pub matched_text: String,
    pub expected_replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NaiveQueryKey {
    pub doc_id: usize,
    pub pattern: String,
    pub regex_mode: bool,
    pub exact_case: bool,
    pub block_kind_mask: BlockKindMask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NaiveIgnoredEntry {
    pub block_uid: u64,
    pub raw_range: Range<usize>,
    pub matched_text: String,
}

#[derive(Debug, Clone)]
pub struct ModelSearchState {
    pub mode: SearchPanelMode,
    pub preset_idx: Option<usize>,
    pub pattern: String,
    pub replacement: String,
    pub regex_mode: bool,
    pub exact_case: bool,
    pub block_kind_mask: BlockKindMask,
    pub focused_idx: Option<usize>,
    pub ignores: HashMap<NaiveQueryKey, Vec<NaiveIgnoredEntry>>,
}

impl Default for ModelSearchState {
    fn default() -> Self {
        Self {
            mode: SearchPanelMode::Find,
            preset_idx: None,
            pattern: String::new(),
            replacement: String::new(),
            regex_mode: true,
            exact_case: false,
            block_kind_mask: BlockKindMask::ALL,
            focused_idx: None,
            ignores: HashMap::new(),
        }
    }
}

impl ModelSearchState {
    pub fn query_key(&self, doc_id: usize) -> NaiveQueryKey {
        NaiveQueryKey {
            doc_id,
            pattern: self.pattern.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
            block_kind_mask: self.block_kind_mask,
        }
    }

    /// Mirrors `FolioApp::reset_script_only_search_scope_if_prose`: resets a script-only scope
    /// back to `BlockKindMask::ALL` when the active document contains zero screenplay blocks.
    pub fn reset_script_only_scope_if_prose(&mut self, has_script_blocks: bool) -> bool {
        if !has_script_blocks && SearchScopeChoice::is_script_only_mask(self.block_kind_mask) {
            self.block_kind_mask = BlockKindMask::ALL;
            self.focused_idx = (!self.pattern.is_empty()).then_some(0);
            return true;
        }
        false
    }

    pub fn mask_matches_block_type(mask: BlockKindMask, kind: BlockType) -> bool {
        let bit = match kind {
            BlockType::Text => BlockKindMask::TEXT.bits(),
            BlockType::Heading1
            | BlockType::Heading2
            | BlockType::Heading3
            | BlockType::Heading4
            | BlockType::Heading5
            | BlockType::Heading6 => BlockKindMask::HEADINGS.bits(),
            BlockType::Quote
            | BlockType::CalloutNote
            | BlockType::CalloutTip
            | BlockType::CalloutImportant
            | BlockType::CalloutWarning
            | BlockType::CalloutCaution => BlockKindMask::QUOTES.bits(),
            BlockType::Code | BlockType::Latex => BlockKindMask::CODE.bits(),
            BlockType::BulletItem | BlockType::NumberedItem => BlockKindMask::LISTS.bits(),
            BlockType::Table => BlockKindMask::TABLES.bits(),
            BlockType::SceneHeading => BlockKindMask::SCENE_HEADINGS.bits(),
            BlockType::Action => BlockKindMask::ACTION.bits(),
            BlockType::Character => BlockKindMask::CHARACTERS.bits(),
            BlockType::Parenthetical => BlockKindMask::PARENTHETICALS.bits(),
            BlockType::Dialogue => BlockKindMask::DIALOGUE.bits(),
            BlockType::Transition => BlockKindMask::TRANSITIONS.bits(),
            BlockType::Shot => BlockKindMask::SHOTS.bits(),
            BlockType::Divider
            | BlockType::DocumentMetadata
            | BlockType::Image
            | BlockType::Video
            | BlockType::Transclusion
            | BlockType::BibliographyEntry => return false,
        };
        (mask.bits() & bit) != 0
    }

    pub fn is_case_insensitive(&self) -> bool {
        if self.exact_case {
            return false;
        }
        if !self.regex_mode {
            return !self.pattern.chars().any(char::is_uppercase);
        }
        self.preset_idx.map_or_else(
            || !self.pattern.chars().any(char::is_uppercase),
            |i| !SEARCH_PRESETS[i].has_regex_upper,
        )
    }

    pub fn replacement_has_explicit_upper(&self) -> bool {
        self.preset_idx.map_or_else(
            || self.replacement.chars().any(char::is_uppercase),
            |i| SEARCH_PRESETS[i].has_repl_upper,
        )
    }

    pub fn is_searchable_kind(kind: BlockType) -> bool {
        !matches!(
            kind,
            BlockType::Divider
                | BlockType::DocumentMetadata
                | BlockType::Image
                | BlockType::Video
                | BlockType::Transclusion
                | BlockType::BibliographyEntry
        )
    }

    /// Naive from-scratch regex scan over `blocks` (which may include reconciled managed
    /// bibliography heading + entries so block indices match `DocumentBuffer` 1:1).
    pub fn recompute_matches_on_blocks(
        &self,
        doc_id: usize,
        blocks: &[ModelBlock],
    ) -> Result<Vec<NaiveMatch>, ()> {
        if self.pattern.is_empty() {
            return Ok(Vec::new());
        }
        let case_insensitive = self.is_case_insensitive();
        let eff = if self.regex_mode {
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        let re = RegexBuilder::new(&eff)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|_| ())?;
        let key = self.query_key(doc_id);
        let ignored = self.ignores.get(&key);
        let adapt_allowed = case_insensitive && !self.replacement_has_explicit_upper();

        let mut out = Vec::new();
        for (block_idx, block) in blocks.iter().enumerate() {
            if block.transcluded
                || !Self::is_searchable_kind(block.kind)
                || !Self::mask_matches_block_type(self.block_kind_mask, block.kind)
            {
                continue;
            }
            for caps in re.captures_iter(&block.text) {
                let Some(m) = caps.get(0) else {
                    continue;
                };
                let raw_range = m.start()..m.end();
                let matched = m.as_str();
                if is_match_ignored(ignored, block.uid, &raw_range, matched) {
                    continue;
                }
                let mut expanded = String::new();
                if self.regex_mode {
                    caps.expand(&self.replacement, &mut expanded);
                } else {
                    expanded.push_str(&self.replacement);
                }
                let expected_replacement = if adapt_allowed {
                    naive_adapt_case(matched, &expanded)
                } else {
                    expanded
                };
                out.push(NaiveMatch {
                    block_idx,
                    block_uid: block.uid,
                    raw_range,
                    matched_text: matched.to_owned(),
                    expected_replacement,
                });
            }
        }
        Ok(out)
    }

    pub fn sync_focus_on_blocks(
        &mut self,
        doc_id: usize,
        blocks: &[ModelBlock],
        keep_index: Option<usize>,
    ) {
        match self.recompute_matches_on_blocks(doc_id, blocks) {
            Ok(matches) if !matches.is_empty() => {
                let idx = keep_index.map_or(0, |i| i.min(matches.len() - 1));
                self.focused_idx = Some(idx);
            }
            _ => {
                self.focused_idx = None;
            }
        }
    }

    /// Shifts ignored byte ranges inside `block_uid` after an intra-block edit, dropping any
    /// entry whose span overlapped the edited range.
    pub fn adjust_ignores_for_block_edit(
        &mut self,
        doc_id: usize,
        block_uid: u64,
        range: Range<usize>,
        new_len: usize,
    ) {
        let delta = new_len as isize - (range.end - range.start) as isize;
        for (k, list) in &mut self.ignores {
            if k.doc_id != doc_id {
                continue;
            }
            list.retain_mut(|entry| {
                if entry.block_uid != block_uid {
                    return true;
                }
                if entry.raw_range.end <= range.start {
                    return true;
                }
                if entry.raw_range.start >= range.end {
                    entry.raw_range.start = (entry.raw_range.start as isize + delta) as usize;
                    entry.raw_range.end = (entry.raw_range.end as isize + delta) as usize;
                    return true;
                }
                false
            });
        }
        self.ignores.retain(|_, v| !v.is_empty());
    }

    /// Removes all stored ignores for a closed document.
    pub fn remove_doc_ignores(&mut self, doc_id: usize) {
        self.ignores.retain(|k, _| k.doc_id != doc_id);
    }

    /// Drops ignores anchored to blocks no longer present in `doc_id`.
    pub fn retain_live_uids(&mut self, doc_id: usize, live_uids: &std::collections::HashSet<u64>) {
        for (key, list) in &mut self.ignores {
            if key.doc_id != doc_id {
                continue;
            }
            list.retain(|entry| live_uids.contains(&entry.block_uid));
        }
        self.ignores.retain(|_, v| !v.is_empty());
    }

    /// Drops ignores anchored to `block_uid` after an in-place structural block replacement
    /// (mirroring `BlockContentChange::BlockRemoved`).
    pub fn remove_ignores_for_uid(&mut self, doc_id: usize, block_uid: u64) {
        for (key, list) in &mut self.ignores {
            if key.doc_id != doc_id {
                continue;
            }
            list.retain(|entry| entry.block_uid != block_uid);
        }
        self.ignores.retain(|_, v| !v.is_empty());
    }

    pub fn ignored_count(&self, doc_id: usize) -> usize {
        if self.pattern.is_empty() {
            return 0;
        }
        self.ignores
            .get(&self.query_key(doc_id))
            .map_or(0, Vec::len)
    }

    pub fn ignore_match(&mut self, doc_id: usize, m: &NaiveMatch) {
        let key = self.query_key(doc_id);
        let entries = self.ignores.entry(key).or_default();
        if !entries.iter().any(|e| {
            e.block_uid == m.block_uid
                && e.raw_range == m.raw_range
                && e.matched_text == m.matched_text
        }) {
            entries.push(NaiveIgnoredEntry {
                block_uid: m.block_uid,
                raw_range: m.raw_range.clone(),
                matched_text: m.matched_text.clone(),
            });
        }
    }

    pub fn clear_ignored_for_active(&mut self, doc_id: usize) {
        let key = self.query_key(doc_id);
        self.ignores.remove(&key);
    }
}

fn is_match_ignored(
    ignored: Option<&Vec<NaiveIgnoredEntry>>,
    block_uid: u64,
    raw_range: &Range<usize>,
    matched: &str,
) -> bool {
    let Some(list) = ignored else {
        return false;
    };
    list.iter()
        .any(|e| e.block_uid == block_uid && &e.raw_range == raw_range && e.matched_text == matched)
}

pub fn naive_adapt_case(matched: &str, expanded: &str) -> String {
    let letters: Vec<char> = matched
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase())
        .collect();
    if letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase()) {
        return expanded.to_uppercase();
    }
    let words: Vec<&str> = matched
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().any(|c| c.is_uppercase() || c.is_lowercase()))
        .collect();
    if words.len() >= 2
        && words.iter().all(|w| {
            let mut cs = w.chars().filter(|c| c.is_uppercase() || c.is_lowercase());
            cs.next().is_some_and(char::is_uppercase) && cs.all(char::is_lowercase)
        })
    {
        return naive_title_case(expanded);
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut out = String::with_capacity(expanded.len());
        let mut cap_done = false;
        for ch in expanded.chars() {
            if !cap_done && (ch.is_lowercase() || ch.is_uppercase()) {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                cap_done = true;
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    expanded.to_owned()
}

fn naive_title_case(s: &str) -> String {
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
