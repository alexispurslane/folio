//! Multi-block atomic editing operations for [`DocumentBuffer`]:
//! batch type conversion, metadata replacement, multi-block deletion, duplication,
//! permutation moves, and batch text replacement.

use super::block::{BlockData, BlockType, DocPos};
use super::block_text::BlockText;
use super::undo::{SpliceBlocksOp, SpliceEntry};
use super::{DocumentBuffer, EditOutcome};
use std::collections::HashSet;
use std::ops::Range;

impl DocumentBuffer {
    /// Converts all blocks in `indices` (contiguous or non-contiguous) to `target` in ONE
    /// atomic undoable operation while preserving every block's durable `BlockId` and annotations.
    pub fn convert_blocks_type(
        &mut self,
        indices: &[usize],
        target: BlockType,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let mut sorted = self.normalize_block_indices(indices);
        if self.has_metadata_block() {
            sorted.retain(|&i| i != 0);
        }
        sorted.retain(|&i| self.block(i).transclusion_id.is_none());
        if sorted.is_empty() || target == BlockType::DocumentMetadata {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let replacement: Vec<SpliceEntry> = (first..=last)
            .map(|i| {
                let b = self.block(i);
                let data = if selected.contains(&i)
                    && !matches!(b.data, BlockData::DocumentMetadata(_))
                {
                    b.data.converted_to(target)
                } else {
                    b.data.clone()
                };
                SpliceEntry::preserve(b.id, data)
            })
            .collect();
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: first,
            remove_count: last - first + 1,
            inserted: replacement,
            cursor_before: self.clamp_pos(cursor_before),
            cursor_after: DocPos::new(first, 0),
        })
    }

    /// Destructively replaces all targeted `block_indices` (single or multi-block, contiguous or
    /// non-contiguous) with a single empty `BlockData::DocumentMetadata` block locked at index `0`
    /// in ONE undoable `SpliceBlocksOp`, preserving any untouched blocks and their durable
    /// `BlockId`s and annotations.
    ///
    /// Enforces the singleton invariant: returns a no-op outcome when `self.has_metadata_block()`
    /// is already `true` or `block_indices` contains no valid block index.
    pub fn replace_blocks_with_metadata(
        &mut self,
        block_indices: &[usize],
        cursor_before: DocPos,
    ) -> EditOutcome {
        let sorted =
            self.expand_indices_for_whole_transclusions(self.normalize_block_indices(block_indices));
        if sorted.is_empty() || self.has_metadata_block() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        let mut inserted = Vec::with_capacity(last + 2);
        inserted.push(SpliceEntry::fresh(BlockData::DocumentMetadata(
            Box::default(),
        )));
        for i in 0..=last {
            if !selected.contains(&i) {
                let b = self.block(i);
                inserted.push(SpliceEntry::preserve(b.id, b.data.clone()));
            }
        }
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: 0,
            remove_count: last + 1,
            inserted,
            cursor_before: self.clamp_pos(cursor_before),
            cursor_after: DocPos::ZERO,
        })
    }

    /// Deletes all blocks in `indices` (contiguous or non-contiguous) in ONE atomic undoable step.
    pub fn delete_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let mut sorted =
            self.expand_indices_for_whole_transclusions(self.normalize_block_indices(indices));
        sorted.retain(|&i| !matches!(self.block(i).data, BlockData::BibliographyEntry { .. }));
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        if sorted.len() >= self.block_count() {
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: 0,
                remove_count: self.block_count(),
                inserted: vec![SpliceEntry::fresh(BlockData::Text {
                    text: BlockText::new(),
                })],
                cursor_before,
                cursor_after: DocPos::ZERO,
            });
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let user_end = self.managed_bibliography_tail_start();
        let leaves_no_user_blocks = user_end > 0 && (0..user_end).all(|i| selected.contains(&i));
        let mut kept: Vec<SpliceEntry> =
            Vec::with_capacity((last - first + 1) + usize::from(leaves_no_user_blocks));
        if leaves_no_user_blocks {
            kept.push(SpliceEntry::fresh(BlockData::Text {
                text: BlockText::new(),
            }));
        }
        kept.extend((first..=last).filter(|i| !selected.contains(i)).map(|i| {
            let b = self.block(i);
            SpliceEntry::preserve(b.id, b.data.clone())
        }));
        let next_count = self.block_count() - sorted.len() + usize::from(leaves_no_user_blocks);
        let next_b = if leaves_no_user_blocks {
            0
        } else {
            first.min(next_count.saturating_sub(1))
        };
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: first,
            remove_count: last - first + 1,
            inserted: kept,
            cursor_before,
            cursor_after: DocPos::new(next_b, 0),
        })
    }

    pub(super) fn managed_bibliography_tail_start(&self) -> usize {
        let mut end = self.block_count();
        while end > 0
            && matches!(
                self.block(end - 1).data,
                BlockData::BibliographyEntry { .. }
            )
        {
            end -= 1;
        }
        if end < self.block_count()
            && end > 0
            && crate::markdown::is_managed_bibliography_heading(self, end - 1)
        {
            end -= 1;
        }
        end
    }

    /// Duplicates all blocks in `indices`, inserting the copies right after the last selected
    /// block in ONE atomic undoable step.
    pub fn duplicate_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let insert_at = self.clamp_gap_outside_transclusions(sorted[sorted.len() - 1] + 1);
        let copies: Vec<BlockData> = sorted
            .iter()
            .filter_map(|&i| {
                let blk = self.block(i);
                (blk.transclusion_id.is_none()
                    && !matches!(
                        blk.data,
                        BlockData::DocumentMetadata(_) | BlockData::BibliographyEntry { .. }
                    ))
                .then(|| blk.data.clone())
            })
            .collect();
        if copies.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        self.insert_new_blocks_with_undo(
            insert_at,
            copies,
            self.clamp_pos(cursor_before),
            DocPos::new(insert_at, 0),
        )
    }

    /// Moves a group of selected blocks `indices` to gap index `target_gap` (`0..=block_count()`)
    /// preserving their relative order, durable `BlockId`s, generations, heights, and stored
    /// annotations in ONE atomic undoable step.
    pub fn move_blocks(
        &mut self,
        indices: &[usize],
        target_gap: usize,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let has_meta = self.has_metadata_block();
        let mut sorted =
            self.expand_indices_for_whole_transclusions(self.normalize_block_indices(indices));
        if has_meta {
            sorted.retain(|&i| i != 0);
        }
        let len = self.block_count();
        if sorted.is_empty() || len <= 1 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let gap =
            self.clamp_gap_outside_transclusions(target_gap.clamp(usize::from(has_meta), len));
        if sorted.len() == 1 {
            let from = sorted[0];
            if gap == from || gap == from + 1 {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: self.clamp_pos(cursor_before),
                };
            }
            let target = if gap > from + 1 { gap - 1 } else { gap };
            return self.move_block(from, target, cursor_before);
        }

        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let min_span = sorted[0].min(gap);
        let max_span_excl = (sorted[sorted.len() - 1] + 1).max(gap).min(len);
        if min_span >= max_span_excl {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }

        let mut moved_offsets = Vec::with_capacity(sorted.len());
        let mut before_gap = Vec::new();
        let mut after_gap = Vec::new();
        for i in min_span..max_span_excl {
            let rel = i - min_span;
            if selected.contains(&i) {
                moved_offsets.push(rel);
            } else if i < gap {
                before_gap.push(rel);
            } else {
                after_gap.push(rel);
            }
        }
        let new_first = min_span + before_gap.len();
        let mut from_offsets = Vec::with_capacity(max_span_excl - min_span);
        from_offsets.extend(before_gap);
        from_offsets.extend(moved_offsets);
        from_offsets.extend(after_gap);

        if from_offsets.iter().enumerate().all(|(dst, &src)| dst == src) {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }

        self.permute_span_with_undo(
            min_span,
            from_offsets,
            self.clamp_pos(cursor_before),
            DocPos::new(new_first, 0),
        )
    }

    /// Inserts `blocks` at gap `insert_at` (`0..=block_count()`) in ONE atomic undoable step
    /// while preserving every existing block's durable `BlockId`, generation, height, and
    /// annotations.
    ///
    /// Clamps `insert_at` to `usize::from(self.has_metadata_block())..=self.block_count()` and
    /// outside materialized transclusion spans via [`Self::clamp_gap_outside_transclusions`].
    /// Enforces the singleton-at-index-0 `DocumentMetadata` invariant: keeps an incoming
    /// `BlockData::DocumentMetadata` only when the document has no metadata block,
    /// `clamped_at == 0`, and it is the first kept block; all other `DocumentMetadata` blocks are
    /// stripped. Returns a no-op [`EditOutcome`] if no blocks remain.
    pub fn insert_blocks(
        &mut self,
        insert_at: usize,
        blocks: Vec<BlockData>,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let has_meta = self.has_metadata_block();
        let min_idx = usize::from(has_meta);
        let clamped_at =
            self.clamp_gap_outside_transclusions(insert_at.clamp(min_idx, self.block_count()));
        let mut filtered = Vec::with_capacity(blocks.len());
        for block in blocks {
            if matches!(block, BlockData::DocumentMetadata(_)) {
                if !has_meta && clamped_at == 0 && filtered.is_empty() {
                    filtered.push(block);
                }
                continue;
            }
            filtered.push(block);
        }
        if filtered.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        self.insert_new_blocks_with_undo(
            clamped_at,
            filtered,
            self.clamp_pos(cursor_before),
            DocPos::new(clamped_at, 0),
        )
    }

    /// Applies a batch of non-overlapping intra-block text replacements in ONE atomic undoable
    /// step. Callers must pass `(block_idx, byte_range, replacement)` tuples ordered in reverse
    /// `(block_idx, byte_range.start)` order so earlier byte offsets stay valid as edits run.
    pub fn apply_text_replacements(
        &mut self,
        replacements: &[(usize, Range<usize>, String)],
        cursor_before: DocPos,
    ) -> EditOutcome {
        self.apply_text_replacements_and_upsert_metadata(replacements, None, cursor_before)
    }

    fn normalize_block_indices(&self, indices: &[usize]) -> Vec<usize> {
        let len = self.block_count();
        let mut sorted: Vec<usize> = indices.iter().copied().filter(|&i| i < len).collect();
        sorted.sort_unstable();
        sorted.dedup();
        sorted
    }
}
