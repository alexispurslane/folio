//! Two-level persistent rope document model:
//! - Outer level: `BlockSumTree`, a copy-on-write B+ SumTree of typed Notion-style `Block`s
//!   giving O(1) multithreaded snapshots and O(log B) structural edits, height queries, and
//!   unmeasured-block jumps.
//! - Inner level: `ropey::Rope` inside every text-bearing `BlockData` variant with O(log N)
//!   keystrokes and incremental 1-character-boundary word-count updates even on 1 MB blocks.
//!
//! # Invariants (`DocumentBuffer::check_invariants`)
//!
//! - `BlockSumTree` satisfies all B+ tree balance and summary invariants.
//! - `tree.len() >= 1` (an empty document always holds one empty `Text` block).
//! - Every `Block` has a distinct non-zero `id`, finite non-negative height, and exact
//!   `word_count == count_words_rope(&block.data)`.

mod block;
mod block_text;
mod edits;
mod markdown_blocks;
mod serialization;
mod text_utils;

pub use block::{Block, BlockData, BlockType, DocPos, HeightState};
pub use block_text::{BLOCK_TEXT_ROPE_THRESHOLD, BlockText};
pub use markdown_blocks::parse_markdown_to_blocks;
pub use serialization::{FOLIO_FILE_VERSION, FolioBlockRecord, FolioDocumentFile};
pub use text_utils::{
    count_words_rope, count_words_str, estimate_block_height_px, floor_char_boundary,
    next_char_boundary, prev_char_boundary, rope_floor_char_boundary, rope_next_char_boundary,
    rope_prev_char_boundary,
};

use crate::markdown::{CitationOccurrence, extract_block_citations};
use crate::sum_tree::{BlockRangeIter, BlockSumTree, BlockSummary};
use ropey::Rope;
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide monotonic block generation counter so distinct `DocumentBuffer` instances
/// never collide inside shared shaping (`SharedBlockCache`) or spellcheck (`SharedSpellCache`)
/// caches when multiple documents are open across tabs or split panes.
static NEXT_GLOBAL_BLOCK_GEN: AtomicU64 = AtomicU64::new(1);

#[inline]
pub(super) fn alloc_block_generation() -> u64 {
    NEXT_GLOBAL_BLOCK_GEN.fetch_add(1, Ordering::Relaxed)
}

/// Result returned after any mutating document operation or undo/redo step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub version: u64,
    pub dirty_blocks: Range<usize>,
    pub new_cursor: DocPos,
}

/// Forwards shared read-only `BlockSumTree` queries implemented identically by both
/// `DocumentSnapshot` and `DocumentBuffer`.
macro_rules! delegate_sum_tree_queries {
    () => {
        pub fn block_count(&self) -> usize {
            self.tree.len()
        }

        pub fn block(&self, idx: usize) -> &Block {
            self.tree.get(idx).expect("block index in bounds")
        }

        pub fn iter_blocks(&self, range: Range<usize>) -> BlockRangeIter<'_> {
            self.tree.iter_range(range)
        }

        pub fn summary(&self) -> BlockSummary {
            self.tree.summary()
        }

        /// Jumps to the next block at or after `start_idx` whose height is not yet measured in O(log B).
        pub fn next_unmeasured_from(&self, start_idx: usize) -> Option<usize> {
            self.tree.next_unmeasured_from(start_idx)
        }

        /// O(1) count of inline citation occurrences across the entire document.
        pub fn citation_count(&self) -> usize {
            self.tree.summary().citation_count
        }

        /// O(C log B) extraction of all inline citations in exact document order via SumTree pruning.
        pub fn collect_citations(&self) -> Vec<CitationOccurrence> {
            self.tree.collect_citations()
        }

        /// O(1) count of derived `BibliographyEntry` blocks currently in the document.
        pub fn bibliography_entry_count(&self) -> usize {
            self.tree.summary().bibliography_entry_count
        }

        /// O(E log B) ascending block indices of all `BibliographyEntry` blocks via SumTree pruning.
        pub fn bibliography_entry_indices(&self) -> Vec<usize> {
            self.tree.bibliography_entry_indices()
        }

        /// O(1) count of heading blocks across the entire document.
        pub fn heading_count(&self) -> usize {
            self.tree.heading_count()
        }

        /// O(log B) exclusive upper block index of the section owned by heading `heading_idx`.
        pub fn section_end_index(&self, heading_idx: usize, level: u8) -> usize {
            self.tree.section_end_index(heading_idx, level)
        }

        /// O(log B) nearest heading strictly before `block_idx`, returning `(idx, level)`.
        pub fn prev_heading_before(&self, block_idx: usize) -> Option<(usize, u8)> {
            self.tree.prev_heading_before(block_idx)
        }

        /// O(H log B) `(block_idx, block_id, level)` list for every heading via SumTree pruning.
        pub fn collect_heading_locs(&self) -> Vec<(usize, u64, u8)> {
            self.tree.collect_heading_locs()
        }

        pub fn total_height(&self) -> f64 {
            self.tree.total_height()
        }

        pub fn block_y_offset(&self, block_idx: usize) -> f64 {
            self.tree.y_offset_of(block_idx)
        }

        pub fn visible_blocks(&self, scroll_y: f64, viewport_height: f64) -> Range<usize> {
            self.tree.visible_block_range(scroll_y, viewport_height)
        }

        pub fn block_at_y(&self, y: f64) -> usize {
            self.tree.block_at_y(y)
        }
    };
}

