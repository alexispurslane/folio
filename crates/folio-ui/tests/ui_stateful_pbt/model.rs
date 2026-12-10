//! Unified authoritative naive `ReferenceUiModel` for Layer 1 stateful PBT.
//!
//! Owns all mutable UI state using simple standard-library structures (`Vec<ModelBlock>`,
//! recursive `ModelLayout`, `BTreeMap`, `HashSet`, `ModelSearchState`) without copying
//! production SumTree, Knuth-Plass, Hayagriva CSL, or SymSpell engines.

use crate::actions::SimDropZone;
use crate::fixtures::WELCOME_BLOCKS;
use crate::search_model::ModelSearchState;
use folio_cite::{BibliographyPlacement, BookmarkCitation, CitationStyle, MetadataUpdate, normalize_domain};
use folio_core::{BlockType, DocPos, KeyPrefix, KeymapMode};
use folio_spell::normalize_word_entry;
use folio_ui::app::{FileMenuSubmenu, LeftDrawer, RightDrawer, SearchPanelMode, SettingsTab};
use folio_ui::settings::{AppSettings, DocumentCitationSettings};
use folio_ui::{PaneRect, SplitAxis};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::PathBuf;

pub type DiskFileMap = BTreeMap<PathBuf, Vec<ModelBlock>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelBlock {
    pub uid: u64,
    pub kind: BlockType,
    pub text: String,
}

impl ModelBlock {
    pub fn with_uid(uid: u64, kind: BlockType, text: impl Into<String>) -> Self {
        Self {
            uid,
            kind,
            text: text.into(),
        }
    }

    pub fn from_pairs(pairs: &[(BlockType, &str)]) -> Vec<Self> {
        pairs
            .iter()
            .enumerate()
            .map(|(i, &(k, t))| Self::with_uid((i + 1) as u64, k, t))
            .collect()
    }

