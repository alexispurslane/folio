//! Document viewport frame builder translating visible typed `Block`s into GPU quad batches
//! (glyphs, syntax accents, inline code pills, selection/search highlights, code/LaTeX/image
//! frames, GFM tables, auto-numbered lists, drop indicator, and live caret geometry).

mod blocks;
mod decorations;
mod frame_types;
mod icons_vec;
pub mod motion_effects;
pub(crate) mod prose;
mod screenplay;
mod transclusion;

pub use frame_types::*;
pub use motion_effects::{flash_yellow_color, resolve_flash_bg};
pub use screenplay::block_matches_focus_filter;
pub(crate) use screenplay::{right_align_paragraph, speaker_turn_canonical_name};

use crate::theme::ThemePalette;
use folio_core::{
    BlockData, BlockFlags, BlockType, CalloutKind, CitationToken, DocPos, DocumentBuffer,
    DocumentSnapshot, EditorSession, MeasuredHeightEntry,
};
use folio_typo::{
    AlignmentMode, BULLET_INDENT_PX, CALLOUT_BLOCK_GAP_PX, CALLOUT_BOTTOM_PAD_PX,
    CALLOUT_HEADER_H_PX, CALLOUT_PAD_X_PX, GlyphAtlas, MathLayoutEngine, NUMBERED_INDENT_PX,
    ParagraphLayoutEngine, QUOTE_INDENT_PX, Rect, TypographyConfig, clamped_frame_typography,
    effective_block_typography,
};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use self::blocks::{
    FramedBlockSpec, MediaBlockKind, MediaBlockSpec, block_grip_y, mono_framed_typography,
    render_framed_editable_block, render_gfm_table, render_latex_display, render_media_block,
};
use self::decorations::{GlyphDrawStyle, QuadSink, VectorIconDraw};
use self::prose::{ProseBlockSpec, render_prose_block};

fn gripper_is_renderable(br: VisibleBlockRect) -> bool {
    br.block_type != BlockType::BibliographyEntry
        && br.y + br.height > 12.0
        && br.height > 4.0
        && br.grip_y >= -12.0
}

/// Resolves which block should display the left-margin drag gripper on hover and whether that
/// gripper represents a selected block or multi-block selection.
///
/// When multiple blocks are selected and `shift_held` is `false`, hovering anywhere across the
/// selected block span anchors the gripper on the top-most visible selected block so the user
/// can grab and drag the entire selection together even while the Block Action Menu is open.
pub fn resolve_gripper_target(
    hovered: VisibleBlockRect,
    visible_blocks: &[VisibleBlockRect],
    selected_blocks: &BTreeSet<usize>,
    shift_held: bool,
) -> Option<(VisibleBlockRect, bool)> {
    if !shift_held
        && selected_blocks.len() > 1
        && let (Some(&min_sel), Some(&max_sel)) = (
            selected_blocks.iter().next(),
            selected_blocks.iter().next_back(),
        )
        && hovered.block_idx >= min_sel
        && hovered.block_idx <= max_sel
    {
        return visible_blocks
            .iter()
            .copied()
            .find(|&br| selected_blocks.contains(&br.block_idx) && gripper_is_renderable(br))
            .map(|br| (br, true));
    }

    let resolved = visible_blocks
        .iter()
        .copied()
        .find(|br| br.block_idx == hovered.block_idx)
        .unwrap_or(hovered);
    gripper_is_renderable(resolved)
        .then(|| (resolved, selected_blocks.contains(&resolved.block_idx)))
}

/// Deterministic pane-local `(x, y, width, height)` geometry for the Wikipedia-style inline
/// citation hover card so both pointer sticky-apron hit-testing and UI card pinning agree exactly.
pub fn citation_popup_rect(
    cit: &VisibleCitationRect,
    pane_w: f32,
    pane_h: f32,
) -> (f32, f32, f32, f32) {
    let card_w = 380.0_f32.min((pane_w - 32.0).max(220.0));
    let est_h = (132.0 + (cit.keys.len().saturating_sub(1) as f32) * 68.0).min(280.0);
    let x = cit.x.clamp(16.0, (pane_w - card_w - 16.0).max(16.0));
    let place_above = cit.y >= est_h + 18.0 || cit.y + cit.height + est_h + 18.0 > pane_h;
    let y = if place_above {
        (cit.y - est_h - 8.0).max(12.0)
    } else {
        (cit.y + cit.height + 6.0).min((pane_h - est_h - 12.0).max(12.0))
    };
    (x, y, card_w, est_h)
}

/// Fixed height in logical pixels pre-allocated at the top of every leaf pane for the
/// unfocused split-pane mini tab bar so focus transitions never shift document content.
pub const PANE_HEADER_SLOT_HEIGHT_PX: f32 = 28.0;

/// Internal top padding inside the document canvas above block 0, in logical pixels.
/// Together with `PANE_HEADER_SLOT_HEIGHT_PX` (28 px), the first line of prose sits at
/// 48 px below the window titlebar seam in both focused and unfocused panes.
pub const DOCUMENT_TOP_PADDING_PX: f32 = 20.0;

/// Returns the horizontal text indent and vertical top pad for a given `BlockData`.
pub fn block_content_insets(data: &BlockData, focused: bool) -> (f32, f32) {
    match data {
        BlockData::BulletItem { .. } => (BULLET_INDENT_PX, 0.0),
        BlockData::NumberedItem { .. } => (NUMBERED_INDENT_PX, 0.0),
        BlockData::Quote { .. } => (QUOTE_INDENT_PX, 0.0),
        BlockData::Callout { .. } => (CALLOUT_PAD_X_PX, CALLOUT_HEADER_H_PX),
        BlockData::Code { .. } => (14.0, 14.0),
        BlockData::Latex { .. } if focused => (14.0, 14.0),
        BlockData::Table { .. } if focused => (14.0, 14.0),
        _ => (0.0, 0.0),
    }
}

