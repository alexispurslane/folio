//! Persistent copy-on-write B+ SumTree over typed `Block`s.
//!
//! Replaces separate block `Vec` + Fenwick height tree + cached snapshot slices with a single
//! authoritative persistent tree (`Arc<Node>`, branching factor 16..=32):
//! - `snapshot()` is an O(1) root `Arc::clone`.
//! - `y_offset_of`, `block_at_y`, `visible_block_range`, `get`, `update_at`, `insert`,
//!   `remove`, `splice`, `move_block`, and `next_unmeasured_from` all run in O(log B).
//! - `total_words()`, `non_empty_block_count()`, `total_height()`, and `len()` read in O(1)
//!   directly from the root `BlockSummary`.
//!
//! # Invariants (`BlockSumTree::check_invariants`)
//!
//! 1. All leaves reside at identical depth (`height == 0`).
//! 2. Every non-root leaf holds `MIN_ITEMS..=MAX_ITEMS` blocks; every non-root internal node
//!    holds `MIN_ITEMS..=MAX_ITEMS` children.
//! 3. Every node's cached `BlockSummary` equals the exact sum of its items or `child_summaries`,
//!    and every `child_summaries[i]` equals `children[i].summary()`.
//! 4. Every block height is finite and non-negative.

use crate::document::{Block, BlockData, HeightState};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

/// Opaque root-node pointer pin preventing ABA reuse while checking whether a `BlockSumTree`
/// root has changed since a worker captured its snapshot.
#[derive(Debug, Clone)]
pub struct TreeRootPin(Option<Arc<Node>>);

/// One generation-guarded pixel height measurement produced by a background worker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredHeightEntry {
    pub block_idx: usize,
    pub generation: u64,
    pub height_px: f32,
}

const MIN_ITEMS: usize = 8;
const MAX_ITEMS: usize = 32;

/// Monoid summary cached on every internal and leaf node of `BlockSumTree`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BlockSummary {
    pub block_count: usize,
    pub total_height_px: f64,
    pub total_words: usize,
    pub non_empty_blocks: usize,
    pub unmeasured_count: usize,
    pub bibliography_entry_count: usize,
    pub heading_count: usize,
    /// Shallowest heading level (`1..=6`) inside this subtree, or `0` when `heading_count == 0`.
    pub min_heading_level: u8,
}

impl BlockSummary {
    pub fn from_block(block: &Block) -> Self {
        let h = f64::from(block.height());
        debug_assert!(h.is_finite() && h >= 0.0, "invalid block height {h}");
        let (heading_count, min_heading_level) = match block.data {
            BlockData::Heading { level, .. } => (1, level.clamp(1, 6)),
            _ => (0, 0),
        };
        Self {
            block_count: 1,
            total_height_px: h,
            total_words: block.word_count,
            non_empty_blocks: usize::from(block.data.is_non_empty()),
            unmeasured_count: usize::from(!block.height_state.is_measured()),
            bibliography_entry_count: usize::from(matches!(
                block.data,
                BlockData::BibliographyEntry { .. }
            )),
            heading_count,
            min_heading_level,
        }
    }

    pub fn add_assign(&mut self, other: Self) {
        self.block_count += other.block_count;
        self.total_height_px += other.total_height_px;
        self.total_words += other.total_words;
        self.non_empty_blocks += other.non_empty_blocks;
        self.unmeasured_count += other.unmeasured_count;
        self.bibliography_entry_count += other.bibliography_entry_count;
        self.heading_count += other.heading_count;
        if other.min_heading_level != 0 {
            self.min_heading_level = if self.min_heading_level == 0 {
                other.min_heading_level
            } else {
                self.min_heading_level.min(other.min_heading_level)
            };
        }
    }

    fn sum_blocks(blocks: &[Arc<Block>]) -> Self {
        let mut acc = Self::default();
        for b in blocks {
            acc.add_assign(Self::from_block(b));
        }
        acc
    }

    fn sum_summaries(summaries: &[Self]) -> Self {
        let mut acc = Self::default();
        for &s in summaries {
            acc.add_assign(s);
        }
        acc
    }
}

#[derive(Debug, Clone)]
enum Node {
    Leaf {
        summary: BlockSummary,
        items: Vec<Arc<Block>>,
    },
    Internal {
        height: u8,
        summary: BlockSummary,
        child_summaries: Vec<BlockSummary>,
        children: Vec<Arc<Node>>,
    },
}

impl Node {
    fn height(&self) -> u8 {
        match self {
            Self::Leaf { .. } => 0,
            Self::Internal { height, .. } => *height,
        }
    }

    fn summary(&self) -> BlockSummary {
        match self {
            Self::Leaf { summary, .. } | Self::Internal { summary, .. } => *summary,
        }
    }

    fn slot_len(&self) -> usize {
        match self {
            Self::Leaf { items, .. } => items.len(),
            Self::Internal { children, .. } => children.len(),
        }
    }

    fn leaf(items: Vec<Arc<Block>>) -> Arc<Self> {
        let summary = BlockSummary::sum_blocks(&items);
        Arc::new(Self::Leaf { summary, items })
    }

    fn internal(height: u8, children: Vec<Arc<Node>>) -> Arc<Self> {
        let child_summaries: Vec<BlockSummary> = children.iter().map(|c| c.summary()).collect();
        let summary = BlockSummary::sum_summaries(&child_summaries);
        Arc::new(Self::Internal {
            height,
            summary,
            child_summaries,
            children,
        })
    }

    fn recompute_summary(&mut self) {
        match self {
            Self::Leaf { summary, items } => {
                *summary = BlockSummary::sum_blocks(items);
            }
            Self::Internal {
                summary,
                child_summaries,
                children,
                ..
            } => {
                child_summaries.clear();
                for c in children.iter() {
                    child_summaries.push(c.summary());
                }
                *summary = BlockSummary::sum_summaries(child_summaries);
            }
        }
    }
}

