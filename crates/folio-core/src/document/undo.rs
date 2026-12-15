//! Lossless Emacs undo/redo log and durable `BlockId`-preserving splice/reorder primitives
//! for [`DocumentBuffer`].

use super::block::{Block, BlockData, DocPos, HeightState};
use super::block_text::BlockText;
use super::flags::{AnnotatedBlock, BlockAnnotations, BlockFlags};
use super::transclusion::{TransclusionSlot, TransclusionSlotState, TransclusionStatus};
use super::{BlockContentChange, DocumentBuffer, EditOutcome, alloc_block_generation};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(super) struct TextEditUndo {
    pub block_idx: usize,
    pub byte_start: usize,
    pub removed: String,
    pub inserted: String,
}

fn initial_transclusion_slot(id: u64, target: &str) -> TransclusionSlot {
    let state = if target.trim().is_empty() {
        TransclusionSlotState::Status(TransclusionStatus::Unconfigured)
    } else {
        TransclusionSlotState::Pending
    };
    TransclusionSlot {
        id,
        target: target.to_owned(),
        state,
        dirty_from_parent: false,
    }
}

/// Concrete block snapshot stored inside [`BlockUndoOp::SpliceBlocks`] so undo and redo
/// restore exact durable `BlockId`s alongside their `BlockData` and `BlockAnnotations`.
#[derive(Debug, Clone)]
pub(super) struct RecordedBlock {
    pub id: u64,
    pub data: BlockData,
    pub annotations: BlockAnnotations,
    pub transclusion_id: Option<u64>,
    pub transclusion_slot: Option<TransclusionSlot>,
}

/// Pending undo or redo entry on a parent document that delegates execution to a transcluded
/// target document while keeping the parent's chronological undo timeline unified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransclusionUndoStep {
    pub tid: u64,
    pub target: String,
    /// `true` when the owning target document must execute `undo()`;
    /// `false` when it must execute `redo()`.
    pub run_target_undo: bool,
}

/// One reversible operation recorded on the append-only lossless Emacs undo log.
#[derive(Debug, Clone)]
pub(super) enum BlockUndoOp {
    EditText {
        block_idx: usize,
        byte_start: usize,
        removed: String,
        inserted: String,
    },
    EditTextBatch(Vec<TextEditUndo>),
    ReplaceBlockData {
        block_idx: usize,
        old_data: BlockData,
    },
    ReplaceBlockAndAnnotations {
        block_idx: usize,
        block_id: u64,
        old_data: BlockData,
        old_annotations: BlockAnnotations,
    },
    SpliceBlocks {
        start: usize,
        removed: Vec<RecordedBlock>,
        inserted: Vec<RecordedBlock>,
    },
    UpdateBlockAnnotations {
        block_id: u64,
        before: BlockAnnotations,
    },
    MoveBlock {
        from: usize,
        to: usize,
    },
    MoveBlockRange {
        from_start: usize,
        to_start: usize,
        len: usize,
    },
    PermuteSpan {
        start: usize,
        from_offsets: Vec<usize>,
    },
    TransclusionDelegate {
        tid: u64,
        target: String,
        is_forward: bool,
    },
    Compound(Vec<BlockUndoOp>),
}

#[derive(Debug, Clone)]
pub(super) struct UndoRecord {
    pub op: BlockUndoOp,
    pub cursor_before: DocPos,
    pub cursor_after: DocPos,
}

/// Explicit specification for one block emitted by [`DocumentBuffer::splice_blocks_with_undo`].
///
/// Every caller must explicitly choose whether an emitted block preserves an existing durable
/// `BlockId` (and its annotations) or allocates a brand-new `BlockId`.
pub(super) struct SpliceEntry {
    reuse_id: Option<u64>,
    pub(super) data: BlockData,
    annotations_override: Option<BlockAnnotations>,
}

impl SpliceEntry {
    /// Preserves an existing block's durable `BlockId` and keeps its stored annotations untouched.
    pub(super) fn preserve(id: u64, data: BlockData) -> Self {
        Self {
            reuse_id: Some(id),
            data,
            annotations_override: None,
        }
    }

    /// Preserves an existing block's durable `BlockId` while setting its annotations (for example,
    /// when merging two blocks).
    pub(super) fn preserve_with_annotations(
        id: u64,
        data: BlockData,
        annotations: BlockAnnotations,
    ) -> Self {
        Self {
            reuse_id: Some(id),
            data,
            annotations_override: Some(annotations),
        }
    }

    /// Inserts a genuinely new unannotated block with a fresh `BlockId`.
    pub(super) fn fresh(data: BlockData) -> Self {
        Self {
            reuse_id: None,
            data,
            annotations_override: Some(BlockAnnotations::default()),
        }
    }

    /// Inserts a genuinely new block with loaded or pasted annotations and a fresh `BlockId`.
    pub(super) fn fresh_annotated(data: BlockData, annotations: BlockAnnotations) -> Self {
        Self {
            reuse_id: None,
            data,
            annotations_override: Some(annotations),
        }
    }
}

pub(super) struct SpliceBlocksOp {
    pub start: usize,
    pub remove_count: usize,
    pub inserted: Vec<SpliceEntry>,
    pub cursor_before: DocPos,
    pub cursor_after: DocPos,
}

impl DocumentBuffer {
    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    pub fn undo_log_len(&self) -> usize {
        self.undo_log.len()
    }

    /// Number of remaining undo steps available before `undo()` returns `None`.
    pub fn undo_depth(&self) -> usize {
        self.undo_cursor.unwrap_or(self.undo_log.len())
    }

