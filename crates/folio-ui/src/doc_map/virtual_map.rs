//! SumTree-driven single-camera virtualized Document Map and global scrub rail geometry.
//!
//! Avoids all O(B) per-block allocations (`Vec<DocumentMapBlock>` / `Vec<DocumentMapItem>`) on
//! huge manuscripts (650k+ blocks / 14M words):
//! - Construction (`DocumentMapSource`) is O(1) via `DocumentSnapshot` (`Arc` SumTree clone) and
//!   sparse `BlockMatchRun` / `SearchMatchSpan` slices.
//! - Every document size (from 1 block to 650,000+ blocks) uses one O(log B + visible_rows)
//!   context-anchored camera derived directly from the active editor's `scroll_y`.
//! - Only the naturally sized rows visible inside the panel height (plus a small overscan margin)
//!   are materialized per frame, with a bounded 256-block word-pill LRU.

use super::script_outline::{
    DualColumnBlock, SceneHeadingItemSpec, ScriptRowRect, body_child_x_for_block,
    build_scene_heading_item, default_script_page_body_height_px, landmark_section_end_index,
    layout_dual_dialogue_pair, scene_heading_top_margin, scene_section_end_index,
};
use super::{
    BLOCK_GAP, BodyItemSpec, CollapsedMatchSummary, DocumentMapBlockKind, DocumentMapData,
    DocumentMapItem, DocumentMapLayout, DocumentMapPill, HEADING_GAP, HeadingItemSpec, PAD_X,
    PAD_Y, RIGHT_PAD_X, block_kind_uses_word_pills, build_body_item, build_heading_item,
    classify_block_kind, heading_top_margin, tokenize_words_for_block_with_secondary,
};
use crate::match_review::{MatchAnchor, MatchMinimapWord};
use crate::search_worker::BlockMatchRun;
use folio_core::{Block, BlockData, DocumentBuffer, DocumentSnapshot, SearchMatchSpan};
use folio_spell::DocSpellIssue;
use folio_typo::dual_dialogue_pair_at;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// Block count above which `FolioApp` avoids eager full-document `open.headings` allocation.
pub const VIRTUAL_WINDOW_BLOCK_THRESHOLD: usize = 1_500;

/// Pointer hit width along the left edge of the blue viewport highlight border for drag-scrubbing.
pub const VIEWPORT_HANDLE_HIT_W: f32 = 12.5;

/// Reading-zone vertical anchor fraction inside the panel (`35%` down usable height).
const READING_ZONE_ANCHOR_FRAC: f32 = 0.35;

/// Vertical overscan beyond `[0, viewport_height]` so partial top/bottom rows clip cleanly.
const CAMERA_OVERSCAN_PX: f32 = 44.0;

/// Minimum height of the blue viewport highlight band, in map pixels.
const MIN_BRACKET_HEIGHT_PX: f32 = 12.0;

/// Minimum interactive vertical grab span for the blue viewport border handle, in map pixels.
const MIN_VIEWPORT_HANDLE_HIT_H: f32 = 16.0;

/// Editor vertical top margin before block 0 (matches `DocumentWidget`).
const EDITOR_TOP_PAD_PX: f64 = crate::render_list::DOCUMENT_TOP_PADDING_PX as f64;

/// Editor bottom scroll slack below the final block (matches `LiveTabModel::apply_scroll_delta`).
const EDITOR_BOTTOM_SLACK_PX: f64 = 200.0;

/// Maximum cached block word-pill lists held in `WordPillLru`.
const MAX_PILL_LRU_ENTRIES: usize = 256;

/// Safety cap on materialized items inside a single viewport camera frame.
const MAX_VIRTUAL_WINDOW_ITEMS: usize = 256;

/// Authoritative editor camera state driving the Document Map viewport and global scrub rail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentMapCamera {
    /// Active editor vertical scroll offset (`LiveTabModel::scroll_y`), in editor pixels.
    pub editor_scroll_y: f64,
    /// Active editor viewport height (`LiveTabModel::last_viewport_height`), in editor pixels.
    pub editor_viewport_h: f64,
}

impl Default for DocumentMapCamera {
    fn default() -> Self {
        Self {
            editor_scroll_y: 0.0,
            editor_viewport_h: 600.0,
        }
    }
}