/// O(1) lock-free immutable document snapshot backed by `BlockSumTree` (single `Arc::clone`).
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub version: u64,
    tree: BlockSumTree,
}

impl DocumentSnapshot {
    delegate_sum_tree_queries!();
}

#[derive(Debug, Clone)]
pub(super) struct TextEditUndo {
    pub block_idx: usize,
    pub byte_start: usize,
    pub removed: String,
    pub inserted: String,
}

/// One reversible operation recorded on the append-only lossless Emacs undo log.
#[derive(Debug, Clone)]
enum BlockUndoOp {
    EditText {
        block_idx: usize,
        byte_start: usize,
        removed: String,
        inserted: String,
    },
    EditTextBatch(Vec<TextEditUndo>),
    SpliceBlocks {
        start: usize,
        removed: Vec<BlockData>,
        inserted: Vec<BlockData>,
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
}

#[derive(Debug, Clone)]
struct UndoRecord {
    op: BlockUndoOp,
    cursor_before: DocPos,
    cursor_after: DocPos,
}

pub(super) struct SpliceOp {
    pub start: usize,
    pub remove_count: usize,
    pub inserted: Vec<BlockData>,
    pub cursor_before: DocPos,
    pub cursor_after: DocPos,
}

/// Authoritative two-level persistent rope document (`BlockSumTree` of `Block`s with inner
/// `ropey::Rope` text) plus lossless Emacs append-only undo log.
#[derive(Debug, Clone)]
pub struct DocumentBuffer {
    tree: BlockSumTree,
    version: u64,
    next_id: u64,
    undo_log: Vec<UndoRecord>,
    undo_cursor: Option<usize>,
    redo_indices: Vec<usize>,
}

impl DocumentBuffer {
    /// Bulk-builds a `DocumentBuffer` from typed `BlockData` items in O(B) time.
    pub fn from_blocks(raw_blocks: Vec<BlockData>) -> Self {
        let list = if raw_blocks.is_empty() {
            vec![BlockData::Text {
                text: BlockText::new(),
            }]
        } else {
            raw_blocks
        };

        let mut next_id = 1u64;
        let mut nodes = Vec::with_capacity(list.len());

        for data in list {
            let word_count = data.count_words();
            let citations = extract_block_citations(&data);
            let est = data.estimate_height_px();
            nodes.push(Arc::new(Block {
                id: next_id,
                data,
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation: alloc_block_generation(),
            }));
            next_id += 1;
        }

        Self {
            tree: BlockSumTree::from_blocks(nodes),
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
        }
    }

