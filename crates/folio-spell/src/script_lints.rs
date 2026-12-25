//! Single-pass screenplay hygiene lints executed inside `SpellWorker` when
//! `snapshot.script_block_count() > 0`.

use crate::tokenize::SpellSpan;
use crate::worker::DocSpellIssue;
use folio_core::{BlockData, DocumentSnapshot, EvalCancelToken, ScriptElementKind};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// Frequency (in blocks) at which `scan_document_script_lints` polls `EvalCancelToken`.
const SCRIPT_LINT_CANCEL_CHECK_INTERVAL: usize = 256;

/// Category of screenplay hygiene issue detected on a `BlockData::Script` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScriptLintKind {
    EmptyCharacterCue,
    OrphanParenthetical,
    ConsecutiveSpaces,
    SpeakerCasingDrift,
}

impl ScriptLintKind {
    /// Short display label for menus and inspector badges.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::EmptyCharacterCue => "Empty character cue",
            Self::OrphanParenthetical => "Orphan parenthetical",
            Self::ConsecutiveSpaces => "Consecutive spaces",
            Self::SpeakerCasingDrift => "Speaker casing drift",
        }
    }

    /// Plain one-sentence explanation of the hygiene issue.
    pub const fn description(&self) -> &'static str {
        match self {
            Self::EmptyCharacterCue => {
                "Character cue is not followed by dialogue or a parenthetical."
            }
            Self::OrphanParenthetical => {
                "Parenthetical is not preceded by a character cue, dialogue, or parenthetical."
            }
            Self::ConsecutiveSpaces => "Screenplay line contains two or more consecutive spaces.",
            Self::SpeakerCasingDrift => {
                "Character cue casing, whitespace, or punctuation differs from canonical form."
            }
        }
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::EmptyCharacterCue => 1,
            Self::OrphanParenthetical => 2,
            Self::SpeakerCasingDrift => 3,
            Self::ConsecutiveSpaces => 4,
        }
    }
}

/// Discriminates normal dictionary misspellings from screenplay hygiene lints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SpellIssueKind {
    #[default]
    Spelling,
    ScriptLint(ScriptLintKind),
}

impl SpellIssueKind {
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Spelling => 0,
            Self::ScriptLint(lint) => lint.sort_rank(),
        }
    }
}

/// Document-wide canonical speaker spelling table mapping a normalized uppercase
/// stripped-punctuation key (for example `"DR MARA"`) to the majority/first canonical
/// spelling in the document (for example `"DR. MARA"`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SpeakerCanon {
    canonical_by_key: HashMap<String, String>,
}

impl SpeakerCanon {
    pub(crate) fn canonical_for(&self, key: &str) -> Option<&str> {
        self.canonical_by_key.get(key).map(String::as_str)
    }
}

#[derive(Default)]
struct SpeakerCanonBuilder {
    /// `normalized_key -> (candidate_spelling -> (count, first_block_idx))`
    tallies: HashMap<String, HashMap<String, (usize, usize)>>,
}

impl SpeakerCanonBuilder {
    fn record(&mut self, block_idx: usize, key: String, candidate: String) {
        let variants = self.tallies.entry(key).or_default();
        variants
            .entry(candidate)
            .and_modify(|(count, _first)| *count += 1)
            .or_insert((1, block_idx));
    }

    fn finish(self) -> SpeakerCanon {
        let mut canonical_by_key = HashMap::with_capacity(self.tallies.len());
        for (key, variants) in self.tallies {
            let best = variants
                .into_iter()
                .max_by(|(a_name, (a_cnt, a_first)), (b_name, (b_cnt, b_first))| {
                    a_cnt
                        .cmp(b_cnt)
                        .then_with(|| b_first.cmp(a_first))
                        .then_with(|| b_name.cmp(a_name))
                })
                .map(|(name, _)| name);
            if let Some(canonical) = best {
                canonical_by_key.insert(key, canonical);
            }
        }
        SpeakerCanon { canonical_by_key }
    }
}