    pub fn allows_internal_newlines(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Code | BlockType::Latex | BlockType::Table
        )
    }

    pub fn supports_inline_markdown(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Text
                | BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
                | BlockType::BibliographyEntry
        )
    }

    pub fn is_text_editable(&self) -> bool {
        !matches!(
            self.kind,
            BlockType::Divider | BlockType::Table | BlockType::Image | BlockType::BibliographyEntry
        )
    }

    pub fn heading_level(&self) -> Option<u8> {
        match self.kind {
            BlockType::Heading1 => Some(1),
            BlockType::Heading2 => Some(2),
            BlockType::Heading3 => Some(3),
            BlockType::Heading4 => Some(4),
            BlockType::Heading5 => Some(5),
            BlockType::Heading6 => Some(6),
            _ => None,
        }
    }

    pub fn word_count(&self) -> usize {
        match self.kind {
            BlockType::Divider => 0,
            BlockType::Table => self
                .text
                .lines()
                .flat_map(|line| line.trim().trim_matches('|').split('|'))
                .map(|cell| cell.split_whitespace().count())
                .sum(),
            _ => self.text.split_whitespace().count(),
        }
    }

    pub fn is_non_empty(&self) -> bool {
        match self.kind {
            BlockType::Divider | BlockType::Table => true,
            BlockType::Image => {
                // Image editable text is `![alt](path)`.
                self.text != "![]()"
            }
            _ => !self.text.trim().is_empty(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelUndoEntry {
    pub before: Vec<ModelBlock>,
}

#[derive(Debug, Clone)]
pub struct ModelDoc {
    pub title: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub blocks: Vec<ModelBlock>,
    pub next_uid: u64,
    pub undo_log: Vec<ModelUndoEntry>,
    pub undo_cursor: Option<usize>,
    pub redo_indices: Vec<usize>,
    pub collapsed_headings: BTreeSet<u64>,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub has_custom_citations: bool,
}

impl ModelDoc {
    pub fn new(
        title: String,
        path: Option<PathBuf>,
        mut blocks: Vec<ModelBlock>,
        cite_cfg: DocumentCitationSettings,
        has_custom_citations: bool,
    ) -> Self {
        let mut uid = 1u64;
        for b in &mut blocks {
            b.uid = uid;
            uid += 1;
        }
        Self {
            title,
            path,
            dirty: false,
            blocks,
            next_uid: uid,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
            collapsed_headings: BTreeSet::new(),
            citation_style: cite_cfg.citation_style,
            placement: cite_cfg.placement,
            has_custom_citations,
        }
    }

    pub fn alloc_uid(&mut self) -> u64 {
        let u = self.next_uid;
        self.next_uid += 1;
        u
    }

    pub fn empty_text_block(&mut self) -> ModelBlock {
        let uid = self.alloc_uid();
        ModelBlock::with_uid(uid, BlockType::Text, "")
    }

    pub fn blocks_view(&self) -> Vec<(BlockType, String)> {
        self.blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect()
    }

    pub fn clamp_pos(&self, pos: DocPos) -> DocPos {
        if self.blocks.is_empty() {
            return DocPos::ZERO;
        }
        let b = pos.block.min(self.blocks.len() - 1);
        let text = &self.blocks[b].text;
        let mut off = pos.offset.min(text.len());
        while off > 0 && !text.is_char_boundary(off) {
            off -= 1;
        }
        DocPos::new(b, off)
    }

    pub fn end_pos(&self) -> DocPos {
        let last = self.blocks.len().saturating_sub(1);
        DocPos::new(last, self.blocks.get(last).map_or(0, |b| b.text.len()))
    }

    pub fn record_mutation(&mut self, before: Vec<ModelBlock>) {
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.undo_log.push(ModelUndoEntry { before });
        let live: HashSet<u64> = self.blocks.iter().map(|b| b.uid).collect();
        self.collapsed_headings.retain(|uid| live.contains(uid));
        self.dirty = true;
    }

    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    pub fn type_in_block(&mut self, block_idx: usize, byte_offset: usize, snippet: &str) -> Option<(u64, Range<usize>)> {
        if block_idx >= self.blocks.len() || !self.blocks[block_idx].is_text_editable() {
            return None;
        }
        let before = self.blocks.clone();
        let off = byte_offset.min(self.blocks[block_idx].text.len());
        let uid = self.blocks[block_idx].uid;
        self.blocks[block_idx].text.insert_str(off, snippet);
        self.record_mutation(before);
        Some((uid, off..off))
    }

    pub fn replace_single_block_range(
        &mut self,
        block_idx: usize,
        range: Range<usize>,
        replacement: &str,
    ) -> Option<u64> {
        if block_idx >= self.blocks.len() || range.end > self.blocks[block_idx].text.len() {
            return None;
        }
        let before = self.blocks.clone();
        let uid = self.blocks[block_idx].uid;
        self.blocks[block_idx].text.replace_range(range, replacement);
        self.record_mutation(before);
        Some(uid)
    }

    pub fn press_enter(&mut self, block_idx: usize, byte_offset: usize) -> DocPos {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return self.clamp_pos(DocPos::new(block_idx, byte_offset));
        }
        let before = self.blocks.clone();
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());

        if cur.allows_internal_newlines() {
            self.blocks[block_idx].text.insert(off, '\n');
            self.record_mutation(before);
            return DocPos::new(block_idx, off + 1);
        }
        if let Some(pos) = self.try_enter_markdown_trigger(block_idx, &cur, before.clone()) {
            return pos;
        }
        if matches!(
            cur.kind,
            BlockType::BulletItem | BlockType::NumberedItem | BlockType::Quote
        ) && cur.text.is_empty()
        {
            self.blocks[block_idx] = self.empty_text_block();
            self.record_mutation(before);
            return DocPos::new(block_idx, 0);
        }
        if matches!(
            cur.kind,
            BlockType::Divider | BlockType::Image | BlockType::BibliographyEntry
        ) {
            let empty = self.empty_text_block();
            self.blocks.insert(block_idx + 1, empty);
            self.record_mutation(before);
            return DocPos::new(block_idx + 1, 0);
        }
        if off == 0 && !cur.text.is_empty() {
            let before_kind = match cur.kind {
                BlockType::BulletItem => BlockType::BulletItem,
                BlockType::NumberedItem => BlockType::NumberedItem,
                _ => BlockType::Text,
            };
            let uid = self.alloc_uid();
            self.blocks
                .insert(block_idx, ModelBlock::with_uid(uid, before_kind, ""));
            self.record_mutation(before);
            return DocPos::new(block_idx + 1, 0);
        }

        let (left, right) = cur.text.split_at(off);
        let next_kind = match cur.kind {
            BlockType::BulletItem => BlockType::BulletItem,
            BlockType::NumberedItem => BlockType::NumberedItem,
            BlockType::Quote => BlockType::Quote,
            _ => BlockType::Text,
        };
        let u1 = self.alloc_uid();
        let u2 = self.alloc_uid();
        self.blocks.splice(
            block_idx..=block_idx,
            [
                ModelBlock::with_uid(u1, cur.kind, left),
                ModelBlock::with_uid(u2, next_kind, right),
            ],
        );
        self.record_mutation(before);
        DocPos::new(block_idx + 1, 0)
    }

    fn try_enter_markdown_trigger(
        &mut self,
        block_idx: usize,
        cur: &ModelBlock,
        before: Vec<ModelBlock>,
    ) -> Option<DocPos> {
        if cur.kind != BlockType::Text || cur.text.len() > 64 {
            return None;
        }
        let trimmed = cur.text.trim();
        if matches!(trimmed, "---" | "***" | "___") {
            let u1 = self.alloc_uid();
            let u2 = self.alloc_uid();
            self.blocks.splice(
                block_idx..=block_idx,
                [
                    ModelBlock::with_uid(u1, BlockType::Divider, ""),
                    ModelBlock::with_uid(u2, BlockType::Text, ""),
                ],
            );
            self.record_mutation(before);
            return Some(DocPos::new(block_idx + 1, 0));
        }
        if trimmed == "$$" {
            let u = self.alloc_uid();
            self.blocks[block_idx] = ModelBlock::with_uid(u, BlockType::Latex, "");
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if let Some(rest) = trimmed.strip_prefix("```")
            && !rest.contains('`')
        {
            let u = self.alloc_uid();
            self.blocks[block_idx] = ModelBlock::with_uid(u, BlockType::Code, "");
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        None
    }

    pub fn press_backspace(&mut self, block_idx: usize, byte_offset: usize) -> Option<DocPos> {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return None;
        }
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());
        if off > 0 {
            let before = self.blocks.clone();
            let prev = cur.text[..off]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            self.blocks[block_idx].text.drain(prev..off);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, prev));
        }
        self.press_backspace_at_start(block_idx, cur)
    }

    fn press_backspace_at_start(&mut self, block_idx: usize, cur: ModelBlock) -> Option<DocPos> {
        if matches!(
            cur.kind,
            BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
        ) {
            let before = self.blocks.clone();
            let uid = self.alloc_uid();
            self.blocks[block_idx] = ModelBlock::with_uid(uid, BlockType::Text, cur.text);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if matches!(cur.kind, BlockType::Code | BlockType::Latex) && !cur.text.is_empty() {
            let before = self.blocks.clone();
            let split_lines: Vec<ModelBlock> = cur
                .text
                .split('\n')
                .map(|line| {
                    let u = self.alloc_uid();
                    ModelBlock::with_uid(u, BlockType::Text, line)
                })
                .collect();
            self.blocks.splice(block_idx..=block_idx, split_lines);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if matches!(cur.kind, BlockType::Divider | BlockType::Image)
            || (matches!(cur.kind, BlockType::Code | BlockType::Latex) && cur.text.is_empty())
        {
            let before = self.blocks.clone();
            let target = if self.blocks.len() == 1 {
                self.blocks[0] = self.empty_text_block();
                DocPos::ZERO
            } else {
                self.blocks.remove(block_idx);
                let tb = block_idx.saturating_sub(1);
                let toff = if block_idx > 0 {
                    self.blocks[tb].text.len()
                } else {
                    0
                };
                DocPos::new(tb, toff)
            };
            self.record_mutation(before);
            return Some(target);
        }
        self.merge_with_prev_on_backspace(block_idx, cur)
    }

    fn merge_with_prev_on_backspace(&mut self, block_idx: usize, cur: ModelBlock) -> Option<DocPos> {
        if block_idx == 0 {
            return None;
        }
        let prev = self.blocks[block_idx - 1].clone();
        if prev.kind == BlockType::Divider || (prev.kind == BlockType::Text && prev.text.is_empty())
        {
            let before = self.blocks.clone();
            self.blocks.remove(block_idx - 1);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx - 1, 0));
        }
        if !prev.supports_inline_markdown() {
            if cur.text.is_empty() {
                let before = self.blocks.clone();
                let prev_end = prev.text.len();
                self.blocks.remove(block_idx);
                self.record_mutation(before);
                return Some(DocPos::new(block_idx - 1, prev_end));
            }
            return None;
        }
        let before = self.blocks.clone();
        let join_off = prev.text.len();
        let mut merged = prev.text;
        merged.push_str(&cur.text);
        let uid = self.alloc_uid();
        self.blocks.splice(
            (block_idx - 1)..=block_idx,
            [ModelBlock::with_uid(uid, prev.kind, merged)],
        );
        self.record_mutation(before);
        Some(DocPos::new(block_idx - 1, join_off))
    }

    pub fn insert_block(&mut self, after_block: usize, kind: BlockType, text: &str) -> DocPos {
        let before = self.blocks.clone();
        let idx = (after_block + 1).min(self.blocks.len());
        let uid = self.alloc_uid();
        self.blocks.insert(idx, ModelBlock::with_uid(uid, kind, text));
        self.record_mutation(before);
        DocPos::new(idx, 0)
    }

    pub fn convert_block(&mut self, block_idx: usize, target: BlockType) {
        if block_idx >= self.blocks.len() {
            return;
        }
        let before = self.blocks.clone();
        let uid = self.alloc_uid();
        let next_text = if target == BlockType::Divider {
            String::new()
        } else {
            self.blocks[block_idx].text.clone()
        };
        self.blocks[block_idx] = ModelBlock::with_uid(uid, target, next_text);
        self.record_mutation(before);
    }

    pub fn duplicate_block(&mut self, block_idx: usize) {
        if block_idx >= self.blocks.len() {
            return;
        }
        let before = self.blocks.clone();
        let uid = self.alloc_uid();
        let copy = ModelBlock::with_uid(uid, self.blocks[block_idx].kind, self.blocks[block_idx].text.clone());
        self.blocks.insert(block_idx + 1, copy);
        self.record_mutation(before);
    }

    pub fn delete_blocks(&mut self, indices: &[usize]) -> DocPos {
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.blocks.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() {
            return DocPos::ZERO;
        }
        let before = self.blocks.clone();
        if sorted.len() >= self.blocks.len() {
            let empty = self.empty_text_block();
            self.blocks = vec![empty];
            self.record_mutation(before);
            return DocPos::ZERO;
        }
        let first = sorted[0];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        let mut kept = Vec::with_capacity(self.blocks.len() - selected.len());
        for (i, b) in self.blocks.drain(..).enumerate() {
            if !selected.contains(&i) {
                kept.push(b);
            }
        }
        self.blocks = kept;
        self.record_mutation(before);
        DocPos::new(first.min(self.blocks.len() - 1), 0)
    }

    pub fn move_block(&mut self, from: usize, to: usize) -> bool {
        let len = self.blocks.len();
        if from >= len || len <= 1 {
            return false;
        }
        let target = to.min(len - 1);
        if from == target {
            return false;
        }
        let before = self.blocks.clone();
        let item = self.blocks.remove(from);
        self.blocks.insert(target, item);
        self.record_mutation(before);
        true
    }

    pub fn move_block_range(&mut self, range: Range<usize>, target_gap: usize) -> Option<usize> {
        let count = self.blocks.len();
        let start = range.start.min(count);
        let end = range.end.min(count).max(start);
        let span = end - start;
        let gap = target_gap.min(count);
        if span == 0 || count <= span || (gap >= start && gap <= end) {
            return None;
        }
        let to_start = if gap > end { gap - span } else { gap };
        let before = self.blocks.clone();
        let moved: Vec<ModelBlock> = self.blocks.drain(start..end).collect();
        for (offset, blk) in moved.into_iter().enumerate() {
            self.blocks.insert(to_start + offset, blk);
        }
        self.record_mutation(before);
        Some(to_start)
    }

    pub fn undo(&mut self) -> bool {
        if self.undo_log.is_empty() {
            return false;
        }
        let idx = match self.undo_cursor {
            Some(0) => return false,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        let target = self.undo_log[idx].before.clone();
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_cursor = Some(idx);
        self.undo_log.push(ModelUndoEntry { before: prev });
        let inv_idx = self.undo_log.len() - 1;
        self.redo_indices.push(inv_idx);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(inv_idx) = self.redo_indices.pop() else {
            return false;
        };
        let Some(target) = self.undo_log.get(inv_idx).map(|e| e.before.clone()) else {
            return false;
        };
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_log.push(ModelUndoEntry { before: prev });
        if let Some(ref mut c) = self.undo_cursor {
            *c = (*c + 1).min(self.undo_log.len());
        }
        self.dirty = true;
        true
    }
}