/// Complete laid-out frame produced by the single-camera virtualized Document Map.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentMapFrame {
    /// Visible rows and word pills positioned in widget-local `[0, viewport_height]` map pixels.
    pub layout: DocumentMapLayout,
    /// Exact `(top_y, bot_y)` range of the blue viewport highlight in widget-local map pixels.
    pub viewport_bracket: Option<(f32, f32)>,
    /// Global scroll progress in `[0.0, 1.0]` (`editor_scroll_y / max_scroll`).
    pub scroll_fraction: f32,
    /// Visible fraction of total scrollable height in `(0.0, 1.0]`, used to size the scrub thumb.
    pub thumb_fraction: f32,
    /// True when the active document has vertical scroll room (`max_scroll > 0.5`).
    pub scrollable: bool,
    /// True when the laid-out miniature document map exceeds the panel's visible vertical span.
    pub map_overflows_viewport: bool,
}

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

    pub fn has_block_match(&self, block_idx: usize) -> bool {
        BlockMatchRun::find(&self.runs, block_idx).is_some()
    }

    pub fn has_range_match(&self, range: Range<usize>) -> bool {
        BlockMatchRun::range_summary(&self.runs, range).0 > 0
    }

    fn anchors_for_block(&self, block_idx: usize) -> (Vec<MatchAnchor>, usize) {
        let Some(run) = BlockMatchRun::find(&self.runs, block_idx) else {
            return (Vec::new(), 0);
        };
        let first = run.first_match as usize;
        let end = (first + run.count as usize).min(self.spans.len());
        let list: Vec<MatchAnchor> = self.spans[first..end]
            .iter()
            .map(|sp| MatchAnchor {
                block_idx,
                raw_range: sp.raw_range(),
            })
            .collect();
        (list, first)
    }

    fn collapsed_summary(&self, range: Range<usize>, has_secondary: bool) -> CollapsedMatchSummary {
        let (count, first) = BlockMatchRun::range_summary(&self.runs, range);
        let match_range = first.map_or(0..0, |s| s..(s + count));
        CollapsedMatchSummary {
            count,
            first,
            range: match_range,
            has_secondary,
        }
    }
}

/// Zero-copy SumTree-backed Document Map input constructed in O(1) regardless of document size.
#[derive(Clone)]
pub struct DocumentMapSource {
    pub snapshot: DocumentSnapshot,
    pub matches: Arc<DocumentMapMatches>,
    pub secondary_matches: Arc<DocumentMapMatches>,
    pub image_aspects: Arc<HashMap<String, u16>>,
    pub doc_id: u64,
    pub doc_version: u64,
    pub script_page_body_height_px: f64,
}

impl std::fmt::Debug for DocumentMapSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentMapSource")
            .field("doc_id", &self.doc_id)
            .field("doc_version", &self.doc_version)
            .field("block_count", &self.snapshot.block_count())
            .field("match_count", &self.matches.spans.len())
            .field("secondary_match_count", &self.secondary_matches.spans.len())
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
            secondary_matches: Arc::new(DocumentMapMatches::default()),
            image_aspects: Arc::new(HashMap::new()),
            doc_id: 0,
            doc_version: 0,
            script_page_body_height_px: default_script_page_body_height_px(),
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

type PillLruKey = (u64, u64, u64);
type PillLruEntry = (u64, Arc<[MatchMinimapWord]>);

/// Bounded 256-block LRU cache of tokenized word pills keyed by
/// `(block_generation, primary_match_rev, secondary_match_rev)`.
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

    /// Returns cached word pills for `(block.generation, matches.revision, 0)` or tokenizes lazily.
    pub fn get_or_tokenize(
        &mut self,
        block: &Block,
        block_idx: usize,
        matches: &DocumentMapMatches,
    ) -> Arc<[MatchMinimapWord]> {
        let empty = DocumentMapMatches::default();
        self.get_or_tokenize_dual(block, block_idx, matches, &empty)
    }

    /// Returns cached dual-channel word pills for
    /// `(block.generation, matches.revision, secondary_matches.revision)` or tokenizes lazily.
    pub fn get_or_tokenize_dual(
        &mut self,
        block: &Block,
        block_idx: usize,
        matches: &DocumentMapMatches,
        secondary_matches: &DocumentMapMatches,
    ) -> Arc<[MatchMinimapWord]> {
        self.clock = self.clock.saturating_add(1);
        let key = (block.generation, matches.revision, secondary_matches.revision);
        if let Some((last_used, words)) = self.entries.get_mut(&key) {
            *last_used = self.clock;
            return Arc::clone(words);
        }

        let (anchors, base_idx) = matches.anchors_for_block(block_idx);
        let (sec_anchors, _) = secondary_matches.anchors_for_block(block_idx);
        let text = block.data.editable_text();
        let words: Arc<[MatchMinimapWord]> = Arc::from(tokenize_words_for_block_with_secondary(
            &text,
            &anchors,
            base_idx,
            &sec_anchors,
        ));

        if self.entries.len() >= MAX_PILL_LRU_ENTRIES {
            self.evict_oldest_quarter();
        }
        self.entries.insert(key, (self.clock, Arc::clone(&words)));
        words
    }

    fn evict_oldest_quarter(&mut self) {
        let mut ages: Vec<(PillLruKey, u64)> =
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
    editor_y_end: f64,
}