/// Output of a single-pass document script-lint sweep.
pub(crate) struct ScriptSweepResult {
    /// Sorted by ascending `block_idx`, containing only blocks with `>= 1` script lint.
    pub(crate) by_block: Vec<(usize, u64, Vec<SpellSpan>)>,
    /// Sorted indices of all `ScriptElementKind::Character` blocks in the snapshot.
    pub(crate) character_blocks: Vec<usize>,
    /// Finalized document-wide canonical speaker spellings.
    pub(crate) speaker_canon: Arc<SpeakerCanon>,
}

/// Pure uncached recomputation of all screenplay hygiene lints in `snapshot`.
///
/// Returns an empty vector in `O(1)` when `snapshot.script_block_count() == 0`.
pub fn compute_script_lints_uncached(snapshot: &DocumentSnapshot) -> Vec<DocSpellIssue> {
    if snapshot.script_block_count() == 0 {
        return Vec::new();
    }
    let sweep = scan_document_script_lints(snapshot, &EvalCancelToken::never())
        .expect("EvalCancelToken::never() cannot cancel");
    let mut issues = Vec::new();
    for (block_idx, _gen, spans) in sweep.by_block {
        for sp in spans {
            issues.push(DocSpellIssue {
                block: block_idx,
                raw_range: sp.raw_range,
                word: sp.word,
                kind: sp.kind,
                quick_fix: sp.quick_fix,
            });
        }
    }
    issues
}

#[inline]
pub(crate) fn non_transcluded_script_kind(block: &folio_core::Block) -> Option<ScriptElementKind> {
    (block.transclusion_id.is_none())
        .then(|| block.data.script_kind())
        .flatten()
}

/// Runs all four screenplay hygiene lints across `snapshot` in a single pass over blocks
/// plus an `O(C)` pass over `Character` cues, returning `None` if `cancel` trips.
pub(crate) fn scan_document_script_lints(
    snapshot: &DocumentSnapshot,
    cancel: &EvalCancelToken,
) -> Option<ScriptSweepResult> {
    if snapshot.script_block_count() == 0 {
        return Some(ScriptSweepResult {
            by_block: Vec::new(),
            character_blocks: Vec::new(),
            speaker_canon: Arc::new(SpeakerCanon::default()),
        });
    }

    let total = snapshot.block_count();
    let mut lint_map: BTreeMap<usize, (u64, Vec<SpellSpan>)> = BTreeMap::new();
    let mut character_blocks: Vec<usize> = Vec::new();
    let mut char_entries: Vec<(usize, u64, String)> = Vec::new();
    let mut canon_builder = SpeakerCanonBuilder::default();

    let mut prev_kind: Option<ScriptElementKind> = None;
    let mut pending_char: Option<(usize, u64, String)> = None;

    for (block_idx, block) in snapshot.iter_blocks(0..total).enumerate() {
        if block_idx % SCRIPT_LINT_CANCEL_CHECK_INTERVAL == 0 && cancel.is_cancelled() {
            return None;
        }
        let cur_kind = non_transcluded_script_kind(block);

        if let Some((char_idx, char_gen, char_raw)) = pending_char.take()
            && !is_valid_character_follower(cur_kind)
        {
            push_lint(
                &mut lint_map,
                char_idx,
                char_gen,
                empty_character_cue_span(&char_raw),
            );
        }

        if block.transclusion_id.is_none()
            && let BlockData::Script { kind, .. } = &block.data
        {
            let raw = block.data.editable_text();

            if *kind == ScriptElementKind::Parenthetical && !is_valid_parenthetical_prev(prev_kind)
            {
                push_lint(
                    &mut lint_map,
                    block_idx,
                    block.generation,
                    orphan_parenthetical_span(&raw),
                );
            }

            collect_consecutive_space_spans(&raw, |span| {
                push_lint(&mut lint_map, block_idx, block.generation, span);
            });

            if *kind == ScriptElementKind::Character {
                character_blocks.push(block_idx);
                let owned = raw.into_owned();
                if let Some(parts) = parse_character_cue(&owned) {
                    canon_builder.record(block_idx, parts.normalized_key, parts.upper_candidate);
                    char_entries.push((block_idx, block.generation, owned.clone()));
                }
                pending_char = Some((block_idx, block.generation, owned));
            }
        }

        prev_kind = cur_kind;
    }

    if cancel.is_cancelled() {
        return None;
    }

    if let Some((char_idx, char_gen, char_raw)) = pending_char {
        push_lint(
            &mut lint_map,
            char_idx,
            char_gen,
            empty_character_cue_span(&char_raw),
        );
    }

    let speaker_canon = Arc::new(canon_builder.finish());
    for (idx, (block_idx, generation, raw)) in char_entries.into_iter().enumerate() {
        if idx % SCRIPT_LINT_CANCEL_CHECK_INTERVAL == 0 && cancel.is_cancelled() {
            return None;
        }
        if let Some(span) = speaker_casing_drift_span(&raw, &speaker_canon) {
            push_lint(&mut lint_map, block_idx, generation, span);
        }
    }

    let by_block = lint_map
        .into_iter()
        .map(|(block_idx, (generation, mut spans))| {
            sort_spans(&mut spans);
            (block_idx, generation, spans)
        })
        .collect();

    Some(ScriptSweepResult {
        by_block,
        character_blocks,
        speaker_canon,
    })
}

