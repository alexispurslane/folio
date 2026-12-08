//! Document buffer, persistent rope snapshots, and block-height Fenwick tree.
//!
//! # Invariants
//!
//! - `BlockHeightTree`: every stored height is finite and non-negative, and every
//!   Fenwick prefix sum matches the exact sum of `heights[0..i]`.
//! - `DocumentBuffer`:
//!   1. `blocks` partition `0..rope.len_bytes()` contiguously with no gaps or overlaps
//!      (an empty document has exactly one empty block `0..0`).
//!   2. `blocks.len() == height_tree.len()`.
//!   3. `height_tree.height_of(i)` equals `blocks[i].height()`.
//!   4. `total_words` equals the exact sum of `blocks[i].word_count`.

use ropey::{Rope, RopeSlice};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

/// Default logical line height (pixels) used to estimate unshaped paragraph heights.
const ESTIMATED_LINE_HEIGHT_PX: f32 = 28.0;
/// Approximate characters per line at a 68-character prose measure.
const ESTIMATED_CHARS_PER_LINE: usize = 68;
/// Vertical paragraph spacing (pixels) added to each estimated block.
const ESTIMATED_PARAGRAPH_GAP_PX: f32 = 14.0;

/// Whether a block's height in logical pixels is estimated from byte length or
/// measured by the typography engine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeightState {
    Estimated(f32),
    Measured(f32),
}

impl HeightState {
    pub fn pixels(self) -> f32 {
        match self {
            Self::Estimated(px) | Self::Measured(px) => px,
        }
    }

    pub fn is_measured(self) -> bool {
        matches!(self, Self::Measured(_))
    }
}

/// Summary of one contiguous top-level block in the document rope.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockSpan {
    pub byte_range: Range<usize>,
    pub word_count: usize,
    pub height_state: HeightState,
    pub generation: u64,
}

impl BlockSpan {
    pub fn height(&self) -> f32 {
        self.height_state.pixels()
    }
}

/// Result returned after any mutating document edit or undo/redo step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub version: u64,
    pub dirty_blocks: Range<usize>,
    pub new_cursor: usize,
}

/// Immutable O(1) snapshot of a `DocumentBuffer` safe to send to background workers.
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub rope: Rope,
    pub version: u64,
    pub blocks: Arc<[BlockSpan]>,
}

/// One reversible edit recorded on the undo/redo stacks.
#[derive(Debug, Clone)]
struct EditRecord {
    byte_start: usize,
    removed: String,
    inserted: String,
    cursor_before: usize,
    cursor_after: usize,
}

/// Fenwick tree maintaining O(log B) vertical height queries and updates over blocks.
#[derive(Debug, Clone)]
pub struct BlockHeightTree {
    heights: Vec<f32>,
    /// 1-indexed Fenwick tree stored in f64 to avoid precision drift across thousands of blocks.
    tree: Vec<f64>,
}

impl BlockHeightTree {
    /// Builds a Fenwick tree in O(B) time from initial block heights.
    pub fn from_heights(heights: Vec<f32>) -> Self {
        let n = heights.len();
        let mut tree = vec![0.0_f64; n + 1];
        for (i, &h) in heights.iter().enumerate() {
            debug_assert!(h.is_finite() && h >= 0.0, "invalid block height {h}");
            let idx = i + 1;
            tree[idx] += f64::from(h);
            let parent = idx + idx.isolate_lowest_one();
            if parent <= n {
                tree[parent] += tree[idx];
            }
        }
        Self { heights, tree }
    }

    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    pub fn height_of(&self, block_idx: usize) -> f32 {
        self.heights[block_idx]
    }

    /// Updates one block's height in O(log B) time.
    pub fn set_height(&mut self, block_idx: usize, new_height: f32) {
        assert!(
            new_height.is_finite() && new_height >= 0.0,
            "block height must be finite and non-negative, got {new_height}"
        );
        let old = self.heights[block_idx];
        let delta = f64::from(new_height) - f64::from(old);
        if delta == 0.0 {
            return;
        }
        self.heights[block_idx] = new_height;
        let mut idx = block_idx + 1;
        let n = self.heights.len();
        while idx <= n {
            self.tree[idx] += delta;
            idx += idx.isolate_lowest_one();
        }
    }