/// Disjoint sorted index of hidden block ranges owned by collapsed headings.
/// Construction is O(1) when `collapsed_headings` is empty and O(H log B) otherwise.
#[derive(Debug, Clone, Default)]
pub(super) struct CollapsedIndex {
    spans: Vec<CollapsedSpan>,
}

impl CollapsedIndex {
    pub(super) fn build(snapshot: &DocumentSnapshot, collapsed_headings: &BTreeSet<u64>) -> Self {
        if collapsed_headings.is_empty() {
            return Self::default();
        }
        let headings = snapshot.collect_outline_landmark_locs();
        let mut spans = Vec::new();
        let mut covered_until = 0usize;

        for (h_idx, block_id, rank) in headings {
            if h_idx < covered_until || !collapsed_headings.contains(&block_id) {
                continue;
            }
            let end_idx = landmark_section_end_index(snapshot, h_idx, rank);
            if end_idx <= h_idx + 1 {
                continue;
            }
            let editor_y_end = if end_idx < snapshot.block_count() {
                snapshot.block_y_offset(end_idx)
            } else {
                snapshot.total_height()
            };
            spans.push(CollapsedSpan {
                heading_idx: h_idx,
                start_hidden: h_idx + 1,
                end_hidden: end_idx,
                editor_y_end,
            });
            covered_until = end_idx;
        }

        Self { spans }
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

    fn collapse_at_heading(&self, heading_idx: usize) -> Option<CollapsedSpan> {
        if self.spans.is_empty() {
            return None;
        }
        let pos = self.spans.partition_point(|s| s.heading_idx < heading_idx);
        self.spans
            .get(pos)
            .copied()
            .filter(|s| s.heading_idx == heading_idx)
    }
}

/// Returns the vertical `(top_y, bot_y)` interactive hit span for the blue left viewport border.
///
/// Expands tiny viewport brackets symmetrically around their center to at least
/// `MIN_VIEWPORT_HANDLE_HIT_H` so even 14M-word documents remain easy to grab.
pub fn viewport_handle_hit_rect(viewport_bracket: (f32, f32)) -> (f32, f32) {
    let raw_top = (viewport_bracket.0 - 3.0).max(0.0);
    let raw_bot = viewport_bracket.1 + 3.0;
    let raw_h = raw_bot - raw_top;
    if raw_h >= MIN_VIEWPORT_HANDLE_HIT_H {
        (raw_top, raw_bot)
    } else {
        let mid = (raw_top + raw_bot) * 0.5;
        let half = MIN_VIEWPORT_HANDLE_HIT_H * 0.5;
        ((mid - half).max(0.0), mid + half)
    }
}

/// Maps dragging the blue left border of the viewport highlight from `start_y` (at
/// `start_fraction`) to `current_y` into a smooth, monotonically non-decreasing `[0.0, 1.0]`
/// document scroll fraction.
///
/// Guarantees zero jump on initial press (`current_y == start_y -> start_fraction`), exact
/// reachability of `0.0` at the top margin and `1.0` at the bottom margin for any document size,
/// and exact 1:1 cursor tracking when the full map fits inside the panel.
pub fn viewport_handle_drag_to_fraction(
    start_y: f32,
    start_fraction: f32,
    current_y: f32,
    bounds_h: f32,
    handle_h: f32,
) -> f64 {
    let half_h = handle_h.max(MIN_BRACKET_HEIGHT_PX) * 0.5;
    let min_y = (PAD_Y + half_h).min(bounds_h * 0.5);
    let max_y = (bounds_h - PAD_Y - half_h).max(min_y + 1.0);
    let anchor_y = start_y.clamp(min_y, max_y);
    let start_f = f64::from(start_fraction.clamp(0.0, 1.0));
    let cur = current_y.clamp(min_y, max_y);
    if (cur - anchor_y).abs() <= f32::EPSILON {
        return start_f;
    }
    if cur < anchor_y {
        let span = f64::from((anchor_y - min_y).max(1.0));
        (start_f * f64::from(cur - min_y) / span).clamp(0.0, 1.0)
    } else {
        let span = f64::from((max_y - anchor_y).max(1.0));
        (start_f + (1.0 - start_f) * f64::from(cur - anchor_y) / span).clamp(0.0, 1.0)
    }
}

struct LaidRow {
    items: Vec<DocumentMapItem>,
    pills: Vec<DocumentMapPill>,
    y_top: f32,
    y_bot: f32,
    top_margin: f32,
    bottom_gap: f32,
    next_idx: usize,
}

impl LaidRow {
    fn single(
        item: DocumentMapItem,
        pills: Vec<DocumentMapPill>,
        top_margin: f32,
        bottom_gap: f32,
        next_idx: usize,
    ) -> Self {
        let y_top = item.y_top;
        let y_bot = item.y_bot;
        Self {
            items: vec![item],
            pills,
            y_top,
            y_bot,
            top_margin,
            bottom_gap,
            next_idx,
        }
    }