/// Persistent copy-on-write B+ SumTree storing typed `Block`s with O(1) snapshots and
/// O(log B) vertical height, word-count, unmeasured-block, and structural edit queries.
#[derive(Debug, Clone)]
pub struct BlockSumTree {
    root: Option<Arc<Node>>,
}

impl Default for BlockSumTree {
    fn default() -> Self {
        Self::empty()
    }
}

impl BlockSumTree {
    pub const fn empty() -> Self {
        Self { root: None }
    }

    /// Bulk-builds a balanced `BlockSumTree` bottom-up in O(B) time.
    pub fn from_blocks(blocks: Vec<Arc<Block>>) -> Self {
        if blocks.is_empty() {
            return Self::empty();
        }
        let leaves: Vec<Arc<Node>> = chunk_balanced(blocks).into_iter().map(Node::leaf).collect();
        Self::from_leaves(leaves)
    }

    /// Bulk-builds a balanced `BlockSumTree` from pre-partitioned owned chunks, computing leaf
    /// nodes and `BlockSummary` sums in parallel across worker threads for large documents.
    pub fn from_block_chunks(raw_chunks: Vec<Vec<Arc<Block>>>) -> Self {
        let total: usize = raw_chunks.iter().map(Vec::len).sum();
        if total == 0 {
            return Self::empty();
        }
        if total <= MAX_ITEMS || raw_chunks.len() <= 1 {
            let mut flat = Vec::with_capacity(total);
            for chunk in raw_chunks {
                flat.extend(chunk);
            }
            return Self::from_blocks(flat);
        }

        // Merge any chunk smaller than `MIN_ITEMS` into a neighbor so every chunk builds
        // strictly balanced leaves (`MIN_ITEMS..=MAX_ITEMS` blocks per leaf).
        let mut merged: Vec<Vec<Arc<Block>>> = Vec::with_capacity(raw_chunks.len());
        let mut pending: Vec<Arc<Block>> = Vec::new();
        for mut chunk in raw_chunks {
            if chunk.is_empty() {
                continue;
            }
            if !pending.is_empty() {
                pending.append(&mut chunk);
                chunk = std::mem::take(&mut pending);
            }
            if chunk.len() < MIN_ITEMS {
                if let Some(prev) = merged.last_mut() {
                    prev.append(&mut chunk);
                } else {
                    pending = chunk;
                }
            } else {
                merged.push(chunk);
            }
        }
        if !pending.is_empty() {
            if let Some(prev) = merged.last_mut() {
                prev.append(&mut pending);
            } else {
                merged.push(pending);
            }
        }

        let leaf_groups: Vec<Vec<Arc<Node>>> = crate::block_eval::BlockEvalPool::global()
            .map_parallel(merged, |chunk| {
                chunk_balanced(chunk)
                    .into_iter()
                    .map(Node::leaf)
                    .collect::<Vec<_>>()
            });

        let leaf_count: usize = leaf_groups.iter().map(Vec::len).sum();
        let mut leaves = Vec::with_capacity(leaf_count);
        for group in leaf_groups {
            leaves.extend(group);
        }
        Self::from_leaves(leaves)
    }

    fn from_leaves(mut nodes: Vec<Arc<Node>>) -> Self {
        let mut height = 1u8;
        while nodes.len() > 1 {
            nodes = chunk_balanced(nodes)
                .into_iter()
                .map(|group| Node::internal(height, group))
                .collect();
            height += 1;
        }
        Self {
            root: nodes.into_iter().next(),
        }
    }

    pub fn summary(&self) -> BlockSummary {
        self.root
            .as_ref()
            .map_or_else(BlockSummary::default, |r| r.summary())
    }

