//! SumTree-driven virtualized Document Map source, O(log B) windowing, and bounded word-pill LRU.
//!
//! Avoids all O(B) per-block allocations (`Vec<DocumentMapBlock>` / `Vec<DocumentMapItem>`) on
//! huge manuscripts (505k+ blocks / 14M words):
//! - Construction (`DocumentMapSource`) is O(1) via `DocumentSnapshot` (`Arc` SumTree clone) and
//!   sparse `BlockMatchRun` / `SearchMatchSpan` slices.
//! - Documents at or below `VIRTUAL_WINDOW_BLOCK_THRESHOLD` (1,500 blocks) lay out exact sequential
//!   rows directly from the SumTree while caching word pills in the bounded 256-block LRU.
//! - Documents above `VIRTUAL_WINDOW_BLOCK_THRESHOLD` derive total scrollable height and viewport
//!   anchoring directly from `BlockSumTree` heights and O(log B) heading queries, materializing
//!   only the ~30–60 blocks visible inside the active scroll window.

use super::{
    BodyItemSpec, DocumentMapBlockKind, DocumentMapData, DocumentMapItem, DocumentMapLayout,
    DocumentMapPill, HeadingItemSpec, PAD_X, PAD_Y, build_body_item, build_heading_item,
    classify_block_kind, find_focused_match_y_in_layout, section_child_x, tokenize_words_for_block,
    viewport_bracket_y_range,
};
use crate::match_review::{MatchAnchor, MatchMinimapWord};
use crate::search_worker::BlockMatchRun;
use folio_core::{Block, DocumentBuffer, DocumentSnapshot, SearchMatchSpan};
use folio_spell::DocSpellIssue;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// Block count above which the Document Map switches from full sequential layout to O(log B)
/// SumTree-windowed virtualization (zero full-document scans or item vectors).
pub const VIRTUAL_WINDOW_BLOCK_THRESHOLD: usize = 1_500;

/// Maximum virtual scrollable map height in pixels (keeps `f32` ULP <= 0.125 px even at 14M words).
const MAX_VIRTUAL_MAP_HEIGHT_PX: f64 = 2_000_000.0;

/// Ratio of map pixels per editor pixel in virtualized mode (~1/4 of prose height).
const BASE_VIRTUAL_MAP_SCALE: f64 = 0.24;

/// Maximum cached block word-pill lists held in `WordPillLru`.
const MAX_PILL_LRU_ENTRIES: usize = 256;

/// Safety cap on materialized items inside a single virtual window draw pass.
const MAX_VIRTUAL_WINDOW_ITEMS: usize = 256;

/// Sparse sorted match index consumed by the virtualized Document Map without scanning prose.
#[derive(Debug, Clone, Default)]
pub struct DocumentMapMatches {
    pub spans: Arc<Vec<SearchMatchSpan>>,
    pub runs: Arc<Vec<BlockMatchRun>>,
    pub revision: u64,
}

impl DocumentMapMatches {
    /// Shares `SearchWorker`'s compact spans and sparse block runs in O(1) with zero copies.
    pub fn from_search(
        spans: Arc<Vec<SearchMatchSpan>>,
        runs: Arc<Vec<BlockMatchRun>>,
        revision: u64,
    ) -> Self {
        Self {
            spans,
            runs,
            revision,
        }
    }

    /// Compacts `DocSpellIssue` slices into sparse `BlockMatchRun` + `SearchMatchSpan` in O(issues).
    pub fn from_spell_issues(issues: &[DocSpellIssue], revision: u64) -> Self {
        let mut spans = Vec::with_capacity(issues.len());
        let mut runs: Vec<BlockMatchRun> = Vec::new();
        for issue in issues {
            let Ok(b_u32) = u32::try_from(issue.block) else {
                continue;
            };
            let Ok(s_u32) = u32::try_from(issue.raw_range.start) else {
                continue;
            };
            let Ok(e_u32) = u32::try_from(issue.raw_range.end) else {
                continue;
            };
            let span_idx = spans.len() as u32;
            spans.push(SearchMatchSpan {
                block_idx: b_u32,
                start: s_u32,
                end: e_u32,
            });
            if let Some(last) = runs.last_mut()
                && last.block_idx == b_u32
            {
                last.count += 1;
            } else {
                runs.push(BlockMatchRun {
                    block_idx: b_u32,
                    first_match: span_idx,
                    count: 1,
                });
            }
        }
        Self {
            spans: Arc::new(spans),
            runs: Arc::new(runs),
            revision,
        }
    }

