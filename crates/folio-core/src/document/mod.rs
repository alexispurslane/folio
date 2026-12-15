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
mod flags;
mod inline_format;
mod markdown_blocks;
mod md_escape;
mod metadata;
mod script;
mod script_edits;
pub(crate) mod script_md;
mod serialization;
mod smart_typography;
mod text_utils;
mod undo;
mod video_md;

use undo::{BlockUndoOp, RecordedBlock, SpliceBlocksOp, SpliceEntry, UndoRecord};

type BuiltBlockChunk = (Vec<Arc<Block>>, BTreeMap<u64, BlockAnnotations>);

pub use block::{Block, BlockData, BlockType, CalloutKind, DocPos, HeightState};
pub use block_text::{BLOCK_TEXT_ROPE_THRESHOLD, BlockText};
pub use flags::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockFlagKind, BlockFlags, CommentChainRef,
    escape_folio_comment_body, group_comment_chains, normalize_comment_author,
    unescape_folio_comment_body, write_block_annotations_markdown,
};
pub use inline_format::{ActiveInlineFormats, InlineFormatKind};
pub(crate) use md_escape::{collapse_line_breaks_to_space, split_escaped_pipe_row};
pub use markdown_blocks::{
    parse_markdown_to_annotated_blocks, parse_markdown_to_annotated_blocks_sequential,
    parse_markdown_to_blocks, parse_markdown_to_blocks_sequential,
};
pub(crate) use metadata::format_extra_yaml_entry;
pub use metadata::{
    DOCUMENT_METADATA_HEIGHT_PX, DocumentMetadata, DocumentMetadataField, EntityCategory,
    EntityEntry, parse_yaml_frontmatter, split_leading_frontmatter, write_yaml_frontmatter,
};
pub use script::{
    DualDialogueSpan, ScriptElementKind, detect_dual_dialogue_pair, is_auto_transition,
};
pub(crate) use smart_typography::in_open_code_or_math_span;
pub use smart_typography::{SmartReplacement, compute_smart_typography, in_citation_or_link_url};
pub use video_md::{format_video_markdown, is_video_path, parse_video_markdown};
pub use text_utils::{
    count_words_rope, count_words_str, estimate_block_height_px, floor_char_boundary,
    next_char_boundary, prev_char_boundary, rope_floor_char_boundary, rope_next_char_boundary,
    rope_prev_char_boundary,
};

use crate::block_eval::BlockEvalPool;
use crate::doc_hub::{EditOrigin, TreePatch, TreeWriteback, WritebackOutcome};
use crate::markdown::reconcile_bibliography;
use crate::sum_tree::{
    BlockRangeIter, BlockSumTree, BlockSummary, MeasuredHeightEntry, TreeRootPin,
};
use ropey::Rope;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide monotonic block generation counter so distinct `DocumentBuffer` instances
/// never collide inside shared shaping (`SharedBlockCache`) or spellcheck (`SharedSpellCache`)
/// caches when multiple documents are open across tabs or split panes.
static NEXT_GLOBAL_BLOCK_GEN: AtomicU64 = AtomicU64::new(1);

/// Process-wide monotonic identity for each `DocumentBuffer` so incremental workers never
/// replay deltas across distinct documents that happen to share the same `version`.
static NEXT_GLOBAL_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

/// Maximum recent version transitions retained on `DocumentBuffer` / `DocumentSnapshot`
/// for incremental worker patching before falling back to a full parallel `BlockEvalPool` sweep.
const MAX_RECENT_DELTAS: usize = 64;

#[inline]
fn alloc_buffer_id() -> u64 {
    NEXT_GLOBAL_BUFFER_ID.fetch_add(1, Ordering::Relaxed)
}

#[inline]
pub(crate) fn alloc_block_generation() -> u64 {
    NEXT_GLOBAL_BLOCK_GEN.fetch_add(1, Ordering::Relaxed)
}

#[inline]
pub(super) fn alloc_block_generation_batch(count: u64) -> u64 {
    NEXT_GLOBAL_BLOCK_GEN.fetch_add(count, Ordering::Relaxed)
}

/// One intra-block byte edit or removed-block event recorded by `DocumentBuffer` so search
/// ignore spans stay synchronized across every edit path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockContentChange {
    /// Byte range `byte_start..byte_end` in `block_id` was replaced with `inserted_len` bytes.
    TextEdit {
        block_id: u64,
        byte_start: usize,
        byte_end: usize,
        inserted_len: usize,
    },
    /// Block `block_id` was deleted or structurally replaced (split, merged, or converted).
    BlockRemoved { block_id: u64 },
}

/// One contiguous block-range transition from `from_version` to `to_version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDelta {
    pub from_version: u64,
    pub to_version: u64,
    pub start_block: usize,
    pub old_len: usize,
    pub new_len: usize,
}

/// Net minimal contiguous block splice obtained by composing one or more sequential `BlockDelta`s.
///
/// Invariants relative to the base document `D_0` and target snapshot `D_k`:
/// - Blocks `0..start_block` are unchanged in both index and `generation`.
/// - Blocks `(start_block + new_len)..D_k.len()` match `(start_block + old_len)..D_0.len()`
///   shifted by `new_len as isize - old_len as isize`.
/// - Only blocks `start_block..(start_block + new_len)` require re-evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposedBlockDelta {
    pub start_block: usize,
    pub old_len: usize,
    pub new_len: usize,
}