    pub fn len(&self) -> usize {
        self.summary().block_count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn total_height(&self) -> f64 {
        self.summary().total_height_px
    }

    pub fn total_words(&self) -> usize {
        self.summary().total_words
    }

    pub fn non_empty_blocks(&self) -> usize {
        self.summary().non_empty_blocks
    }

    pub fn unmeasured_count(&self) -> usize {
        self.summary().unmeasured_count
    }

    /// Retrieves `&Block` at `idx` in O(log B) time.
    pub fn get(&self, idx: usize) -> Option<&Block> {
        let mut cur = self.root.as_deref()?;
        if idx >= cur.summary().block_count {
            return None;
        }
        let mut rem = idx;
        loop {
            match cur {
                Node::Leaf { items, .. } => return items.get(rem).map(Arc::as_ref),
                Node::Internal {
                    child_summaries,
                    children,
                    ..
                } => {
                    let (chosen, _) = select_child_by_block(child_summaries, &mut rem);
                    cur = &children[chosen];
                }
            }
        }
    }

    /// Retrieves `Arc<Block>` clone at `idx` in O(log B) time.
    pub fn get_arc(&self, idx: usize) -> Option<Arc<Block>> {
        let mut cur = self.root.as_deref()?;
        if idx >= cur.summary().block_count {
            return None;
        }
        let mut rem = idx;
        loop {
            match cur {
                Node::Leaf { items, .. } => return items.get(rem).cloned(),
                Node::Internal {
                    child_summaries,
                    children,
                    ..
                } => {
                    let (chosen, _) = select_child_by_block(child_summaries, &mut rem);
                    cur = &children[chosen];
                }
            }
        }
    }

    /// Computes vertical pixel offset of the top of `block_idx` in O(log B) time.
    /// `block_idx >= self.len()` returns `self.total_height()`.
    pub fn y_offset_of(&self, block_idx: usize) -> f64 {
        let Some(mut cur) = self.root.as_deref() else {
            return 0.0;
        };
        if block_idx >= cur.summary().block_count {
            return cur.summary().total_height_px;
        }
        let mut rem = block_idx;
        let mut y = 0.0_f64;
        loop {
            match cur {
                Node::Leaf { items, .. } => {
                    for b in items.iter().take(rem) {
                        y += f64::from(b.height());
                    }
                    return y;
                }
                Node::Internal {
                    child_summaries,
                    children,
                    ..
                } => {
                    let (chosen, skipped_y) = select_child_by_block(child_summaries, &mut rem);
                    y += skipped_y;
                    cur = &children[chosen];
                }
            }
        }
    }

    /// Finds the index of the block containing vertical coordinate `y` in O(log B) time.
    /// Clamps to `0` for `y <= 0.0` and to `len - 1` for `y >= total_height()`.
    pub fn block_at_y(&self, y: f64) -> usize {
        let Some(mut cur) = self.root.as_deref() else {
            return 0;
        };
        let n = cur.summary().block_count;
        if n == 0 || y <= 0.0 {
            return 0;
        }
        if y >= cur.summary().total_height_px {
            return n - 1;
        }
        let mut rem_y = y;
        let mut idx = 0usize;
        loop {
            match cur {
                Node::Leaf { items, .. } => {
                    return select_leaf_by_y(items, rem_y, idx, n);
                }
                Node::Internal {
                    child_summaries,
                    children,
                    ..
                } => {
                    let chosen = select_child_by_y(child_summaries, &mut rem_y, &mut idx);
                    cur = &children[chosen];
                }
            }
        }
    }

    /// Returns the contiguous range of blocks intersecting `[viewport_top, viewport_top + viewport_height]`
    /// in O(log B) time.
    pub fn visible_block_range(&self, viewport_top: f64, viewport_height: f64) -> Range<usize> {
        let n = self.len();
        if n == 0 || viewport_height <= 0.0 {
            return 0..0;
        }
        let top = viewport_top.max(0.0);
        let start = self.block_at_y(top);
        let bottom = top + viewport_height;
        let end_inclusive = self.block_at_y((bottom - 1e-6).max(top));
        start..(end_inclusive + 1).min(n)
    }

    /// Finds the first block at or after `start_idx` whose height is still `Estimated`,
    /// skipping fully-measured subtrees in O(log B) time via `unmeasured_count`.
    pub fn next_unmeasured_from(&self, start_idx: usize) -> Option<usize> {
        let root = self.root.as_deref()?;
        if root.summary().unmeasured_count == 0 || start_idx >= root.summary().block_count {
            return None;
        }
        find_next_unmeasured(root, 0, start_idx)
    }

    /// Iterates `&Block` across `range` in O(log B + range.len()) time.
    pub fn iter_range(&self, range: Range<usize>) -> BlockRangeIter<'_> {
        let n = self.len();
        let start = range.start.min(n);
        let end = range.end.min(n).max(start);
        let mut iter = BlockRangeIter {
            stack: Vec::with_capacity(8),
            remaining: end - start,
        };
        if iter.remaining > 0
            && let Some(root) = self.root.as_deref()
        {
            iter.seek(root, start);
        }
        iter
    }

    /// Copy-on-write point update at `idx` in O(log B) time. Clones only nodes along the
    /// root-to-leaf path (typically 3 to 4 nodes) and calls `Arc::make_mut` on `blocks[idx]`.
    pub fn update_at<R>(&mut self, idx: usize, f: impl FnOnce(&mut Block) -> R) -> Option<R> {
        let root = self.root.as_mut()?;
        if idx >= root.summary().block_count {
            return None;
        }
        Some(update_node(root, idx, f))
    }

    /// Splits the tree into `(blocks[0..idx], blocks[idx..len])` in O(log B) time.
    pub fn split_at(&self, idx: usize) -> (Self, Self) {
        let n = self.len();
        if idx == 0 {
            return (Self::empty(), self.clone());
        }
        if idx >= n {
            return (self.clone(), Self::empty());
        }
        let root = self.root.as_ref().expect("non-empty root");
        let (left, right) = split_node(root, idx);
        (Self { root: left }, Self { root: right })
    }

    /// Concatenates two valid `BlockSumTree`s in O(log B) time while preserving B+ tree invariants.
    pub fn concat(left: Self, right: Self) -> Self {
        match (left.root, right.root) {
            (None, r) => Self { root: r },
            (l, None) => Self { root: l },
            (Some(l), Some(r)) => Self {
                root: Some(concat_nodes(l, r)),
            },
        }
    }

    /// Inserts `block` at `idx` in O(log B) time.
    pub fn insert(&mut self, idx: usize, block: Arc<Block>) {
        let (l, r) = self.split_at(idx);
        let mid = Self {
            root: Some(Node::leaf(vec![block])),
        };
        *self = Self::concat(Self::concat(l, mid), r);
    }

    /// Removes and returns the block at `idx` in O(log B) time.
    pub fn remove(&mut self, idx: usize) -> Option<Arc<Block>> {
        if idx >= self.len() {
            return None;
        }
        let removed = self.get_arc(idx)?;
        let (l, rest) = self.split_at(idx);
        let (_, r) = rest.split_at(1);
        *self = Self::concat(l, r);
        Some(removed)
    }

    /// Replaces `range` with `inserted` blocks in O(log B + inserted.len()) time.
    pub fn splice(&mut self, range: Range<usize>, inserted: Vec<Arc<Block>>) {
        let n = self.len();
        let start = range.start.min(n);
        let end = range.end.min(n).max(start);
        let (left, rest) = self.split_at(start);
        let (_, right) = rest.split_at(end - start);
        let mid = Self::from_blocks(inserted);
        *self = Self::concat(Self::concat(left, mid), right);
    }