    fn height(&self) -> f32 {
        (self.y_bot - self.y_top).max(0.0)
    }

    fn shift_y(&mut self, dy: f32) {
        self.y_top += dy;
        self.y_bot += dy;
        for item in &mut self.items {
            item.y_top += dy;
            item.y_bot += dy;
        }
        for pill in &mut self.pills {
            pill.y += dy;
        }
    }
}

fn canonical_row_start(
    snapshot: &DocumentSnapshot,
    collapsed: &CollapsedIndex,
    block_idx: usize,
) -> usize {
    if let Some(span) = collapsed.collapse_containing_block(block_idx) {
        return span.heading_idx;
    }
    if let Some(pair) = dual_dialogue_pair_at(snapshot, block_idx) {
        return pair.left_range.start;
    }
    block_idx
}

struct RowBuildCtx<'a> {
    source: &'a DocumentMapSource,
    collapsed_headings: &'a BTreeSet<u64>,
    collapsed: &'a CollapsedIndex,
    max_x: f32,
    pill_lru: &'a mut WordPillLru,
}

fn block_top_margin(snapshot: &DocumentSnapshot, block_idx: usize) -> f32 {
    match snapshot.block(block_idx).data {
        BlockData::Heading { level, .. } => heading_top_margin(level.clamp(1, 6), true),
        BlockData::Script {
            kind: folio_core::ScriptElementKind::SceneHeading,
            ..
        } => scene_heading_top_margin(true),
        _ => 0.0,
    }
}

fn virtual_collapsed_info(
    ctx: &RowBuildCtx<'_>,
    block_idx: usize,
    block_id: u64,
    end_idx: usize,
) -> (bool, CollapsedMatchSummary) {
    let is_collapsed = end_idx > block_idx + 1 && ctx.collapsed_headings.contains(&block_id);
    let summary = if is_collapsed {
        let sub_range = (block_idx + 1)..end_idx;
        let has_sec = ctx
            .source
            .secondary_matches
            .has_range_match(sub_range.clone());
        ctx.source.matches.collapsed_summary(sub_range, has_sec)
    } else {
        CollapsedMatchSummary::default()
    };
    (is_collapsed, summary)
}