/// Computes the centered, aspect-preserved display rectangle `(x, y, width, height)` in
/// viewport logical pixels for an image with natural size `(nat_w, nat_h)`.
pub fn compute_image_display_rect(
    margin_x: f32,
    measure: f32,
    block_y: f32,
    nat_w: u32,
    nat_h: u32,
) -> (f32, f32, f32, f32) {
    let max_w = measure;
    let max_h = 460.0_f32;
    let fit = (max_w / nat_w.max(1) as f32)
        .min(max_h / nat_h.max(1) as f32)
        .min(1.0);
    let img_w = (nat_w as f32 * fit).max(48.0).round();
    let img_h = (nat_h as f32 * fit).max(48.0).round();
    let img_x = (margin_x + ((measure - img_w) * 0.5).max(0.0)).round();
    let img_y = block_y + 2.0;
    (img_x, img_y, img_w, img_h)
}

/// Shared mutable and immutable state threaded through block renderers during one frame build.
struct FrameContext<'a, F> {
    layout_engine: &'a mut ParagraphLayoutEngine,
    math_engine: Option<&'a MathLayoutEngine>,
    atlas: &'a mut GlyphAtlas,
    block_cache: &'a UiBlockCache,
    citation_cache: Option<(u64, &'a folio_cite::SharedCitationCache)>,
    citation_output: Option<std::sync::Arc<folio_cite::CitationDocOutput>>,
    doc_version: u64,
    params: &'a DocumentFrameParams,
    palette: ThemePalette,
    frame_typo: TypographyConfig,
    scale: f32,
    margin_x: f32,
    selection: Option<Range<DocPos>>,
    search_match: Option<Range<DocPos>>,
    resolve_citation: F,
    sink: QuadSink,
    image_rects: Vec<VisibleImageRect>,
    video_rects: Vec<VisibleVideoRect>,
    transclusion_rects: Vec<VisibleTransclusionRect>,
    metadata_rect: Option<VisibleMetadataRect>,
    citation_rects: Vec<VisibleCitationRect>,
    link_rects: Vec<VisibleLinkRect>,
    selection_viewport_rect: Option<Rect>,
    selection_start_caret: Option<Rect>,
    selection_end_caret: Option<Rect>,
    caret_viewport_rect: Rect,
    page_breaks: Vec<(usize, f32)>,
    image_dimensions: &'a HashMap<String, (u32, u32)>,
    entity_focus_matcher: Option<Arc<folio_core::EntityFocusMatcher>>,
    current_numbered_ordinal: Option<usize>,
    in_transclusion: bool,
}

pub(super) struct BlockDisplayHighlights {
    pub sel: Option<Range<usize>>,
    pub isearch: Option<Range<usize>>,
    pub panel_search: Vec<(Range<usize>, bool)>,
}

impl<F> FrameContext<'_, F> {
    pub(super) fn record_selection_rect(&mut self, rect: Rect) {
        if rect.y + rect.height <= 0.0 || rect.y >= self.params.viewport_height {
            return;
        }
        self.selection_viewport_rect = Some(match self.selection_viewport_rect {
            Some(prev) => {
                let min_x = prev.x.min(rect.x);
                let min_y = prev.y.min(rect.y);
                let max_x = (prev.x + prev.width).max(rect.x + rect.width);
                let max_y = (prev.y + prev.height).max(rect.y + rect.height);
                Rect {
                    x: min_x,
                    y: min_y,
                    width: max_x - min_x,
                    height: max_y - min_y,
                }
            }
            None => rect,
        });
    }

    pub(super) fn active_search_highlights(&self) -> Option<&SearchHighlightOverlay> {
        let ov = self.params.search_highlights.as_deref()?;
        (ov.doc_version == 0 || ov.doc_version == self.doc_version).then_some(ov)
    }

    pub(super) fn has_panel_search_spans(&self, block_idx: usize) -> bool {
        self.active_search_highlights()
            .is_some_and(|ov| !ov.spans_for_block(block_idx).0.is_empty())
    }

    pub(super) fn block_selection_and_search_ranges(
        &self,
        block_idx: usize,
        raw_len: usize,
        proj: &folio_core::DisplayProjection,
    ) -> BlockDisplayHighlights {
        let sel = self
            .selection
            .as_ref()
            .and_then(|r| decorations::intersect_docpos_to_display(r, block_idx, raw_len, proj));
        let isearch = self
            .search_match
            .as_ref()
            .and_then(|r| decorations::intersect_docpos_to_display(r, block_idx, raw_len, proj));
        let panel_search = self
            .active_search_highlights()
            .map(|ov| {
                let (slice, base) = ov.spans_for_block(block_idx);
                slice
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let start = (s.start as usize).min(raw_len);
                        let end = (s.end as usize).min(raw_len);
                        (
                            proj.raw_range_to_display_range(start..end),
                            ov.focused_idx == Some(base + i),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        BlockDisplayHighlights {
            sel,
            isearch,
            panel_search,
        }
    }
}

pub(super) struct ProsePlacement {
    pub(super) origin: (f32, f32),
    pub(super) cursor_in_block: Option<usize>,
    pub(super) bg_override: Option<[f32; 4]>,
    pub(super) right_align_width: Option<f32>,
}

pub(super) struct BlockPassState {
    pub(super) block_idx: usize,
    pub(super) block_id: u64,
    pub(super) block_y: f32,
    pub(super) indent_x: f32,
    pub(super) cursor_in_block: Option<usize>,
    pub(super) is_active: bool,
    pub(super) is_dimmed: bool,
    pub(super) is_selected: bool,
}

/// Rendering services and caches shared while building a visible document frame.
pub struct FrameRenderResources<'a> {
    pub layout_engine: &'a mut ParagraphLayoutEngine,
    pub math_engine: Option<&'a MathLayoutEngine>,
    pub atlas: &'a mut GlyphAtlas,
    pub block_cache: &'a UiBlockCache,
}

/// Citation resolver and optional sparse `SharedCitationCache` passed into
/// `build_document_frame_with_citations`.
pub struct CitationFrameCtx<'a, F> {
    pub doc_id: u64,
    pub cache: Option<&'a folio_cite::SharedCitationCache>,
    pub resolve: F,
}

/// Builds the GPU quad list for the visible viewport of `doc` and applies measured heights.
pub fn build_document_frame<F>(
    doc: &mut DocumentBuffer,
    session: &EditorSession,
    resources: FrameRenderResources<'_>,
    params: &DocumentFrameParams,
    resolve_citation: F,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let citations = CitationFrameCtx {
        doc_id: 0,
        cache: None,
        resolve: resolve_citation,
    };
    build_document_frame_with_citations(doc, session, resources, params, citations)
}