    /// Number of redo steps currently available in the active undo chain.
    pub fn redo_depth(&self) -> usize {
        self.redo_indices.len()
    }

    /// Appends a delegated undo entry onto this parent document's chronological undo log after an
    /// inline edit succeeded on transclusion `tid`'s owning target document.
    pub fn record_transclusion_edit_undo(
        &mut self,
        tid: u64,
        target: String,
        cursor_before: DocPos,
        cursor_after: DocPos,
    ) {
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::TransclusionDelegate {
                tid,
                target,
                is_forward: true,
            },
            cursor_before: self.clamp_pos(cursor_before),
            cursor_after: self.clamp_pos(cursor_after),
        });
    }

    /// Returns the delegated target step if the next `undo()` on this document reverses an edit
    /// made through a transclusion.
    pub fn peek_next_undo_transclusion(&self) -> Option<TransclusionUndoStep> {
        if self.undo_log.is_empty() {
            return None;
        }
        let idx = match self.undo_cursor {
            Some(0) => return None,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        match &self.undo_log[idx].op {
            BlockUndoOp::TransclusionDelegate {
                tid,
                target,
                is_forward,
            } => Some(TransclusionUndoStep {
                tid: *tid,
                target: target.clone(),
                run_target_undo: *is_forward,
            }),
            _ => None,
        }
    }

    /// Returns the delegated target step if the next `redo()` on this document reapplies an edit
    /// made through a transclusion.
    pub fn peek_next_redo_transclusion(&self) -> Option<TransclusionUndoStep> {
        let inv_idx = *self.redo_indices.last()?;
        match &self.undo_log.get(inv_idx)?.op {
            BlockUndoOp::TransclusionDelegate {
                tid,
                target,
                is_forward,
            } => Some(TransclusionUndoStep {
                tid: *tid,
                target: target.clone(),
                run_target_undo: *is_forward,
            }),
            _ => None,
        }
    }

    /// Lossless Emacs undo: applies the inverse of `undo_log[idx]` and appends that inverse
    /// to `undo_log` so branching history is never destroyed.
    pub fn undo(&mut self) -> Option<EditOutcome> {
        if self.undo_log.is_empty() {
            return None;
        }
        let idx = match self.undo_cursor {
            Some(0) => return None,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        let rec = self.undo_log[idx].clone();
        self.undo_cursor = Some(idx);

        let (inv_op, dirty) = self.apply_inverse(&rec.op);
        let new_cursor = self.clamp_pos(rec.cursor_before);
        self.undo_log.push(UndoRecord {
            op: inv_op,
            cursor_before: rec.cursor_after,
            cursor_after: new_cursor,
        });
        let inv_idx = self.undo_log.len() - 1;
        self.redo_indices.push(inv_idx);

        Some(EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor,
        })
    }

    /// Explicit CUA redo reversing the most recent undo in the active undo chain.
    pub fn redo(&mut self) -> Option<EditOutcome> {
        let inv_idx = self.redo_indices.pop()?;
        let rec = self.undo_log.get(inv_idx)?.clone();
        let (re_op, dirty) = self.apply_inverse(&rec.op);
        let new_cursor = self.clamp_pos(rec.cursor_before);
        self.undo_log.push(UndoRecord {
            op: re_op,
            cursor_before: rec.cursor_after,
            cursor_after: new_cursor,
        });
        if let Some(ref mut c) = self.undo_cursor {
            *c = (*c + 1).min(self.undo_log.len());
        }
        Some(EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor,
        })
    }

    /// Applies non-overlapping intra-block `replacements` and optionally upserts the singleton
    /// `DocumentMetadata` block (updating it in place or inserting it at block `0`) in ONE
    /// single atomic undoable edit.
    pub fn apply_text_replacements_and_upsert_metadata(
        &mut self,
        replacements: &[(usize, Range<usize>, String)],
        next_meta: Option<super::metadata::DocumentMetadata>,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let cursor_before = self.clamp_pos(cursor_before);
        let meta_changed = match (&next_meta, self.document_metadata()) {
            (Some(next), Some(cur)) => cur != next,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if replacements.is_empty() && !meta_changed {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: cursor_before,
            };
        }
        self.undo_cursor = None;
        self.redo_indices.clear();

        let mut compound_ops: Vec<BlockUndoOp> = Vec::new();
        let mut min_b = usize::MAX;
        let mut max_b = 0usize;
        let mut cursor_after = cursor_before;

        if !replacements.is_empty() {
            let mut undo_edits = Vec::with_capacity(replacements.len());
            let mut latex_before: std::collections::BTreeMap<usize, BlockData> =
                std::collections::BTreeMap::new();
            let mut structured_before: std::collections::BTreeMap<usize, BlockData> =
                std::collections::BTreeMap::new();
            for (block_idx, range, replacement) in replacements {
                let b = *block_idx;
                if b >= self.block_count() {
                    continue;
                }
                if matches!(self.block(b).data, BlockData::DocumentMetadata(_)) {
                    continue;
                }
                let len = self.block_text_len(b);
                if range.start > range.end || range.end > len {
                    continue;
                }
                let floored = self.clamp_and_floor_block_range(b, range.clone());
                let is_structured = matches!(
                    self.block(b).data,
                    BlockData::Table { .. } | BlockData::Image { .. } | BlockData::Video { .. }
                );
                if is_structured {
                    structured_before
                        .entry(b)
                        .or_insert_with(|| self.block(b).data.clone());
                } else if matches!(self.block(b).data, BlockData::Latex { .. }) {
                    latex_before
                        .entry(b)
                        .or_insert_with(|| self.block(b).data.clone());
                }
                let clean = if self.block(b).data.allows_internal_newlines() {
                    super::md_escape::normalize_crlf_to_lf(replacement)
                } else {
                    super::md_escape::collapse_line_breaks_to_space(replacement)
                };
                let removed = self.apply_edit_text(b, floored.clone(), &clean);
                min_b = min_b.min(b);
                max_b = max_b.max(b + 1);
                cursor_after = DocPos::new(b, floored.start + clean.len());
                if !is_structured {
                    undo_edits.push(TextEditUndo {
                        block_idx: b,
                        byte_start: floored.start,
                        removed,
                        inserted: clean.into_owned(),
                    });
                }
            }
            let latex_ops =
                self.canonicalize_batch_latex_blocks(latex_before, &mut undo_edits, &mut cursor_after);
            if !undo_edits.is_empty() {
                compound_ops.push(BlockUndoOp::EditTextBatch(undo_edits));
            }
            for (block_idx, old_data) in structured_before {
                compound_ops.push(BlockUndoOp::ReplaceBlockData {
                    block_idx,
                    old_data,
                });
            }
            compound_ops.extend(latex_ops);
        }

        if meta_changed && let Some(meta) = next_meta {
            if let Some(meta_idx) = self.metadata_block_index() {
                let (target_idx, old_data, dirty) = self.apply_replace_block_data(
                    meta_idx,
                    BlockData::DocumentMetadata(Box::new(meta)),
                );
                min_b = min_b.min(dirty.start);
                max_b = max_b.max(dirty.end);
                compound_ops.push(BlockUndoOp::ReplaceBlockData {
                    block_idx: target_idx,
                    old_data,
                });
            } else {
                let id = self.next_id;
                self.next_id += 1;
                let inserted = vec![RecordedBlock {
                    id,
                    data: BlockData::DocumentMetadata(Box::new(meta)),
                    annotations: BlockAnnotations::default(),
                    transclusion_id: None,
                    transclusion_slot: None,
                }];
                let dirty = self.apply_recorded_splice(0, 0, &inserted);
                min_b = min_b.min(dirty.start);
                max_b = max_b.max(dirty.end);
                cursor_after = DocPos::new(cursor_after.block + 1, cursor_after.offset);
                compound_ops.push(BlockUndoOp::SpliceBlocks {
                    start: 0,
                    removed: Vec::new(),
                    inserted,
                });
            }
        }

        if compound_ops.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: cursor_before,
            };
        }

        let op = if compound_ops.len() == 1 {
            compound_ops.pop().unwrap()
        } else {
            BlockUndoOp::Compound(compound_ops)
        };
        let clamped_after = self.clamp_pos(cursor_after);
        self.undo_log.push(UndoRecord {
            op,
            cursor_before,
            cursor_after: clamped_after,
        });
        let dirty_blocks = if min_b < max_b { min_b..max_b } else { 0..0 };
        EditOutcome {
            version: self.version,
            dirty_blocks,
            new_cursor: clamped_after,
        }
    }

    /// Re-canonicalizes any `BlockData::Latex` block whose batch edits created a bare `$$` line,
    /// replacing its per-slice text undo records with a single `ReplaceBlockData` snapshot so undo
    /// and redo both preserve `DocumentBuffer::check_invariants()`.
    fn canonicalize_batch_latex_blocks(
        &mut self,
        latex_before: std::collections::BTreeMap<usize, BlockData>,
        undo_edits: &mut Vec<TextEditUndo>,
        cursor_after: &mut DocPos,
    ) -> Vec<BlockUndoOp> {
        let mut ops = Vec::new();
        for (block_idx, old_data) in latex_before {
            let needs_clean = if let BlockData::Latex { tex } = &self.block(block_idx).data {
                let cow = tex.as_cow();
                super::md_escape::latex_has_bare_fence_line(&cow)
                    .then(|| super::md_escape::canonicalize_latex_tex(&cow).into_owned())
            } else {
                None
            };
            if let Some(clean_tex) = needs_clean {
                let _ = self.apply_replace_block_data(block_idx, BlockData::latex(clean_tex));
                undo_edits.retain(|edit| edit.block_idx != block_idx);
                if cursor_after.block == block_idx {
                    let max_off = self.block_text_len(block_idx);
                    cursor_after.offset = cursor_after.offset.min(max_off);
                }
                ops.push(BlockUndoOp::ReplaceBlockData {
                    block_idx,
                    old_data,
                });
            }
        }
        ops
    }

    /// Inserts genuinely new unannotated blocks at `start` (`remove_count == 0`).
    pub(super) fn insert_new_blocks_with_undo(
        &mut self,
        start: usize,
        inserted: Vec<BlockData>,
        cursor_before: DocPos,
        cursor_after: DocPos,
    ) -> EditOutcome {
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start,
            remove_count: 0,
            inserted: inserted.into_iter().map(SpliceEntry::fresh).collect(),
            cursor_before,
            cursor_after,
        })
    }

    /// Replaces `block_idx`'s payload in place while preserving its durable `BlockId` and
    /// leaving its stored `BlockAnnotations` completely untouched.
    pub(super) fn replace_block_data_with_undo(
        &mut self,
        block_idx: usize,
        new_data: BlockData,
        cursor_before: DocPos,
        cursor_after: DocPos,
    ) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();
        let (target_idx, old_data, dirty_blocks) = self.apply_replace_block_data(block_idx, new_data);
        let clamped_after = self.clamp_pos(cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::ReplaceBlockData {
                block_idx: target_idx,
                old_data,
            },
            cursor_before,
            cursor_after: clamped_after,
        });
        EditOutcome {
            version: self.version,
            dirty_blocks,
            new_cursor: clamped_after,
        }
    }

    /// Replaces both `block_idx`'s payload and its [`BlockAnnotations`] in ONE atomic undoable
    /// step while preserving its durable `BlockId`.
    pub(super) fn replace_block_and_annotations_with_undo(
        &mut self,
        block_idx: usize,
        next: AnnotatedBlock,
        cursors: (DocPos, DocPos),
    ) -> EditOutcome {
        let (cursor_before, cursor_after) = cursors;
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        next.annotations.check_invariants();
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();
        let (block_id, old_data, old_annotations) =
            self.apply_replace_block_and_annotations(block_idx, next.data, next.annotations);
        let clamped_after = self.clamp_pos(cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::ReplaceBlockAndAnnotations {
                block_idx,
                block_id,
                old_data,
                old_annotations,
            },
            cursor_before,
            cursor_after: clamped_after,
        });
        EditOutcome {
            version: self.version,
            dirty_blocks: block_idx..(block_idx + 1),
            new_cursor: clamped_after,
        }
    }

    /// Reorders existing `Arc<Block>` nodes inside `start..(start + from_offsets.len())` by
    /// permutation without cloning payloads, minting IDs, bumping generations, or touching
    /// stored annotations.
    pub(super) fn permute_span_with_undo(
        &mut self,
        start: usize,
        from_offsets: Vec<usize>,
        cursor_before: DocPos,
        cursor_after: DocPos,
    ) -> EditOutcome {
        let len = from_offsets.len();
        if len <= 1 || start + len > self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.apply_permute_span(start, &from_offsets);
        let clamped_after = self.clamp_pos(cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::PermuteSpan {
                start,
                from_offsets,
            },
            cursor_before,
            cursor_after: clamped_after,
        });
        EditOutcome {
            version: self.version,
            dirty_blocks: start..(start + len),
            new_cursor: clamped_after,
        }
    }

    fn snapshot_recorded_blocks(&self, range: Range<usize>) -> Vec<RecordedBlock> {
        self.iter_blocks(range)
            .map(|b| RecordedBlock {
                id: b.id,
                data: b.data.clone(),
                annotations: self.block_annotations_or_empty(b.id).clone(),
                transclusion_id: b.transclusion_id,
                transclusion_slot: b
                    .transclusion_id
                    .and_then(|tid| self.transclusions.get(&tid).cloned()),
            })
            .collect()
    }

    pub(super) fn splice_blocks_with_undo(&mut self, spec: SpliceBlocksOp) -> EditOutcome {
        let cursor_before = self.clamp_pos(spec.cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();

        let end = (spec.start + spec.remove_count).min(self.block_count());
        let removed = self.snapshot_recorded_blocks(spec.start..end);

        let inserted: Vec<RecordedBlock> = spec
            .inserted
            .into_iter()
            .map(|entry| {
                let (id, annotations, existing_tid) = match entry.reuse_id {
                    Some(existing_id) => {
                        let ann = entry.annotations_override.unwrap_or_else(|| {
                            self.block_annotations_or_empty(existing_id).clone()
                        });
                        let prev_tid = removed
                            .iter()
                            .find(|r| r.id == existing_id)
                            .and_then(|r| r.transclusion_id);
                        (existing_id, ann, prev_tid)
                    }
                    None => {
                        let id = self.next_id;
                        self.next_id += 1;
                        (id, entry.annotations_override.unwrap_or_default(), None)
                    }
                };
                let mut data = entry.data;
                data.canonicalize();
                let (transclusion_id, transclusion_slot) =
                    if let BlockData::Transclusion { ref target } = data {
                        let tid = existing_tid.unwrap_or(id);
                        (Some(tid), Some(initial_transclusion_slot(tid, target)))
                    } else if let Some(tid) = existing_tid {
                        (Some(tid), self.transclusions.get(&tid).cloned())
                    } else {
                        (None, None)
                    };
                RecordedBlock {
                    id,
                    data,
                    annotations,
                    transclusion_id,
                    transclusion_slot,
                }
            })
            .collect();

        let dirty = self.apply_recorded_splice(spec.start, removed.len(), &inserted);
        let clamped_after = self.clamp_pos(spec.cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::SpliceBlocks {
                start: spec.start,
                removed,
                inserted,
            },
            cursor_before,
            cursor_after: clamped_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor: clamped_after,
        }
    }

    fn collapse_transclusion_span_tail(&mut self, span: &Range<usize>) {
        if span.len() <= 1 {
            return;
        }
        let tail_ids: Vec<u64> = self
            .iter_blocks((span.start + 1)..span.end)
            .map(|b| b.id)
            .collect();
        for block_id in tail_ids {
            self.pending_content_changes
                .push(BlockContentChange::BlockRemoved { block_id });
        }
        self.tree.splice((span.start + 1)..span.end, Vec::new());
        self.rebase_undo_log_for_derived_splice(span.start, span.len(), 1);
    }

    fn apply_replace_block_data(
        &mut self,
        block_idx: usize,
        mut new_data: BlockData,
    ) -> (usize, BlockData, Range<usize>) {
        new_data.canonicalize();
        let word_count = new_data.count_words();
        let est = new_data.estimate_height_px();
        let next_gen = alloc_block_generation();
        let new_trans_target = match &new_data {
            BlockData::Transclusion { target } => Some(target.clone()),
            _ => None,
        };
        let existing_trans = self.transclusion_span_at(block_idx);
        let (target_idx, old_span_len, prev_slot_target, old_tid) =
            if let Some((tid, span)) = existing_trans {
                let prev_target = self.transclusions.get(&tid).map(|s| s.target.clone());
                self.collapse_transclusion_span_tail(&span);
                (span.start, span.len(), prev_target, Some(tid))
            } else {
                (block_idx, 1, None, None)
            };
        let cur_id = self.block(target_idx).id;
        let slot_omitted = self
            .block_annotations_or_empty(cur_id)
            .flags()
            .contains(BlockFlags::OMITTED);
        let (block_id, changed, old_data) = self
            .tree
            .update_at(target_idx, |b| {
                let id = b.id;
                let changed = b.data != new_data;
                let prev = std::mem::replace(&mut b.data, new_data);
                b.word_count = word_count;
                b.height_state = HeightState::Estimated(est);
                b.generation = next_gen;
                if new_trans_target.is_some() {
                    b.transclusion_id = Some(id);
                    b.omitted = slot_omitted;
                } else if old_tid.is_some() {
                    b.transclusion_id = None;
                    b.omitted = slot_omitted;
                }
                (id, changed, prev)
            })
            .expect("block index in bounds");
        if let Some(target) = new_trans_target {
            let state = if target.trim().is_empty() {
                TransclusionSlotState::Status(TransclusionStatus::Unconfigured)
            } else {
                TransclusionSlotState::Pending
            };
            Arc::make_mut(&mut self.transclusions).insert(
                block_id,
                TransclusionSlot {
                    id: block_id,
                    target,
                    state,
                    dirty_from_parent: false,
                },
            );
        } else if let Some(tid) = old_tid {
            Arc::make_mut(&mut self.transclusions).remove(&tid);
        }
        if changed || old_span_len > 1 {
            self.pending_content_changes
                .push(BlockContentChange::BlockRemoved { block_id });
        }
        self.record_mutation(target_idx, old_span_len, 1);
        let logical_old = prev_slot_target
            .map(BlockData::transclusion)
            .unwrap_or(old_data);
        (target_idx, logical_old, target_idx..(target_idx + 1))
    }

    fn apply_replace_block_and_annotations(
        &mut self,
        block_idx: usize,
        mut new_data: BlockData,
        new_annotations: BlockAnnotations,
    ) -> (u64, BlockData, BlockAnnotations) {
        new_data.canonicalize();
        let block_id = self.block(block_idx).id;
        let old_annotations = self.block_annotations_or_empty(block_id).clone();
        let now_omitted = new_annotations.flags().contains(BlockFlags::OMITTED);
        self.set_stored_annotations(block_id, new_annotations);
        let word_count = new_data.count_words();
        let est = new_data.estimate_height_px();
        let next_gen = alloc_block_generation();
        let (changed, old_data) = self
            .tree
            .update_at(block_idx, |b| {
                let changed = b.data != new_data;
                let prev = std::mem::replace(&mut b.data, new_data);
                b.word_count = word_count;
                b.height_state = HeightState::Estimated(est);
                b.generation = next_gen;
                b.omitted = now_omitted;
                (changed, prev)
            })
            .expect("block index in bounds");
        if changed {
            self.pending_content_changes
                .push(BlockContentChange::BlockRemoved { block_id });
        }
        self.record_mutation(block_idx, 1, 1);
        (block_id, old_data, old_annotations)
    }

    fn apply_permute_span(&mut self, start: usize, from_offsets: &[usize]) {
        let len = from_offsets.len();
        debug_assert!(start + len <= self.tree.len());
        let orig: Vec<Arc<Block>> = (start..start + len)
            .map(|i| self.tree.get_arc(i).expect("span index in bounds"))
            .collect();
        let reordered: Vec<Arc<Block>> = from_offsets
            .iter()
            .map(|&src| Arc::clone(&orig[src]))
            .collect();
        self.tree.splice(start..start + len, reordered);
        self.record_mutation(start, len, len);
    }

    pub(super) fn apply_recorded_splice(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: &[RecordedBlock],
    ) -> Range<usize> {
        let old_total = self.block_count();
        let end = (start + remove_count).min(old_total);
        let actual_old_len = end - start;
        let removed_tids: HashSet<u64> = self
            .iter_blocks(start..end)
            .filter_map(|b| b.transclusion_id)
            .collect();
        let removed_ids = self.record_splice_removals(start..end, inserted);
        if !removed_ids.is_empty()
            && !self.annotations.is_empty()
            && removed_ids.iter().any(|id| self.annotations.contains_key(id))
        {
            let map = Arc::make_mut(&mut self.annotations);
            for id in &removed_ids {
                map.remove(id);
            }
        }

        let mut inserted_tids: HashSet<u64> = HashSet::new();
        let mut new_nodes = Vec::with_capacity(inserted.len());
        for entry in inserted {
            let mut data = entry.data.clone();
            data.canonicalize();
            let word_count = data.count_words();
            let est = data.estimate_height_px();
            self.next_id = self.next_id.max(entry.id + 1);
            let generation = alloc_block_generation();
            let omitted = entry.annotations.flags().contains(BlockFlags::OMITTED);
            if !entry.annotations.is_empty() {
                Arc::make_mut(&mut self.annotations)
                    .insert(entry.id, entry.annotations.clone());
            }
            let transclusion_id = if let Some(tid) = entry.transclusion_id {
                inserted_tids.insert(tid);
                if let Some(ref slot) = entry.transclusion_slot {
                    Arc::make_mut(&mut self.transclusions).insert(tid, slot.clone());
                } else if let BlockData::Transclusion { ref target } = data {
                    Arc::make_mut(&mut self.transclusions)
                        .insert(tid, initial_transclusion_slot(tid, target));
                }
                Some(tid)
            } else if let BlockData::Transclusion { ref target } = data {
                let tid = entry.id;
                inserted_tids.insert(tid);
                Arc::make_mut(&mut self.transclusions)
                    .insert(tid, initial_transclusion_slot(tid, target));
                Some(tid)
            } else {
                None
            };
            new_nodes.push(Arc::new(Block {
                id: entry.id,
                data,
                word_count,
                height_state: HeightState::Estimated(est),
                generation,
                omitted,
                transclusion_id,
            }));
        }

        self.tree.splice(start..end, new_nodes);

        if !removed_tids.is_empty() {
            for tid in removed_tids {
                if !inserted_tids.contains(&tid) {
                    Arc::make_mut(&mut self.transclusions).remove(&tid);
                }
            }
        }

        if self.tree.is_empty() {
            let data = BlockData::Text {
                text: BlockText::new(),
            };
            let est = data.estimate_height_px();
            let id = self.next_id;
            self.next_id += 1;
            let generation = alloc_block_generation();
            self.tree.insert(
                0,
                Arc::new(Block {
                    id,
                    data,
                    word_count: 0,
                    height_state: HeightState::Estimated(est),
                    generation,
                    omitted: false,
                    transclusion_id: None,
                }),
            );
        }

        let new_total = self.tree.len();
        let actual_new_len =
            (new_total as isize - old_total as isize + actual_old_len as isize).max(0) as usize;
        self.record_mutation(start, actual_old_len, actual_new_len);
        start..(start + actual_new_len.max(1)).min(new_total)
    }

    fn record_splice_removals(
        &mut self,
        range: Range<usize>,
        inserted: &[RecordedBlock],
    ) -> Vec<u64> {
        let mut removed_ids = Vec::with_capacity(range.len());
        let inserted_index: Option<std::collections::HashMap<u64, &BlockData>> =
            (inserted.len() > 8).then(|| inserted.iter().map(|e| (e.id, &e.data)).collect());
        for idx in range {
            let Some(removed_block) = self.tree.get(idx) else {
                continue;
            };
            removed_ids.push(removed_block.id);
            let preserved_unchanged = match &inserted_index {
                Some(map) => map
                    .get(&removed_block.id)
                    .is_some_and(|data| **data == removed_block.data),
                None => inserted
                    .iter()
                    .any(|e| e.id == removed_block.id && e.data == removed_block.data),
            };
            if !preserved_unchanged {
                self.pending_content_changes
                    .push(BlockContentChange::BlockRemoved {
                        block_id: removed_block.id,
                    });
            }
        }
        removed_ids
    }

    fn compute_recorded_splice_remove_end(
        &self,
        start: usize,
        inserted: &[RecordedBlock],
    ) -> usize {
        let total = self.block_count();
        let mut cur = start.min(total);
        let mut seen_tids: HashSet<u64> = HashSet::new();
        for rec in inserted {
            let Some(tid) = rec.transclusion_id else {
                cur = (cur + 1).min(total);
                continue;
            };
            if !seen_tids.insert(tid) {
                continue;
            }
            cur = self
                .transclusion_span(tid)
                .map_or((cur + 1).min(total), |span| cur.max(span.end));
        }
        if cur > start
            && cur < total
            && let Some(prev_tid) = self.block(cur - 1).transclusion_id
            && self.block(cur).transclusion_id == Some(prev_tid)
            && let Some(span) = self.transclusion_span(prev_tid)
        {
            cur = cur.max(span.end);
        }
        cur.min(total)
    }

    fn apply_inverse_edit_text_batch(&mut self, edits: &[TextEditUndo]) -> (BlockUndoOp, Range<usize>) {
        let mut inv = Vec::with_capacity(edits.len());
        let mut min_b = usize::MAX;
        let mut max_b = 0usize;
        for edit in edits.iter().rev() {
            let b = edit.block_idx.min(self.block_count().saturating_sub(1));
            let cur_len = self.block_text_len(b);
            let s = edit.byte_start.min(cur_len);
            let e = (s + edit.inserted.len()).min(cur_len);
            let actually_removed = self.apply_edit_text(b, s..e, &edit.removed);
            min_b = min_b.min(b);
            max_b = max_b.max(b + 1);
            inv.push(TextEditUndo {
                block_idx: b,
                byte_start: s,
                removed: actually_removed,
                inserted: edit.removed.clone(),
            });
        }
        let dirty = if min_b < max_b { min_b..max_b } else { 0..0 };
        (BlockUndoOp::EditTextBatch(inv), dirty)
    }

    fn apply_inverse(&mut self, op: &BlockUndoOp) -> (BlockUndoOp, Range<usize>) {
        match op {
            BlockUndoOp::EditText {
                block_idx,
                byte_start,
                removed,
                inserted,
            } => {
                let b = (*block_idx).min(self.block_count().saturating_sub(1));
                let cur_len = self.block_text_len(b);
                let s = (*byte_start).min(cur_len);
                let e = (s + inserted.len()).min(cur_len);
                let actually_removed = self.apply_edit_text(b, s..e, removed);
                (
                    BlockUndoOp::EditText {
                        block_idx: b,
                        byte_start: s,
                        removed: actually_removed,
                        inserted: removed.clone(),
                    },
                    b..(b + 1),
                )
            }
            BlockUndoOp::EditTextBatch(edits) => self.apply_inverse_edit_text_batch(edits),
            BlockUndoOp::ReplaceBlockData {
                block_idx,
                old_data,
            } => {
                let b = (*block_idx).min(self.block_count().saturating_sub(1));
                let (target_idx, cur, dirty) = self.apply_replace_block_data(b, old_data.clone());
                (
                    BlockUndoOp::ReplaceBlockData {
                        block_idx: target_idx,
                        old_data: cur,
                    },
                    dirty,
                )
            }
            BlockUndoOp::ReplaceBlockAndAnnotations {
                block_idx,
                block_id,
                old_data,
                old_annotations,
            } => {
                let b = self
                    .block_index_by_id(*block_id, Some(*block_idx))
                    .unwrap_or_else(|| (*block_idx).min(self.block_count().saturating_sub(1)));
                let (actual_id, cur_data, cur_annotations) = self
                    .apply_replace_block_and_annotations(
                        b,
                        old_data.clone(),
                        old_annotations.clone(),
                    );
                (
                    BlockUndoOp::ReplaceBlockAndAnnotations {
                        block_idx: b,
                        block_id: actual_id,
                        old_data: cur_data,
                        old_annotations: cur_annotations,
                    },
                    b..(b + 1),
                )
            }
            BlockUndoOp::SpliceBlocks {
                start,
                removed,
                inserted,
            } => {
                let s = (*start).min(self.block_count());
                let remove_end = self.compute_recorded_splice_remove_end(s, inserted);
                let actually_removed = self.snapshot_recorded_blocks(s..remove_end);
                let dirty = self.apply_recorded_splice(s, actually_removed.len(), removed);
                (
                    BlockUndoOp::SpliceBlocks {
                        start: s,
                        removed: actually_removed,
                        inserted: removed.clone(),
                    },
                    dirty,
                )
            }
            BlockUndoOp::UpdateBlockAnnotations { block_id, before } => {
                let cur = self.block_annotations_or_empty(*block_id).clone();
                let dirty = if let Some(b_idx) = self.block_index_by_id(*block_id, None) {
                    let prev_omitted = cur.flags().contains(BlockFlags::OMITTED);
                    let next_omitted = before.flags().contains(BlockFlags::OMITTED);
                    let is_materialized_child = self.block(b_idx).transclusion_id.is_some()
                        && !matches!(self.block(b_idx).data, BlockData::Transclusion { .. });
                    self.set_stored_annotations(*block_id, before.clone());
                    if prev_omitted != next_omitted && !is_materialized_child {
                        self.sync_block_omitted_mirror(b_idx, next_omitted);
                    }
                    self.record_mutation(b_idx, 1, 1);
                    b_idx..(b_idx + 1)
                } else {
                    0..0
                };
                (
                    BlockUndoOp::UpdateBlockAnnotations {
                        block_id: *block_id,
                        before: cur,
                    },
                    dirty,
                )
            }
            BlockUndoOp::MoveBlock { .. }
            | BlockUndoOp::MoveBlockRange { .. }
            | BlockUndoOp::PermuteSpan { .. } => self.apply_inverse_reorder(op),
            BlockUndoOp::TransclusionDelegate {
                tid,
                target,
                is_forward,
            } => (
                BlockUndoOp::TransclusionDelegate {
                    tid: *tid,
                    target: target.clone(),
                    is_forward: !*is_forward,
                },
                0..0,
            ),
            BlockUndoOp::Compound(ops) => {
                let mut inv_ops = Vec::with_capacity(ops.len());
                let mut min_d = usize::MAX;
                let mut max_d = 0usize;
                for sub in ops.iter().rev() {
                    let (inv, dirty) = self.apply_inverse(sub);
                    inv_ops.push(inv);
                    if !dirty.is_empty() {
                        min_d = min_d.min(dirty.start);
                        max_d = max_d.max(dirty.end);
                    }
                }
                let dirty = if min_d < max_d { min_d..max_d } else { 0..0 };
                (BlockUndoOp::Compound(inv_ops), dirty)
            }
        }
    }

    fn apply_inverse_reorder(&mut self, op: &BlockUndoOp) -> (BlockUndoOp, Range<usize>) {
        match op {
            BlockUndoOp::MoveBlock { from, to } => {
                let len = self.block_count();
                let cur_from = (*to).min(len.saturating_sub(1));
                if let Some((_, span)) = self.transclusion_span_at(cur_from)
                    && span.len() > 1
                {
                    let span_len = span.len();
                    let max_start = len.saturating_sub(span_len);
                    let cur_to = self
                        .clamp_gap_outside_transclusions((*from).min(max_start))
                        .min(max_start);
                    let lo = span.start.min(cur_to);
                    let hi = (span.start.max(cur_to) + span_len).min(len);
                    self.tree.move_block_range(span.start, span_len, cur_to);
                    self.record_mutation(lo, hi - lo, hi - lo);
                    return (
                        BlockUndoOp::MoveBlockRange {
                            from_start: span.start,
                            to_start: cur_to,
                            len: span_len,
                        },
                        lo..hi,
                    );
                }
                let mut cur_to = (*from).min(len.saturating_sub(1));
                if let Some((_, span)) = self.transclusion_span_at(cur_to)
                    && cur_to > span.start
                {
                    cur_to = if cur_from < span.start {
                        span.end.saturating_sub(1).min(len.saturating_sub(1))
                    } else {
                        span.start
                    };
                }
                let lo = cur_from.min(cur_to);
                let hi = (cur_from.max(cur_to) + 1).min(len);
                self.tree.move_block(cur_from, cur_to);
                self.record_mutation(lo, hi - lo, hi - lo);
                (
                    BlockUndoOp::MoveBlock {
                        from: cur_from,
                        to: cur_to,
                    },
                    lo..hi,
                )
            }
            BlockUndoOp::MoveBlockRange {
                from_start,
                to_start,
                len,
            } => {
                let count = self.block_count();
                let span = (*len).min(count);
                let max_start = count.saturating_sub(span);
                let cur_from = (*to_start).min(max_start);
                let cur_to = (*from_start).min(max_start);
                let lo = cur_from.min(cur_to);
                let hi = (cur_from.max(cur_to) + span).min(count);
                self.tree.move_block_range(cur_from, span, cur_to);
                self.record_mutation(lo, hi - lo, hi - lo);
                (
                    BlockUndoOp::MoveBlockRange {
                        from_start: cur_from,
                        to_start: cur_to,
                        len: span,
                    },
                    lo..hi,
                )
            }
            BlockUndoOp::PermuteSpan {
                start,
                from_offsets,
            } => {
                let len = from_offsets.len();
                let s = (*start).min(self.block_count().saturating_sub(len));
                let mut inv = vec![0usize; len];
                for (dst, &src) in from_offsets.iter().enumerate() {
                    if src < len {
                        inv[src] = dst;
                    }
                }
                if s + len <= self.block_count() && len > 1 {
                    self.apply_permute_span(s, &inv);
                }
                (
                    BlockUndoOp::PermuteSpan {
                        start: s,
                        from_offsets: inv,
                    },
                    s..(s + len).min(self.block_count()),
                )
            }
            _ => unreachable!("apply_inverse_reorder called on non-reorder op"),
        }
    }

    /// Shifts recorded block indices across `self.undo_log` when an undo-invisible derived splice
    /// (such as managed bibliography reconciliation) changes block count at `start`.
    pub(super) fn rebase_undo_log_for_derived_splice(
        &mut self,
        start: usize,
        old_len: usize,
        new_len: usize,
    ) {
        if old_len == new_len {
            return;
        }
        for rec in &mut self.undo_log {
            rec.cursor_before.block =
                rebase_block_index(rec.cursor_before.block, start, old_len, new_len);
            rec.cursor_after.block =
                rebase_block_index(rec.cursor_after.block, start, old_len, new_len);
            rebase_undo_op(&mut rec.op, start, old_len, new_len);
        }
    }
}