fn build_row_at_zero(ctx: &mut RowBuildCtx<'_>, block_idx: usize) -> LaidRow {
    let block = ctx.source.snapshot.block(block_idx);
    let kind = classify_block_kind(
        &ctx.source.snapshot,
        block_idx,
        &ctx.source.image_aspects,
        ctx.source.script_page_body_height_px,
    );
    let block_matches = ctx.source.matches.block_match_indices(block_idx);
    let has_secondary_match = ctx.source.secondary_matches.has_block_match(block_idx);

    if let DocumentMapBlockKind::Heading { level, ref title } = kind {
        let end_idx = ctx.source.snapshot.section_end_index(block_idx, level);
        let (is_collapsed, collapsed_matches) =
            virtual_collapsed_info(ctx, block_idx, block.id, end_idx);
        let (item, _) = build_heading_item(HeadingItemSpec {
            block_idx,
            block_id: block.id,
            level,
            title,
            end_idx,
            is_collapsed,
            collapsed_matches,
            block_matches,
            has_secondary_match,
            flags: ctx.source.snapshot.block_flags(block.id),
            has_prev_item: false,
            y: 0.0,
            pill_pos: 0,
        });
        return LaidRow::single(
            item,
            Vec::new(),
            heading_top_margin(level, block_idx > 0),
            HEADING_GAP,
            if is_collapsed { end_idx } else { block_idx + 1 },
        );
    }

    if let DocumentMapBlockKind::SceneHeading {
        ref title,
        ref timing_label,
        ref synopsis,
    } = kind
    {
        let end_idx = scene_section_end_index(&ctx.source.snapshot, block_idx);
        let (is_collapsed, collapsed_matches) =
            virtual_collapsed_info(ctx, block_idx, block.id, end_idx);
        let parent_md_level = ctx
            .source
            .snapshot
            .prev_heading_before(block_idx)
            .map_or(0, |(_, lvl)| lvl);
        let (item, _) = build_scene_heading_item(SceneHeadingItemSpec {
            block_idx,
            block_id: block.id,
            parent_md_level,
            title,
            timing_label,
            synopsis: synopsis.as_deref(),
            end_idx,
            is_collapsed,
            collapsed_matches,
            block_matches,
            has_secondary_match,
            flags: ctx.source.snapshot.block_flags(block.id),
            has_prev_item: false,
            y: 0.0,
            pill_pos: 0,
        });
        return LaidRow::single(
            item,
            Vec::new(),
            scene_heading_top_margin(block_idx > 0),
            HEADING_GAP,
            if is_collapsed { end_idx } else { block_idx + 1 },
        );
    }

    if matches!(
        kind,
        DocumentMapBlockKind::ScriptCharacter
            | DocumentMapBlockKind::ScriptParenthetical
            | DocumentMapBlockKind::ScriptDialogue
    ) && let Some(pair) = dual_dialogue_pair_at(&ctx.source.snapshot, block_idx)
        && pair.left_range.start == block_idx
    {
        return build_dual_dialogue_row_at_zero(ctx, &pair);
    }

    let words_arc = block_kind_uses_word_pills(&kind).then(|| {
        ctx.pill_lru.get_or_tokenize_dual(
            block,
            block_idx,
            &ctx.source.matches,
            &ctx.source.secondary_matches,
        )
    });
    let words: &[MatchMinimapWord] = words_arc.as_deref().unwrap_or(&[]);
    let block_x = body_child_x_for_block(&ctx.source.snapshot, block_idx);
    let mut pills = Vec::new();
    let (item, _) = build_body_item(
        BodyItemSpec {
            block_idx,
            block_id: block.id,
            kind: &kind,
            words,
            block_matches,
            has_secondary_match,
            flags: ctx.source.snapshot.block_flags(block.id),
            block_x,
            max_x: ctx.max_x,
            y_top: 0.0,
        },
        &mut pills,
    )
    .expect("non-heading block kind always produces a body item");

    LaidRow::single(item, pills, 0.0, BLOCK_GAP, block_idx + 1)
}

fn build_dual_dialogue_row_at_zero(
    ctx: &mut RowBuildCtx<'_>,
    pair: &folio_typo::DualDialoguePair,
) -> LaidRow {
    struct OwnedDualEntry {
        block_idx: usize,
        block_id: u64,
        kind: DocumentMapBlockKind,
        words: Arc<[MatchMinimapWord]>,
        block_matches: Vec<usize>,
        has_secondary_match: bool,
        flags: folio_core::BlockFlags,
    }

    let mut collect_side = |range: Range<usize>| -> Vec<OwnedDualEntry> {
        range
            .map(|b_idx| {
                let b = ctx.source.snapshot.block(b_idx);
                let kind = classify_block_kind(
                    &ctx.source.snapshot,
                    b_idx,
                    &ctx.source.image_aspects,
                    ctx.source.script_page_body_height_px,
                );
                let words = ctx.pill_lru.get_or_tokenize_dual(
                    b,
                    b_idx,
                    &ctx.source.matches,
                    &ctx.source.secondary_matches,
                );
                OwnedDualEntry {
                    block_idx: b_idx,
                    block_id: b.id,
                    kind,
                    words,
                    block_matches: ctx.source.matches.block_match_indices(b_idx),
                    has_secondary_match: ctx.source.secondary_matches.has_block_match(b_idx),
                    flags: ctx.source.snapshot.block_flags(b.id),
                }
            })
            .collect()
    };

    let left_owned = collect_side(pair.left_range.clone());
    let right_owned = collect_side(pair.right_range.clone());
    fn to_dual_ref(e: &OwnedDualEntry) -> DualColumnBlock<'_> {
        DualColumnBlock {
            block_idx: e.block_idx,
            block_id: e.block_id,
            kind: &e.kind,
            words: &e.words,
            block_matches: e.block_matches.clone(),
            has_secondary_match: e.has_secondary_match,
            flags: e.flags,
        }
    }
    let left_refs: Vec<DualColumnBlock<'_>> = left_owned.iter().map(to_dual_ref).collect();
    let right_refs: Vec<DualColumnBlock<'_>> = right_owned.iter().map(to_dual_ref).collect();

    let block_x = body_child_x_for_block(&ctx.source.snapshot, pair.left_range.start);
    let avail_w = (ctx.max_x - block_x).max(40.0);
    let mut items = Vec::with_capacity(left_refs.len() + right_refs.len());
    let mut pills = Vec::new();
    let y_bot = layout_dual_dialogue_pair(
        &left_refs,
        &right_refs,
        ScriptRowRect {
            x: block_x,
            width: avail_w,
            y_top: 0.0,
        },
        &mut items,
        &mut pills,
    );

    LaidRow {
        items,
        pills,
        y_top: 0.0,
        y_bot,
        top_margin: 0.0,
        bottom_gap: BLOCK_GAP,
        next_idx: pair.right_range.end,
    }
}