/// Builds a visible document frame with a sparse `SharedCitationCache` and applies measured heights.
pub fn build_document_frame_with_citations<F>(
    doc: &mut DocumentBuffer,
    session: &EditorSession,
    resources: FrameRenderResources<'_>,
    params: &DocumentFrameParams,
    citations: CitationFrameCtx<'_, F>,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let snap = doc.snapshot();
    let cursor_state = FrameCursorState::from_session(session);
    let frame =
        build_document_frame_from_snapshot(&snap, &cursor_state, resources, params, citations);
    if !frame.measured_heights.is_empty() {
        doc.apply_measured_heights(&frame.measured_heights);
    }
    frame
}

/// Builds a visible document frame from an immutable `DocumentSnapshot` without mutating `DocumentBuffer`.
pub fn build_document_frame_from_snapshot<F>(
    doc: &DocumentSnapshot,
    cursor_state: &FrameCursorState,
    resources: FrameRenderResources<'_>,
    params: &DocumentFrameParams,
    citations: CitationFrameCtx<'_, F>,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    build_document_frame_from_snapshot_shared(
        doc,
        cursor_state,
        resources,
        (params, FrameSharedOverrides::default()),
        citations,
    )
}

pub(crate) fn build_document_frame_from_snapshot_shared<F>(
    doc: &DocumentSnapshot,
    cursor_state: &FrameCursorState,
    resources: FrameRenderResources<'_>,
    frame_inputs: (&DocumentFrameParams, FrameSharedOverrides<'_>),
    citations: CitationFrameCtx<'_, F>,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (params, shared) = frame_inputs;
    let mut palette = params.theme.palette();
    if let Some(bg) = params.motion.surface_bg_override {
        palette.paper = bg;
    } else if params.surface == PaneSurface::Recessed {
        palette.paper = palette.paper_recessed;
    }
    let scale = params.scale_factor.max(0.5);
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let margin_x = ((params.viewport_width - frame_typo.measure_px) * 0.5).max(48.0);
    let top_pad = DOCUMENT_TOP_PADDING_PX;

    let active_pos = doc.clamp_pos(cursor_state.cursor);
    let effective_scroll = resolve_effective_scroll(doc, active_pos.block, params, top_pad);
    let selection = if params.selected_blocks.is_empty() {
        cursor_state.selection.clone()
    } else {
        None
    };
    let search_match = cursor_state.isearch_match.clone();

    let mut ctx = FrameContext {
        layout_engine: resources.layout_engine,
        math_engine: resources.math_engine,
        atlas: resources.atlas,
        block_cache: resources.block_cache,
        citation_cache: citations.cache.map(|c| (citations.doc_id, c)),
        citation_output: citations.cache.map(|c| c.doc_output(citations.doc_id)),
        doc_version: doc.version(),
        params,
        palette,
        frame_typo: frame_typo.clone(),
        scale,
        margin_x,
        selection,
        search_match,
        resolve_citation: citations.resolve,
        sink: QuadSink::with_capacity(2048),
        image_rects: Vec::new(),
        video_rects: Vec::new(),
        transclusion_rects: Vec::new(),
        metadata_rect: None,
        citation_rects: Vec::new(),
        link_rects: Vec::new(),
        selection_viewport_rect: None,
        selection_start_caret: None,
        selection_end_caret: None,
        caret_viewport_rect: Rect {
            x: margin_x,
            y: top_pad,
            width: 2.0,
            height: frame_typo.font_size_px * frame_typo.line_height_mult,
        },
        page_breaks: Vec::new(),
        image_dimensions: shared.image_dimensions.unwrap_or(&params.image_dimensions),
        entity_focus_matcher: shared.entity_focus_matcher.or_else(|| match &params.focus_filter {
            FocusFilter::Entity { canonical_name } => Some(Arc::new(
                folio_core::EntityFocusMatcher::from_snapshot(doc, canonical_name),
            )),
            _ => None,
        }),
        current_numbered_ordinal: None,
        in_transclusion: false,
    };

    // 1. Paper background fill (cover the full rounded physical pane at fractional DPI).
    let bg_width = (params.viewport_width * scale).ceil().max(1.0) / scale;
    let bg_height = (params.viewport_height * scale).ceil().max(1.0) / scale;
    ctx.sink.push_rect(
        Rect {
            x: 0.0,
            y: 0.0,
            width: bg_width,
            height: bg_height,
        },
        ctx.palette.paper,
        scale,
    );

    // 2. Render only the visible typed blocks (`O(visible)` even on 200,000-word files).
    // If an atlas overflow triggered `GlyphAtlas::clear()` mid-frame, rebuild once so earlier
    // blocks in the same frame never retain stale pre-clear atlas UVs.
    let epoch_before = ctx.atlas.epoch();
    let (mut visible, mut block_rects, mut measured_heights, mut caret_visible) =
        ctx.render_visible_blocks(doc, active_pos, effective_scroll, top_pad);
    if ctx.atlas.epoch() != epoch_before {
        ctx.sink.quads.truncate(1);
        ctx.sink.glyph_count = 0;
        ctx.sink.rect_count = 1;
        ctx.image_rects.clear();
        ctx.video_rects.clear();
        ctx.metadata_rect = None;
        ctx.citation_rects.clear();
        ctx.link_rects.clear();
        ctx.selection_viewport_rect = None;
        ctx.selection_start_caret = None;
        ctx.selection_end_caret = None;
        ctx.page_breaks.clear();
        (visible, block_rects, measured_heights, caret_visible) =
            ctx.render_visible_blocks(doc, active_pos, effective_scroll, top_pad);
    }

    // 3. Draw accent marginal landing ink tick after outline/search/citation jumps.
    ctx.emit_landing_pulse(&block_rects);

    // 4. Draw horizontal drop-target indicator line and optional translucent drag ghost.
    ctx.emit_drop_indicator();
    motion_effects::emit_drag_ghost(&mut ctx, doc);

    // 5. Draw IME preedit underline and crisp vertical caret when visible.
    ctx.emit_caret_and_preedit(caret_visible);

    // 6. Draw touch teardrop selection drag handles when touch initiated the active selection.
    let selection_handles = ctx.selection_start_caret.zip(ctx.selection_end_caret).map(
        |(start_caret, end_caret)| SelectionHandleEndpoints {
            start_caret,
            end_caret,
        },
    );
    if cursor_state.show_touch_handles
        && params.selected_blocks.is_empty()
        && let Some(handles) = selection_handles
    {
        ctx.emit_touch_selection_handles(handles);
    }

    PreparedDocumentFrame {
        quads: ctx.sink.quads,
        visible_blocks: visible,
        block_rects,
        image_rects: ctx.image_rects,
        video_rects: ctx.video_rects,
        transclusion_rects: ctx.transclusion_rects,
        metadata_rect: ctx.metadata_rect,
        citation_rects: ctx.citation_rects,
        link_rects: ctx.link_rects,
        selection_viewport_rect: ctx.selection_viewport_rect,
        selection_handles: cursor_state.show_touch_handles.then_some(selection_handles).flatten(),
        caret_viewport_rect: ctx.caret_viewport_rect,
        target_scroll_y: effective_scroll,
        glyph_count: ctx.sink.glyph_count,
        rect_count: ctx.sink.rect_count,
        measured_heights,
        page_breaks: ctx.page_breaks,
    }
}

fn resolve_effective_scroll(
    doc: &DocumentSnapshot,
    active_block: usize,
    params: &DocumentFrameParams,
    top_pad: f32,
) -> f64 {
    let max_scroll = (doc.total_height() - f64::from(params.viewport_height) + 200.0).max(0.0);
    if params.typewriter_scroll {
        let active_y = doc.block_y_offset(active_block) + f64::from(top_pad);
        (active_y - f64::from(params.viewport_height) * 0.42).clamp(0.0, max_scroll)
    } else {
        params.scroll_y.clamp(0.0, max_scroll)
    }
}

impl<F> FrameContext<'_, F>
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    fn render_visible_blocks(
        &mut self,
        doc: &DocumentSnapshot,
        active_pos: DocPos,
        effective_scroll: f64,
        top_pad: f32,
    ) -> (
        Range<usize>,
        Vec<VisibleBlockRect>,
        Vec<MeasuredHeightEntry>,
        bool,
    ) {
        let parting = self.params.motion.block_parting;
        let extra_top = parting.map_or(0.0, |p| p.extra_top_px());
        let extra_bot = parting.map_or(0.0, |p| p.extra_bottom_px())
            + self
                .params
                .motion
                .drag_ghost
                .map_or(0.0, |g| g.total_height_px.max(0.0));
        let doc_top = (effective_scroll - f64::from(top_pad) - f64::from(extra_top)).max(0.0);
        let visible_seed = doc.visible_blocks(
            doc_top,
            f64::from(self.params.viewport_height + extra_top + extra_bot) + 180.0,
        );
        let mut visible_start = visible_seed.start;
        let total_blocks = doc.block_count();
        if visible_start < total_blocks
            && let Some(pair) = folio_typo::dual_dialogue_pair_at(doc, visible_start)
            && pair.left_range.start < visible_start
        {
            visible_start = pair.left_range.start;
        }

        let mut running_y = if visible_start < total_blocks {
            doc.block_y_offset(visible_start) + f64::from(top_pad) - effective_scroll
        } else {
            f64::from(top_pad) - effective_scroll
        };

        let dragging_multi = self
            .params
            .dragging_block
            .is_some_and(|d| self.params.selected_blocks.contains(&d));
        let script_breaks = self.params.screenplay_page_breaks.clone();
        let mut page_tracker = self.params.show_page_breaks.then(|| {
            screenplay::SoftPageBreakTracker::new(doc, &self.frame_typo, visible_start)
        });
        let mut measured_heights: Vec<MeasuredHeightEntry> = Vec::new();
        let mut block_rects: Vec<VisibleBlockRect> = Vec::with_capacity(visible_seed.len() + 4);
        let mut caret_visible = false;
        let mut block_idx = visible_start;
        let mut trans_tracker = transclusion::TransclusionSpanTracker::default();

        self.current_numbered_ordinal = None;
        while block_idx < total_blocks
            && (block_idx < visible_seed.end
                || running_y < f64::from(self.params.viewport_height + extra_bot) + 80.0)
        {
            let rest_y_f32 = running_y as f32;
            let block_y_f32 = rest_y_f32 + parting.map_or(0.0, |p| p.y_offset_for(block_idx));
            trans_tracker.before_block(self, doc, (block_idx, block_y_f32, active_pos.block));
            if let Some(pair) = folio_typo::dual_dialogue_pair_at(doc, block_idx)
                && block_idx == pair.left_range.start
            {
                self.current_numbered_ordinal = None;
                let args = screenplay::DualDialoguePassArgs {
                    doc,
                    pair: &pair,
                    active_pos,
                    pair_top_y: block_y_f32,
                    dragging_multi,
                };
                let out = screenplay::render_dual_dialogue_pair(
                    self,
                    &args,
                    &mut block_rects,
                    &mut measured_heights,
                );
                trans_tracker.after_block(block_y_f32, out.pair_height);
                if out.caret_visible {
                    caret_visible = true;
                }
                let covered_by_script_map = script_breaks.as_deref().is_some_and(|map| {
                    screenplay::emit_screenplay_anchors_in_range(
                        self,
                        map,
                        pair.left_range.start..pair.right_range.end,
                        screenplay::AnchorBlockSpan {
                            block_y: block_y_f32,
                            top_gap_px: out.top_gap_px,
                            block_height: out.pair_height,
                        },
                    );
                    map.contains_block_in_run(block_idx)
                });
                if let Some(ref mut tracker) = page_tracker {
                    tracker.advance_and_emit(
                        self,
                        screenplay::PageBreakStep {
                            block_y: block_y_f32,
                            top_gap_px: out.top_gap_px,
                            rendered_height: f64::from(out.pair_height),
                            non_omitted_height: out.non_omitted_height,
                            emit: !covered_by_script_map,
                        },
                    );
                }
                running_y += f64::from(out.pair_height);
                block_idx = out.next_block_idx;
                continue;
            }

            let (measured_height, top_gap_px, is_omitted, block_caret_visible) = self
                .render_single_visible_block(
                    doc,
                    (block_idx, block_y_f32, rest_y_f32, active_pos, dragging_multi),
                    &mut block_rects,
                    &mut measured_heights,
                );
            trans_tracker.after_block(block_y_f32, measured_height);
            if block_caret_visible {
                caret_visible = true;
            }
            let covered_by_script_map = script_breaks.as_deref().is_some_and(|map| {
                screenplay::emit_screenplay_anchors_in_range(
                    self,
                    map,
                    block_idx..block_idx + 1,
                    screenplay::AnchorBlockSpan {
                        block_y: block_y_f32,
                        top_gap_px,
                        block_height: measured_height,
                    },
                );
                map.contains_block_in_run(block_idx)
            });
            if let Some(ref mut tracker) = page_tracker {
                let non_omitted = if is_omitted {
                    0.0
                } else {
                    f64::from(measured_height)
                };
                tracker.advance_and_emit(
                    self,
                    screenplay::PageBreakStep {
                        block_y: block_y_f32,
                        top_gap_px,
                        rendered_height: f64::from(measured_height),
                        non_omitted_height: non_omitted,
                        emit: !covered_by_script_map,
                    },
                );
            }
            running_y += f64::from(measured_height);
            block_idx += 1;
        }
        trans_tracker.finish(self);

        (
            visible_start..block_idx,
            block_rects,
            measured_heights,
            caret_visible,
        )
    }

    fn render_single_visible_block(
        &mut self,
        doc: &DocumentSnapshot,
        pos_state: (usize, f32, f32, DocPos, bool),
        block_rects: &mut Vec<VisibleBlockRect>,
        measured_heights: &mut Vec<MeasuredHeightEntry>,
    ) -> (f32, f32, bool, bool) {
        let (block_idx, block_y_f32, rest_y_f32, active_pos, dragging_multi) = pos_state;
        let block_arc = doc.block(block_idx).clone();
        let data = &block_arc.data;
        let is_active = block_idx == active_pos.block;
        let is_selected = self.params.selected_blocks.contains(&block_idx);
        let is_dragged =
            self.params.dragging_block == Some(block_idx) || (dragging_multi && is_selected);
        let drag_collapse = self
            .params
            .motion
            .block_parting
            .map_or(0.0, |p| p.drag_source_collapse);
        let record_y = if drag_collapse > 0.005 { rest_y_f32 } else { block_y_f32 };
        if is_dragged && drag_collapse >= 0.95 {
            let h = block_arc.height().max(16.0);
            block_rects.push(VisibleBlockRect {
                block_idx,
                block_type: data.block_type(),
                x: self.margin_x,
                y: record_y,
                width: self.frame_typo.measure_px,
                height: h,
                content_indent_x: 0.0,
                content_top_pad_y: 0.0,
                grip_y: block_grip_y(data, &self.frame_typo, record_y),
            });
            return (h, 0.0, block_arc.omitted, false);
        }
        let mut block_flags = doc.block_flags(block_arc.id);
        if block_arc.omitted {
            block_flags = block_flags.with(BlockFlags::OMITTED);
        }
        let is_omitted = block_flags.contains(BlockFlags::OMITTED);
        let is_dimmed =
            self.compute_block_dimmed(doc, block_idx, is_active, is_dragged || is_omitted);

        let whole_flash = motion_effects::active_whole_block_flash(
            &self.params.motion.range_flashes,
            block_idx,
        );
        let selected_bg_slot =
            self.push_block_bg_placeholder(is_selected, whole_flash, block_y_f32);
        let (indent_x, top_inner_y) = match data {
            BlockData::Script { kind, .. } => {
                screenplay::script_block_insets(&self.frame_typo, *kind)
            }
            _ => block_content_insets(data, is_active),
        };

        let caret_visible = is_active
            && !matches!(
                data,
                BlockData::Image { .. }
                    | BlockData::Video { .. }
                    | BlockData::Transclusion { .. }
                    | BlockData::DocumentMetadata(_)
                    | BlockData::BibliographyEntry { .. }
            );

        let state = BlockPassState {
            block_idx,
            block_id: block_arc.id,
            block_y: block_y_f32,
            indent_x,
            cursor_in_block: is_active.then_some(active_pos.offset),
            is_active,
            is_dimmed,
            is_selected,
        };
        let is_materialized_transclusion = block_arc.transclusion_id.is_some()
            && !matches!(data, BlockData::Transclusion { .. });
        let saved_palette = self.palette;
        let saved_in_transclusion = self.in_transclusion;
        if is_materialized_transclusion {
            self.palette = saved_palette.transcluded_palette();
            self.in_transclusion = true;
        }
        let quad_start_for_drag = self.sink.quads.len();
        let measured_height = self.render_block_by_type(doc, &block_arc, &state);
        if is_dragged && drag_collapse > 0.05 {
            let keep_alpha = (1.0 - drag_collapse).clamp(0.0, 1.0);
            for q in &mut self.sink.quads[quad_start_for_drag..] {
                q.fg_color[3] *= keep_alpha;
            }
        }
        self.palette = saved_palette;
        self.in_transclusion = saved_in_transclusion;
        self.finalize_selected_bg(selected_bg_slot, block_y_f32, measured_height);
        if !block_flags.is_empty() {
            let flag_col = self.palette.primary_flag_accent(block_flags);
            let (bar_y, bar_h) = if let BlockData::Script { kind, .. } = data {
                let (_, metrics) = folio_typo::script_block_typography(&self.frame_typo, *kind);
                let y = block_y_f32 + metrics.top_spacing_px + 1.0;
                let h = (measured_height - metrics.top_spacing_px - metrics.bottom_spacing_px - 2.0)
                    .max(14.0);
                (y, h)
            } else {
                (block_y_f32 + 2.0, (measured_height - 10.0).max(14.0))
            };
            self.sink.push_rect(
                Rect {
                    x: (self.margin_x - 10.0).max(4.0),
                    y: bar_y,
                    width: 3.0,
                    height: bar_h,
                },
                flag_col,
                self.scale,
            );
        }

        block_rects.push(VisibleBlockRect {
            block_idx,
            block_type: data.block_type(),
            x: self.margin_x,
            y: record_y,
            width: self.frame_typo.measure_px,
            height: measured_height,
            content_indent_x: indent_x,
            content_top_pad_y: top_inner_y,
            grip_y: block_grip_y(data, &self.frame_typo, record_y),
        });

        if measured_height.is_finite()
            && measured_height >= 0.0
            && (!block_arc.height_state.is_measured()
                || (block_arc.height() - measured_height).abs() >= 0.01)
        {
            measured_heights.push(MeasuredHeightEntry {
                block_idx,
                generation: block_arc.generation,
                height_px: measured_height,
            });
        }
        let top_gap_px = if matches!(data, BlockData::Script { .. }) {
            top_inner_y
        } else {
            0.0
        };
        (measured_height, top_gap_px, is_omitted, caret_visible)
    }

    pub(super) fn compute_block_dimmed(
        &self,
        doc: &DocumentSnapshot,
        block_idx: usize,
        is_active: bool,
        force_dim: bool,
    ) -> bool {
        if force_dim {
            return true;
        }
        match &self.params.focus_filter {
            FocusFilter::None => self.params.focus_dimming != FocusDimmingMode::Off && !is_active,
            FocusFilter::Entity { .. } => self
                .entity_focus_matcher
                .as_ref()
                .is_none_or(|m| !m.matches_block(doc, block_idx)),
            filter => !screenplay::block_matches_focus_filter(doc, block_idx, filter),
        }
    }

    pub(super) fn push_selected_bg_rect(
        &mut self,
        is_selected: bool,
        x: f32,
        y: f32,
        width: f32,
    ) -> Option<usize> {
        if !is_selected {
            return None;
        }
        let slot = self.sink.quads.len();
        self.sink.push_rect(
            Rect {
                x: x - 8.0,
                y: y - 3.0,
                width: width + 16.0,
                height: 0.0,
            },
            self.palette.selection,
            self.scale,
        );
        Some(slot)
    }

    pub(super) fn finalize_selected_bg_rect(&mut self, slot: Option<usize>, rect: Rect) {
        let Some(slot) = slot else {
            return;
        };
        let bg_h = (rect.height - 4.0).max(24.0);
        self.sink.quads[slot].pos_size = [
            ((rect.x - 8.0) * self.scale).round(),
            ((rect.y - 3.0) * self.scale).round(),
            ((rect.width + 16.0) * self.scale).round().max(1.0),
            (bg_h * self.scale).round().max(1.0),
        ];
    }

    fn push_block_bg_placeholder(
        &mut self,
        is_selected: bool,
        whole_flash: Option<CanvasRangeFlash>,
        block_y: f32,
    ) -> Option<usize> {
        let color = if let Some(wf) = whole_flash {
            motion_effects::resolve_flash_bg(
                self.palette.paper,
                is_selected,
                wf.kind,
                wf.progress,
                &self.palette,
            )
        } else if is_selected {
            self.palette.selection
        } else {
            return None;
        };
        let slot = self.sink.quads.len();
        self.sink.push_rect(
            Rect {
                x: self.margin_x - 8.0,
                y: block_y - 3.0,
                width: self.frame_typo.measure_px + 16.0,
                height: 0.0,
            },
            color,
            self.scale,
        );
        Some(slot)
    }

    fn finalize_selected_bg(&mut self, slot: Option<usize>, block_y: f32, measured_height: f32) {
        self.finalize_selected_bg_rect(
            slot,
            Rect {
                x: self.margin_x,
                y: block_y,
                width: self.frame_typo.measure_px,
                height: measured_height,
            },
        );
    }

    pub(super) fn render_block_by_type(
        &mut self,
        doc: &DocumentSnapshot,
        block: &folio_core::Block,
        state: &BlockPassState,
    ) -> f32 {
        if !matches!(block.data, BlockData::NumberedItem { .. }) {
            self.current_numbered_ordinal = None;
        }
        match &block.data {
            BlockData::Divider => self.render_divider_block(state),
            BlockData::DocumentMetadata(meta) => {
                let card_h = if self.params.metadata_card_height_px > 0.0 {
                    self.params.metadata_card_height_px
                } else {
                    let sections = resolve_metadata_card_sections(
                        meta,
                        doc.script_block_count() > 0,
                        false,
                    );
                    document_metadata_card_height_px(sections)
                };
                self.metadata_rect = Some(VisibleMetadataRect {
                    block_idx: state.block_idx,
                    block_id: block.id,
                    x: self.margin_x,
                    y: state.block_y,
                    width: self.frame_typo.measure_px,
                    height: card_h,
                });
                card_h + 10.0
            }
            BlockData::Latex { tex } => {
                let tex_str = tex.to_string();
                self.render_latex_block(&block.data, &tex_str, state)
            }
            BlockData::Code { language, .. } => {
                self.render_code_block(&block.data, language, state)
            }
            BlockData::Table { headers, rows, .. } => {
                self.render_table_block(&block.data, headers, rows, state)
            }
            BlockData::Image { alt, path, .. } => {
                self.render_media_variant(MediaBlockKind::Image, alt, path, state)
            }
            BlockData::Video { caption, path, .. } => {
                self.render_media_variant(MediaBlockKind::Video, caption, path, state)
            }
            BlockData::Transclusion { target } => {
                transclusion::render_transclusion_block(self, doc, block.id, target, state)
            }
            BlockData::Quote { .. } => self.render_quote_block(block, state),
            BlockData::Callout { kind, .. } => self.render_callout_block(block, *kind, state),
            BlockData::BulletItem { .. } => self.render_bullet_block(block, state),
            BlockData::NumberedItem { .. } => self.render_numbered_block(doc, block, state),
            BlockData::BibliographyEntry { .. } => self.render_bibliography_block(block, state),
            BlockData::Script { kind, .. } => {
                screenplay::render_script_block(self, block, *kind, state)
            }
            BlockData::Text { .. } | BlockData::Heading { .. } => {
                let typo = folio_typo::effective_block_typography(&block.data, &self.frame_typo)
                    .unwrap_or_else(|| self.frame_typo.clone());
                self.render_standard_prose(
                    block,
                    state,
                    ProsePlacement {
                        origin: (self.margin_x, state.block_y),
                        cursor_in_block: state.cursor_in_block,
                        bg_override: None,
                        right_align_width: None,
                    },
                    &typo,
                )
            }
        }
    }

    fn render_divider_block(&mut self, state: &BlockPassState) -> f32 {
        let h = 28.0_f32;
        let measure = self.frame_typo.measure_px;
        let rule_color = if state.is_active {
            self.palette.accent
        } else {
            self.palette.border
        };
        self.sink.push_rect(
            Rect {
                x: self.margin_x + measure * 0.12,
                y: state.block_y + h * 0.45,
                width: measure * 0.76,
                height: if state.is_active { 2.0 } else { 1.5 },
            },
            rule_color,
            self.scale,
        );
        if state.is_active {
            self.caret_viewport_rect = Rect {
                x: self.margin_x,
                y: state.block_y + 4.0,
                width: 2.0,
                height: 20.0,
            };
        }
        h
    }

    fn render_latex_block(
        &mut self,
        data: &BlockData,
        tex_str: &str,
        state: &BlockPassState,
    ) -> f32 {
        if !state.is_active {
            return render_latex_display(self, tex_str, state.block_y, state.is_dimmed);
        }
        let code_typo = mono_framed_typography(&self.frame_typo, 0.88);
        let box_h = render_framed_editable_block(
            self,
            &FramedBlockSpec {
                data,
                badge: "LaTeX",
                block_idx: state.block_idx,
                cursor_in_block: state.cursor_in_block,
                origin_y: state.block_y,
                is_dimmed: state.is_dimmed,
                code_typo: &code_typo,
            },
        );
        let preview_h = if !tex_str.trim().is_empty() {
            render_latex_display(self, tex_str, state.block_y + box_h, false)
        } else {
            0.0
        };
        box_h + preview_h
    }

    fn render_code_block(
        &mut self,
        data: &BlockData,
        language: &str,
        state: &BlockPassState,
    ) -> f32 {
        let code_typo = mono_framed_typography(&self.frame_typo, 0.86);
        let badge = if language.trim().is_empty() {
            "code"
        } else {
            language.trim()
        };
        render_framed_editable_block(
            self,
            &FramedBlockSpec {
                data,
                badge,
                block_idx: state.block_idx,
                cursor_in_block: state.cursor_in_block,
                origin_y: state.block_y,
                is_dimmed: state.is_dimmed,
                code_typo: &code_typo,
            },
        )
    }

    fn render_table_block(
        &mut self,
        data: &BlockData,
        headers: &[String],
        rows: &[Vec<String>],
        state: &BlockPassState,
    ) -> f32 {
        if !state.is_active {
            return render_gfm_table(
                self,
                headers,
                rows,
                (state.block_idx, state.block_y, state.is_dimmed),
            );
        }
        let code_typo = mono_framed_typography(&self.frame_typo, 0.84);
        render_framed_editable_block(
            self,
            &FramedBlockSpec {
                data,
                badge: "Table",
                block_idx: state.block_idx,
                cursor_in_block: state.cursor_in_block,
                origin_y: state.block_y,
                is_dimmed: state.is_dimmed,
                code_typo: &code_typo,
            },
        )
    }

    fn render_media_variant(
        &mut self,
        kind: MediaBlockKind,
        alt: &str,
        path: &str,
        state: &BlockPassState,
    ) -> f32 {
        if state.is_active {
            self.caret_viewport_rect = Rect {
                x: self.margin_x,
                y: state.block_y,
                width: 2.0,
                height: 24.0,
            };
        }
        render_media_block(
            self,
            &MediaBlockSpec {
                kind,
                block_idx: state.block_idx,
                block_id: state.block_id,
                alt,
                path,
                block_y: state.block_y,
                is_active: state.is_active,
                is_dimmed: state.is_dimmed,
                is_selected: state.is_selected,
            },
        )
    }

    fn render_quote_block(&mut self, block: &folio_core::Block, state: &BlockPassState) -> f32 {
        let q_typo = effective_block_typography(&block.data, &self.frame_typo)
            .expect("Quote must have prose typography");
        self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (self.margin_x + state.indent_x, state.block_y),
                cursor_in_block: state.cursor_in_block,
                bg_override: None,
                right_align_width: None,
            },
            &q_typo,
        )
    }

    fn render_callout_block(
        &mut self,
        block: &folio_core::Block,
        kind: CalloutKind,
        state: &BlockPassState,
    ) -> f32 {
        let c_typo = effective_block_typography(&block.data, &self.frame_typo)
            .expect("Callout must have prose typography");
        let colors = self.palette.callout_colors(kind);
        let measure = self.frame_typo.measure_px;

        // Reserve the background fill quad first so glyphs and highlights paint on top of it,
        // then patch its exact measured height after laying out the body prose.
        let bg_slot = self.sink.quads.len();
        self.sink.push_rect(
            Rect {
                x: self.margin_x,
                y: state.block_y,
                width: measure,
                height: 0.0,
            },
            colors.surface_tint,
            self.scale,
        );

        // Header row: crisp zeno vector icon + bold semantic label (`Note`, `Tip`, ...).
        let (icon_id, stroke_w, cmds) = icons_vec::callout_icon_spec(kind);
        let header_fg = if state.is_dimmed {
            self.palette.dimmed_ink
        } else {
            colors.accent
        };
        let header_style = GlyphDrawStyle::new(
            header_fg,
            colors.surface_tint,
            self.scale,
            self.params.raster_mode,
        );
        self.sink.emit_vector_icon(
            VectorIconDraw {
                icon_id,
                size_logical: 14.0,
                stroke_width_24: stroke_w,
                commands: &cmds,
            },
            (self.margin_x + CALLOUT_PAD_X_PX, state.block_y + 11.0),
            header_style,
            self.atlas,
        );

        let mut hdr_typo = c_typo.clone();
        hdr_typo.font_size_px = 12.5;
        hdr_typo.alignment = AlignmentMode::RaggedRight;
        hdr_typo.enable_hyphenation = false;
        let label_data = BlockData::text(format!("**{}**", kind.label()));
        let label_proj = folio_core::project_block_data(&label_data, None, |_| None);
        let label_laid = self
            .layout_engine
            .layout_projection_cached(&label_proj, &hdr_typo);
        if let Some(first_line) = label_laid.lines.first() {
            for g in &first_line.glyphs {
                self.sink.emit_positioned_glyph(
                    g,
                    (
                        self.margin_x + CALLOUT_PAD_X_PX + 20.0,
                        state.block_y + 9.0,
                    ),
                    header_style,
                    self.atlas,
                );
            }
        }

        let prose_total_h = self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (
                    self.margin_x + CALLOUT_PAD_X_PX,
                    state.block_y + CALLOUT_HEADER_H_PX,
                ),
                cursor_in_block: state.cursor_in_block,
                bg_override: Some(colors.surface_tint),
                right_align_width: None,
            },
            &c_typo,
        );
        let para_gap = c_typo.font_size_px * 0.78;
        let body_h = (prose_total_h - para_gap).max(c_typo.font_size_px * 1.45);
        let box_h = CALLOUT_HEADER_H_PX + body_h + CALLOUT_BOTTOM_PAD_PX;

        self.sink.quads[bg_slot].pos_size = [
            self.margin_x * self.scale,
            state.block_y * self.scale,
            (measure * self.scale).max(1.0),
            (box_h * self.scale).max(1.0),
        ];

        let border_col = if state.is_active {
            colors.accent
        } else {
            colors.border
        };
        self.sink.push_frame_border(
            Rect {
                x: self.margin_x,
                y: state.block_y,
                width: measure,
                height: box_h,
            },
            border_col,
            self.scale,
        );
        box_h + CALLOUT_BLOCK_GAP_PX
    }

    fn render_bullet_block(&mut self, block: &folio_core::Block, state: &BlockPassState) -> f32 {
        let list_typo = effective_block_typography(&block.data, &self.frame_typo)
            .expect("BulletItem must have prose typography");
        let dot_y = state.block_y + (list_typo.font_size_px * list_typo.line_height_mult) * 0.44;
        let dot_color = if state.is_dimmed {
            self.palette.dimmed_ink
        } else {
            self.palette.muted_ink
        };
        self.sink.push_rect(
            Rect {
                x: self.margin_x + 7.0,
                y: dot_y,
                width: 4.5,
                height: 4.5,
            },
            dot_color,
            self.scale,
        );
        self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (self.margin_x + state.indent_x, state.block_y),
                cursor_in_block: state.cursor_in_block,
                bg_override: None,
                right_align_width: None,
            },
            &list_typo,
        )
    }

    fn render_numbered_block(
        &mut self,
        doc: &DocumentSnapshot,
        block: &folio_core::Block,
        state: &BlockPassState,
    ) -> f32 {
        let ord = match self.current_numbered_ordinal {
            Some(prev) => prev + 1,
            None => doc.numbered_ordinal(state.block_idx),
        };
        self.current_numbered_ordinal = Some(ord);
        let marker = format!("{ord}.");
        let mut marker_typo = self.frame_typo.clone();
        marker_typo.measure_px = state.indent_x;
        marker_typo.alignment = AlignmentMode::RaggedRight;
        marker_typo.enable_hyphenation = false;
        let marker_laid = self.layout_engine.layout_plain_cached(&marker, &marker_typo);
        let marker_fg = if state.is_dimmed {
            self.palette.dimmed_ink
        } else {
            self.palette.muted_ink
        };
        let marker_bg = if state.is_selected {
            self.palette.selection
        } else {
            self.palette.paper
        };
        let draw_style =
            GlyphDrawStyle::new(marker_fg, marker_bg, self.scale, self.params.raster_mode);
        if let Some(first_line) = marker_laid.lines.first() {
            for g in &first_line.glyphs {
                self.sink.emit_positioned_glyph(
                    g,
                    (self.margin_x + 2.0, state.block_y),
                    draw_style,
                    self.atlas,
                );
            }
        }

        let list_typo = effective_block_typography(&block.data, &self.frame_typo)
            .expect("NumberedItem must have prose typography");
        self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (self.margin_x + state.indent_x, state.block_y),
                cursor_in_block: state.cursor_in_block,
                bg_override: None,
                right_align_width: None,
            },
            &list_typo,
        )
    }

    fn render_bibliography_block(
        &mut self,
        block: &folio_core::Block,
        state: &BlockPassState,
    ) -> f32 {
        let bib_typo = effective_block_typography(&block.data, &self.frame_typo)
            .expect("BibliographyEntry must have prose typography");
        let h = self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (self.margin_x, state.block_y),
                cursor_in_block: None,
                bg_override: None,
                right_align_width: None,
            },
            &bib_typo,
        );
        if state.is_active {
            self.caret_viewport_rect = Rect {
                x: self.margin_x,
                y: state.block_y,
                width: 2.0,
                height: (h - 10.0).max(18.0),
            };
            self.sink.push_rect(
                Rect {
                    x: self.margin_x - 8.0,
                    y: state.block_y + 2.0,
                    width: 2.0,
                    height: (h - 10.0).max(18.0),
                },
                self.palette.accent,
                self.scale,
            );
        }
        h
    }

    pub(super) fn render_standard_prose(
        &mut self,
        block: &folio_core::Block,
        state: &BlockPassState,
        placement: ProsePlacement,
        typo: &TypographyConfig,
    ) -> f32 {
        let has_citations = if self.params.labels_epoch == 0 {
            false
        } else if let Some((doc_id, cache)) = self.citation_cache {
            cache.block_has_citations(block.generation, doc_id, self.doc_version, || {
                block.data.contains_citation_start()
            })
        } else {
            block.data.contains_citation_start()
        };
        let effective_labels_epoch = if has_citations {
            prose::block_citation_cache_epoch(self.params.labels_epoch, self.citation_output.as_deref(), state.block_idx)
        } else {
            0
        };
        render_prose_block(
            self,
            &ProseBlockSpec {
                data: &block.data,
                generation: block.generation,
                effective_labels_epoch,
                block_idx: state.block_idx,
                lineage: (self.params.transclusion.doc_id, block.id),
                cursor_in_block: placement.cursor_in_block,
                origin: placement.origin,
                is_dimmed: state.is_dimmed,
                is_selected: state.is_selected,
                bg_override: placement.bg_override,
                right_align_width: placement.right_align_width,
                typo,
            },
        )
    }

    fn emit_landing_pulse(&mut self, block_rects: &[VisibleBlockRect]) {
        let Some((target_block, alpha)) = self.params.motion.landing_pulse else {
            return;
        };
        if alpha <= 0.005 {
            return;
        }
        let Some(br) = block_rects.iter().find(|r| r.block_idx == target_block) else {
            return;
        };
        let mut color = self.palette.accent;
        color[3] = (color[3] * alpha).clamp(0.0, 1.0);
        self.sink.push_rect(
            Rect {
                x: (self.margin_x - 14.0).max(4.0),
                y: br.y + 3.0,
                width: 2.5,
                height: (br.height - 6.0).max(16.0),
            },
            color,
            self.scale,
        );
    }
}