    /// Parses standard Markdown text into a typed two-level persistent block document.
    pub fn from_markdown(md: &str) -> Self {
        Self::from_blocks(parse_markdown_to_blocks(md))
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    delegate_sum_tree_queries!();

    pub fn total_words(&self) -> usize {
        self.tree.total_words()
    }

    pub fn non_empty_block_count(&self) -> usize {
        self.tree.non_empty_blocks()
    }

    /// Splices derived blocks (such as reconciled bibliography entries) without recording an undo
    /// step, because derived blocks stay automatically in sync with prose undo and redo.
    pub fn replace_blocks_without_undo(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: &[BlockData],
    ) {
        let _ = self.apply_splice_blocks(start, remove_count, inserted);
    }

    /// Computes the 1-based ordinal for a `NumberedItem` at `block_idx` from contiguous neighbors.
    pub fn numbered_ordinal(&self, block_idx: usize) -> usize {
        if block_idx >= self.block_count()
            || !matches!(self.block(block_idx).data, BlockData::NumberedItem { .. })
        {
            return 0;
        }
        let mut ord = 1usize;
        let mut i = block_idx;
        while i > 0 && matches!(self.block(i - 1).data, BlockData::NumberedItem { .. }) {
            ord += 1;
            i -= 1;
        }
        ord
    }

    pub fn block_rope(&self, block_idx: usize) -> Cow<'_, Rope> {
        self.block(block_idx).data.editable_rope()
    }

    pub fn block_text(&self, block_idx: usize) -> Cow<'_, str> {
        self.block(block_idx).data.editable_text()
    }

    pub fn block_text_len(&self, block_idx: usize) -> usize {
        self.block(block_idx).data.editable_len()
    }

    pub fn end_pos(&self) -> DocPos {
        let last = self.block_count().saturating_sub(1);
        DocPos::new(last, self.block_text_len(last))
    }

    pub fn clamp_pos(&self, pos: DocPos) -> DocPos {
        let b = pos.block.min(self.block_count().saturating_sub(1));
        let off = self.block(b).data.floor_char_boundary(pos.offset);
        DocPos::new(b, off)
    }

    /// Commits transient raw-edit text on `block_idx` when focus leaves a `Table` or `Image`.
    pub fn commit_transient_edit(&mut self, block_idx: usize) {
        if block_idx >= self.block_count() {
            return;
        }
        let needs_commit = matches!(
            self.block(block_idx).data,
            BlockData::Table {
                raw_edit: Some(_),
                ..
            } | BlockData::Image {
                raw_edit: Some(_),
                ..
            }
        );
        if needs_commit {
            let next_gen = alloc_block_generation();
            self.tree.update_at(block_idx, |b| {
                b.data.commit_transient_edit();
                b.word_count = b.data.count_words();
                let est = b.data.estimate_height_px();
                b.height_state = HeightState::Estimated(est);
                b.generation = next_gen;
            });
        }
    }