    /// Moves the block at `from` so it lands at index `to` in O(log B) time.
    pub fn move_block(&mut self, from: usize, to: usize) {
        self.move_block_range(from, 1, to);
    }

    /// Moves the contiguous range `from_start..from_start + len` so its first block lands at
    /// `to_start` in O(log B) time, preserving every moved block's `id`, `generation`, and height.
    pub fn move_block_range(&mut self, from_start: usize, len: usize, to_start: usize) {
        let n = self.len();
        if len == 0 || from_start >= n || from_start + len > n || n <= len {
            return;
        }
        let target = to_start.min(n - len);
        if from_start == target {
            return;
        }
        let (left, rest) = self.split_at(from_start);
        let (moved, right) = rest.split_at(len);
        let without = Self::concat(left, right);
        let (before, after) = without.split_at(target);
        *self = Self::concat(Self::concat(before, moved), after);
    }

    /// Returns an ABA-safe `TreeRootPin` referencing the current root `Arc<Node>`.
    pub fn root_pin(&self) -> TreeRootPin {
        TreeRootPin(self.root.as_ref().map(Arc::clone))
    }

    /// Returns `true` when `self` still has the exact same root `Arc<Node>` allocation as `pin`.
    pub fn matches_root_pin(&self, pin: &TreeRootPin) -> bool {
        match (&self.root, &pin.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Applies a batch of generation-guarded height measurements in ONE bottom-up persistent
    /// path-copy pass, allocating only modified leaves and their ancestor spine (`O(k log B)`)
    /// while sharing all untouched subtrees via `Arc::clone`.
    ///
    /// Returns `None` without allocating when no valid entry changes any block's height state.
    pub fn with_batch_heights(&self, entries: &[MeasuredHeightEntry]) -> Option<(Self, usize)> {
        let root = self.root.as_ref()?;
        let total_len = root.summary().block_count;
        let normalized = normalize_height_entries(entries, total_len);
        if normalized.is_empty() {
            return None;
        }
        let (new_root, applied) = apply_heights_batch_node(root, 0, &normalized)?;
        Some((Self { root: Some(new_root) }, applied))
    }

    /// Counts how many `Arc<Node>` allocations are shared by pointer identity between `self`
    /// and `other` (used to verify persistent structural sharing).
    pub fn count_shared_nodes_with(&self, other: &Self) -> usize {
        let mut ptrs = HashSet::new();
        if let Some(root) = self.root.as_ref() {
            collect_node_ptrs(root, &mut ptrs);
        }
        other
            .root
            .as_ref()
            .map_or(0, |root| count_matching_node_ptrs(root, &ptrs))
    }

    /// Collects the block indices of all `BibliographyEntry` blocks in ascending order
    /// in O(E log B) time by skipping every subtree whose `bibliography_entry_count == 0`.
    pub fn bibliography_entry_indices(&self) -> Vec<usize> {
        let Some(root) = self.root.as_deref() else {
            return Vec::new();
        };
        let total = root.summary().bibliography_entry_count;
        if total == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(total);
        collect_bib_indices_node(root, 0, &mut out);
        out
    }

    /// O(1) total heading count across the entire document.
    pub fn heading_count(&self) -> usize {
        self.summary().heading_count
    }

    /// Finds the exclusive upper block index of the section owned by a heading at `heading_idx`
    /// with level `level` in O(log B) time by pruning subtrees whose `min_heading_level > level`.
    pub fn section_end_index(&self, heading_idx: usize, level: u8) -> usize {
        let n = self.len();
        let search_start = heading_idx.saturating_add(1);
        if search_start >= n {
            return n;
        }
        let max_level = level.clamp(1, 6);
        self.root
            .as_deref()
            .and_then(|root| find_next_heading_le(root, 0, search_start, max_level))
            .unwrap_or(n)
    }

    /// Finds the nearest heading strictly before `block_idx` in O(log B) time, returning
    /// `(heading_block_idx, heading_level)`.
    pub fn prev_heading_before(&self, block_idx: usize) -> Option<(usize, u8)> {
        if block_idx == 0 {
            return None;
        }
        let root = self.root.as_deref()?;
        if root.summary().heading_count == 0 {
            return None;
        }
        find_prev_heading_before(root, 0, block_idx.min(self.len()))
    }

    /// Collects `(block_idx, block_id, level)` for every heading in ascending order in O(H log B)
    /// time by skipping every subtree whose `heading_count == 0`.
    pub fn collect_heading_locs(&self) -> Vec<(usize, u64, u8)> {
        let Some(root) = self.root.as_deref() else {
            return Vec::new();
        };
        let total = root.summary().heading_count;
        if total == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(total);
        collect_heading_locs_node(root, 0, &mut out);
        out
    }

    /// Verifies all B+ SumTree structural, balance, height, and summary invariants on demand.
    pub fn check_invariants(&self) {
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let _ = verify_node(root, true);
    }
}

/// Stack-backed range iterator yielding `&Block` directly from B+ tree leaves.
pub struct BlockRangeIter<'a> {
    stack: Vec<(&'a Node, usize)>,
    remaining: usize,
}

impl<'a> BlockRangeIter<'a> {
    fn seek(&mut self, mut node: &'a Node, mut rem: usize) {
        loop {
            match node {
                Node::Leaf { items, .. } => {
                    self.stack.push((node, rem.min(items.len())));
                    return;
                }
                Node::Internal {
                    child_summaries,
                    children,
                    ..
                } => {
                    let (chosen, _) = select_child_by_block(child_summaries, &mut rem);
                    self.stack.push((node, chosen + 1));
                    node = &children[chosen];
                }
            }
        }
    }

    fn step_node(&mut self, node: &'a Node, pos: usize) -> Option<&'a Block> {
        match node {
            Node::Leaf { items, .. } => {
                let item = items.get(pos)?.as_ref();
                if pos + 1 < items.len() {
                    self.stack.push((node, pos + 1));
                }
                self.remaining -= 1;
                Some(item)
            }
            Node::Internal { children, .. } => {
                if pos >= children.len() {
                    return None;
                }
                if pos + 1 < children.len() {
                    self.stack.push((node, pos + 1));
                }
                self.seek(&children[pos], 0);
                None
            }
        }
    }
}

impl<'a> Iterator for BlockRangeIter<'a> {
    type Item = &'a Block;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        while let Some((node, pos)) = self.stack.pop() {
            if let Some(item) = self.step_node(node, pos) {
                return Some(item);
            }
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for BlockRangeIter<'_> {}

// =============================================================================
// Internal B+ SumTree algorithms
// =============================================================================

fn find_next_unmeasured(node: &Node, base_idx: usize, start_idx: usize) -> Option<usize> {
    if node.summary().unmeasured_count == 0 {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_start = start_idx.saturating_sub(base_idx);
            for (i, b) in items.iter().enumerate().skip(local_start) {
                if !b.height_state.is_measured() {
                    return Some(base_idx + i);
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut offset = base_idx;
            for (cs, child) in child_summaries.iter().zip(children.iter()) {
                let child_end = offset + cs.block_count;
                if child_end > start_idx
                    && cs.unmeasured_count > 0
                    && let Some(found) = find_next_unmeasured(child, offset, start_idx)
                {
                    return Some(found);
                }
                offset = child_end;
            }
            None
        }
    }
}

fn update_node<R>(node_arc: &mut Arc<Node>, mut idx: usize, f: impl FnOnce(&mut Block) -> R) -> R {
    let node = Arc::make_mut(node_arc);
    match node {
        Node::Leaf { summary, items } => {
            let block = Arc::make_mut(&mut items[idx]);
            let res = f(block);
            *summary = BlockSummary::sum_blocks(items);
            res
        }
        Node::Internal {
            summary,
            child_summaries,
            children,
            ..
        } => {
            let mut chosen = children.len() - 1;
            for (i, cs) in child_summaries.iter().enumerate() {
                if idx < cs.block_count {
                    chosen = i;
                    break;
                }
                idx -= cs.block_count;
            }
            let res = update_node(&mut children[chosen], idx, f);
            child_summaries[chosen] = children[chosen].summary();
            *summary = BlockSummary::sum_summaries(child_summaries);
            res
        }
    }
}

fn split_node(node: &Arc<Node>, idx: usize) -> (Option<Arc<Node>>, Option<Arc<Node>>) {
    let total = node.summary().block_count;
    if idx == 0 {
        return (None, Some(Arc::clone(node)));
    }
    if idx >= total {
        return (Some(Arc::clone(node)), None);
    }
    match node.as_ref() {
        Node::Leaf { items, .. } => {
            let left = Node::leaf(items[..idx].to_vec());
            let right = Node::leaf(items[idx..].to_vec());
            (Some(left), Some(right))
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut rem = idx;
            let mut split_child = 0usize;
            for (i, cs) in child_summaries.iter().enumerate() {
                if rem < cs.block_count {
                    split_child = i;
                    break;
                }
                rem -= cs.block_count;
            }

            let (mid_left, mid_right) = split_node(&children[split_child], rem);

            let mut left_tree: Option<Arc<Node>> = if split_child > 0 {
                Some(nodes_from_slice(&children[..split_child]))
            } else {
                None
            };
            if let Some(ml) = mid_left {
                left_tree = Some(match left_tree {
                    Some(l) => concat_nodes(l, ml),
                    None => ml,
                });
            }

            let mut right_tree: Option<Arc<Node>> = mid_right;
            if split_child + 1 < children.len() {
                let tail = nodes_from_slice(&children[split_child + 1..]);
                right_tree = Some(match right_tree {
                    Some(r) => concat_nodes(r, tail),
                    None => tail,
                });
            }

            (left_tree, right_tree)
        }
    }
}

fn nodes_from_slice(slice: &[Arc<Node>]) -> Arc<Node> {
    debug_assert!(!slice.is_empty());
    if slice.len() == 1 {
        return Arc::clone(&slice[0]);
    }
    let child_h = slice[0].height();
    Node::internal(child_h + 1, slice.to_vec())
}

fn concat_nodes(left: Arc<Node>, right: Arc<Node>) -> Arc<Node> {
    let lh = left.height();
    let rh = right.height();

    if lh == rh {
        let pair = merge_same_height(left, right);
        return match pair {
            MergeResult::One(n) => n,
            MergeResult::Two(a, b) => Node::internal(lh + 1, vec![a, b]),
        };
    }

    if lh > rh {
        match push_right(left, right) {
            MergeResult::One(n) => n,
            MergeResult::Two(a, b) => Node::internal(lh + 1, vec![a, b]),
        }
    } else {
        match push_left(left, right) {
            MergeResult::One(n) => n,
            MergeResult::Two(a, b) => Node::internal(rh + 1, vec![a, b]),
        }
    }
}

enum MergeResult {
    One(Arc<Node>),
    Two(Arc<Node>, Arc<Node>),
}

fn merge_same_height(left: Arc<Node>, right: Arc<Node>) -> MergeResult {
    debug_assert_eq!(left.height(), right.height());
    let total = left.slot_len() + right.slot_len();
    match (left.as_ref(), right.as_ref()) {
        (Node::Leaf { items: li, .. }, Node::Leaf { items: ri, .. }) => {
            if total <= MAX_ITEMS {
                let mut combined = Vec::with_capacity(total);
                combined.extend(li.iter().cloned());
                combined.extend(ri.iter().cloned());
                MergeResult::One(Node::leaf(combined))
            } else if li.len() >= MIN_ITEMS && ri.len() >= MIN_ITEMS {
                MergeResult::Two(left, right)
            } else {
                let mut combined = Vec::with_capacity(total);
                combined.extend(li.iter().cloned());
                combined.extend(ri.iter().cloned());
                let mid = total / 2;
                let right_vec = combined.split_off(mid);
                MergeResult::Two(Node::leaf(combined), Node::leaf(right_vec))
            }
        }
        (
            Node::Internal {
                height,
                children: lc,
                ..
            },
            Node::Internal { children: rc, .. },
        ) => {
            if total <= MAX_ITEMS {
                let mut combined = Vec::with_capacity(total);
                combined.extend(lc.iter().cloned());
                combined.extend(rc.iter().cloned());
                MergeResult::One(Node::internal(*height, combined))
            } else if lc.len() >= MIN_ITEMS && rc.len() >= MIN_ITEMS {
                MergeResult::Two(left, right)
            } else {
                let mut combined = Vec::with_capacity(total);
                combined.extend(lc.iter().cloned());
                combined.extend(rc.iter().cloned());
                let mid = total / 2;
                let right_vec = combined.split_off(mid);
                MergeResult::Two(
                    Node::internal(*height, combined),
                    Node::internal(*height, right_vec),
                )
            }
        }
        _ => unreachable!("same-height nodes always share Leaf/Internal variant"),
    }
}

/// Attaches `right` (height `rh`) onto the right spine of `left` (height `lh > rh`).
fn push_right(mut left: Arc<Node>, right: Arc<Node>) -> MergeResult {
    let lh = left.height();
    let rh = right.height();
    debug_assert!(lh > rh);

    let child_merge = {
        let Node::Internal { children, .. } = Arc::make_mut(&mut left) else {
            unreachable!();
        };
        let last = children.pop().expect("internal node has children");
        if lh == rh + 1 {
            merge_same_height(last, right)
        } else {
            push_right(last, right)
        }
    };

    let Node::Internal {
        height, children, ..
    } = Arc::make_mut(&mut left)
    else {
        unreachable!();
    };
    let h = *height;
    match child_merge {
        MergeResult::One(c) => children.push(c),
        MergeResult::Two(a, b) => {
            children.push(a);
            children.push(b);
        }
    }

    if children.len() <= MAX_ITEMS {
        Arc::make_mut(&mut left).recompute_summary();
        MergeResult::One(left)
    } else {
        let mid = children.len() / 2;
        let right_children = children.split_off(mid);
        Arc::make_mut(&mut left).recompute_summary();
        MergeResult::Two(left, Node::internal(h, right_children))
    }
}

/// Attaches `left` (height `lh`) onto the left spine of `right` (height `rh > lh`).
fn push_left(left: Arc<Node>, mut right: Arc<Node>) -> MergeResult {
    let lh = left.height();
    let rh = right.height();
    debug_assert!(rh > lh);

    let child_merge = {
        let Node::Internal { children, .. } = Arc::make_mut(&mut right) else {
            unreachable!();
        };
        let first = children.remove(0);
        if rh == lh + 1 {
            merge_same_height(left, first)
        } else {
            push_left(left, first)
        }
    };

    let Node::Internal {
        height, children, ..
    } = Arc::make_mut(&mut right)
    else {
        unreachable!();
    };
    let h = *height;
    match child_merge {
        MergeResult::One(c) => children.insert(0, c),
        MergeResult::Two(a, b) => {
            children.insert(0, b);
            children.insert(0, a);
        }
    }

    if children.len() <= MAX_ITEMS {
        Arc::make_mut(&mut right).recompute_summary();
        MergeResult::One(right)
    } else {
        let mid = children.len() / 2;
        let right_children = children.split_off(mid);
        Arc::make_mut(&mut right).recompute_summary();
        MergeResult::Two(right, Node::internal(h, right_children))
    }
}

/// Partitions `vec` into balanced chunks where every chunk has `MIN_ITEMS..=MAX_ITEMS` items
/// (unless `vec.len() <= MAX_ITEMS`, in which case a single chunk is returned).
fn chunk_balanced<T>(mut vec: Vec<T>) -> Vec<Vec<T>> {
    let n = vec.len();
    if n <= MAX_ITEMS {
        return vec![vec];
    }
    // Target ~24 items per node (right in the middle of MIN_ITEMS=8 and MAX_ITEMS=32)
    // so both inserts and deletes have room before splitting/merging.
    let target = 24usize;
    let num_chunks = n.div_ceil(target).max(2);
    let base = n / num_chunks;
    let extra = n % num_chunks;
    let mut out = Vec::with_capacity(num_chunks);
    let mut iter = vec.drain(..);
    for i in 0..num_chunks {
        let sz = base + usize::from(i < extra);
        out.push(iter.by_ref().take(sz).collect());
    }
    out
}

fn normalize_height_entries(
    entries: &[MeasuredHeightEntry],
    total_len: usize,
) -> Vec<MeasuredHeightEntry> {
    let mut valid: Vec<MeasuredHeightEntry> = entries
        .iter()
        .copied()
        .filter(|e| e.block_idx < total_len && e.height_px.is_finite() && e.height_px >= 0.0)
        .collect();
    if valid.len() <= 1 {
        return valid;
    }
    // Stable sort keeps the latest entry last for duplicate block indices.
    valid.sort_by_key(|e| e.block_idx);
    let mut deduped: Vec<MeasuredHeightEntry> = Vec::with_capacity(valid.len());
    for entry in valid {
        if let Some(last) = deduped.last_mut()
            && last.block_idx == entry.block_idx
        {
            *last = entry;
        } else {
            deduped.push(entry);
        }
    }
    deduped
}

fn height_entry_changes_block(block: &Block, entry: MeasuredHeightEntry) -> bool {
    block.generation == entry.generation
        && (!block.height_state.is_measured() || (block.height() - entry.height_px).abs() >= 0.01)
}

fn apply_heights_leaf(
    items: &[Arc<Block>],
    base_idx: usize,
    entries: &[MeasuredHeightEntry],
) -> Option<(Arc<Node>, usize)> {
    let mut changed = 0usize;
    for &entry in entries {
        if height_entry_changes_block(&items[entry.block_idx - base_idx], entry) {
            changed += 1;
        }
    }
    if changed == 0 {
        return None;
    }
    let mut next_items = items.to_vec();
    for &entry in entries {
        let local = entry.block_idx - base_idx;
        if height_entry_changes_block(&next_items[local], entry) {
            let mut updated = (*next_items[local]).clone();
            updated.height_state = HeightState::Measured(entry.height_px);
            next_items[local] = Arc::new(updated);
        }
    }
    Some((Node::leaf(next_items), changed))
}

fn apply_heights_internal(
    height: u8,
    child_summaries: &[BlockSummary],
    children: &[Arc<Node>],
    base_idx: usize,
    entries: &[MeasuredHeightEntry],
) -> Option<(Arc<Node>, usize)> {
    let first_target = entries[0].block_idx;
    let last_target = entries[entries.len() - 1].block_idx;
    let mut new_children: Option<Vec<Arc<Node>>> = None;
    let mut new_summaries: Option<Vec<BlockSummary>> = None;
    let mut total_applied = 0usize;
    let mut cursor = 0usize;
    let mut child_base = base_idx;

    for (i, (cs, child)) in child_summaries.iter().zip(children.iter()).enumerate() {
        let child_end = child_base + cs.block_count;
        if child_base > last_target {
            break;
        }
        if child_end > first_target {
            let start = cursor + entries[cursor..].partition_point(|e| e.block_idx < child_base);
            let end = start + entries[start..].partition_point(|e| e.block_idx < child_end);
            cursor = end;
            if start < end
                && let Some((updated_child, applied)) =
                    apply_heights_batch_node(child, child_base, &entries[start..end])
            {
                let kids = new_children.get_or_insert_with(|| children.to_vec());
                let sums = new_summaries.get_or_insert_with(|| child_summaries.to_vec());
                sums[i] = updated_child.summary();
                kids[i] = updated_child;
                total_applied += applied;
            }
        }
        child_base = child_end;
    }

    let (children, child_summaries) = (new_children?, new_summaries?);
    let summary = BlockSummary::sum_summaries(&child_summaries);
    Some((
        Arc::new(Node::Internal {
            height,
            summary,
            child_summaries,
            children,
        }),
        total_applied,
    ))
}

fn apply_heights_batch_node(
    node: &Arc<Node>,
    base_idx: usize,
    entries: &[MeasuredHeightEntry],
) -> Option<(Arc<Node>, usize)> {
    if entries.is_empty() {
        return None;
    }
    match node.as_ref() {
        Node::Leaf { items, .. } => apply_heights_leaf(items, base_idx, entries),
        Node::Internal {
            height,
            child_summaries,
            children,
            ..
        } => apply_heights_internal(*height, child_summaries, children, base_idx, entries),
    }
}

fn collect_node_ptrs(node: &Arc<Node>, out: &mut HashSet<usize>) {
    out.insert(Arc::as_ptr(node) as usize);
    if let Node::Internal { children, .. } = node.as_ref() {
        for child in children {
            collect_node_ptrs(child, out);
        }
    }
}

fn count_matching_node_ptrs(node: &Arc<Node>, ptrs: &HashSet<usize>) -> usize {
    let mut count = usize::from(ptrs.contains(&(Arc::as_ptr(node) as usize)));
    if let Node::Internal { children, .. } = node.as_ref() {
        for child in children {
            count += count_matching_node_ptrs(child, ptrs);
        }
    }
    count
}

fn collect_bib_indices_node(node: &Node, base_idx: usize, out: &mut Vec<usize>) {
    match node {
        Node::Leaf { items, .. } => {
            for (offset, b) in items.iter().enumerate() {
                if matches!(b.data, BlockData::BibliographyEntry { .. }) {
                    out.push(base_idx + offset);
                }
            }
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur_base = base_idx;
            for (cs, child) in child_summaries.iter().zip(children.iter()) {
                if cs.bibliography_entry_count > 0 {
                    collect_bib_indices_node(child, cur_base, out);
                }
                cur_base += cs.block_count;
            }
        }
    }
}

fn select_child_by_block(child_summaries: &[BlockSummary], rem: &mut usize) -> (usize, f64) {
    let mut skipped_y = 0.0_f64;
    for (i, cs) in child_summaries.iter().enumerate() {
        if *rem < cs.block_count {
            return (i, skipped_y);
        }
        *rem -= cs.block_count;
        skipped_y += cs.total_height_px;
    }
    (child_summaries.len() - 1, skipped_y)
}

fn select_leaf_by_y(
    items: &[Arc<Block>],
    mut rem_y: f64,
    base_idx: usize,
    total_len: usize,
) -> usize {
    for (i, b) in items.iter().enumerate() {
        let h = f64::from(b.height());
        if rem_y < h || i + 1 == items.len() {
            return (base_idx + i).min(total_len - 1);
        }
        rem_y -= h;
    }
    total_len - 1
}

fn select_child_by_y(child_summaries: &[BlockSummary], rem_y: &mut f64, idx: &mut usize) -> usize {
    for (i, cs) in child_summaries.iter().enumerate() {
        if *rem_y < cs.total_height_px || i + 1 == child_summaries.len() {
            return i;
        }
        *rem_y -= cs.total_height_px;
        *idx += cs.block_count;
    }
    child_summaries.len() - 1
}

fn assert_summary_eq(actual: BlockSummary, expected: BlockSummary, height_tol: f64, label: &str) {
    assert_eq!(actual.block_count, expected.block_count);
    assert_eq!(actual.total_words, expected.total_words);
    assert_eq!(actual.non_empty_blocks, expected.non_empty_blocks);
    assert_eq!(actual.unmeasured_count, expected.unmeasured_count);
    assert_eq!(
        actual.bibliography_entry_count,
        expected.bibliography_entry_count
    );
    assert_eq!(actual.heading_count, expected.heading_count);
    assert_eq!(actual.min_heading_level, expected.min_heading_level);
    assert!(
        (actual.total_height_px - expected.total_height_px).abs() < height_tol,
        "{label} height summary drift: {} vs {}",
        actual.total_height_px,
        expected.total_height_px
    );
}

fn verify_leaf(items: &[Arc<Block>], summary: BlockSummary, is_root: bool) -> (u8, BlockSummary) {
    assert!(items.len() <= MAX_ITEMS, "leaf overflow: {}", items.len());
    if !is_root {
        assert!(
            items.len() >= MIN_ITEMS,
            "non-root leaf underflow: {}",
            items.len()
        );
    }
    let exact = BlockSummary::sum_blocks(items);
    assert_summary_eq(summary, exact, 1e-4, "leaf");
    (0, summary)
}

fn verify_internal(
    height: u8,
    summary: BlockSummary,
    child_summaries: &[BlockSummary],
    children: &[Arc<Node>],
    is_root: bool,
) -> (u8, BlockSummary) {
    assert!(height >= 1, "internal node must have height >= 1");
    assert_eq!(children.len(), child_summaries.len());
    assert!(
        children.len() <= MAX_ITEMS,
        "internal overflow: {}",
        children.len()
    );
    let min_children = if is_root { 2 } else { MIN_ITEMS };
    assert!(
        children.len() >= min_children,
        "internal node underflow: {} < {min_children} (is_root={is_root})",
        children.len()
    );
    let mut exact = BlockSummary::default();
    for (c, cs) in children.iter().zip(child_summaries.iter()) {
        let (ch, c_sum) = verify_node(c, false);
        assert_eq!(
            ch + 1,
            height,
            "unbalanced child height {ch} under parent height {height}"
        );
        assert_summary_eq(*cs, c_sum, 1e-4, "child");
        exact.add_assign(c_sum);
    }
    assert_summary_eq(summary, exact, 1e-3, "internal");
    (height, summary)
}

fn verify_node(node: &Node, is_root: bool) -> (u8, BlockSummary) {
    match node {
        Node::Leaf { summary, items } => verify_leaf(items, *summary, is_root),
        Node::Internal {
            height,
            summary,
            child_summaries,
            children,
        } => verify_internal(*height, *summary, child_summaries, children, is_root),
    }
}

fn find_next_heading_le(
    node: &Node,
    base_idx: usize,
    start_idx: usize,
    max_level: u8,
) -> Option<usize> {
    let sum = node.summary();
    if sum.min_heading_level == 0
        || sum.min_heading_level > max_level
        || base_idx + sum.block_count <= start_idx
    {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_start = start_idx.saturating_sub(base_idx);
            for (i, b) in items.iter().enumerate().skip(local_start) {
                if let BlockData::Heading { level, .. } = b.data
                    && level.clamp(1, 6) <= max_level
                {
                    return Some(base_idx + i);
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cur + cs.block_count > start_idx
                    && cs.min_heading_level != 0
                    && cs.min_heading_level <= max_level
                    && let Some(found) = find_next_heading_le(c, cur, start_idx, max_level)
                {
                    return Some(found);
                }
                cur += cs.block_count;
            }
            None
        }
    }
}

fn find_prev_heading_before(node: &Node, base_idx: usize, limit_idx: usize) -> Option<(usize, u8)> {
    let sum = node.summary();
    if sum.heading_count == 0 || base_idx >= limit_idx {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_end = (limit_idx - base_idx).min(items.len());
            for i in (0..local_end).rev() {
                if let BlockData::Heading { level, .. } = items[i].data {
                    return Some((base_idx + i, level.clamp(1, 6)));
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut end_idx = base_idx + sum.block_count;
            for (c, cs) in children.iter().zip(child_summaries.iter()).rev() {
                let start_idx = end_idx - cs.block_count;
                if start_idx < limit_idx
                    && cs.heading_count > 0
                    && let Some(found) = find_prev_heading_before(c, start_idx, limit_idx)
                {
                    return Some(found);
                }
                end_idx = start_idx;
            }
            None
        }
    }
}

fn collect_heading_locs_node(node: &Node, base_idx: usize, out: &mut Vec<(usize, u64, u8)>) {
    if node.summary().heading_count == 0 {
        return;
    }
    match node {
        Node::Leaf { items, .. } => {
            for (i, b) in items.iter().enumerate() {
                if let BlockData::Heading { level, .. } = b.data {
                    out.push((base_idx + i, b.id, level.clamp(1, 6)));
                }
            }
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cs.heading_count > 0 {
                    collect_heading_locs_node(c, cur, out);
                }
                cur += cs.block_count;
            }
        }
    }
}