fn row_editor_y_span(
    snapshot: &DocumentSnapshot,
    collapsed: &CollapsedIndex,
    row_idx: usize,
) -> (f64, f64) {
    let start_y = snapshot.block_y_offset(row_idx);
    if let Some(span) = collapsed.collapse_at_heading(row_idx) {
        return (start_y, span.editor_y_end.max(start_y));
    }
    let end_block = if let Some(pair) = dual_dialogue_pair_at(snapshot, row_idx)
        && pair.left_range.start == row_idx
    {
        pair.right_range.end
    } else {
        row_idx + 1
    };
    let end_y = if end_block < snapshot.block_count() {
        snapshot.block_y_offset(end_block)
    } else {
        snapshot.total_height()
    };
    (start_y, end_y.max(start_y))
}

fn row_slot_end_y(snapshot: &DocumentSnapshot, row: &LaidRow) -> f32 {
    if row.next_idx < snapshot.block_count() {
        row.y_bot + row.bottom_gap + block_top_margin(snapshot, row.next_idx)
    } else {
        row.y_bot
    }
}

struct WalkBounds {
    up_cursor: usize,
    down_idx: usize,
    item_count: usize,
}

fn walk_downward(
    ctx: &mut RowBuildCtx<'_>,
    rows: &mut VecDeque<LaidRow>,
    bounds: &mut WalkBounds,
    limit_y: f32,
) {
    let total = ctx.source.block_count();
    while bounds.down_idx < total && bounds.item_count < MAX_VIRTUAL_WINDOW_ITEMS {
        let Some(prev) = rows.back() else {
            break;
        };
        if prev.y_bot > limit_y {
            break;
        }
        let prev_bot = prev.y_bot;
        let prev_gap = prev.bottom_gap;
        let mut row = build_row_at_zero(ctx, bounds.down_idx);
        if bounds.item_count + row.items.len() > MAX_VIRTUAL_WINDOW_ITEMS {
            break;
        }
        row.shift_y(prev_bot + prev_gap + row.top_margin);
        bounds.down_idx = row.next_idx;
        bounds.item_count += row.items.len();
        rows.push_back(row);
    }
}

fn walk_upward(
    ctx: &mut RowBuildCtx<'_>,
    rows: &mut VecDeque<LaidRow>,
    bounds: &mut WalkBounds,
    limit_y: f32,
) {
    while bounds.up_cursor > 0 && bounds.item_count < MAX_VIRTUAL_WINDOW_ITEMS {
        let Some(next) = rows.front() else {
            break;
        };
        if next.y_top < limit_y {
            break;
        }
        let next_top = next.y_top;
        let next_margin = next.top_margin;
        let cand = canonical_row_start(&ctx.source.snapshot, ctx.collapsed, bounds.up_cursor - 1);
        let mut row = build_row_at_zero(ctx, cand);
        if bounds.item_count + row.items.len() > MAX_VIRTUAL_WINDOW_ITEMS {
            break;
        }
        let row_y_bot = next_top - next_margin - row.bottom_gap;
        let row_y_top = row_y_bot - row.height();
        row.shift_y(row_y_top);
        bounds.up_cursor = cand;
        bounds.item_count += row.items.len();
        rows.push_front(row);
    }
}

fn shift_frame_y(rows: &mut VecDeque<LaidRow>, bracket: &mut (f32, f32), dy: f32) {
    for row in rows.iter_mut() {
        row.shift_y(dy);
    }
    bracket.0 += dy;
    bracket.1 += dy;
}