impl ComposedBlockDelta {
    /// Net block-count change (`new_len - old_len`) applied to all blocks at or after `old_end()`.
    #[inline]
    pub fn block_shift(self) -> isize {
        self.new_len as isize - self.old_len as isize
    }

    /// Exclusive upper index of the replaced slice in the previous document version.
    #[inline]
    pub fn old_end(self) -> usize {
        self.start_block + self.old_len
    }

    /// Exclusive upper index of the newly dirty slice in the current document snapshot.
    #[inline]
    pub fn new_end(self) -> usize {
        self.start_block + self.new_len
    }
}

/// Composes a contiguous slice of `BlockDelta`s into one minimal `ComposedBlockDelta`.
pub fn compose_block_deltas(deltas: &[BlockDelta]) -> Option<ComposedBlockDelta> {
    let first = *deltas.first()?;
    let mut lo = first.start_block;
    let mut old_len = first.old_len;
    let mut new_len = first.new_len;

    for d in &deltas[1..] {
        let start = d.start_block;
        if start < lo {
            let prefix = lo - start;
            lo = start;
            old_len += prefix;
            new_len += prefix;
        }
        let d_old_end = start + d.old_len;
        let cur_new_end = lo + new_len;
        if d_old_end > cur_new_end {
            let suffix = d_old_end - cur_new_end;
            old_len += suffix;
            new_len += suffix;
        }
        new_len = new_len - d.old_len + d.new_len;
    }

    Some(ComposedBlockDelta {
        start_block: lo,
        old_len,
        new_len,
    })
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

        /// O(1) count of derived `BibliographyEntry` blocks currently in the document.
        pub fn bibliography_entry_count(&self) -> usize {
            self.tree.summary().bibliography_entry_count
        }

        /// O(E log B) ascending block indices of all `BibliographyEntry` blocks via SumTree pruning.
        pub fn bibliography_entry_indices(&self) -> Vec<usize> {
            self.tree.bibliography_entry_indices()
        }

        /// O(1) check whether this document contains a singleton `DocumentMetadata` block.
        pub fn has_metadata_block(&self) -> bool {
            self.tree.metadata_block_count() > 0
        }

        /// O(log B) block index of the singleton `DocumentMetadata` block, if present.
        pub fn metadata_block_index(&self) -> Option<usize> {
            self.tree.metadata_block_index()
        }

        /// O(log B) read-only access to the singleton `DocumentMetadata` payload, if present.
        pub fn document_metadata(&self) -> Option<&DocumentMetadata> {
            let idx = self.metadata_block_index()?;
            match &self.block(idx).data {
                BlockData::DocumentMetadata(meta) => Some(meta),
                _ => None,
            }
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

        pub fn script_block_count(&self) -> usize {
            self.tree.script_block_count()
        }

        pub fn scene_heading_count(&self) -> usize {
            self.tree.scene_heading_count()
        }

        pub fn entity_tag_block_count(&self) -> u32 {
            self.tree.entity_tag_block_count()
        }

        /// O(1) count of `Image` and `Video` blocks across the entire document.
        pub fn media_block_count(&self) -> usize {
            self.tree.media_block_count()
        }

        pub fn omitted_height_px(&self) -> f64 {
            self.tree.omitted_height_px()
        }

        pub fn omitted_height_before(&self, block_idx: usize) -> f64 {
            self.tree.omitted_height_before(block_idx)
        }

        pub fn non_omitted_height_between(&self, start_idx: usize, end_idx: usize) -> f64 {
            self.tree.non_omitted_height_between(start_idx, end_idx)
        }

        pub fn nth_scene_heading_index(&self, n: usize) -> Option<usize> {
            self.tree.nth_scene_heading_index(n)
        }

        pub fn next_scene_heading_after(&self, block_idx: usize) -> Option<usize> {
            self.tree.next_scene_heading_after(block_idx)
        }

        pub fn prev_scene_heading_before(&self, block_idx: usize) -> Option<usize> {
            self.tree.prev_scene_heading_before(block_idx)
        }

        pub fn collect_outline_landmark_locs(&self) -> Vec<(usize, u64, u8)> {
            self.tree.collect_outline_landmark_locs()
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

        /// Returns the non-empty [`BlockAnnotations`] stored for durable `block_id`, if any.
        pub fn block_annotations(&self, block_id: u64) -> Option<&BlockAnnotations> {
            self.annotations.get(&block_id)
        }

        /// Returns the [`BlockAnnotations`] for durable `block_id`, or [`BlockAnnotations::EMPTY`].
        pub fn block_annotations_or_empty(&self, block_id: u64) -> &BlockAnnotations {
            self.annotations
                .get(&block_id)
                .unwrap_or(&BlockAnnotations::EMPTY)
        }

        /// Returns the [`BlockAnnotations`] for the block currently at `block_idx`.
        pub fn block_annotations_at(&self, block_idx: usize) -> &BlockAnnotations {
            self.tree
                .get(block_idx)
                .map_or(&BlockAnnotations::EMPTY, |b| {
                    self.block_annotations_or_empty(b.id)
                })
        }

        /// Returns the [`BlockFlags`] bitset for durable `block_id`.
        pub fn block_flags(&self, block_id: u64) -> BlockFlags {
            self.block_annotations_or_empty(block_id).flags()
        }

        /// Returns the [`BlockFlags`] bitset for the block currently at `block_idx`.
        pub fn block_flags_at(&self, block_idx: usize) -> BlockFlags {
            self.block_annotations_at(block_idx).flags()
        }

        /// Resolves durable `block_id` to its current block index, checking `hint_idx` in O(1)
        /// before scanning the tree.
        pub fn block_index_by_id(&self, block_id: u64, hint_idx: Option<usize>) -> Option<usize> {
            if let Some(hint) = hint_idx
                && self.tree.get(hint).is_some_and(|b| b.id == block_id)
            {
                return Some(hint);
            }
            self.iter_blocks(0..self.block_count())
                .position(|b| b.id == block_id)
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

        pub fn clamp_pos(&self, pos: DocPos) -> DocPos {
            let b = pos.block.min(self.block_count().saturating_sub(1));
            let off = self.block(b).data.floor_char_boundary(pos.offset);
            DocPos::new(b, off)
        }

        /// Detects whether `block_idx` belongs to a valid Dual Dialogue pair, returning both the
        /// left (`Character { dual: false }` + body) and right (`Character { dual: true }` + body)
        /// ranges. Returns `None` for unpaired `Character { dual: true }` blocks.
        pub fn dual_dialogue_pair_at(&self, block_idx: usize) -> Option<DualDialogueSpan> {
            script::detect_dual_dialogue_with(self.block_count(), |i| self.block(i), block_idx)
        }
    };
}

/// O(1) lock-free immutable document snapshot backed by `BlockSumTree` and persistent
/// `BlockId`-keyed annotations (`Arc::clone`).
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub buffer_id: u64,
    pub version: u64,
    next_id: u64,
    tree: BlockSumTree,
    annotations: Arc<BTreeMap<u64, BlockAnnotations>>,
    recent_deltas: Arc<Vec<BlockDelta>>,
}

impl DocumentSnapshot {
    delegate_sum_tree_queries!();

    /// Unique identity of the `DocumentBuffer` that produced this snapshot.
    #[inline]
    pub fn buffer_id(&self) -> u64 {
        self.buffer_id
    }

    /// Document content version at the time this snapshot was captured.
    #[inline]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Borrowed view of the underlying persistent `BlockSumTree` for off-thread structural sharing.
    #[inline]
    pub fn tree(&self) -> &BlockSumTree {
        &self.tree
    }

    /// Returns an ABA-safe `TreeRootPin` matching the root `Arc<Node>` of this snapshot.
    #[inline]
    pub fn root_pin(&self) -> TreeRootPin {
        self.tree.root_pin()
    }

    /// Returns the next unused `Block::id` value at the time this snapshot was captured.
    #[inline]
    pub const fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Returns the exact contiguous `BlockDelta` slice from `from_version` to `self.version`,
    /// or `None` if `from_version` fell outside the retained tail or is ahead of `self.version`.
    pub fn deltas_since(&self, from_version: u64) -> Option<&[BlockDelta]> {
        if from_version == self.version {
            return Some(&[]);
        }
        if from_version > self.version {
            return None;
        }
        let idx = self
            .recent_deltas
            .iter()
            .position(|d| d.from_version == from_version)?;
        let slice = &self.recent_deltas[idx..];
        let mut cur = from_version;
        for d in slice {
            if d.from_version != cur {
                return None;
            }
            cur = d.to_version;
        }
        (cur == self.version).then_some(slice)
    }

    /// Composes all edits from `from_version` to `self.version` into one `ComposedBlockDelta`.
    ///
    /// Returns:
    /// - `Some(None)` when `from_version == self.version` (zero edits).
    /// - `Some(Some(delta))` when every intermediate version transition is retained.
    /// - `None` when a full document rescan is required.
    pub fn composed_delta_since(&self, from_version: u64) -> Option<Option<ComposedBlockDelta>> {
        let slice = self.deltas_since(from_version)?;
        if slice.is_empty() {
            return Some(None);
        }
        Some(compose_block_deltas(slice))
    }
}

/// Authoritative two-level persistent rope document (`BlockSumTree` of `Block`s with inner
/// `ropey::Rope` text), decoupled persistent `BlockId`-keyed annotation store, and lossless
/// Emacs append-only undo log.
#[derive(Debug, Clone)]
pub struct DocumentBuffer {
    buffer_id: u64,
    tree: BlockSumTree,
    annotations: Arc<BTreeMap<u64, BlockAnnotations>>,
    version: u64,
    next_id: u64,
    undo_log: Vec<UndoRecord>,
    undo_cursor: Option<usize>,
    redo_indices: Vec<usize>,
    recent_deltas: Arc<Vec<BlockDelta>>,
    pending_content_changes: Vec<BlockContentChange>,
    /// Highest `base_version` already committed by a `DerivedBibliography` writeback so queued
    /// stale writebacks from earlier versions (or an already-reconciled version) cannot regress
    /// a newer bibliography during rebase.
    last_bibliography_base_version: u64,
}

impl DocumentBuffer {
    pub(super) fn from_tree(
        tree: BlockSumTree,
        annotations: BTreeMap<u64, BlockAnnotations>,
        next_id: u64,
    ) -> Self {
        Self {
            buffer_id: alloc_buffer_id(),
            tree,
            annotations: Arc::new(annotations),
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
            recent_deltas: Arc::new(Vec::new()),
            pending_content_changes: Vec::new(),
            last_bibliography_base_version: 0,
        }
    }

    /// Drains all block text edits and removed-block IDs recorded since the last drain.
    pub fn take_pending_content_changes(&mut self) -> Vec<BlockContentChange> {
        std::mem::take(&mut self.pending_content_changes)
    }

    /// Bulk-builds a `DocumentBuffer` from typed `BlockData` items in O(B) time,
    /// fanning out metadata extraction and `BlockSumTree` leaf building across cores on large inputs.
    pub fn from_blocks(raw_blocks: Vec<BlockData>) -> Self {
        Self::from_annotated_blocks(raw_blocks.into_iter().map(AnnotatedBlock::plain).collect())
    }

    /// Bulk-builds a `DocumentBuffer` from [`AnnotatedBlock`]s (block payloads plus flags and
    /// flag-tagged comments) in O(B) time.
    pub fn from_annotated_blocks(raw_blocks: Vec<AnnotatedBlock>) -> Self {
        let mut meta_block: Option<AnnotatedBlock> = None;
        let mut deduped: Vec<AnnotatedBlock> = Vec::with_capacity(raw_blocks.len());
        for b in raw_blocks {
            if matches!(b.data, BlockData::DocumentMetadata(_)) {
                if meta_block.is_none() {
                    meta_block = Some(b);
                }
            } else {
                deduped.push(b);
            }
        }
        if let Some(meta) = meta_block {
            deduped.insert(0, meta);
        }
        let mut list = if deduped.is_empty() {
            vec![AnnotatedBlock::plain(BlockData::Text {
                text: BlockText::new(),
            })]
        } else {
            deduped
        };

        let total = list.len();
        let pool = BlockEvalPool::global();
        let workers = pool.worker_count();

        if total < 4_096 || workers <= 1 {
            let base_gen = alloc_block_generation_batch(total as u64);
            let (nodes, annotations) = build_block_arcs_and_annotations(list, 1, base_gen);
            return Self::from_tree(
                BlockSumTree::from_blocks(nodes),
                annotations,
                total as u64 + 1,
            );
        }

        let chunk_count = workers.min(total / 2_048).max(1);
        let chunk_size = total.div_ceil(chunk_count);
        let mut raw_chunks: Vec<(u64, u64, Vec<AnnotatedBlock>)> = Vec::with_capacity(chunk_count);
        let base_gen = alloc_block_generation_batch(total as u64);
        let mut offset = 0usize;
        while !list.is_empty() {
            let take = chunk_size.min(list.len());
            let chunk: Vec<AnnotatedBlock> = list.drain(..take).collect();
            raw_chunks.push((offset as u64 + 1, base_gen + offset as u64, chunk));
            offset += take;
        }

        let built = pool.map_parallel(raw_chunks, |(id0, gen0, chunk)| {
            build_block_arcs_and_annotations(chunk, id0, gen0)
        });
        Self::from_parallel_built_chunks(built, total)
    }

    fn from_parallel_built_chunks(built: Vec<BuiltBlockChunk>, total: usize) -> Self {
        let mut block_chunks = Vec::with_capacity(built.len());
        let mut annotations = BTreeMap::new();
        for (nodes, ann_map) in built {
            block_chunks.push(nodes);
            annotations.extend(ann_map);
        }
        Self::from_tree(
            BlockSumTree::from_block_chunks(block_chunks),
            annotations,
            total as u64 + 1,
        )
    }

    /// Parses standard Markdown text into a typed two-level persistent block document,
    /// fusing parallel parsing, block metadata extraction, and SumTree leaf building on large files.
    pub fn from_markdown(md: &str) -> Self {
        let (leading_meta, body_md) = metadata::split_leading_frontmatter(md);
        let workers = markdown_blocks::parallel_worker_count(body_md.len());
        if workers <= 1 {
            return Self::from_annotated_blocks(parse_markdown_to_annotated_blocks_sequential(md));
        }
        let slices = markdown_blocks::split_markdown_safe_chunks(body_md, workers);
        if slices.len() <= 1 {
            return Self::from_annotated_blocks(parse_markdown_to_annotated_blocks_sequential(md));
        }

        // Phase 1: Parse slices and compute block word counts, citations, and heights in parallel.
        let owned_slices: Vec<String> = slices.into_iter().map(str::to_owned).collect();
        let mut prepared: Vec<Vec<PreparedBlock>> =
            BlockEvalPool::global().map_parallel(owned_slices, |slice| {
                markdown_blocks::parse_markdown_slice_annotated(&slice)
                    .into_iter()
                    .map(prepare_block)
                    .collect::<Vec<_>>()
            });
        if let Some(meta_block) = leading_meta {
            prepared.insert(0, vec![prepare_block(meta_block)]);
        }

        let total: usize = prepared.iter().map(Vec::len).sum();
        if total == 0 {
            return Self::from_blocks(Vec::new());
        }
        let base_gen = alloc_block_generation_batch(total as u64);

        // Phase 2: Assign contiguous IDs & generations and wrap into Arc<Block> chunks in parallel.
        let mut assigned: Vec<(u64, u64, Vec<PreparedBlock>)> = Vec::with_capacity(prepared.len());
        let mut offset = 0usize;
        for chunk in prepared {
            if chunk.is_empty() {
                continue;
            }
            let len = chunk.len();
            assigned.push((offset as u64 + 1, base_gen + offset as u64, chunk));
            offset += len;
        }

        let built = BlockEvalPool::global().map_parallel(assigned, |(id0, gen0, chunk)| {
            wrap_prepared_blocks(chunk, id0, gen0)
        });
        Self::from_parallel_built_chunks(built, total)
    }

    pub fn buffer_id(&self) -> u64 {
        self.buffer_id
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub(super) fn sync_block_omitted_mirror(&mut self, block_idx: usize, omitted: bool) {
        self.tree.update_at(block_idx, |b| {
            b.omitted = omitted;
        });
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
        let old_total = self.block_count();
        let actual_start = start.min(old_total);
        let actual_old_len = remove_count.min(old_total.saturating_sub(actual_start));
        let entries: Vec<RecordedBlock> = inserted
            .iter()
            .map(|data| {
                let id = self.next_id;
                self.next_id += 1;
                RecordedBlock {
                    id,
                    data: data.clone(),
                    annotations: BlockAnnotations::default(),
                }
            })
            .collect();
        let _ = self.apply_recorded_splice(start, remove_count, &entries);
        let new_total = self.block_count();
        let actual_new_len =
            (new_total as isize - old_total as isize + actual_old_len as isize).max(0) as usize;
        self.rebase_undo_log_for_derived_splice(actual_start, actual_old_len, actual_new_len);
    }

    /// Applies an undoable mutation to `block_idx`'s [`BlockAnnotations`], returning `true`
    /// if the annotations changed.
    pub fn mutate_block_annotations(
        &mut self,
        block_idx: usize,
        cursor_before: DocPos,
        mutate: impl FnOnce(&mut BlockAnnotations),
    ) -> bool {
        if block_idx >= self.block_count() {
            return false;
        }
        let block_id = self.block(block_idx).id;
        self.mutate_block_annotations_by_id(block_id, Some(block_idx), cursor_before, mutate)
    }

    /// Applies an undoable mutation to durable `block_id`'s [`BlockAnnotations`] without
    /// rebuilding `BlockSumTree` nodes or bumping layout `generation`. Returns `true` if
    /// the annotations changed.
    pub fn mutate_block_annotations_by_id(
        &mut self,
        block_id: u64,
        hint_idx: Option<usize>,
        cursor_before: DocPos,
        mutate: impl FnOnce(&mut BlockAnnotations),
    ) -> bool {
        let Some(block_idx) = self.block_index_by_id(block_id, hint_idx) else {
            return false;
        };
        let before = self.block_annotations_or_empty(block_id).clone();
        let mut after = before.clone();
        mutate(&mut after);
        if after == before {
            return false;
        }
        after.check_invariants();
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();
        let prev_omitted = before.flags().contains(BlockFlags::OMITTED);
        let next_omitted = after.flags().contains(BlockFlags::OMITTED);
        self.set_stored_annotations(block_id, after);
        if prev_omitted != next_omitted {
            self.sync_block_omitted_mirror(block_idx, next_omitted);
        }
        self.record_mutation(block_idx, 1, 1);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::UpdateBlockAnnotations { block_id, before },
            cursor_before,
            cursor_after: cursor_before,
        });
        true
    }

    /// Sets `flag` bit(s) on `block_idx` as one undoable step. Returns `true` if state changed.
    pub fn set_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| ann.set_flag(flag))
    }

    /// Clears `flag` bit(s) on `block_idx` (and strips/prunes matching comments) as one undoable step.
    pub fn clear_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| ann.clear_flag(flag))
    }

    /// Toggles `flag` on `block_idx` as one undoable step, returning `true` if `flag` is now set.
    pub fn toggle_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        let mut now_set = false;
        let _ = self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            now_set = ann.toggle_flag(flag);
        });
        now_set
    }

    /// Inserts or updates the comment tagged with `flags` on `block_idx` as one undoable step.
    pub fn upsert_block_comment(
        &mut self,
        block_idx: usize,
        flags: BlockFlags,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        let body = text.into();
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            ann.upsert_comment(flags, body);
        })
    }

    /// Appends a flag-tagged comment on `block_idx` as one undoable step.
    pub fn add_block_comment(
        &mut self,
        block_idx: usize,
        flags: BlockFlags,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        self.push_block_comment(block_idx, BlockComment::new(flags, text), cursor_before)
    }

    /// Appends a full [`BlockComment`] turn (including optional author) on `block_idx` as
    /// one undoable step. Ignores empty/whitespace-only text without mutating the document.
    pub fn push_block_comment(
        &mut self,
        block_idx: usize,
        mut comment: BlockComment,
        cursor_before: DocPos,
    ) -> bool {
        if comment.flags.is_empty() || !comment.text.has_non_whitespace() {
            return false;
        }
        if block_idx < self.block_count()
            && comment.flags.contains(BlockFlags::ALT)
            && !self.block(block_idx).data.allows_internal_newlines()
        {
            let raw = comment.text.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                comment.text = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            ann.push_comment(comment);
        })
    }

    /// Updates comment `comment_idx`'s text on `block_idx` as one undoable step.
    pub fn update_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        let mut body = text.into();
        if block_idx < self.block_count()
            && !self.block(block_idx).data.allows_internal_newlines()
            && self
                .block_annotations_at(block_idx)
                .comments()
                .get(comment_idx)
                .is_some_and(|c| c.flags.contains(BlockFlags::ALT))
        {
            let raw = body.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                body = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.update_comment_text(comment_idx, body);
        })
    }

    /// Updates both author and text of comment `comment_idx` on `block_idx` from `updated`
    /// as one undoable step (removing the turn when `updated.text` has only whitespace).
    pub fn replace_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        mut updated: BlockComment,
        cursor_before: DocPos,
    ) -> bool {
        let is_alt = updated.flags.contains(BlockFlags::ALT)
            || (block_idx < self.block_count()
                && self
                    .block_annotations_at(block_idx)
                    .comments()
                    .get(comment_idx)
                    .is_some_and(|c| c.flags.contains(BlockFlags::ALT)));
        if block_idx < self.block_count()
            && is_alt
            && !self.block(block_idx).data.allows_internal_newlines()
        {
            let raw = updated.text.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                updated.text = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.update_comment(comment_idx, updated.author.as_deref(), updated.text);
        })
    }

    /// Removes comment `comment_idx` from `block_idx` as one undoable step.
    pub fn remove_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.remove_comment(comment_idx);
        })
    }

    pub(super) fn set_stored_annotations(&mut self, block_id: u64, next: BlockAnnotations) {
        if next.is_empty() {
            if self.annotations.contains_key(&block_id) {
                Arc::make_mut(&mut self.annotations).remove(&block_id);
            }
        } else {
            Arc::make_mut(&mut self.annotations).insert(block_id, next);
        }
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
            } | BlockData::Video {
                raw_edit: Some(_),
                ..
            }
        );
        if needs_commit {
            let block_id = self.block(block_idx).id;
            let next_gen = alloc_block_generation();
            self.tree.update_at(block_idx, |b| {
                b.data.commit_transient_edit();
                b.word_count = b.data.count_words();
                let est = b.data.estimate_height_px();
                b.height_state = HeightState::Estimated(est);
                b.generation = next_gen;
            });
            self.pending_content_changes
                .push(BlockContentChange::BlockRemoved { block_id });
            self.record_mutation(block_idx, 1, 1);
        }
    }

    /// Creates an O(1) lock-free immutable snapshot via `Arc::clone` of tree and annotations.
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            buffer_id: self.buffer_id,
            version: self.version,
            next_id: self.next_id,
            tree: self.tree.clone(),
            annotations: Arc::clone(&self.annotations),
            recent_deltas: Arc::clone(&self.recent_deltas),
        }
    }

    /// Records `BlockRemoved` content changes and prunes annotations for blocks replaced by a
    /// fast-path `DerivedBibliography` tree swap so subscribers (such as `SearchIgnoreStore`)
    /// match the rebase path's `apply_recorded_splice` semantics.
    fn record_and_prune_removed_range(&mut self, start_block: usize, old_len: usize) {
        if old_len == 0 {
            return;
        }
        let old_end = (start_block + old_len).min(self.block_count());
        let removed_ids: Vec<u64> = self
            .iter_blocks(start_block..old_end)
            .map(|b| b.id)
            .collect();
        for &block_id in &removed_ids {
            self.pending_content_changes
                .push(BlockContentChange::BlockRemoved { block_id });
        }
        if !self.annotations.is_empty()
            && removed_ids.iter().any(|id| self.annotations.contains_key(id))
        {
            let map = Arc::make_mut(&mut self.annotations);
            for id in removed_ids {
                map.remove(&id);
            }
        }
    }

    /// Applies a worker-produced `TreeWriteback`.
    ///
    /// - Fast path: if the tree root `Arc<Node>` still matches `wb.base_root`, installs
    ///   `wb.candidate_tree` with a single O(1) root pointer swap.
    /// - Rebase path: if the user edited or another worker committed first, rebases `wb.patch`
    ///   onto the live tree using `composed_delta_since` and block-generation checks.
    pub fn apply_tree_writeback(&mut self, wb: TreeWriteback) -> WritebackOutcome {
        let origin = wb.origin();
        if wb.base_buffer_id != self.buffer_id {
            return WritebackOutcome {
                changed: false,
                swapped_root: false,
                origin,
            };
        }
        if origin == EditOrigin::DerivedBibliography
            && wb.base_version <= self.last_bibliography_base_version
        {
            return WritebackOutcome {
                changed: false,
                swapped_root: false,
                origin,
            };
        }
        if let Some(candidate) = wb.candidate_tree
            && self.tree.matches_root_pin(&wb.base_root)
        {
            if origin == EditOrigin::DerivedBibliography
                && let Some(delta) = wb.candidate_delta
            {
                self.record_and_prune_removed_range(delta.start_block, delta.old_len);
            }
            self.tree = candidate;
            self.next_id = self.next_id.max(wb.candidate_next_id);
            if origin == EditOrigin::DerivedBibliography {
                self.last_bibliography_base_version =
                    self.last_bibliography_base_version.max(wb.base_version);
                if let Some(delta) = wb.candidate_delta {
                    self.record_mutation(delta.start_block, delta.old_len, delta.new_len);
                    self.rebase_undo_log_for_derived_splice(
                        delta.start_block,
                        delta.old_len,
                        delta.new_len,
                    );
                }
            }
            return WritebackOutcome {
                changed: true,
                swapped_root: true,
                origin,
            };
        }
        match wb.patch {
            TreePatch::SetHeights { entries } => {
                let changed = self.rebase_measured_heights(wb.base_version, &entries);
                WritebackOutcome {
                    changed,
                    swapped_root: false,
                    origin: EditOrigin::DerivedLayout,
                }
            }
            TreePatch::ReconcileBibliography {
                heading_title,
                entries,
            } => {
                let changed = reconcile_bibliography(self, &heading_title, &entries);
                self.last_bibliography_base_version =
                    self.last_bibliography_base_version.max(wb.base_version);
                WritebackOutcome {
                    changed,
                    swapped_root: false,
                    origin: EditOrigin::DerivedBibliography,
                }
            }
        }
    }

    fn rebase_measured_heights(
        &mut self,
        base_version: u64,
        entries: &[MeasuredHeightEntry],
    ) -> bool {
        let remapped = match self.snapshot().composed_delta_since(base_version) {
            Some(None) => entries.to_vec(),
            Some(Some(delta)) => remap_heights_across_delta(entries, delta),
            None => return false,
        };
        let Some((next_tree, applied)) = self.tree.with_batch_heights(&remapped) else {
            return false;
        };
        if applied == 0 {
            return false;
        }
        self.tree = next_tree;
        true
    }

    /// Applies a batch of generation-guarded measured pixel heights in one O(k log B) pass,
    /// returning how many blocks changed height state.
    pub fn apply_measured_heights(&mut self, entries: &[MeasuredHeightEntry]) -> usize {
        if let Some((next_tree, applied)) = self.tree.with_batch_heights(entries)
            && applied > 0
        {
            self.tree = next_tree;
            return applied;
        }
        0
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

    /// Verifies all `BlockSumTree`, block ID, height, and exact word-count invariants on demand.
    pub fn check_invariants(&self) {
        assert!(
            self.block_count() >= 1,
            "document must hold at least one block"
        );
        assert!(
            self.last_bibliography_base_version <= self.version,
            "last_bibliography_base_version ({}) exceeded document version ({})",
            self.last_bibliography_base_version,
            self.version
        );
        assert!(
            self.tree.metadata_block_count() <= 1,
            "document must hold at most one DocumentMetadata block (found {})",
            self.tree.metadata_block_count()
        );
        if let Some(meta_idx) = self.tree.metadata_block_index() {
            assert_eq!(
                meta_idx, 0,
                "singleton DocumentMetadata block must be locked at index 0 (found at {meta_idx})"
            );
        }
        self.tree.check_invariants();

        let mut word_sum = 0usize;
        let mut media_sum = 0usize;
        let mut seen_ids = HashSet::with_capacity(self.block_count());
        for (i, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            assert!(b.id != 0, "block {i} has zero id");
            assert!(
                b.id < self.next_id,
                "block {i} id {} >= next_id {}",
                b.id,
                self.next_id
            );
            assert!(seen_ids.insert(b.id), "duplicate block id {} at {i}", b.id);
            let expected_omitted = self
                .block_annotations_or_empty(b.id)
                .flags()
                .contains(BlockFlags::OMITTED);
            assert_eq!(
                b.omitted, expected_omitted,
                "omitted mirror mismatch at block {i} (id {}): stored {}, expected {expected_omitted}",
                b.id, b.omitted
            );
            b.data.check_invariants();
            let actual_words = b.data.count_words();
            assert_eq!(
                b.word_count, actual_words,
                "word_count mismatch at block {i}: stored {}, actual {actual_words}",
                b.word_count
            );
            word_sum += actual_words;
            media_sum += usize::from(matches!(
                b.data,
                BlockData::Image { .. } | BlockData::Video { .. }
            ));
        }
        for (&id, ann) in self.annotations.iter() {
            assert!(
                !ann.is_empty(),
                "annotation store contains empty entry for block id {id}"
            );
            assert!(
                seen_ids.contains(&id),
                "annotation store contains orphaned block id {id}"
            );
            ann.check_invariants();
        }
        assert_eq!(
            self.total_words(),
            word_sum,
            "root total_words {} != exact sum {word_sum}",
            self.total_words()
        );
        assert_eq!(
            self.media_block_count(),
            media_sum,
            "root media_block_count {} != exact sum {media_sum}",
            self.media_block_count()
        );
    }

    pub(super) fn record_mutation(&mut self, start_block: usize, old_len: usize, new_len: usize) {
        let from_version = self.version;
        self.version += 1;
        let log = Arc::make_mut(&mut self.recent_deltas);
        if log.len() >= MAX_RECENT_DELTAS {
            log.remove(0);
        }
        log.push(BlockDelta {
            from_version,
            to_version: self.version,
            start_block,
            old_len,
            new_len,
        });
    }

    pub(super) fn clamp_and_floor_block_range(
        &self,
        block_idx: usize,
        byte_range: Range<usize>,
    ) -> Range<usize> {
        let data = &self.block(block_idx).data;
        if let Some(bt) = data.primary_block_text() {
            let len = bt.len_bytes();
            let start = bt.floor_char_boundary(byte_range.start.min(len));
            let end = bt.floor_char_boundary(byte_range.end.min(len)).max(start);
            return start..end;
        }
        let text = data.editable_text();
        let len = text.len();
        let start = floor_char_boundary(&text, byte_range.start.min(len));
        let end = floor_char_boundary(&text, byte_range.end.min(len)).max(start);
        start..end
    }

    pub(super) fn apply_edit_text(
        &mut self,
        block_idx: usize,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> String {
        let floored = self.clamp_and_floor_block_range(block_idx, byte_range);
        let next_gen = alloc_block_generation();
        let edit_start = floored.start;
        let edit_end = floored.end;
        let inserted_len = replacement.len();
        let (block_id, removed) = self
            .tree
            .update_at(block_idx, |b| {
                let id = b.id;
                let (rem, delta) = b
                    .data
                    .replace_editable_range_incremental(floored, replacement);
                b.word_count = match delta {
                    Some(d) => (b.word_count as isize + d).max(0) as usize,
                    None => b.data.count_words(),
                };
                // Keep the previous measured height as the initial estimate while marking
                // the block stale so lower blocks never bounce down/up on a keystroke frame.
                let prev_h = b.height().max(16.0);
                b.height_state = HeightState::Estimated(prev_h);
                b.generation = next_gen;
                (id, rem)
            })
            .expect("block index in bounds");
        self.pending_content_changes
            .push(BlockContentChange::TextEdit {
                block_id,
                byte_start: edit_start,
                byte_end: edit_end,
                inserted_len,
            });
        self.record_mutation(block_idx, 1, 1);
        removed
    }
}

fn remap_heights_across_delta(
    entries: &[MeasuredHeightEntry],
    delta: ComposedBlockDelta,
) -> Vec<MeasuredHeightEntry> {
    let shift = delta.block_shift();
    let old_end = delta.old_end();
    let mut out = Vec::with_capacity(entries.len());
    for &entry in entries {
        if entry.block_idx < delta.start_block {
            out.push(entry);
        } else if entry.block_idx >= old_end {
            let shifted = (entry.block_idx as isize + shift).max(0) as usize;
            out.push(MeasuredHeightEntry {
                block_idx: shifted,
                ..entry
            });
        }
    }
    out
}

struct PreparedBlock {
    data: BlockData,
    annotations: BlockAnnotations,
    word_count: usize,
    est_height: f32,
}

fn prepare_block(mut block: AnnotatedBlock) -> PreparedBlock {
    block.data.canonicalize();
    let word_count = block.data.count_words();
    let est_height = block.data.estimate_height_px();
    PreparedBlock {
        data: block.data,
        annotations: block.annotations,
        word_count,
        est_height,
    }
}

fn wrap_prepared_blocks(
    chunk: Vec<PreparedBlock>,
    base_id: u64,
    base_gen: u64,
) -> (Vec<Arc<Block>>, BTreeMap<u64, BlockAnnotations>) {
    let mut annotations = BTreeMap::new();
    let nodes = chunk
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let id = base_id + i as u64;
            let omitted = p.annotations.flags().contains(BlockFlags::OMITTED);
            if !p.annotations.is_empty() {
                annotations.insert(id, p.annotations);
            }
            Arc::new(Block {
                id,
                data: p.data,
                word_count: p.word_count,
                height_state: HeightState::Estimated(p.est_height),
                generation: base_gen + i as u64,
                omitted,
            })
        })
        .collect();
    (nodes, annotations)
}

fn build_block_arcs_and_annotations(
    blocks: Vec<AnnotatedBlock>,
    base_id: u64,
    base_gen: u64,
) -> (Vec<Arc<Block>>, BTreeMap<u64, BlockAnnotations>) {
    let prepared: Vec<PreparedBlock> = blocks.into_iter().map(prepare_block).collect();
    wrap_prepared_blocks(prepared, base_id, base_gen)
}
