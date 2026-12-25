//! Pure incremental splicing and merge helpers used by `SpellWorker`.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::script_lints::{SpeakerCanon, merge_block_spans, scan_document_script_lints};
use crate::tokenize::{SpellSpan, check_block_spelling, visit_valid_words};
use crate::worker::{DocSpellIssue, DocumentMinimap, MiniBlock};
use folio_core::{
    BlockData, ComposedBlockDelta, DocumentSnapshot, EvalCancelToken, ScriptElementKind,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

pub(crate) type OverlayMap = HashMap<u64, Arc<[SpellSpan]>>;

pub(crate) struct LastScriptState {
    pub(crate) character_blocks: Vec<usize>,
    pub(crate) speaker_canon: Arc<SpeakerCanon>,
    pub(crate) linted_blocks: Vec<(usize, u64)>,
}

pub(crate) type SweepCombineOutput = (
    Vec<DocSpellIssue>,
    Option<OverlayMap>,
    Option<LastScriptState>,
);

pub(crate) type MergedWindowOutput = (Vec<DocSpellIssue>, Vec<(usize, u64, Arc<[SpellSpan]>)>);

pub(crate) fn splice_spell_issues(
    prev: &[DocSpellIssue],
    delta: ComposedBlockDelta,
    dirty_matched: &[(usize, Arc<[SpellSpan]>)],
) -> Option<Vec<DocSpellIssue>> {
    let mut dirty_issues = Vec::new();
    for (block_idx, spans) in dirty_matched {
        push_block_issues(&mut dirty_issues, *block_idx, spans);
    }
    splice_issues_window(
        prev,
        delta.start_block..delta.old_end(),
        delta.block_shift(),
        &dirty_issues,
    )
}

pub(crate) fn splice_issues_window(
    prev: &[DocSpellIssue],
    old_window: Range<usize>,
    shift: isize,
    replacement: &[DocSpellIssue],
) -> Option<Vec<DocSpellIssue>> {
    let cut_lo = prev.partition_point(|it| it.block < old_window.start);
    let cut_hi = prev.partition_point(|it| it.block < old_window.end);

    if shift == 0 && prev[cut_lo..cut_hi] == replacement[..] {
        return None;
    }

    let mut out = Vec::with_capacity(cut_lo + replacement.len() + (prev.len() - cut_hi));
    out.extend_from_slice(&prev[..cut_lo]);
    out.extend_from_slice(replacement);
    for it in &prev[cut_hi..] {
        let mut shifted = it.clone();
        shifted.block = (shifted.block as isize + shift) as usize;
        out.push(shifted);
    }
    Some(out)
}

pub(crate) fn combine_sweep_results(
    snapshot: &DocumentSnapshot,
    dict_matched: &[(usize, Arc<[SpellSpan]>)],
    cancel: &EvalCancelToken,
) -> Option<SweepCombineOutput> {
    if snapshot.script_block_count() == 0 {
        let mut all_issues = Vec::new();
        for (block_idx, spans) in dict_matched {
            push_block_issues(&mut all_issues, *block_idx, spans);
        }
        return Some((all_issues, None, None));
    }

    let sweep = scan_document_script_lints(snapshot, cancel)?;
    let (all_issues, overlay_entries) = merge_sorted_block_spans(dict_matched, &sweep.by_block);
    let mut merged_by_gen = HashMap::with_capacity(overlay_entries.len());
    let mut linted_blocks = Vec::with_capacity(overlay_entries.len());
    for (block_idx, generation, spans) in overlay_entries {
        merged_by_gen.insert(generation, spans);
        linted_blocks.push((block_idx, generation));
    }

    let state = LastScriptState {
        character_blocks: sweep.character_blocks,
        speaker_canon: sweep.speaker_canon,
        linted_blocks,
    };
    Some((all_issues, Some(merged_by_gen), Some(state)))
}

pub(crate) fn merge_sorted_block_spans(
    dict_matched: &[(usize, Arc<[SpellSpan]>)],
    script_matched: &[(usize, u64, Vec<SpellSpan>)],
) -> MergedWindowOutput {
    let mut issues = Vec::new();
    let mut overlay_entries = Vec::with_capacity(script_matched.len());
    let mut di = 0usize;
    let mut si = 0usize;

    while di < dict_matched.len() || si < script_matched.len() {
        let next_dict = dict_matched.get(di).map(|(idx, _)| *idx);
        let next_script = script_matched.get(si).map(|(idx, _, _)| *idx);
        match (next_dict, next_script) {
            (Some(d_idx), Some(s_idx)) if d_idx < s_idx => {
                push_block_issues(&mut issues, d_idx, &dict_matched[di].1);
                di += 1;
            }
            (Some(d_idx), None) => {
                push_block_issues(&mut issues, d_idx, &dict_matched[di].1);
                di += 1;
            }
            (Some(d_idx), Some(s_idx)) if d_idx == s_idx => {
                let (_, generation, script_spans) = &script_matched[si];
                let merged = merge_block_spans(&dict_matched[di].1, script_spans);
                push_block_issues(&mut issues, s_idx, &merged);
                overlay_entries.push((s_idx, *generation, Arc::from(merged)));
                di += 1;
                si += 1;
            }
            (_, Some(s_idx)) => {
                let (_, generation, script_spans) = &script_matched[si];
                push_block_issues(&mut issues, s_idx, script_spans);
                overlay_entries.push((s_idx, *generation, Arc::from(script_spans.as_slice())));
                si += 1;
            }
            (None, None) => break,
        }
    }
    (issues, overlay_entries)
}

pub(crate) fn delta_touches_character(
    delta: ComposedBlockDelta,
    prev_character_blocks: &[usize],
    snapshot: &DocumentSnapshot,
) -> bool {
    let old_lo = prev_character_blocks.partition_point(|&idx| idx < delta.start_block);
    if prev_character_blocks
        .get(old_lo)
        .is_some_and(|&idx| idx < delta.old_end())
    {
        return true;
    }
    let new_end = delta.new_end().min(snapshot.block_count());
    snapshot.iter_blocks(delta.start_block..new_end).any(|block| {
        crate::script_lints::non_transcluded_script_kind(block) == Some(ScriptElementKind::Character)
    })
}

pub(crate) fn update_script_overlay_window(
    prev_overlay: &OverlayMap,
    prev_linted: &[(usize, u64)],
    old_window: Range<usize>,
    shift: isize,
    window_overlay: &[(usize, u64, Arc<[SpellSpan]>)],
) -> (OverlayMap, Vec<(usize, u64)>) {
    let cut_lo = prev_linted.partition_point(|(idx, _)| *idx < old_window.start);
    let cut_hi = prev_linted.partition_point(|(idx, _)| *idx < old_window.end);

    let mut next_overlay = prev_overlay.clone();
    for &(_idx, old_gen) in &prev_linted[cut_lo..cut_hi] {
        next_overlay.remove(&old_gen);
    }

    let mut next_linted =
        Vec::with_capacity(cut_lo + window_overlay.len() + (prev_linted.len() - cut_hi));
    next_linted.extend_from_slice(&prev_linted[..cut_lo]);
    for (block_idx, generation, spans) in window_overlay {
        next_overlay.insert(*generation, Arc::clone(spans));
        next_linted.push((*block_idx, *generation));
    }
    for &(idx, generation) in &prev_linted[cut_hi..] {
        next_linted.push(((idx as isize + shift) as usize, generation));
    }
    (next_overlay, next_linted)
}

pub(crate) fn shift_character_indices(
    prev_chars: &[usize],
    old_end: usize,
    shift: isize,
) -> Vec<usize> {
    if shift == 0 {
        return prev_chars.to_vec();
    }
    prev_chars
        .iter()
        .map(|&idx| {
            if idx >= old_end {
                (idx as isize + shift) as usize
            } else {
                idx
            }
        })
        .collect()
}

pub(crate) fn splice_small_doc_minimap(
    prev: &DocumentMinimap,
    delta: ComposedBlockDelta,
    snapshot: &DocumentSnapshot,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) -> DocumentMinimap {
    let total = snapshot.block_count();
    let lo = delta.start_block.min(prev.blocks.len());
    let old_end = delta.old_end().min(prev.blocks.len());
    let new_end = delta.new_end().min(total);
    let shift = delta.block_shift();

    let mut blocks = Vec::with_capacity(total);
    blocks.extend_from_slice(&prev.blocks[..lo]);
    for (offset, block) in snapshot.iter_blocks(lo..new_end).enumerate() {
        let (_, mini_words) = check_block_spelling(&block.data, dict, ctx);
        blocks.push(MiniBlock {
            block_idx: lo + offset,
            is_heading: matches!(block.data, BlockData::Heading { .. }),
            words: Arc::from(mini_words),
        });
    }
    for mb in &prev.blocks[old_end..] {
        let mut shifted = mb.clone();
        shifted.block_idx = (shifted.block_idx as isize + shift) as usize;
        blocks.push(shifted);
    }
    DocumentMinimap { blocks }
}

pub(crate) fn record_range_ngrams(
    ngrams: &mut DocNgramModel,
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) {
    let mut block_tokens: Vec<String> = Vec::new();
    for block in snapshot.iter_blocks(range) {
        block_tokens.clear();
        visit_valid_words(&block.data, dict, ctx, &mut |word| {
            block_tokens.push(word.to_owned());
        });
        if !block_tokens.is_empty() {
            ngrams.record_tokens(&block_tokens);
        }
    }
}

fn push_block_issues(out: &mut Vec<DocSpellIssue>, block_idx: usize, spans: &[SpellSpan]) {
    for sp in spans {
        out.push(DocSpellIssue {
            block: block_idx,
            raw_range: sp.raw_range.clone(),
            word: sp.word.clone(),
            kind: sp.kind,
            quick_fix: sp.quick_fix.clone(),
        });
    }
}