    /// Returns the vertical pixel offset of the top of `block_idx` in O(log B) time.
    /// `block_idx == self.len()` returns `total_height()`.
    pub fn y_offset_of(&self, block_idx: usize) -> f64 {
        let mut idx = block_idx.min(self.heights.len());
        let mut sum = 0.0_f64;
        while idx > 0 {
            sum += self.tree[idx];
            idx &= idx - 1;
        }
        sum
    }

    /// Returns the sum of all block heights in O(log B) time.
    pub fn total_height(&self) -> f64 {
        self.y_offset_of(self.heights.len())
    }

    /// Finds the index of the block containing vertical coordinate `y` in O(log B) time.
    /// Clamps cleanly to `0` for `y <= 0.0` and to `len - 1` for `y >= total_height()`.
    pub fn block_at_y(&self, y: f64) -> usize {
        let n = self.heights.len();
        if n == 0 || y <= 0.0 {
            return 0;
        }
        let mut idx = 0usize;
        let mut acc = 0.0_f64;
        let mut bit = n.next_power_of_two();
        while bit > 0 {
            let next = idx + bit;
            if next <= n && acc + self.tree[next] <= y {
                acc += self.tree[next];
                idx = next;
            }
            bit >>= 1;
        }
        idx.min(n - 1)
    }

    /// Returns the contiguous range of blocks intersecting `[viewport_top, viewport_top + viewport_height]`.
    pub fn visible_block_range(&self, viewport_top: f64, viewport_height: f64) -> Range<usize> {
        let n = self.heights.len();
        if n == 0 || viewport_height <= 0.0 {
            return 0..0;
        }
        let top = viewport_top.max(0.0);
        let start = self.block_at_y(top);
        let bottom = top + viewport_height;
        let end_inclusive = self.block_at_y((bottom - 1e-6).max(top));
        start..(end_inclusive + 1).min(n)
    }

    /// Verifies all Fenwick tree invariants on demand.
    pub fn check_invariants(&self) {
        assert_eq!(self.tree.len(), self.heights.len() + 1);
        let mut running = 0.0_f64;
        for (i, &h) in self.heights.iter().enumerate() {
            assert!(h.is_finite() && h >= 0.0, "non-finite/negative height at {i}: {h}");
            let got = self.y_offset_of(i);
            assert!(
                (got - running).abs() < 1e-5,
                "Fenwick prefix mismatch at {i}: got {got}, expected {running}"
            );
            running += f64::from(h);
        }
        let total = self.total_height();
        assert!(
            (total - running).abs() < 1e-5,
            "Fenwick total mismatch: got {total}, expected {running}"
        );
    }
}

/// Authoritative document stock owning the persistent rope, block index, height tree,
/// and lossless Emacs append-only undo log.
#[derive(Debug, Clone)]
pub struct DocumentBuffer {
    rope: Rope,
    version: u64,
    next_generation: u64,
    blocks: Vec<BlockSpan>,
    height_tree: BlockHeightTree,
    total_words: usize,
    /// Append-only Emacs undo log: every edit and every undo inverse is pushed here
    /// so branching edits after undo never destroy earlier document states.
    undo_log: Vec<EditRecord>,
    /// Active cursor walking backward through `undo_log` during consecutive undo steps.
    /// Reset to `None` whenever a non-undo command or new edit breaks the undo chain.
    undo_cursor: Option<usize>,
    /// Indices into `undo_log` of inverse entries appended during the active undo chain,
    /// allowing explicit CUA `redo()` without ever truncating `undo_log`.
    redo_indices: Vec<usize>,
    cached_snapshot_blocks: Option<Arc<[BlockSpan]>>,
}