    fn block_match_indices(&self, block_idx: usize) -> Vec<usize> {
        let Some(run) = BlockMatchRun::find(&self.runs, block_idx) else {
            return Vec::new();
        };
        let first = run.first_match as usize;
        (first..first + run.count as usize).collect()
    }

    fn collapsed_summary(&self, range: Range<usize>) -> (usize, Option<usize>, Range<usize>) {
        let (count, first) = BlockMatchRun::range_summary(&self.runs, range);
        let match_range = first.map_or(0..0, |s| s..(s + count));
        (count, first, match_range)
    }
}

/// Zero-copy SumTree-backed Document Map input constructed in O(1) regardless of document size.
#[derive(Clone)]
pub struct DocumentMapSource {
    pub snapshot: DocumentSnapshot,
    pub matches: Arc<DocumentMapMatches>,
    pub image_aspects: Arc<HashMap<String, u16>>,
    pub doc_id: u64,
    pub doc_version: u64,
}

impl std::fmt::Debug for DocumentMapSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentMapSource")
            .field("doc_id", &self.doc_id)
            .field("doc_version", &self.doc_version)
            .field("block_count", &self.snapshot.block_count())
            .field("match_count", &self.matches.spans.len())
            .finish()
    }
}

impl Default for DocumentMapSource {
    fn default() -> Self {
        Self::empty()
    }
}

impl DocumentMapSource {
    pub fn empty() -> Self {
        let buf = DocumentBuffer::from_markdown("");
        Self {
            snapshot: buf.snapshot(),
            matches: Arc::new(DocumentMapMatches::default()),
            image_aspects: Arc::new(HashMap::new()),
            doc_id: 0,
            doc_version: 0,
        }
    }

    pub fn block_count(&self) -> usize {
        self.snapshot.block_count()
    }

    pub fn is_virtual_regime(&self) -> bool {
        self.snapshot.block_count() > VIRTUAL_WINDOW_BLOCK_THRESHOLD
    }
}

/// Backing data accepted by [`super::UnifiedDocumentMapView`].
#[derive(Debug, Clone)]
pub enum DocumentMapBacking {
    /// Zero-copy SumTree-backed virtualized source used by `FolioApp`.
    Virtual(Arc<DocumentMapSource>),
    /// Pre-materialized fixture data used by legacy `DocumentMatchMinimap` tests.
    Materialized(Arc<DocumentMapData>),
}

type PillLruKey = (u64, u64);
type PillLruEntry = (u64, Arc<[MatchMinimapWord]>);

/// Bounded 256-block LRU cache of tokenized word pills keyed by `(block_generation, match_rev)`.
#[derive(Default)]
pub struct WordPillLru {
    clock: u64,
    entries: HashMap<PillLruKey, PillLruEntry>,
}

impl WordPillLru {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns cached word pills for `(block.generation, matches.revision)` or tokenizes `block`
    /// lazily on miss, evicting oldest entries once `MAX_PILL_LRU_ENTRIES` is reached.
    pub fn get_or_tokenize(
        &mut self,
        block: &Block,
        block_idx: usize,
        matches: &DocumentMapMatches,
    ) -> Arc<[MatchMinimapWord]> {
        self.clock = self.clock.saturating_add(1);
        let key = (block.generation, matches.revision);
        if let Some((last_used, words)) = self.entries.get_mut(&key) {
            *last_used = self.clock;
            return Arc::clone(words);
        }

        let (anchors, base_idx) = match BlockMatchRun::find(&matches.runs, block_idx) {
            Some(run) => {
                let first = run.first_match as usize;
                let end = (first + run.count as usize).min(matches.spans.len());
                let list: Vec<MatchAnchor> = matches.spans[first..end]
                    .iter()
                    .map(|sp| MatchAnchor {
                        block_idx,
                        raw_range: sp.raw_range(),
                    })
                    .collect();
                (list, first)
            }
            None => (Vec::new(), 0),
        };
        let text = block.data.editable_text();
        let words: Arc<[MatchMinimapWord]> =
            Arc::from(tokenize_words_for_block(&text, &anchors, base_idx));

        if self.entries.len() >= MAX_PILL_LRU_ENTRIES {
            self.evict_oldest_quarter();
        }
        self.entries.insert(key, (self.clock, Arc::clone(&words)));
        words
    }