fn pin_frame_edges(
    ctx: &mut RowBuildCtx<'_>,
    rows: &mut VecDeque<LaidRow>,
    bounds: &mut WalkBounds,
    bracket: &mut (f32, f32),
    vp_h_map: f32,
) {
    let total = ctx.source.block_count();
    let top_y = rows.front().map_or(PAD_Y, |r| r.y_top);
    let bot_y = rows.back().map_or(PAD_Y, |r| r.y_bot);

    if bounds.up_cursor == 0 && top_y > PAD_Y {
        shift_frame_y(rows, bracket, PAD_Y - top_y);
        walk_downward(ctx, rows, bounds, vp_h_map + CAMERA_OVERSCAN_PX);
        return;
    }

    if bounds.down_idx >= total && bot_y < vp_h_map - PAD_Y {
        shift_frame_y(rows, bracket, (vp_h_map - PAD_Y) - bot_y);
        walk_upward(ctx, rows, bounds, -CAMERA_OVERSCAN_PX);
        let new_top = rows.front().map_or(PAD_Y, |r| r.y_top);
        if bounds.up_cursor == 0 && new_top > PAD_Y {
            shift_frame_y(rows, bracket, PAD_Y - new_top);
        }
    }
}

struct EditorSliceMetrics {
    vis_start: usize,
    vis_last_row: usize,
    top_frac: f32,
    bot_frac: f32,
    scroll_fraction: f32,
    thumb_fraction: f32,
    scrollable: bool,
}