fn rebase_block_index(idx: usize, start: usize, old_len: usize, new_len: usize) -> usize {
    if idx < start {
        return idx;
    }
    let old_end = start.saturating_add(old_len);
    if idx >= old_end {
        let shift = new_len as isize - old_len as isize;
        (idx as isize + shift).max(0) as usize
    } else {
        start + (idx - start).min(new_len)
    }
}

fn rebase_undo_op(op: &mut BlockUndoOp, start: usize, old_len: usize, new_len: usize) {
    match op {
        BlockUndoOp::EditText { block_idx, .. }
        | BlockUndoOp::ReplaceBlockData { block_idx, .. }
        | BlockUndoOp::ReplaceBlockAndAnnotations { block_idx, .. } => {
            *block_idx = rebase_block_index(*block_idx, start, old_len, new_len);
        }
        BlockUndoOp::EditTextBatch(edits) => {
            for edit in edits {
                edit.block_idx = rebase_block_index(edit.block_idx, start, old_len, new_len);
            }
        }
        BlockUndoOp::SpliceBlocks { start: op_start, .. } => {
            *op_start = rebase_block_index(*op_start, start, old_len, new_len);
        }
        BlockUndoOp::PermuteSpan {
            start: op_start,
            from_offsets,
        } => {
            if rebase_permute_span_in_place(*op_start, from_offsets, start, old_len, new_len) {
                return;
            }
            *op_start = rebase_block_index(*op_start, start, old_len, new_len);
        }
        BlockUndoOp::MoveBlock { from, to } => {
            *from = rebase_block_index(*from, start, old_len, new_len);
            *to = rebase_block_index(*to, start, old_len, new_len);
        }
        BlockUndoOp::MoveBlockRange {
            from_start,
            to_start,
            len,
        } => {
            let inside_dest = start >= *to_start && start + old_len <= *to_start + *len;
            *from_start = rebase_block_index(*from_start, start, old_len, new_len);
            *to_start = rebase_block_index(*to_start, start, old_len, new_len);
            if inside_dest {
                let shift = new_len as isize - old_len as isize;
                *len = (*len as isize + shift).max(1) as usize;
            }
        }
        BlockUndoOp::UpdateBlockAnnotations { .. }
        | BlockUndoOp::TransclusionDelegate { .. } => {}
        BlockUndoOp::Compound(ops) => {
            for sub in ops {
                rebase_undo_op(sub, start, old_len, new_len);
            }
        }
    }
}

fn rebase_permute_span_in_place(
    op_start: usize,
    from_offsets: &mut Vec<usize>,
    splice_start: usize,
    old_len: usize,
    new_len: usize,
) -> bool {
    if old_len == 0 || splice_start < op_start || splice_start + old_len > op_start + from_offsets.len() {
        return false;
    }
    let rel = splice_start - op_start;
    let src_start = from_offsets[rel];
    let contiguous = from_offsets[rel..rel + old_len]
        .iter()
        .enumerate()
        .all(|(k, &v)| v == src_start + k);
    if !contiguous {
        return false;
    }
    let shift = new_len as isize - old_len as isize;
    for v in from_offsets.iter_mut() {
        if *v >= src_start + old_len {
            *v = (*v as isize + shift).max(0) as usize;
        }
    }
    from_offsets.splice(rel..rel + old_len, src_start..src_start + new_len);
    true
}