    fn evict_oldest_quarter(&mut self) {
        let mut ages: Vec<((u64, u64), u64)> =
            self.entries.iter().map(|(&k, &(ts, _))| (k, ts)).collect();
        ages.sort_unstable_by_key(|&(_, ts)| ts);
        let drop_count = (ages.len() / 4).max(1);
        for (k, _) in ages.into_iter().take(drop_count) {
            self.entries.remove(&k);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CollapsedSpan {
    heading_idx: usize,
    start_hidden: usize,
    end_hidden: usize,
    editor_y_start: f64,
    editor_y_end: f64,
    cum_hidden_before: f64,
}

impl CollapsedSpan {
    fn hidden_height(self) -> f64 {
        (self.editor_y_end - self.editor_y_start).max(0.0)
    }
}

/// Disjoint sorted index of hidden block ranges owned by collapsed headings.
/// Construction is O(1) when `collapsed_headings` is empty and O(H log B) otherwise.
#[derive(Debug, Clone, Default)]
pub(super) struct CollapsedIndex {
    spans: Vec<CollapsedSpan>,
    total_hidden_editor_h: f64,
}

impl CollapsedIndex {
    pub(super) fn build(snapshot: &DocumentSnapshot, collapsed_headings: &BTreeSet<u64>) -> Self {
        if collapsed_headings.is_empty() {
            return Self::default();
        }
        let headings = snapshot.collect_heading_locs();
        let mut spans = Vec::new();
        let mut covered_until = 0usize;
        let mut cum_hidden = 0.0_f64;

        for (h_idx, block_id, level) in headings {
            if h_idx < covered_until || !collapsed_headings.contains(&block_id) {
                continue;
            }
            let end_idx = snapshot.section_end_index(h_idx, level);
            if end_idx <= h_idx + 1 {
                continue;
            }
            let start_hidden = h_idx + 1;
            let editor_y_start = snapshot.block_y_offset(start_hidden);
            let editor_y_end = if end_idx < snapshot.block_count() {
                snapshot.block_y_offset(end_idx)
            } else {
                snapshot.total_height()
            };
            let span = CollapsedSpan {
                heading_idx: h_idx,
                start_hidden,
                end_hidden: end_idx,
                editor_y_start,
                editor_y_end,
                cum_hidden_before: cum_hidden,
            };
            cum_hidden += span.hidden_height();
            spans.push(span);
            covered_until = end_idx;
        }

        Self {
            spans,
            total_hidden_editor_h: cum_hidden,
        }
    }

    fn collapse_containing_block(&self, block_idx: usize) -> Option<CollapsedSpan> {
        if self.spans.is_empty() {
            return None;
        }
        let pos = self.spans.partition_point(|s| s.end_hidden <= block_idx);
        self.spans
            .get(pos)
            .copied()
            .filter(|s| block_idx >= s.start_hidden && block_idx < s.end_hidden)
    }

    fn editor_y_to_visible_y(&self, editor_y: f64) -> f64 {
        if self.spans.is_empty() {
            return editor_y.max(0.0);
        }
        let pos = self.spans.partition_point(|s| s.editor_y_end <= editor_y);
        let hidden_before = if pos > 0 {
            let prev = self.spans[pos - 1];
            prev.cum_hidden_before + prev.hidden_height()
        } else {
            0.0
        };
        let extra = self.spans.get(pos).map_or(0.0, |s| {
            if editor_y > s.editor_y_start {
                (editor_y - s.editor_y_start).min(s.hidden_height())
            } else {
                0.0
            }
        });
        (editor_y - hidden_before - extra).max(0.0)
    }

    fn visible_y_to_editor_y(&self, visible_y: f64) -> f64 {
        if self.spans.is_empty() {
            return visible_y.max(0.0);
        }
        let pos = self.spans.partition_point(|s| {
            let vis_start = (s.editor_y_start - s.cum_hidden_before).max(0.0);
            vis_start <= visible_y
        });
        if pos == 0 {
            visible_y.max(0.0)
        } else {
            let prev = self.spans[pos - 1];
            let hidden = prev.cum_hidden_before + prev.hidden_height();
            (visible_y + hidden).max(prev.editor_y_end)
        }
    }
}

/// O(log B) coordinate transform between SumTree editor Y and virtual Document Map Y.
#[derive(Debug, Clone)]
pub(super) struct VirtualMetrics {
    pub(super) collapsed: CollapsedIndex,
    pub(super) total_height: f32,
    visible_editor_h: f64,
    scale: f64,
}

impl VirtualMetrics {
    pub(super) fn build(snapshot: &DocumentSnapshot, collapsed_headings: &BTreeSet<u64>) -> Self {
        let collapsed = CollapsedIndex::build(snapshot, collapsed_headings);
        let editor_total_h = snapshot.total_height().max(1.0);
        let visible_editor_h = (editor_total_h - collapsed.total_hidden_editor_h).max(1.0);
        let raw_h = visible_editor_h * BASE_VIRTUAL_MAP_SCALE + 2.0 * f64::from(PAD_Y);
        let total_height = raw_h.clamp(96.0, MAX_VIRTUAL_MAP_HEIGHT_PX) as f32;
        let usable_h = (f64::from(total_height) - 2.0 * f64::from(PAD_Y)).max(1.0);
        let scale = usable_h / visible_editor_h;
        Self {
            collapsed,
            total_height,
            visible_editor_h,
            scale,
        }
    }

    pub(super) fn editor_y_to_map_y(&self, editor_y: f64) -> f32 {
        let vis_y = self
            .collapsed
            .editor_y_to_visible_y(editor_y)
            .clamp(0.0, self.visible_editor_h);
        PAD_Y + (vis_y * self.scale) as f32
    }

    pub(super) fn window_top_to_editor_y(&self, win_top: f32, win_height: f32) -> f64 {
        let usable_h = (f64::from(self.total_height) - 2.0 * f64::from(PAD_Y)).max(1.0);
        let clamped_win_h = f64::from(win_height.max(64.0)).min((usable_h - 1.0).max(0.0));
        let max_scroll = (usable_h - clamped_win_h).max(1.0);
        let t = ((f64::from(win_top) - f64::from(PAD_Y)) / max_scroll).clamp(0.0, 1.0);
        let tail_ed_h = clamped_win_h / BASE_VIRTUAL_MAP_SCALE;
        let vis_y = t * (self.visible_editor_h - tail_ed_h).max(0.0);
        self.collapsed.visible_y_to_editor_y(vis_y)
    }
}

fn layout_snapshot_block(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    state: &mut WindowLayoutCursor<'_>,
    idx: usize,
) -> usize {
    let block = source.snapshot.block(idx);
    let kind = classify_block_kind(&block.data, &source.image_aspects);
    let block_matches = source.matches.block_match_indices(idx);

    if let DocumentMapBlockKind::Heading { level, ref title } = kind {
        state.current_section_level = level;
        let end_idx = source.snapshot.section_end_index(idx, level);
        let is_collapsed = end_idx > idx + 1 && collapsed_headings.contains(&block.id);
        let collapsed_matches = if is_collapsed {
            source.matches.collapsed_summary((idx + 1)..end_idx)
        } else {
            (0, None, 0..0)
        };
        let (item, next_y) = build_heading_item(HeadingItemSpec {
            block_idx: idx,
            block_id: block.id,
            level,
            title,
            end_idx,
            is_collapsed,
            collapsed_matches,
            block_matches,
            has_prev_item: !state.items.is_empty(),
            y: state.y,
            pill_pos: state.pills.len(),
        });
        state.items.push(item);
        state.y = next_y;
        return if is_collapsed { end_idx } else { idx + 1 };
    }

    let words = match kind {
        DocumentMapBlockKind::Paragraph
        | DocumentMapBlockKind::Quote
        | DocumentMapBlockKind::BulletItem
        | DocumentMapBlockKind::NumberedItem
        | DocumentMapBlockKind::BibliographyEntry => {
            Some(state.pill_lru.get_or_tokenize(block, idx, &source.matches))
        }
        _ => None,
    };
    let word_slice: &[MatchMinimapWord] = words.as_deref().unwrap_or(&[]);
    let block_x = section_child_x(state.current_section_level);
    if let Some((item, next_y)) = build_body_item(
        BodyItemSpec {
            block_idx: idx,
            block_id: block.id,
            kind: &kind,
            words: word_slice,
            block_matches,
            block_x,
            max_x: state.max_x,
            y_top: state.y,
        },
        &mut state.pills,
    ) {
        state.items.push(item);
        state.y = next_y;
    }
    idx + 1
}

struct WindowLayoutCursor<'a> {
    max_x: f32,
    y: f32,
    current_section_level: u8,
    items: Vec<DocumentMapItem>,
    pills: Vec<DocumentMapPill>,
    pill_lru: &'a mut WordPillLru,
}

pub(super) struct VirtualWindowSpec {
    pub(super) width: f32,
    pub(super) vis_range: Range<f32>,
}

/// Computes the Document Map layout for `source` inside `vis_range`:
/// - For normal documents (`<= 1,500` blocks): exact sequential layout directly from `BlockSumTree`.
/// - For huge documents (`> 1,500` blocks): O(log B) SumTree window covering `vis_range` only.
pub fn compute_source_layout_window(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    width: f32,
    vis_range: Range<f32>,
    pill_lru: &mut WordPillLru,
) -> DocumentMapLayout {
    if !source.is_virtual_regime() {
        return compute_exact_source_layout(source, collapsed_headings, width, pill_lru);
    }
    let metrics = VirtualMetrics::build(&source.snapshot, collapsed_headings);
    metrics.build_window(
        source,
        collapsed_headings,
        VirtualWindowSpec { width, vis_range },
        pill_lru,
    )
}

pub(super) fn compute_exact_source_layout(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    width: f32,
    pill_lru: &mut WordPillLru,
) -> DocumentMapLayout {
    let clamped_w = width.max(120.0);
    let total_blocks = source.block_count();
    let mut cursor = WindowLayoutCursor {
        max_x: clamped_w - PAD_X,
        y: PAD_Y,
        current_section_level: 0,
        items: Vec::with_capacity(total_blocks.min(256)),
        pills: Vec::new(),
        pill_lru,
    };

    let mut idx = 0usize;
    while idx < total_blocks {
        idx = layout_snapshot_block(source, collapsed_headings, &mut cursor, idx);
    }

    DocumentMapLayout {
        total_height: (cursor.y + PAD_Y).max(96.0),
        items: cursor.items,
        pills: cursor.pills,
    }
}

impl VirtualMetrics {
    pub(super) fn build_window(
        &self,
        source: &DocumentMapSource,
        collapsed_headings: &BTreeSet<u64>,
        spec: VirtualWindowSpec,
        pill_lru: &mut WordPillLru,
    ) -> DocumentMapLayout {
        let total_blocks = source.block_count();
        if total_blocks == 0 {
            return DocumentMapLayout {
                total_height: self.total_height,
                items: Vec::new(),
                pills: Vec::new(),
            };
        }

        let clamped_w = spec.width.max(120.0);
        let win_top = spec.vis_range.start.max(PAD_Y);
        let win_h = (spec.vis_range.end - spec.vis_range.start).max(64.0);
        let win_bot = (spec.vis_range.end + 48.0).min(self.total_height);

        let anchor_ed_y = self.window_top_to_editor_y(win_top, win_h);
        let mut anchor_block = source
            .snapshot
            .block_at_y(anchor_ed_y)
            .min(total_blocks - 1);
        if let Some(span) = self.collapsed.collapse_containing_block(anchor_block) {
            anchor_block = span.heading_idx;
        }

        let anchor_frac = if anchor_block == 0 && spec.vis_range.start <= PAD_Y {
            0.0
        } else {
            let block_ed_y = source.snapshot.block_y_offset(anchor_block);
            let block_ed_h =
                f64::from(source.snapshot.block(anchor_block).height_state.pixels()).max(1.0);
            ((anchor_ed_y - block_ed_y) / block_ed_h).clamp(0.0, 1.0) as f32
        };

        let initial_level = source
            .snapshot
            .prev_heading_before(anchor_block)
            .map_or(0, |(_, lvl)| lvl);

        let mut cursor = WindowLayoutCursor {
            max_x: clamped_w - PAD_X,
            y: 0.0,
            current_section_level: initial_level,
            items: Vec::with_capacity(64),
            pills: Vec::with_capacity(512),
            pill_lru,
        };

        // Lay out anchor block first to measure its natural map height, then align its fractional top.
        let mut idx = layout_snapshot_block(source, collapsed_headings, &mut cursor, anchor_block);
        let anchor_h = cursor.y.max(8.0);
        let shift_y = if anchor_block == 0 && spec.vis_range.start <= PAD_Y {
            PAD_Y
        } else {
            (win_top - anchor_frac * anchor_h).max(PAD_Y)
        };
        for it in &mut cursor.items {
            it.y_top += shift_y;
            it.y_bot += shift_y;
        }
        for pill in &mut cursor.pills {
            pill.y += shift_y;
        }
        cursor.y += shift_y;

        while idx < total_blocks
            && cursor.y <= win_bot
            && cursor.items.len() < MAX_VIRTUAL_WINDOW_ITEMS
        {
            idx = layout_snapshot_block(source, collapsed_headings, &mut cursor, idx);
        }

        DocumentMapLayout {
            total_height: self.total_height,
            items: cursor.items,
            pills: cursor.pills,
        }
    }
}

/// Computes the target Y coordinate of `focused_match_idx` inside `source` in O(log B) on huge docs.
pub fn focused_source_map_y(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    focused_match_idx: usize,
    width: f32,
) -> Option<f32> {
    if !source.is_virtual_regime() {
        let mut lru = WordPillLru::new();
        let layout = compute_exact_source_layout(source, collapsed_headings, width, &mut lru);
        return find_focused_match_y_in_layout(&layout, focused_match_idx);
    }

    let span = *source.matches.spans.get(focused_match_idx)?;
    let metrics = VirtualMetrics::build(&source.snapshot, collapsed_headings);
    let mut target_block = (span.block_idx as usize).min(source.block_count().saturating_sub(1));
    if let Some(col) = metrics.collapsed.collapse_containing_block(target_block) {
        target_block = col.heading_idx;
    }
    let ed_y = source.snapshot.block_y_offset(target_block);
    Some(metrics.editor_y_to_map_y(ed_y))
}

/// Computes `(min_y, max_y, total_height)` for the editor viewport reading bracket in O(log B)
/// on huge manuscripts and exact row coordinates on normal manuscripts.
pub fn viewport_bracket_y_range_for_source(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    viewport_blocks: &Range<usize>,
    width: f32,
) -> Option<(f32, f32, f32)> {
    if source.block_count() == 0 || viewport_blocks.is_empty() {
        return None;
    }
    if !source.is_virtual_regime() {
        let mut lru = WordPillLru::new();
        let layout = compute_exact_source_layout(source, collapsed_headings, width, &mut lru);
        let (min_y, max_y) = viewport_bracket_y_range(&layout, viewport_blocks)?;
        return Some((min_y, max_y, layout.total_height));
    }
    let metrics = VirtualMetrics::build(&source.snapshot, collapsed_headings);
    let (min_y, max_y) = viewport_bracket_y_range_virtual(source, &metrics, viewport_blocks)?;
    Some((min_y, max_y, metrics.total_height))
}

pub(super) fn viewport_bracket_y_range_virtual(
    source: &DocumentMapSource,
    metrics: &VirtualMetrics,
    viewport_blocks: &Range<usize>,
) -> Option<(f32, f32)> {
    let total = source.block_count();
    if total == 0 || viewport_blocks.is_empty() {
        return None;
    }
    let start_blk = viewport_blocks.start.min(total - 1);
    let end_blk = viewport_blocks.end.min(total);
    let start_ed = source.snapshot.block_y_offset(start_blk);
    let end_ed = if end_blk < total {
        source.snapshot.block_y_offset(end_blk)
    } else {
        source.snapshot.total_height()
    };
    let min_y = metrics.editor_y_to_map_y(start_ed);
    let max_y = metrics.editor_y_to_map_y(end_ed).max(min_y + 12.0);
    Some((min_y, max_y))
}