/// Evaluates all four screenplay hygiene lints strictly over `range` using an already-valid
/// `SpeakerCanon` (used by `SpellWorker`'s incremental `±1` window patch).
pub(crate) fn eval_script_lints_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    canon: &SpeakerCanon,
) -> Vec<(usize, u64, Vec<SpellSpan>)> {
    let total = snapshot.block_count();
    let clamped = range.start.min(total)..range.end.min(total);
    if clamped.is_empty() || snapshot.script_block_count() == 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (offset, block) in snapshot.iter_blocks(clamped.clone()).enumerate() {
        if block.transclusion_id.is_some() {
            continue;
        }
        let block_idx = clamped.start + offset;
        let BlockData::Script { kind, .. } = &block.data else {
            continue;
        };
        let raw = block.data.editable_text();
        let mut spans = Vec::new();

        match kind {
            ScriptElementKind::Character => {
                let next_kind = (block_idx + 1 < total)
                    .then(|| non_transcluded_script_kind(snapshot.block(block_idx + 1)))
                    .flatten();
                if !is_valid_character_follower(next_kind) {
                    spans.push(empty_character_cue_span(&raw));
                }
                if let Some(drift) = speaker_casing_drift_span(&raw, canon) {
                    spans.push(drift);
                }
            }
            ScriptElementKind::Parenthetical => {
                let prev_kind = (block_idx > 0)
                    .then(|| non_transcluded_script_kind(snapshot.block(block_idx - 1)))
                    .flatten();
                if !is_valid_parenthetical_prev(prev_kind) {
                    spans.push(orphan_parenthetical_span(&raw));
                }
            }
            _ => {}
        }

        collect_consecutive_space_spans(&raw, |span| spans.push(span));

        if !spans.is_empty() {
            sort_spans(&mut spans);
            out.push((block_idx, block.generation, spans));
        }
    }
    out
}

/// Merges dictionary `Spelling` spans and screenplay `ScriptLint` spans for one block.
///
/// Output stays sorted by `raw_range.start`, preserves every `ScriptLint` span, and drops any
/// `Spelling` span that duplicates a `ScriptLint`'s exact range or overlaps `SpeakerCasingDrift`.
pub(crate) fn merge_block_spans(
    dict_spans: &[SpellSpan],
    script_spans: &[SpellSpan],
) -> Vec<SpellSpan> {
    if script_spans.is_empty() {
        return dict_spans.to_vec();
    }
    let mut merged = Vec::with_capacity(dict_spans.len() + script_spans.len());
    merged.extend_from_slice(script_spans);

    for sp in dict_spans {
        let shadowed = script_spans.iter().any(|lint| {
            lint.raw_range == sp.raw_range
                || (lint.kind == SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift)
                    && ranges_overlap(&lint.raw_range, &sp.raw_range))
        });
        if !shadowed {
            merged.push(sp.clone());
        }
    }

    sort_spans(&mut merged);
    merged.dedup_by(|a, b| a.raw_range == b.raw_range && a.kind == b.kind);
    merged
}

fn push_lint(
    map: &mut BTreeMap<usize, (u64, Vec<SpellSpan>)>,
    block_idx: usize,
    generation: u64,
    span: SpellSpan,
) {
    map.entry(block_idx)
        .or_insert_with(|| (generation, Vec::new()))
        .1
        .push(span);
}