/// Per-tab editing state mirroring `LiveTabModel` so shared-`DocId` split panes keep
/// independent cursors, selections, chord prefixes, and kill rings.
#[derive(Debug, Clone)]
pub struct ModelTabState {
    pub doc_id: usize,
    pub cursor: DocPos,
    pub mark: Option<DocPos>,
    pub mark_from_shift: bool,
    pub pending_prefix: Option<KeyPrefix>,
    pub kill_ring: Vec<String>,
    pub yank_index: usize,
    pub last_was_kill: bool,
    pub last_yank_range: Option<Range<DocPos>>,
}

impl ModelTabState {
    pub fn new(doc_id: usize) -> Self {
        Self {
            doc_id,
            cursor: DocPos::ZERO,
            mark: None,
            mark_from_shift: false,
            pending_prefix: None,
            kill_ring: Vec::new(),
            yank_index: 0,
            last_was_kill: false,
            last_yank_range: None,
        }
    }

    pub fn selection(&self) -> Option<Range<DocPos>> {
        let m = self.mark?;
        if m == self.cursor {
            None
        } else if m < self.cursor {
            Some(m..self.cursor)
        } else {
            Some(self.cursor..m)
        }
    }

    pub fn clear_selection(&mut self) {
        self.mark = None;
        self.mark_from_shift = false;
    }