    /// Creates an O(1) lock-free immutable snapshot via a single root `Arc::clone`.
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            version: self.version,
            tree: self.tree.clone(),
        }
    }

    /// Applies a measured pixel height in O(log B) without copying block text bytes,
    /// even when background threads hold live `DocumentSnapshot`s.
    pub fn apply_measured_height(
        &mut self,
        block_idx: usize,
        generation: u64,
        height_px: f32,
    ) -> bool {
        if block_idx >= self.block_count() || !height_px.is_finite() || height_px < 0.0 {
            return false;
        }
        let cur = self.block(block_idx);
        if cur.generation != generation {
            return false;
        }
        if (cur.height() - height_px).abs() < 0.01 && cur.height_state.is_measured() {
            return true;
        }
        self.tree.update_at(block_idx, |b| {
            b.height_state = HeightState::Measured(height_px);
        });
        true
    }

    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    pub fn undo_log_len(&self) -> usize {
        self.undo_log.len()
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

    /// Verifies all `BlockSumTree`, block ID, height, and exact word-count invariants on demand.
    pub fn check_invariants(&self) {
        assert!(
            self.block_count() >= 1,
            "document must hold at least one block"
        );
        self.tree.check_invariants();

        let mut word_sum = 0usize;
        let mut seen_ids = HashSet::with_capacity(self.block_count());
        for (i, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            assert!(b.id != 0, "block {i} has zero id");
            assert!(seen_ids.insert(b.id), "duplicate block id {} at {i}", b.id);
            let actual_words = b.data.count_words();
            assert_eq!(
                b.word_count, actual_words,
                "word_count mismatch at block {i}: stored {}, actual {actual_words}",
                b.word_count
            );
            word_sum += actual_words;
        }
        assert_eq!(
            self.total_words(),
            word_sum,
            "root total_words {} != exact sum {word_sum}",
            self.total_words()
        );
    }

    pub(super) fn splice_with_undo(&mut self, spec: SpliceOp) -> EditOutcome {
        self.undo_cursor = None;
        self.redo_indices.clear();

        let end = (spec.start + spec.remove_count).min(self.block_count());
        let removed: Vec<BlockData> = self
            .iter_blocks(spec.start..end)
            .map(|b| b.data.clone())
            .collect();

        let dirty = self.apply_splice_blocks(spec.start, removed.len(), &spec.inserted);
        let clamped_after = self.clamp_pos(spec.cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::SpliceBlocks {
                start: spec.start,
                removed,
                inserted: spec.inserted,
            },
            cursor_before: spec.cursor_before,
            cursor_after: clamped_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor: clamped_after,
        }
    }

    pub(super) fn apply_edit_text(
        &mut self,
        block_idx: usize,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> String {
        let next_gen = alloc_block_generation();
        let removed = self
            .tree
            .update_at(block_idx, |b| {
                let (rem, delta) = b
                    .data
                    .replace_editable_range_incremental(byte_range, replacement);
                b.word_count = match delta {
                    Some(d) => (b.word_count as isize + d).max(0) as usize,
                    None => b.data.count_words(),
                };
                b.citations = extract_block_citations(&b.data);
                // Keep the previous measured height as the initial estimate while marking
                // the block stale so lower blocks never bounce down/up on a keystroke frame.
                let prev_h = b.height().max(16.0);
                b.height_state = HeightState::Estimated(prev_h);
                b.generation = next_gen;
                rem
            })
            .expect("block index in bounds");
        self.version += 1;
        removed
    }

    pub(super) fn apply_splice_blocks(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: &[BlockData],
    ) -> Range<usize> {
        let end = (start + remove_count).min(self.block_count());
        let mut new_nodes = Vec::with_capacity(inserted.len());
        for data in inserted {
            let word_count = data.count_words();
            let citations = extract_block_citations(data);
            let est = data.estimate_height_px();
            let id = self.next_id;
            self.next_id += 1;
            let generation = alloc_block_generation();
            new_nodes.push(Arc::new(Block {
                id,
                data: data.clone(),
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation,
            }));
        }

        self.tree.splice(start..end, new_nodes);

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
                    citations: Vec::new(),
                    height_state: HeightState::Estimated(est),
                    generation,
                }),
            );
        }

        self.version += 1;
        start..(start + inserted.len().max(1)).min(self.block_count())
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
            BlockUndoOp::EditTextBatch(edits) => {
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
            BlockUndoOp::SpliceBlocks {
                start,
                removed,
                inserted,
            } => {
                let s = (*start).min(self.block_count());
                let dirty = self.apply_splice_blocks(s, inserted.len(), removed);
                (
                    BlockUndoOp::SpliceBlocks {
                        start: s,
                        removed: inserted.clone(),
                        inserted: removed.clone(),
                    },
                    dirty,
                )
            }
            BlockUndoOp::MoveBlock { from, to } => {
                let len = self.block_count();
                let cur_from = (*to).min(len.saturating_sub(1));
                let cur_to = (*from).min(len.saturating_sub(1));
                self.tree.move_block(cur_from, cur_to);
                self.version += 1;
                let lo = cur_from.min(cur_to);
                let hi = (cur_from.max(cur_to) + 1).min(self.block_count());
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
                self.tree.move_block_range(cur_from, span, cur_to);
                self.version += 1;
                let lo = cur_from.min(cur_to);
                let hi = (cur_from.max(cur_to) + span).min(count);
                (
                    BlockUndoOp::MoveBlockRange {
                        from_start: cur_from,
                        to_start: cur_to,
                        len: span,
                    },
                    lo..hi,
                )
            }
        }
    }
}