fn compute_editor_slice(
    snapshot: &DocumentSnapshot,
    collapsed: &CollapsedIndex,
    camera: DocumentMapCamera,
) -> EditorSliceMetrics {
    let ed_total_h = snapshot.total_height().max(1.0);
    let ed_vp_h = camera.editor_viewport_h.max(120.0);
    let max_scroll = (ed_total_h - ed_vp_h + EDITOR_BOTTOM_SLACK_PX).max(0.0);
    let scroll_y = camera.editor_scroll_y.clamp(0.0, max_scroll);
    let scrollable = max_scroll > 0.5;
    let scroll_fraction = if scrollable {
        (scroll_y / max_scroll).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let thumb_fraction = (ed_vp_h / (ed_total_h + EDITOR_BOTTOM_SLACK_PX)).clamp(0.0, 1.0) as f32;

    let doc_top = (scroll_y - EDITOR_TOP_PAD_PX).clamp(0.0, ed_total_h);
    let doc_bot = (scroll_y - EDITOR_TOP_PAD_PX + ed_vp_h).clamp(doc_top, ed_total_h);

    let raw_start = snapshot.block_at_y(doc_top);
    let raw_last = if doc_bot <= doc_top {
        raw_start
    } else {
        snapshot.block_at_y((doc_bot - 1e-6).max(doc_top))
    };
    let vis_start = canonical_row_start(snapshot, collapsed, raw_start);
    let vis_last_row = canonical_row_start(snapshot, collapsed, raw_last);

    let (s0, s1) = row_editor_y_span(snapshot, collapsed, vis_start);
    let (e0, e1) = row_editor_y_span(snapshot, collapsed, vis_last_row);
    let top_frac = if s1 > s0 {
        ((doc_top - s0) / (s1 - s0)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let bot_frac = if e1 > e0 {
        ((doc_bot - e0) / (e1 - e0)).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };

    EditorSliceMetrics {
        vis_start,
        vis_last_row,
        top_frac,
        bot_frac,
        scroll_fraction,
        thumb_fraction,
        scrollable,
    }
}

fn flatten_rows(rows: VecDeque<LaidRow>, total_height: f32) -> DocumentMapLayout {
    let total_items: usize = rows.iter().map(|r| r.items.len()).sum();
    let total_pills: usize = rows.iter().map(|r| r.pills.len()).sum();
    let mut items = Vec::with_capacity(total_items);
    let mut pills = Vec::with_capacity(total_pills);
    for row in rows {
        let pill_base = pills.len();
        pills.extend(row.pills);
        for mut item in row.items {
            item.pill_start += pill_base;
            item.pill_end += pill_base;
            items.push(item);
        }
    }
    DocumentMapLayout {
        total_height,
        items,
        pills,
    }
}

/// Panel dimensions and editor camera driving one [`compute_viewport_camera_frame`] pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentMapViewport {
    /// Available widget width, in map pixels.
    pub width: f32,
    /// Available widget height (`H_map`), in map pixels.
    pub height: f32,
    /// Authoritative editor camera state.
    pub camera: DocumentMapCamera,
}

pub(super) fn compute_viewport_camera_frame_with_index(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    collapsed: &CollapsedIndex,
    viewport: DocumentMapViewport,
    pill_lru: &mut WordPillLru,
) -> DocumentMapFrame {
    let total_blocks = source.block_count();
    let vp_h_map = viewport.height.max(96.0);
    if total_blocks == 0 {
        return DocumentMapFrame {
            layout: DocumentMapLayout {
                total_height: vp_h_map,
                items: Vec::new(),
                pills: Vec::new(),
            },
            viewport_bracket: None,
            scroll_fraction: 0.0,
            thumb_fraction: 1.0,
            scrollable: false,
            map_overflows_viewport: false,
        };
    }

    let clamped_w = viewport.width.max(120.0);
    let max_x = (clamped_w - RIGHT_PAD_X).max(PAD_X + 40.0);
    let slice = compute_editor_slice(&source.snapshot, collapsed, viewport.camera);

    let mut ctx = RowBuildCtx {
        source,
        collapsed_headings,
        collapsed,
        max_x,
        pill_lru,
    };

    let mut rows: VecDeque<LaidRow> = VecDeque::with_capacity(64);
    let first_row = build_row_at_zero(&mut ctx, slice.vis_start);
    let mut down_idx = first_row.next_idx;
    let mut item_count = first_row.items.len();
    rows.push_back(first_row);

    while down_idx <= slice.vis_last_row && item_count < MAX_VIRTUAL_WINDOW_ITEMS {
        let prev_bot = rows.back().map_or(0.0, |r| r.y_bot);
        let prev_gap = rows.back().map_or(0.0, |r| r.bottom_gap);
        let mut row = build_row_at_zero(&mut ctx, down_idx);
        if item_count + row.items.len() > MAX_VIRTUAL_WINDOW_ITEMS {
            break;
        }
        row.shift_y(prev_bot + prev_gap + row.top_margin);
        down_idx = row.next_idx;
        item_count += row.items.len();
        rows.push_back(row);
    }

    let first_ref = rows.front().expect("non-empty viewport rows");
    let last_ref = rows.back().expect("non-empty viewport rows");
    let first_slot_end = row_slot_end_y(&source.snapshot, first_ref);
    let last_slot_end = row_slot_end_y(&source.snapshot, last_ref);
    let hl_top_local = first_ref.y_top + slice.top_frac * (first_slot_end - first_ref.y_top);
    let hl_bot_local = last_ref.y_top + slice.bot_frac * (last_slot_end - last_ref.y_top);
    let hl_h = (hl_bot_local - hl_top_local).max(MIN_BRACKET_HEIGHT_PX);

    let usable_h = (vp_h_map - 2.0 * PAD_Y).max(MIN_BRACKET_HEIGHT_PX);
    let anchor_y = (PAD_Y + usable_h * READING_ZONE_ANCHOR_FRAC)
        .min(vp_h_map - PAD_Y - hl_h)
        .max(PAD_Y);
    let mut bracket = (anchor_y, anchor_y + hl_h);
    let shift_y = anchor_y - hl_top_local;
    for row in &mut rows {
        row.shift_y(shift_y);
    }

    let mut bounds = WalkBounds {
        up_cursor: slice.vis_start,
        down_idx,
        item_count,
    };
    walk_downward(&mut ctx, &mut rows, &mut bounds, vp_h_map + CAMERA_OVERSCAN_PX);
    walk_upward(&mut ctx, &mut rows, &mut bounds, -CAMERA_OVERSCAN_PX);
    pin_frame_edges(&mut ctx, &mut rows, &mut bounds, &mut bracket, vp_h_map);

    let top_y = rows.front().map_or(PAD_Y, |r| r.y_top);
    let bot_y = rows.back().map_or(PAD_Y, |r| r.y_bot);
    let map_overflows_viewport = bounds.up_cursor > 0
        || bounds.down_idx < total_blocks
        || top_y < PAD_Y - 0.5
        || bot_y > vp_h_map - PAD_Y + 0.5;

    DocumentMapFrame {
        layout: flatten_rows(rows, vp_h_map),
        viewport_bracket: Some(bracket),
        scroll_fraction: slice.scroll_fraction,
        thumb_fraction: slice.thumb_fraction,
        scrollable: slice.scrollable,
        map_overflows_viewport,
    }
}

/// Computes the single-camera virtualized Document Map frame for any document size in
/// `O(log B + visible_rows)` directly from the active editor's `DocumentMapCamera`.
pub fn compute_viewport_camera_frame(
    source: &DocumentMapSource,
    collapsed_headings: &BTreeSet<u64>,
    viewport: DocumentMapViewport,
    pill_lru: &mut WordPillLru,
) -> DocumentMapFrame {
    let collapsed = CollapsedIndex::build(&source.snapshot, collapsed_headings);
    compute_viewport_camera_frame_with_index(
        source,
        collapsed_headings,
        &collapsed,
        viewport,
        pill_lru,
    )
}