    pub fn reset_kill_yank_chain(&mut self) {
        self.last_was_kill = false;
        self.last_yank_range = None;
    }

    pub fn push_kill(&mut self, text: String, append_to_top: bool, prepend: bool) {
        if text.is_empty() {
            return;
        }
        self.yank_index = 0;
        if append_to_top && let Some(front) = self.kill_ring.first_mut() {
            if prepend {
                front.insert_str(0, &text);
            } else {
                front.push_str(&text);
            }
            return;
        }
        if self.kill_ring.len() == 64 {
            self.kill_ring.pop();
        }
        self.kill_ring.insert(0, text);
    }

    pub fn current_kill(&self) -> Option<&str> {
        self.kill_ring.get(self.yank_index).map(String::as_str)
    }

    pub fn promote_kill(&mut self, idx: usize) -> Option<String> {
        if idx >= self.kill_ring.len() {
            return None;
        }
        let item = self.kill_ring.remove(idx);
        self.kill_ring.insert(0, item.clone());
        self.yank_index = 0;
        Some(item)
    }
}

/// Independent binary split-layout model tracking leaf tab IDs and `[0, 1]^2` `PaneRect`s.
#[derive(Debug, Clone)]
pub enum ModelLayout {
    Leaf {
        id: usize,
        tabs: Vec<usize>,
        active_tab: usize,
    },
    Split {
        axis: SplitAxis,
        first: Box<ModelLayout>,
        second: Box<ModelLayout>,
    },
}

#[derive(Debug, Clone)]
pub struct ModelPaneSummary {
    pub id: usize,
    pub rect: PaneRect,
    pub tabs: Vec<usize>,
    pub active_tab: usize,
}