impl DocumentBuffer {
    /// Creates a document buffer from initial UTF-8 Markdown text.
    pub fn from_markdown(text: &str) -> Self {
        let rope = Rope::from_str(text);
        let mut next_generation = 1u64;
        let blocks = partition_rope_blocks(&rope, &mut next_generation);
        let total_words = blocks.iter().map(|b| b.word_count).sum();
        let heights = blocks.iter().map(BlockSpan::height).collect();
        let height_tree = BlockHeightTree::from_heights(heights);
        Self {
            rope,
            version: 1,
            next_generation,
            blocks,
            height_tree,
            total_words,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
            cached_snapshot_blocks: None,
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn blocks(&self) -> &[BlockSpan] {
        &self.blocks
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn total_words(&self) -> usize {
        self.total_words
    }

    pub fn total_height(&self) -> f64 {
        self.height_tree.total_height()
    }

    pub fn block_y_offset(&self, block_idx: usize) -> f64 {
        self.height_tree.y_offset_of(block_idx)
    }

    pub fn visible_blocks(&self, scroll_y: f64, viewport_height: f64) -> Range<usize> {
        self.height_tree.visible_block_range(scroll_y, viewport_height)
    }

    /// Finds the block containing `byte_offset` in O(log B) time.
    pub fn block_at_byte(&self, byte_offset: usize) -> usize {
        let clamped = byte_offset.min(self.rope.len_bytes());
        match self.blocks.binary_search_by(|b| {
            if clamped < b.byte_range.start {
                std::cmp::Ordering::Greater
            } else if clamped >= b.byte_range.end && b.byte_range.end < self.rope.len_bytes() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(idx) => idx,
            Err(idx) => idx.min(self.blocks.len().saturating_sub(1)),
        }
    }

    /// Returns the text slice belonging to `block_idx`.
    pub fn slice_block(&self, block_idx: usize) -> Cow<'_, str> {
        let range = self.blocks[block_idx].byte_range.clone();
        Cow::from(self.rope.byte_slice(range))
    }

    /// Clones an immutable snapshot for background workers in O(1) amortized time.
    pub fn snapshot(&mut self) -> DocumentSnapshot {
        let blocks = match &self.cached_snapshot_blocks {
            Some(arc) => Arc::clone(arc),
            None => {
                let arc: Arc<[BlockSpan]> = Arc::from(self.blocks.as_slice());
                self.cached_snapshot_blocks = Some(Arc::clone(&arc));
                arc
            }
        };
        DocumentSnapshot {
            rope: self.rope.clone(),
            version: self.version,
            blocks,
        }
    }

    /// Inserts `text` at `byte_offset`, recording an undo entry.
    pub fn insert(&mut self, byte_offset: usize, text: &str) -> EditOutcome {
        self.replace_range(byte_offset..byte_offset, text, byte_offset)
    }

    /// Deletes `byte_range`, recording an undo entry.
    pub fn delete(&mut self, byte_range: Range<usize>) -> EditOutcome {
        let cursor_before = byte_range.end;
        self.replace_range(byte_range, "", cursor_before)
    }

    /// Replaces `byte_range` with `replacement`, updating blocks, height tree, and undo stack.
    pub fn replace_range(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
        cursor_before: usize,
    ) -> EditOutcome {
        let len = self.rope.len_bytes();
        assert!(
            byte_range.start <= byte_range.end && byte_range.end <= len,
            "byte_range {byte_range:?} out of bounds for len {len}"
        );
        let removed = self.rope.byte_slice(byte_range.clone()).to_string();
        let cursor_after = byte_range.start + replacement.len();

        let outcome = self.apply_raw_replace(byte_range.clone(), replacement, cursor_after);

        self.undo_log.push(EditRecord {
            byte_start: byte_range.start,
            removed,
            inserted: replacement.to_owned(),
            cursor_before: cursor_before.min(len),
            cursor_after,
        });
        self.undo_cursor = None;
        self.redo_indices.clear();
        outcome
    }

    /// Breaks any active Emacs undo chain so the next `undo()` reverses direction from the log tip.
    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    /// Undoes one step along the lossless Emacs undo log, appending the inverse edit to
    /// `undo_log` so no prior state is ever lost across branching edits.
    pub fn undo(&mut self) -> Option<EditOutcome> {
        let cur = self.undo_cursor.unwrap_or(self.undo_log.len());
        if cur == 0 {
            return None;
        }
        let target_idx = cur - 1;
        let rec = self.undo_log[target_idx].clone();
        let end = rec.byte_start + rec.inserted.len();
        let outcome = self.apply_raw_replace(rec.byte_start..end, &rec.removed, rec.cursor_before);

        let inverse_idx = self.undo_log.len();
        self.undo_log.push(EditRecord {
            byte_start: rec.byte_start,
            removed: rec.inserted,
            inserted: rec.removed,
            cursor_before: rec.cursor_after,
            cursor_after: rec.cursor_before,
        });
        self.undo_cursor = Some(target_idx);
        self.redo_indices.push(inverse_idx);
        Some(outcome)
    }

    /// Re-applies the most recent undo in the current chain while preserving the lossless log.
    pub fn redo(&mut self) -> Option<EditOutcome> {
        let inv_idx = self.redo_indices.pop()?;
        let inv = self.undo_log[inv_idx].clone();
        let end = inv.byte_start + inv.inserted.len();
        let outcome = self.apply_raw_replace(inv.byte_start..end, &inv.removed, inv.cursor_before);

        self.undo_log.push(EditRecord {
            byte_start: inv.byte_start,
            removed: inv.inserted,
            inserted: inv.removed,
            cursor_before: inv.cursor_after,
            cursor_after: inv.cursor_before,
        });
        if let Some(cur) = self.undo_cursor {
            self.undo_cursor = Some((cur + 1).min(self.undo_log.len()));
        }
        Some(outcome)
    }

    /// Applies a measured pixel height from the typography engine or background
    /// `HeightConvergence` worker. Returns `false` if `block_idx` is out of range or
    /// its generation no longer matches `expected_generation`.
    pub fn apply_measured_height(
        &mut self,
        block_idx: usize,
        expected_generation: u64,
        height_px: f32,
    ) -> bool {
        let Some(block) = self.blocks.get_mut(block_idx) else {
            return false;
        };
        if block.generation != expected_generation {
            return false;
        }
        assert!(
            height_px.is_finite() && height_px >= 0.0,
            "measured height must be finite and non-negative, got {height_px}"
        );
        block.height_state = HeightState::Measured(height_px);
        self.height_tree.set_height(block_idx, height_px);
        self.cached_snapshot_blocks = None;
        true
    }

    /// Verifies all `DocumentBuffer` and `BlockHeightTree` invariants on demand.
    pub fn check_invariants(&self) {
        assert!(!self.blocks.is_empty(), "blocks must never be empty");
        assert_eq!(self.blocks.len(), self.height_tree.len());
        self.height_tree.check_invariants();

        let mut expected_start = 0usize;
        let mut word_sum = 0usize;
        for (i, block) in self.blocks.iter().enumerate() {
            assert_eq!(
                block.byte_range.start, expected_start,
                "block {i} start {} != expected {expected_start}",
                block.byte_range.start
            );
            assert!(
                block.byte_range.start <= block.byte_range.end,
                "block {i} inverted range {:?}",
                block.byte_range
            );
            expected_start = block.byte_range.end;

            let slice = self.rope.byte_slice(block.byte_range.clone());
            let exact_words = count_words_slice(slice);
            assert_eq!(
                block.word_count, exact_words,
                "block {i} word_count {} != exact {exact_words}",
                block.word_count
            );
            word_sum += block.word_count;

            assert!(
                (self.height_tree.height_of(i) - block.height()).abs() < 1e-6,
                "height tree desync at block {i}"
            );
        }
        assert_eq!(
            expected_start,
            self.rope.len_bytes(),
            "blocks do not reach rope end"
        );
        assert_eq!(
            self.total_words, word_sum,
            "total_words {} != exact sum {word_sum}",
            self.total_words
        );
    }

    fn apply_raw_replace(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
        new_cursor: usize,
    ) -> EditOutcome {
        let old_start_block = self.block_at_byte(byte_range.start);
        let old_end_block = self.block_at_byte(byte_range.end);

        let removed_slice = self.rope.byte_slice(byte_range.clone());
        let touches_structural_boundary = old_start_block != old_end_block
            || slice_contains_newline(removed_slice)
            || replacement.contains('\n')
            || block_might_be_delimited(self.rope.byte_slice(self.blocks[old_start_block].byte_range.clone()))
            || text_has_block_delimiter(replacement);

        // Apply edit to rope using char indices (O(log N)).
        let start_char = self.rope.byte_to_char(byte_range.start);
        let end_char = self.rope.byte_to_char(byte_range.end);
        if start_char < end_char {
            self.rope.remove(start_char..end_char);
        }
        if !replacement.is_empty() {
            self.rope.insert(start_char, replacement);
        }

        let delta = replacement.len() as isize - (byte_range.end - byte_range.start) as isize;
        self.version += 1;
        self.cached_snapshot_blocks = None;

        // Fast path: single-block intra-line edit with no structural boundary change.
        if !touches_structural_boundary {
            let block = &mut self.blocks[old_start_block];
            block.byte_range.end = (block.byte_range.end as isize + delta) as usize;
            let slice = self.rope.byte_slice(block.byte_range.clone());
            let new_words = count_words_slice(slice);
            self.total_words = self.total_words - block.word_count + new_words;
            block.word_count = new_words;
            let est_height = estimate_block_height_px(block.byte_range.len());
            block.height_state = HeightState::Estimated(est_height);
            block.generation = self.next_generation;
            self.next_generation += 1;
            self.height_tree.set_height(old_start_block, est_height);

            if delta != 0 {
                for later in &mut self.blocks[old_start_block + 1..] {
                    later.byte_range.start = (later.byte_range.start as isize + delta) as usize;
                    later.byte_range.end = (later.byte_range.end as isize + delta) as usize;
                }
            }

            return EditOutcome {
                version: self.version,
                dirty_blocks: old_start_block..(old_start_block + 1),
                new_cursor,
            };
        }

        // Structural path: re-partition blocks cleanly while preserving untouched
        // prefix and suffix block generations and measured heights.
        let mut new_blocks = partition_rope_blocks(&self.rope, &mut self.next_generation);

        // Preserve unchanged prefix blocks before `old_start_block`.
        let mut prefix_preserved = 0usize;
        while prefix_preserved < old_start_block
            && prefix_preserved < new_blocks.len()
            && new_blocks[prefix_preserved].byte_range == self.blocks[prefix_preserved].byte_range
        {
            new_blocks[prefix_preserved].generation = self.blocks[prefix_preserved].generation;
            new_blocks[prefix_preserved].height_state = self.blocks[prefix_preserved].height_state;
            prefix_preserved += 1;
        }

        // Preserve unchanged suffix blocks after `old_end_block`.
        let mut suffix_preserved = 0usize;
        let old_suffix_avail = self.blocks.len().saturating_sub(old_end_block + 1);
        let new_suffix_avail = new_blocks.len().saturating_sub(prefix_preserved);
        let max_suffix = old_suffix_avail.min(new_suffix_avail);
        while suffix_preserved < max_suffix {
            let old_idx = self.blocks.len() - 1 - suffix_preserved;
            let new_idx = new_blocks.len() - 1 - suffix_preserved;
            let old_b = &self.blocks[old_idx];
            let shifted_start = (old_b.byte_range.start as isize + delta) as usize;
            let shifted_end = (old_b.byte_range.end as isize + delta) as usize;
            if new_blocks[new_idx].byte_range == (shifted_start..shifted_end) {
                new_blocks[new_idx].generation = old_b.generation;
                new_blocks[new_idx].height_state = old_b.height_state;
                suffix_preserved += 1;
            } else {
                break;
            }
        }

        let dirty_start = prefix_preserved;
        let dirty_end = new_blocks.len().saturating_sub(suffix_preserved).max(dirty_start);

        self.total_words = new_blocks.iter().map(|b| b.word_count).sum();
        let heights = new_blocks.iter().map(BlockSpan::height).collect();
        self.height_tree = BlockHeightTree::from_heights(heights);
        self.blocks = new_blocks;

        EditOutcome {
            version: self.version,
            dirty_blocks: dirty_start..dirty_end,
            new_cursor,
        }
    }
}

/// Estimates logical pixel height for an unmeasured block from its UTF-8 byte length.
pub fn estimate_block_height_px(byte_len: usize) -> f32 {
    let lines = (byte_len / ESTIMATED_CHARS_PER_LINE).max(1) as f32;
    lines * ESTIMATED_LINE_HEIGHT_PX + ESTIMATED_PARAGRAPH_GAP_PX
}

fn count_words_slice(slice: RopeSlice<'_>) -> usize {
    let mut words = 0usize;
    let mut in_word = false;
    for chunk in slice.chunks() {
        for ch in chunk.chars() {
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
        }
    }
    words
}

fn slice_contains_newline(slice: RopeSlice<'_>) -> bool {
    slice.chunks().any(|c| c.as_bytes().contains(&b'\n'))
}

fn text_has_block_delimiter(text: &str) -> bool {
    text.contains("```") || text.contains("~~~") || text.contains("$$") || text.contains("---")
}

fn block_might_be_delimited(slice: RopeSlice<'_>) -> bool {
    slice.chunks().any(|c| {
        c.contains("```") || c.contains("~~~") || c.contains("$$") || c.contains("---")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelimiterMode {
    Normal,
    Frontmatter,
    Fence { ch: u8, len: usize },
    DisplayMath,
}

/// Partitions `rope` into contiguous top-level Markdown blocks separated by blank lines,
/// keeping YAML frontmatter, fenced code blocks, and `$$` display math intact.
fn partition_rope_blocks(rope: &Rope, next_generation: &mut u64) -> Vec<BlockSpan> {
    let total_bytes = rope.len_bytes();
    if total_bytes == 0 {
        let generation = *next_generation;
        *next_generation += 1;
        return vec![BlockSpan {
            byte_range: 0..0,
            word_count: 0,
            height_state: HeightState::Estimated(estimate_block_height_px(0)),
            generation,
        }];
    }

    let mut blocks = Vec::new();
    let mut block_start = 0usize;
    let mut mode = DelimiterMode::Normal;
    let mut line_byte_start = 0usize;
    let mut saw_content_in_block = false;

    for line_idx in 0..rope.len_lines() {
        let line_slice = rope.line(line_idx);
        let line_len = line_slice.len_bytes();
        let line_end = line_byte_start + line_len;
        let line_str: Cow<'_, str> = Cow::from(line_slice);
        let trimmed = line_str.trim();

        match mode {
            DelimiterMode::Normal => {
                if line_idx == 0 && trimmed == "---" {
                    mode = DelimiterMode::Frontmatter;
                    saw_content_in_block = true;
                } else if let Some((ch, len)) = parse_fence_open(trimmed) {
                    mode = DelimiterMode::Fence { ch, len };
                    saw_content_in_block = true;
                } else if trimmed == "$$" {
                    mode = DelimiterMode::DisplayMath;
                    saw_content_in_block = true;
                } else if trimmed.is_empty() {
                    if saw_content_in_block {
                        push_block(rope, block_start..line_end, next_generation, &mut blocks);
                        block_start = line_end;
                        saw_content_in_block = false;
                    }
                } else {
                    saw_content_in_block = true;
                }
            }
            DelimiterMode::Frontmatter => {
                if trimmed == "---" || trimmed == "..." {
                    mode = DelimiterMode::Normal;
                }
            }
            DelimiterMode::Fence { ch, len } => {
                if is_fence_close(trimmed, ch, len) {
                    mode = DelimiterMode::Normal;
                }
            }
            DelimiterMode::DisplayMath => {
                if trimmed == "$$" {
                    mode = DelimiterMode::Normal;
                }
            }
        }

        line_byte_start = line_end;
    }

    if block_start < total_bytes {
        push_block(rope, block_start..total_bytes, next_generation, &mut blocks);
    } else if !blocks.is_empty() {
        // Trailing blank line at EOF produces an empty active block at `total_bytes..total_bytes`.
        push_block(rope, total_bytes..total_bytes, next_generation, &mut blocks);
    }

    blocks
}

fn push_block(
    rope: &Rope,
    byte_range: Range<usize>,
    next_generation: &mut u64,
    out: &mut Vec<BlockSpan>,
) {
    let slice = rope.byte_slice(byte_range.clone());
    let word_count = count_words_slice(slice);
    let est_height = estimate_block_height_px(byte_range.len());
    let generation = *next_generation;
    *next_generation += 1;
    out.push(BlockSpan {
        byte_range,
        word_count,
        height_state: HeightState::Estimated(est_height),
        generation,
    });
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == first).count();
    if count < 3 {
        return None;
    }
    // Backtick fence info string cannot contain backticks (CommonMark).
    if first == b'`' && bytes[count..].contains(&b'`') {
        return None;
    }
    Some((first, count))
}

fn is_fence_close(trimmed: &str, ch: u8, open_len: usize) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() >= open_len && bytes.iter().all(|&b| b == ch)
}