fn sort_spans(spans: &mut [SpellSpan]) {
    spans.sort_by_key(|sp| (sp.raw_range.start, sp.raw_range.end, sp.kind.sort_rank()));
}

fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

const fn is_valid_character_follower(next: Option<ScriptElementKind>) -> bool {
    matches!(
        next,
        Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue)
    )
}

const fn is_valid_parenthetical_prev(prev: Option<ScriptElementKind>) -> bool {
    matches!(
        prev,
        Some(
            ScriptElementKind::Character
                | ScriptElementKind::Dialogue
                | ScriptElementKind::Parenthetical
        )
    )
}

fn trimmed_range_or_full(raw: &str) -> Range<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0..raw.len();
    }
    let start = raw.len() - raw.trim_start().len();
    start..(start + trimmed.len())
}

fn empty_character_cue_span(raw: &str) -> SpellSpan {
    let range = trimmed_range_or_full(raw);
    SpellSpan::script_lint(
        range.clone(),
        raw[range].to_owned(),
        ScriptLintKind::EmptyCharacterCue,
        None,
    )
}

fn orphan_parenthetical_span(raw: &str) -> SpellSpan {
    let range = trimmed_range_or_full(raw);
    SpellSpan::script_lint(
        range.clone(),
        raw[range].to_owned(),
        ScriptLintKind::OrphanParenthetical,
        None,
    )
}

fn collect_consecutive_space_spans<F>(raw: &str, mut on_span: F)
where
    F: FnMut(SpellSpan),
{
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b' ' {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i - start >= 2 {
            on_span(SpellSpan::script_lint(
                start..i,
                raw[start..i].to_owned(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".to_owned()),
            ));
        }
    }
}

struct CharacterCueParts {
    has_edge_ws: bool,
    name_range: Range<usize>,
    suffix_after_name_start: usize,
    trimmed_end: usize,
    normalized_key: String,
    upper_candidate: String,
}

fn parse_character_cue(raw: &str) -> Option<CharacterCueParts> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lead_ws = raw.len() - raw.trim_start().len();
    let trimmed_end = lead_ws + trimmed.len();
    let has_edge_ws = trimmed.len() != raw.len();

    let name_len = split_character_name_len(trimmed);
    let name_str = &trimmed[..name_len];
    let normalized_key = normalize_speaker_key(name_str);
    if normalized_key.is_empty() {
        return None;
    }

    let upper_candidate = name_str.to_uppercase();
    Some(CharacterCueParts {
        has_edge_ws,
        name_range: lead_ws..(lead_ws + name_len),
        suffix_after_name_start: lead_ws + name_len,
        trimmed_end,
        normalized_key,
        upper_candidate,
    })
}

fn split_character_name_len(trimmed: &str) -> usize {
    if let Some(paren_idx) = trimmed.find('(')
        && trimmed[paren_idx..].contains(')')
    {
        let before = trimmed[..paren_idx].trim_end();
        if !before.is_empty() {
            return before.len();
        }
    }
    trimmed.len()
}

fn normalize_speaker_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for c in name.chars() {
        if c.is_ascii_punctuation() || c == '\u{2019}' {
            continue;
        }
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        for up in c.to_uppercase() {
            out.push(up);
        }
    }
    out
}

fn speaker_casing_drift_span(raw: &str, canon: &SpeakerCanon) -> Option<SpellSpan> {
    let parts = parse_character_cue(raw)?;
    let canonical = canon
        .canonical_for(&parts.normalized_key)
        .unwrap_or(parts.upper_candidate.as_str());
    let name_str = &raw[parts.name_range.clone()];

    if parts.has_edge_ws {
        let suffix = &raw[parts.suffix_after_name_start..parts.trimmed_end];
        let mut fix = String::with_capacity(canonical.len() + suffix.len());
        fix.push_str(canonical);
        fix.push_str(suffix);
        return Some(SpellSpan::script_lint(
            0..raw.len(),
            raw.to_owned(),
            ScriptLintKind::SpeakerCasingDrift,
            Some(fix),
        ));
    }

    if name_str != canonical {
        return Some(SpellSpan::script_lint(
            parts.name_range,
            name_str.to_owned(),
            ScriptLintKind::SpeakerCasingDrift,
            Some(canonical.to_owned()),
        ));
    }

    None
}