impl ModelLayout {
    fn collect_panes(&self, area: PaneRect, out: &mut Vec<ModelPaneSummary>) {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } => out.push(ModelPaneSummary {
                id: *id,
                rect: area,
                tabs: tabs.clone(),
                active_tab: *active_tab,
            }),
            Self::Split {
                axis,
                first,
                second,
            } => {
                let (a, b) = match axis {
                    SplitAxis::Vertical => {
                        let half_w = area.width * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: half_w,
                                height: area.height,
                            },
                            PaneRect {
                                x: area.x + half_w,
                                y: area.y,
                                width: area.width - half_w,
                                height: area.height,
                            },
                        )
                    }
                    SplitAxis::Horizontal => {
                        let half_h = area.height * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: area.width,
                                height: half_h,
                            },
                            PaneRect {
                                x: area.x,
                                y: area.y + half_h,
                                width: area.width,
                                height: area.height - half_h,
                            },
                        )
                    }
                };
                first.collect_panes(a, out);
                second.collect_panes(b, out);
            }
        }
    }

    pub fn panes(&self) -> Vec<ModelPaneSummary> {
        let mut out = Vec::new();
        self.collect_panes(PaneRect::FULL, &mut out);
        out
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    pub fn first_leaf_id(&self) -> usize {
        match self {
            Self::Leaf { id, .. } => *id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    pub fn find_leaf(&self, target_id: usize) -> Option<(&[usize], usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, *active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf(target_id)
                .or_else(|| second.find_leaf(target_id)),
        }
    }

    pub fn find_leaf_mut(&mut self, target_id: usize) -> Option<(&mut Vec<usize>, &mut usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf_mut(target_id)
                .or_else(|| second.find_leaf_mut(target_id)),
        }
    }

    pub fn split_leaf(
        &mut self,
        target_id: usize,
        axis: SplitAxis,
        place_first: bool,
        new_leaf: ModelLayout,
    ) -> bool {
        match self {
            Self::Leaf { id, .. } if *id == target_id => {
                let placeholder = Self::Leaf {
                    id: 0,
                    tabs: Vec::new(),
                    active_tab: 0,
                };
                let existing = std::mem::replace(self, placeholder);
                *self = if place_first {
                    Self::Split {
                        axis,
                        first: Box::new(new_leaf),
                        second: Box::new(existing),
                    }
                } else {
                    Self::Split {
                        axis,
                        first: Box::new(existing),
                        second: Box::new(new_leaf),
                    }
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                if first.split_leaf(target_id, axis, place_first, new_leaf.clone()) {
                    true
                } else {
                    second.split_leaf(target_id, axis, place_first, new_leaf)
                }
            }
        }
    }

    pub fn remove_leaf(self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if id == target_id => None,
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                axis,
                first,
                second,
            } => match (first.remove_leaf(target_id), second.remove_leaf(target_id)) {
                (Some(f), Some(s)) => Some(Self::Split {
                    axis,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    pub fn clone_leaf(&self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if *id == target_id => Some(self.clone()),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .clone_leaf(target_id)
                .or_else(|| second.clone_leaf(target_id)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExpectedPaneView {
    pub rect: PaneRect,
    pub tabs: Vec<(String, bool)>,
    pub active_tab: usize,
}

/// Explicit open/closed state for modal overlays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OverlayToggle {
    #[default]
    Closed,
    Open,
}

impl OverlayToggle {
    pub fn is_open(self) -> bool {
        self == Self::Open
    }
}

/// Transient modal & popup flags grouped cleanly to keep struct bool counts minimal.
#[derive(Debug, Clone, Default)]
pub struct ModelOverlays {
    pub file_menu_open: bool,
    pub settings_open: bool,
    pub citation_editor_key: Option<String>,
    pub kill_ring_picker: OverlayToggle,
    pub autocomplete_open: bool,
    pub file_menu_sub: FileMenuSubmenu,
    pub settings_tab: SettingsTab,
}

/// One authoritative naive specification of Folio's coupled UI state machine.
#[derive(Debug, Clone)]
pub struct ReferenceUiModel {
    pub docs: BTreeMap<usize, ModelDoc>,
    pub next_doc_id: usize,
    pub tab_states: BTreeMap<usize, ModelTabState>,
    pub next_tab_id: usize,
    pub layout: ModelLayout,
    pub next_pane_id: usize,
    pub focused_pane_id: usize,

    pub settings: AppSettings,
    pub disk_files: DiskFileMap,
    pub overlays: ModelOverlays,

    pub search: ModelSearchState,
    pub personal_words: HashSet<String>,
    pub session_ignored: HashSet<String>,
    pub citation_library: BTreeMap<String, BookmarkCitation>,
}

impl ReferenceUiModel {
    pub fn boot(
        initial_settings: AppSettings,
        disk_files: DiskFileMap,
        personal_words: HashSet<String>,
        citation_library: BTreeMap<String, BookmarkCitation>,
        cli_path: Option<PathBuf>,
    ) -> Self {
        let mut settings = initial_settings.sanitized();
        let mut docs = BTreeMap::new();
        let (title, path, blocks) = if let Some(p) = cli_path.clone() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.folio")
                .to_owned();
            let blocks = disk_files
                .get(&p)
                .cloned()
                .unwrap_or_else(|| vec![ModelBlock::with_uid(1, BlockType::Text, "")]);
            (name, Some(p), blocks)
        } else {
            (
                "Welcome.folio".to_owned(),
                None,
                ModelBlock::from_pairs(WELCOME_BLOCKS),
            )
        };

        let has_custom = path
            .as_ref()
            .is_some_and(|p| settings.document_citations.contains_key(p));
        let cite_cfg = settings.citation_settings_for_path(path.as_deref());
        if let Some(p) = cli_path {
            settings.record_recent_file(p);
        }

        docs.insert(1, ModelDoc::new(title, path, blocks, cite_cfg, has_custom));
        let mut tab_states = BTreeMap::new();
        tab_states.insert(1, ModelTabState::new(1));

        Self {
            docs,
            next_doc_id: 2,
            tab_states,
            next_tab_id: 2,
            layout: ModelLayout::Leaf {
                id: 1,
                tabs: vec![1],
                active_tab: 0,
            },
            next_pane_id: 2,
            focused_pane_id: 1,
            settings,
            disk_files,
            overlays: ModelOverlays::default(),
            search: ModelSearchState::default(),
            personal_words,
            session_ignored: HashSet::new(),
            citation_library,
        }
    }

    fn alloc_pane_id(&mut self) -> usize {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn alloc_tab_id(&mut self, doc_id: usize) -> usize {
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        self.tab_states.insert(tid, ModelTabState::new(doc_id));
        tid
    }

    pub fn active_tab_id(&self) -> usize {
        let (tabs, active) = self
            .layout
            .find_leaf(self.focused_pane_id)
            .expect("focused model pane exists");
        tabs[active]
    }

    pub fn active_tab(&self) -> &ModelTabState {
        &self.tab_states[&self.active_tab_id()]
    }

    pub fn active_tab_mut(&mut self) -> &mut ModelTabState {
        let tid = self.active_tab_id();
        self.tab_states.get_mut(&tid).expect("active tab exists")
    }

    pub fn active_doc_id(&self) -> usize {
        self.active_tab().doc_id
    }

    pub fn active_doc(&self) -> &ModelDoc {
        &self.docs[&self.active_doc_id()]
    }

    pub fn active_doc_mut(&mut self) -> &mut ModelDoc {
        let id = self.active_doc_id();
        self.docs.get_mut(&id).expect("active model doc exists")
    }

    pub fn pane_id_at_dfs(&self, dfs_idx: usize) -> Option<usize> {
        self.layout.panes().get(dfs_idx).map(|p| p.id)
    }

    pub fn reset_kill_yank_chain_for_doc(&mut self, doc_id: usize) {
        for tab in self.tab_states.values_mut() {
            if tab.doc_id == doc_id {
                tab.reset_kill_yank_chain();
            }
        }
    }

    pub fn clamp_all_tabs_for_doc(&mut self, doc_id: usize) {
        let Some(doc) = self.docs.get(&doc_id) else {
            return;
        };
        let clamped_tabs: Vec<(usize, DocPos, Option<DocPos>)> = self
            .tab_states
            .iter()
            .filter(|(_, t)| t.doc_id == doc_id)
            .map(|(&tid, t)| (tid, doc.clamp_pos(t.cursor), t.mark.map(|m| doc.clamp_pos(m))))
            .collect();
        for (tid, cur, mk) in clamped_tabs {
            if let Some(tab) = self.tab_states.get_mut(&tid) {
                tab.cursor = cur;
                tab.mark = mk;
            }
        }
    }

    fn prune_closed_tabs(&mut self) {
        let live: HashSet<usize> = self
            .layout
            .panes()
            .into_iter()
            .flat_map(|p| p.tabs)
            .collect();
        let mut removed_docs = HashSet::new();
        self.tab_states.retain(|tid, tab| {
            if live.contains(tid) {
                true
            } else {
                removed_docs.insert(tab.doc_id);
                false
            }
        });
        for doc_id in removed_docs {
            let still_open = self.tab_states.values().any(|t| t.doc_id == doc_id);
            if !still_open {
                self.search.remove_doc_ignores(doc_id);
            }
        }
    }

    pub fn sync_search_after_context_change(&mut self, keep_index: Option<usize>) {
        let doc_id = self.active_doc_id();
        let live_uids: HashSet<u64> = self.active_doc().blocks.iter().map(|b| b.uid).collect();
        self.search.retain_live_uids(doc_id, &live_uids);
        if (self.settings.panels.outline_open && self.settings.left_drawer_tab == LeftDrawer::Search)
            || !self.search.pattern.is_empty()
        {
            let blocks = self.active_doc().blocks.clone();
            self.search
                .sync_focus_and_preview_on_blocks(doc_id, &blocks, keep_index);
        }
    }

    pub fn new_tab(&mut self) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = format!("Untitled-{id}.folio");
        self.docs.insert(
            id,
            ModelDoc::new(
                title,
                None,
                vec![ModelBlock::with_uid(1, BlockType::Heading1, "Untitled")],
                DocumentCitationSettings {
                    citation_style: self.settings.citation_style,
                    placement: self.settings.placement,
                },
                false,
            ),
        );
        let tid = self.alloc_tab_id(id);
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(tid);
            *active = tabs.len() - 1;
        }
        self.overlays.file_menu_open = false;
        self.overlays.file_menu_sub = FileMenuSubmenu::None;
        self.overlays.settings_open = false;
        self.overlays.autocomplete_open = false;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn open_file(&mut self, path: PathBuf) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let blocks = self
            .disk_files
            .get(&path)
            .cloned()
            .unwrap_or_else(|| vec![ModelBlock::with_uid(1, BlockType::Text, "")]);
        let has_custom = self.settings.document_citations.contains_key(&path);
        let cite_cfg = self.settings.citation_settings_for_path(Some(&path));
        self.docs.insert(
            id,
            ModelDoc::new(title, Some(path.clone()), blocks, cite_cfg, has_custom),
        );
        let tid = self.alloc_tab_id(id);
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(tid);
            *active = tabs.len() - 1;
        }
        self.settings.record_recent_file(path);
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn select_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid)
            && tab_idx < tabs.len()
        {
            *active = tab_idx;
            self.focused_pane_id = pid;
            self.overlays.autocomplete_open = false;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn close_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        let pane_count = self.layout.leaf_count();
        let Some((tabs_len, _)) = self.layout.find_leaf(pid).map(|(t, a)| (t.len(), a)) else {
            return;
        };
        if tab_idx >= tabs_len {
            return;
        }
        if pane_count == 1 && tabs_len == 1 {
            self.overlays.autocomplete_open = false;
            self.sync_search_after_context_change(self.search.focused_idx);
            return;
        }
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid) {
            tabs.remove(tab_idx);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
        }
        if tabs_len == 1 {
            self.remove_pane_by_id(pid);
        }
        self.prune_closed_tabs();
        self.overlays.autocomplete_open = false;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    fn remove_pane_by_id(&mut self, pid: usize) {
        let placeholder = ModelLayout::Leaf {
            id: 0,
            tabs: Vec::new(),
            active_tab: 0,
        };
        let old = std::mem::replace(&mut self.layout, placeholder);
        if let Some(next_layout) = old.remove_leaf(pid) {
            self.layout = next_layout;
            if self.focused_pane_id == pid {
                self.focused_pane_id = self.layout.first_leaf_id();
            }
        }
    }

    fn reorder_tab_in_pane(&mut self, from_pid: usize, from_tab: usize, slot: usize) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(from_pid) {
            let tab = tabs.remove(from_tab);
            let raw_slot = if slot > from_tab { slot - 1 } else { slot };
            let insert_at = raw_slot.min(tabs.len());
            tabs.insert(insert_at, tab);
            *active = insert_at;
        }
        self.focused_pane_id = from_pid;
    }

    pub fn drag_tab(
        &mut self,
        from_pane_dfs: usize,
        from_tab: usize,
        to_pane_dfs: usize,
        zone: SimDropZone,
    ) {
        let Some(from_pid) = self.pane_id_at_dfs(from_pane_dfs) else {
            return;
        };
        let Some(to_pid) = self.pane_id_at_dfs(to_pane_dfs) else {
            return;
        };
        let Some(from_len) = self.layout.find_leaf(from_pid).map(|(t, _)| t.len()) else {
            return;
        };
        if from_tab >= from_len {
            return;
        }
        if let Some((_, active)) = self.layout.find_leaf_mut(from_pid) {
            *active = from_tab;
        }
        self.focused_pane_id = from_pid;
        if self.layout.leaf_count() == 1 && from_len <= 1 {
            self.sync_search_after_context_change(self.search.focused_idx);
            return;
        }
        if from_pid == to_pid {
            match zone {
                SimDropZone::Center => {
                    self.sync_search_after_context_change(self.search.focused_idx);
                    return;
                }
                SimDropZone::TabSlot(slot) => {
                    self.reorder_tab_in_pane(from_pid, from_tab, slot);
                    self.sync_search_after_context_change(self.search.focused_idx);
                    return;
                }
                _ if from_len <= 1 => {
                    self.sync_search_after_context_change(self.search.focused_idx);
                    return;
                }
                _ => {}
            }
        }
        let dragged_tab = {
            let (tabs, active) = self
                .layout
                .find_leaf_mut(from_pid)
                .expect("from_pid exists");
            let t = tabs.remove(from_tab);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
            t
        };
        let target_focus = self.place_dragged_tab(to_pid, dragged_tab, zone);
        if from_pid != target_focus
            && self
                .layout
                .find_leaf(from_pid)
                .is_some_and(|(tabs, _)| tabs.is_empty())
        {
            self.remove_pane_by_id(from_pid);
        }
        self.focused_pane_id = target_focus;
        self.overlays.autocomplete_open = false;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    fn place_dragged_tab(&mut self, to_pid: usize, dragged_tab: usize, zone: SimDropZone) -> usize {
        match zone {
            SimDropZone::Center => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    tabs.push(dragged_tab);
                    *active = tabs.len() - 1;
                }
                to_pid
            }
            SimDropZone::TabSlot(slot) => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    let idx = slot.min(tabs.len());
                    tabs.insert(idx, dragged_tab);
                    *active = idx;
                }
                to_pid
            }
            SimDropZone::Left | SimDropZone::Right | SimDropZone::Top | SimDropZone::Bottom => {
                let (axis, place_first) = match zone {
                    SimDropZone::Left => (SplitAxis::Vertical, true),
                    SimDropZone::Right => (SplitAxis::Vertical, false),
                    SimDropZone::Top => (SplitAxis::Horizontal, true),
                    SimDropZone::Bottom => (SplitAxis::Horizontal, false),
                    _ => unreachable!(),
                };
                let new_id = self.alloc_pane_id();
                let new_leaf = ModelLayout::Leaf {
                    id: new_id,
                    tabs: vec![dragged_tab],
                    active_tab: 0,
                };
                self.layout.split_leaf(to_pid, axis, place_first, new_leaf);
                new_id
            }
        }
    }

    pub fn split_focused_keyboard(&mut self, vertical: bool) {
        let doc_id = self.active_doc_id();
        let new_tab_id = self.alloc_tab_id(doc_id);
        let axis = if vertical {
            SplitAxis::Vertical
        } else {
            SplitAxis::Horizontal
        };
        let new_id = self.alloc_pane_id();
        let new_leaf = ModelLayout::Leaf {
            id: new_id,
            tabs: vec![new_tab_id],
            active_tab: 0,
        };
        self.layout
            .split_leaf(self.focused_pane_id, axis, false, new_leaf);
        self.focused_pane_id = new_id;
    }

    pub fn focus_next_pane(&mut self) {
        let panes = self.layout.panes();
        let cur_idx = panes
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .unwrap_or(0);
        let next_id = panes[(cur_idx + 1) % panes.len()].id;
        if next_id != self.focused_pane_id {
            self.focused_pane_id = next_id;
            self.overlays.autocomplete_open = false;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn focus_pane(&mut self, pane_dfs_idx: usize) {
        if let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) {
            let changed = self.focused_pane_id != pid;
            self.focused_pane_id = pid;
            self.overlays.settings_open = false;
            self.overlays.autocomplete_open = false;
            if changed {
                self.sync_search_after_context_change(self.search.focused_idx);
            }
        }
    }

    pub fn next_tab_in_focused_pane(&mut self) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id)
            && tabs.len() > 1
        {
            *active = (*active + 1) % tabs.len();
            self.overlays.autocomplete_open = false;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn close_active_tab_in_focused_pane(&mut self) {
        let panes = self.layout.panes();
        if let Some(p_idx) = panes.iter().position(|p| p.id == self.focused_pane_id) {
            let t_idx = panes[p_idx].active_tab;
            self.close_tab(p_idx, t_idx);
        }
    }

    pub fn close_current_pane(&mut self) {
        if self.layout.leaf_count() <= 1 {
            return;
        }
        self.remove_pane_by_id(self.focused_pane_id);
        self.prune_closed_tabs();
        self.overlays.autocomplete_open = false;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn keep_only_current_pane(&mut self) {
        if let Some(leaf) = self.layout.clone_leaf(self.focused_pane_id) {
            self.layout = leaf;
            self.prune_closed_tabs();
            self.overlays.autocomplete_open = false;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn save_active_to(&mut self, path: PathBuf) {
        let new_title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let (blocks, custom_cfg) = {
            let doc = self.active_doc_mut();
            doc.path = Some(path.clone());
            doc.title = new_title;
            doc.dirty = false;
            let cfg = doc
                .has_custom_citations
                .then_some(DocumentCitationSettings {
                    citation_style: doc.citation_style,
                    placement: doc.placement,
                });
            (doc.blocks.clone(), cfg)
        };
        self.disk_files.insert(path.clone(), blocks);
        if let Some(cfg) = custom_cfg {
            self.settings
                .set_document_citation_settings(path.clone(), cfg);
        }
        self.settings.record_recent_file(path);
    }

    pub fn set_keymap_mode(&mut self, mode: KeymapMode) {
        if self.settings.keymap_mode != mode {
            self.settings.keymap_mode = mode;
            for tab in self.tab_states.values_mut() {
                tab.pending_prefix = None;
            }
        }
    }

    pub fn add_personal_word(&mut self, word: &str) {
        let norm = normalize_word_entry(word);
        if !norm.is_empty() {
            self.personal_words.insert(norm);
        }
    }

    pub fn ignore_word_in_session(&mut self, word: &str) {
        let norm = normalize_word_entry(word);
        if !norm.is_empty() {
            self.session_ignored.insert(norm.to_lowercase());
            self.session_ignored.insert(norm);
        }
    }

    pub fn patch_citation_metadata(&mut self, cite_key: &str, patch: &MetadataUpdate) {
        if let Some(entry) = self.citation_library.get_mut(cite_key) {
            if let Some(ref t) = patch.title {
                entry.title = t.clone();
            }
            if let Some(ref authors) = patch.authors {
                entry.authors = authors.clone();
            }
            if let Some(enriched) = patch.enriched {
                entry.enriched = enriched;
            }
        }
    }

    pub fn forget_url(&mut self, url: &str) {
        self.citation_library.retain(|_, c| c.url != url);
    }

    pub fn forget_domain(&mut self, url_or_domain: &str) {
        let dom = normalize_domain(url_or_domain);
        self.citation_library
            .retain(|_, c| !folio_cite::domain_matches(&c.domain(), &dom));
    }

    pub fn press_escape(&mut self) {
        if self.overlays.file_menu_open {
            self.overlays.file_menu_open = false;
            self.overlays.file_menu_sub = FileMenuSubmenu::None;
        } else if self.overlays.citation_editor_key.take().is_some() {
            // Closed Citation Editor modal.
        } else if self.overlays.kill_ring_picker.is_open() {
            self.overlays.kill_ring_picker = OverlayToggle::Closed;
        } else if self.overlays.settings_open {
            self.overlays.settings_open = false;
        } else if self.overlays.autocomplete_open {
            self.overlays.autocomplete_open = false;
        }
    }

    pub fn expected_panes_view(&self) -> Vec<ExpectedPaneView> {
        self.layout
            .panes()
            .into_iter()
            .map(|p| {
                let tabs = p
                    .tabs
                    .iter()
                    .map(|tid| {
                        let doc_id = self.tab_states[tid].doc_id;
                        let d = &self.docs[&doc_id];
                        (d.title.clone(), d.dirty)
                    })
                    .collect();
                ExpectedPaneView {
                    rect: p.rect,
                    tabs,
                    active_tab: p.active_tab,
                }
            })
            .collect()
    }

    pub fn focused_pane_dfs_idx(&self) -> usize {
        self.layout
            .panes()
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .expect("focused model pane in layout")
    }

    pub fn set_left_drawer(&mut self, drawer: LeftDrawer) {
        self.overlays.file_menu_open = false;
        self.overlays.file_menu_sub = FileMenuSubmenu::None;
        self.settings.panels.outline_open = true;
        self.settings.left_drawer_tab = drawer;
        if drawer == LeftDrawer::Search && self.search.focused_idx.is_none() {
            self.sync_search_after_context_change(None);
        }
    }

    pub fn open_search_panel(&mut self, replace: bool) {
        self.overlays.file_menu_open = false;
        self.overlays.file_menu_sub = FileMenuSubmenu::None;
        self.overlays.settings_open = false;
        self.overlays.autocomplete_open = false;
        self.search.mode = if replace {
            SearchPanelMode::Replace
        } else {
            SearchPanelMode::Find
        };
        self.settings.panels.outline_open = true;
        self.settings.left_drawer_tab = LeftDrawer::Search;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn sync_autocomplete_from_cursor(&mut self) {
        let cur = self.active_tab().cursor;
        let doc = self.active_doc();
        self.overlays.autocomplete_open = doc
            .blocks
            .get(cur.block)
            .filter(|b| b.supports_inline_markdown())
            .and_then(|b| folio_core::detect_active_citation_trigger(&b.text, cur.offset))
            .is_some();
    }

    pub fn set_right_drawer(&mut self, drawer: RightDrawer) {
        self.overlays.file_menu_open = false;
        self.overlays.file_menu_sub = FileMenuSubmenu::None;
        self.settings.panels.right_panel_open = true;
        self.settings.right_drawer_tab = drawer;
    }
}
