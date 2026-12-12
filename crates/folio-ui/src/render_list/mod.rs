//! Document viewport frame builder translating visible typed `Block`s into GPU quad batches
//! (glyphs, syntax accents, inline code pills, selection/search highlights, code/LaTeX/image
//! frames, GFM tables, auto-numbered lists, drop indicator, and live caret geometry).

mod blocks;
mod decorations;
mod icons_vec;
mod prose;

use crate::theme::{PaperTheme, ThemePalette};
use bytemuck::{Pod, Zeroable};
use folio_core::{
    BlockData, BlockType, CalloutKind, CitationToken, DocPos, DocumentBuffer, DocumentSnapshot,
    EditorSession, MeasuredHeightEntry, SearchMatchSpan,
};
use folio_spell::{ActiveWordGhost, SharedSpellCache};
use folio_typo::{
    AlignmentMode, ArticleFont, BULLET_INDENT_PX, CALLOUT_BLOCK_GAP_PX, CALLOUT_BOTTOM_PAD_PX,
    CALLOUT_HEADER_H_PX, CALLOUT_PAD_X_PX, GlyphAtlas, MathLayoutEngine, NUMBERED_INDENT_PX,
    ParagraphLayoutEngine, QUOTE_INDENT_PX, RasterMode, Rect, SharedBlockCache, TypographyConfig,
    clamped_frame_typography, effective_block_typography,
};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use self::blocks::{
    FramedBlockSpec, MediaBlockKind, MediaBlockSpec, render_framed_editable_block,
    render_gfm_table, render_latex_display, render_media_block,
};
use self::decorations::{GlyphDrawStyle, QuadSink, VectorIconDraw};
use self::prose::{ProseBlockSpec, render_prose_block};

/// GPU instance vertex payload shared by solid rectangles (`kind = 0`), grayscale glyphs
/// (`kind = 1`), RGB LCD subpixel glyphs (`kind = 2`), and analytical wavy underlines (`kind = 3`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuQuad {
    /// Destination rect in physical pixels `[x, y, w, h]`.
    pub pos_size: [f32; 4],
    /// Normalized atlas UV rect `[u0, v0, u1, v1]` (or local physical bounds `[0, 0, w, h]` for `kind = 3`).
    pub uv_rect: [f32; 4],
    /// Foreground sRGB `[r, g, b, a]`.
    pub fg_color: [f32; 4],
    /// Background sRGB `[r, g, b, a]` directly beneath this glyph (or wave params for `kind = 3`).
    pub bg_color: [f32; 4],
    /// `0 = solid rect`, `1 = grayscale glyph`, `2 = RGB LCD subpixel glyph`, `3 = wavy underline`.
    pub kind: u32,
    pub _pad: [u32; 3],
}

/// Focus dimming mode controlling which portion of the document stays full-contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum FocusDimmingMode {
    #[default]
    Off,
    Paragraph,
    Sentence,
}

impl FocusDimmingMode {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Off => "Focus: Off",
            Self::Paragraph => "Focus: Paragraph",
            Self::Sentence => "Focus: Sentence",
        }
    }
}

/// Viewport geometry for one visible block, used by hover chrome (left drag gripper,
/// bottom `+` inserter) and accurate mouse hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleBlockRect {
    pub block_idx: usize,
    pub block_type: BlockType,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Horizontal offset inside `[x, x + width]` where this block's editable text begins.
    pub content_indent_x: f32,
    /// Vertical offset inside `[y, y + height]` where this block's editable text begins.
    pub content_top_pad_y: f32,
    /// Viewport Y coordinate aligned with the visual top of the block's first line (for the gripper).
    pub grip_y: f32,
}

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

/// Viewport geometry for one visible image block rendered by Iced's native image widget layer.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleImageRect {
    pub block_idx: usize,
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Viewport geometry for one visible playable video block rendered by Iced's video overlay layer.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleVideoRect {
    pub block_idx: usize,
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Viewport geometry for the singleton visible Document Metadata interactive form block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleMetadataRect {
    pub block_idx: usize,
    pub block_id: u64,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Viewport geometry for one rendered inline citation span, used by Wikipedia-style hover cards.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleCitationRect {
    pub block_idx: usize,
    pub keys: Vec<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Viewport geometry for one unfocused inline link span (Markdown link or autolink), used for
/// pointer hover previews and direct single-click navigation.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleLinkRect {
    pub block_idx: usize,
    pub raw_range: Range<usize>,
    pub target: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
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

/// One active regex/literal Search match highlighted inside the document canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHighlightSpan {
    pub block_idx: usize,
    pub raw_range: Range<usize>,
    pub is_focused: bool,
}

/// Active Search panel highlight overlay for one document, read lock-free during `draw()`.
/// Shares the compact `Arc<Vec<SearchMatchSpan>>` from `SharedSearchCache` in O(1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchHighlightOverlay {
    pub doc_id: u64,
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub focused_idx: Option<usize>,
}

impl SearchHighlightOverlay {
    /// Builds an overlay from explicit `SearchHighlightSpan` test fixtures.
    pub fn from_spans(doc_id: u64, spans: Vec<SearchHighlightSpan>) -> Self {
        let focused_idx = spans.iter().position(|s| s.is_focused);
        let matches = spans
            .into_iter()
            .filter_map(|s| {
                Some(SearchMatchSpan {
                    block_idx: u32::try_from(s.block_idx).ok()?,
                    start: u32::try_from(s.raw_range.start).ok()?,
                    end: u32::try_from(s.raw_range.end).ok()?,
                })
            })
            .collect();
        Self {
            doc_id,
            matches: Arc::new(matches),
            focused_idx,
        }
    }

    pub fn len(&self) -> usize {
        self.matches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// Returns `(slice, first_match_index)` for `block_idx` in O(log M) with zero allocation.
    pub fn spans_for_block(&self, block_idx: usize) -> (&[SearchMatchSpan], usize) {
        let start = self
            .matches
            .partition_point(|s| (s.block_idx as usize) < block_idx);
        let mut end = start;
        while end < self.matches.len() && (self.matches[end].block_idx as usize) == block_idx {
            end += 1;
        }
        (&self.matches[start..end], start)
    }
}

/// Spellcheck rendering inputs passed into `build_document_frame`.
#[derive(Clone, Default)]
pub struct SpellFrameParams {
    pub cache: Option<Arc<SharedSpellCache>>,
    pub dict_epoch: u64,
    pub enabled: bool,
    /// Currently targeted misspelled word `(block_idx, raw_byte_range)` from Next/Prev or minimap click.
    pub focused_issue: Option<(usize, Range<usize>)>,
    /// Active inline ghost completion or autocorrection preview at the caret.
    pub active_ghost: Option<ActiveWordGhost>,
}

impl std::fmt::Debug for SpellFrameParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpellFrameParams")
            .field("has_cache", &self.cache.is_some())
            .field("dict_epoch", &self.dict_epoch)
            .field("enabled", &self.enabled)
            .field("focused_issue", &self.focused_issue)
            .field("active_ghost", &self.active_ghost)
            .finish()
    }
}

/// Fixed height in logical pixels pre-allocated at the top of every leaf pane for the
/// unfocused split-pane mini tab bar so focus transitions never shift document content.
pub const PANE_HEADER_SLOT_HEIGHT_PX: f32 = 28.0;

/// Internal top padding inside the document canvas above block 0, in logical pixels.
/// Together with `PANE_HEADER_SLOT_HEIGHT_PX` (28 px), the first line of prose sits at
/// 48 px below the window titlebar seam in both focused and unfocused panes.
pub const DOCUMENT_TOP_PADDING_PX: f32 = 20.0;

/// Background surface tone for a rendered document pane.
///
/// Active panes (and single-pane workspaces) render on pure `Paper`. Unfocused split panes
/// render on `Recessed` so subpixel LCD glyph blending matches the quieter matte wash with
/// zero edge halos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PaneSurface {
    #[default]
    Paper,
    Recessed,
}

/// Parameters controlling how one document viewport frame is rendered.
#[derive(Debug, Clone)]
pub struct DocumentFrameParams {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub scroll_y: f64,
    pub scale_factor: f32,
    pub theme: PaperTheme,
    pub surface: PaneSurface,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    pub ime_preedit: Option<String>,
    pub show_caret: bool,
    /// Optional viewport Y coordinate for a horizontal blue drop line during gripper block drag.
    pub drop_indicator_y: Option<f32>,
    /// Index of the block currently being dragged via the left gripper (dimmed slightly in place).
    pub dragging_block: Option<usize>,
    /// Whole blocks selected via Shift-clicking left drag handles or cross-block drag promotion.
    pub selected_blocks: BTreeSet<usize>,
    /// Natural `(width, height)` pixel dimensions for loaded image paths so Image blocks lay out
    /// at exact aspect ratio without raw-text fallback.
    pub image_dimensions: HashMap<String, (u32, u32)>,
    /// Monotonic epoch incremented whenever resolved inline citation labels change, letting the
    /// generation-keyed block render cache skip re-projection on unchanged scroll frames.
    pub labels_epoch: u64,
    /// Optional off-thread spellcheck cache, focused error highlight, and inline word ghost.
    pub spell: SpellFrameParams,
    /// Optional Search & Replace match highlight spans for the rendered document.
    pub search_highlights: Option<Arc<SearchHighlightOverlay>>,
}

/// Output of `build_document_frame`, ready to submit to `wgpu` and inspect in tests.
#[derive(Debug, Clone)]
pub struct PreparedDocumentFrame {
    pub quads: Vec<GpuQuad>,
    pub visible_blocks: Range<usize>,
    pub block_rects: Vec<VisibleBlockRect>,
    pub image_rects: Vec<VisibleImageRect>,
    pub video_rects: Vec<VisibleVideoRect>,
    pub metadata_rect: Option<VisibleMetadataRect>,
    pub citation_rects: Vec<VisibleCitationRect>,
    pub link_rects: Vec<VisibleLinkRect>,
    pub selection_viewport_rect: Option<Rect>,
    pub caret_viewport_rect: Rect,
    pub target_scroll_y: f64,
    pub glyph_count: usize,
    pub rect_count: usize,
    pub measured_heights: Vec<MeasuredHeightEntry>,
}

/// Style identity determining whether a `Full` entry's block-local GPU quads stay valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockQuadStyleKey {
    pub theme: PaperTheme,
    pub surface: PaneSurface,
    pub scale_bits: u32,
    pub raster_mode: RasterMode,
    pub atlas_epoch: u64,
    pub is_dimmed_block: bool,
    pub is_selected_block: bool,
    /// Bit pattern of the fractional physical-pixel X phase `(origin_x * scale).rem_euclid(1.0)`
    /// so cached 1/4-pixel subpixel glyph rasterization stays exact across vertical scrolling.
    pub origin_x_frac_bits: u32,
    pub has_math_engine: bool,
    /// Fingerprint of this block's cached `SpellSpan` ranges (`0` when clean or spellcheck disabled).
    pub spell_state_hash: u64,
}

/// Block-local inline citation bounding box in logical pixels relative to `(origin_x, origin_y)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalCitationRect {
    pub keys: Vec<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Block-local inline link bounding box in logical pixels relative to `(origin_x, origin_y)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalLinkRect {
    pub raw_range: Range<usize>,
    pub target: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Cached `Full` stage payload for one inactive prose block: block-local GPU quads (emitted at
/// `(origin_x_frac / scale, 0.0)`), local inline citation rects, and local inline link rects.
#[derive(Debug, Clone)]
pub struct CachedBlockQuads {
    pub quads: Vec<GpuQuad>,
    pub glyph_count: usize,
    pub rect_count: usize,
    pub citation_rects: Vec<LocalCitationRect>,
    pub link_rects: Vec<LocalLinkRect>,
}

/// Application-wide three-state progressive block cache shared between `HeightConvergenceWorker`
/// (`NotCached -> Shaped`) and `build_document_frame` (`NotCached | Shaped -> Full`).
pub type UiBlockCache = SharedBlockCache<BlockQuadStyleKey, CachedBlockQuads>;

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
    metadata_rect: Option<VisibleMetadataRect>,
    citation_rects: Vec<VisibleCitationRect>,
    link_rects: Vec<VisibleLinkRect>,
    selection_viewport_rect: Option<Rect>,
    caret_viewport_rect: Rect,
}

pub(super) struct BlockDisplayHighlights {
    pub sel: Option<Range<usize>>,
    pub isearch: Option<Range<usize>>,
    pub panel_search: Vec<(Range<usize>, bool)>,
}

impl<F> FrameContext<'_, F> {
    pub(super) fn record_selection_rect(&mut self, rect: Rect) {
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

    pub(super) fn has_panel_search_spans(&self, block_idx: usize) -> bool {
        self.params
            .search_highlights
            .as_deref()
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
            .params
            .search_highlights
            .as_deref()
            .map(|ov| {
                let (slice, base) = ov.spans_for_block(block_idx);
                slice
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let start = proj.raw_to_display((s.start as usize).min(raw_len));
                        let end = proj.raw_to_display((s.end as usize).min(raw_len));
                        (start..end, ov.focused_idx == Some(base + i))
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
}

pub(super) struct BlockPassState {
    pub(super) block_idx: usize,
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
    let frame = build_document_frame_from_snapshot(&snap, session, resources, params, citations);
    if !frame.measured_heights.is_empty() {
        doc.apply_measured_heights(&frame.measured_heights);
    }
    frame
}

/// Builds a visible document frame from an immutable `DocumentSnapshot` without mutating `DocumentBuffer`.
pub fn build_document_frame_from_snapshot<F>(
    doc: &DocumentSnapshot,
    session: &EditorSession,
    resources: FrameRenderResources<'_>,
    params: &DocumentFrameParams,
    citations: CitationFrameCtx<'_, F>,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let mut palette = params.theme.palette();
    if params.surface == PaneSurface::Recessed {
        palette.paper = palette.paper_recessed;
    }
    let scale = params.scale_factor.max(0.5);
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let margin_x = ((params.viewport_width - frame_typo.measure_px) * 0.5).max(48.0);
    let top_pad = DOCUMENT_TOP_PADDING_PX;

    let active_pos = doc.clamp_pos(session.cursor);
    let effective_scroll = resolve_effective_scroll(doc, active_pos.block, params, top_pad);
    let selection = if params.selected_blocks.is_empty() {
        session.selection()
    } else {
        None
    };
    let search_match = session
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone());

    let mut ctx = FrameContext {
        layout_engine: resources.layout_engine,
        math_engine: resources.math_engine,
        atlas: resources.atlas,
        block_cache: resources.block_cache,
        citation_cache: citations.cache.map(|c| (citations.doc_id, c)),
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
        metadata_rect: None,
        citation_rects: Vec::new(),
        link_rects: Vec::new(),
        selection_viewport_rect: None,
        caret_viewport_rect: Rect {
            x: margin_x,
            y: top_pad,
            width: 2.0,
            height: frame_typo.font_size_px * frame_typo.line_height_mult,
        },
    };

    // 1. Paper background fill.
    ctx.sink.push_rect(
        Rect {
            x: 0.0,
            y: 0.0,
            width: params.viewport_width,
            height: params.viewport_height,
        },
        ctx.palette.paper,
        scale,
    );

    // 2. Render only the visible typed blocks (`O(visible)` even on 200,000-word files).
    let (visible, block_rects, measured_heights, caret_visible) =
        ctx.render_visible_blocks(doc, active_pos, effective_scroll, top_pad);

    // 3. Draw horizontal drop-target indicator line when reordering blocks via the left gripper.
    ctx.emit_drop_indicator();

    // 4. Draw IME preedit underline and crisp vertical caret when visible.
    ctx.emit_caret_and_preedit(caret_visible);

    PreparedDocumentFrame {
        quads: ctx.sink.quads,
        visible_blocks: visible,
        block_rects,
        image_rects: ctx.image_rects,
        video_rects: ctx.video_rects,
        metadata_rect: ctx.metadata_rect,
        citation_rects: ctx.citation_rects,
        link_rects: ctx.link_rects,
        selection_viewport_rect: ctx.selection_viewport_rect,
        caret_viewport_rect: ctx.caret_viewport_rect,
        target_scroll_y: effective_scroll,
        glyph_count: ctx.sink.glyph_count,
        rect_count: ctx.sink.rect_count,
        measured_heights,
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
        let doc_top = (effective_scroll - f64::from(top_pad)).max(0.0);
        let visible_seed =
            doc.visible_blocks(doc_top, f64::from(self.params.viewport_height) + 180.0);
        let visible_start = visible_seed.start;
        let total_blocks = doc.block_count();

        let mut running_y = if visible_start < total_blocks {
            doc.block_y_offset(visible_start) + f64::from(top_pad) - effective_scroll
        } else {
            f64::from(top_pad) - effective_scroll
        };

        let dragging_multi = self
            .params
            .dragging_block
            .is_some_and(|d| self.params.selected_blocks.contains(&d));
        let mut measured_heights: Vec<MeasuredHeightEntry> = Vec::new();
        let mut block_rects: Vec<VisibleBlockRect> = Vec::with_capacity(visible_seed.len() + 4);
        let mut caret_visible = false;
        let mut block_idx = visible_start;

        while block_idx < total_blocks
            && (block_idx < visible_seed.end
                || running_y < f64::from(self.params.viewport_height) + 80.0)
        {
            let block_arc = doc.block(block_idx).clone();
            let data = &block_arc.data;
            let block_y_f32 = running_y as f32;
            let is_active = block_idx == active_pos.block;
            let is_selected = self.params.selected_blocks.contains(&block_idx);
            let is_dragged =
                self.params.dragging_block == Some(block_idx) || (dragging_multi && is_selected);
            let is_dimmed =
                (self.params.focus_dimming != FocusDimmingMode::Off && !is_active) || is_dragged;

            let selected_bg_slot = self.push_selected_bg_placeholder(is_selected, block_y_f32);
            let (indent_x, top_inner_y) = block_content_insets(data, is_active);

            if is_active
                && !matches!(
                    data,
                    BlockData::Image { .. }
                        | BlockData::Video { .. }
                        | BlockData::DocumentMetadata(_)
                        | BlockData::BibliographyEntry { .. }
                )
            {
                caret_visible = true;
            }

            let state = BlockPassState {
                block_idx,
                block_y: block_y_f32,
                indent_x,
                cursor_in_block: is_active.then_some(active_pos.offset),
                is_active,
                is_dimmed,
                is_selected,
            };
            let measured_height = self.render_block_by_type(doc, &block_arc, &state);
            self.finalize_selected_bg(selected_bg_slot, block_y_f32, measured_height);
            let block_flags = doc.block_flags(block_arc.id);
            if !block_flags.is_empty() {
                let flag_col = self.palette.primary_flag_accent(block_flags);
                let bar_h = (measured_height - 10.0).max(14.0);
                self.sink.push_rect(
                    Rect {
                        x: (self.margin_x - 10.0).max(4.0),
                        y: block_y_f32 + 2.0,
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
                y: block_y_f32,
                width: self.frame_typo.measure_px,
                height: measured_height,
                content_indent_x: indent_x,
                content_top_pad_y: top_inner_y,
                grip_y: block_grip_y(data, &self.frame_typo, block_y_f32),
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
            running_y += f64::from(measured_height);
            block_idx += 1;
        }

        (
            visible_start..block_idx,
            block_rects,
            measured_heights,
            caret_visible,
        )
    }

    fn push_selected_bg_placeholder(&mut self, is_selected: bool, block_y: f32) -> Option<usize> {
        if !is_selected {
            return None;
        }
        let slot = self.sink.quads.len();
        self.sink.push_rect(
            Rect {
                x: self.margin_x - 8.0,
                y: block_y - 3.0,
                width: self.frame_typo.measure_px + 16.0,
                height: 0.0,
            },
            self.palette.selection,
            self.scale,
        );
        Some(slot)
    }

    fn finalize_selected_bg(&mut self, slot: Option<usize>, block_y: f32, measured_height: f32) {
        let Some(slot) = slot else {
            return;
        };
        let bg_h = (measured_height - 4.0).max(24.0);
        self.sink.quads[slot].pos_size = [
            ((self.margin_x - 8.0) * self.scale).round(),
            ((block_y - 3.0) * self.scale).round(),
            ((self.frame_typo.measure_px + 16.0) * self.scale)
                .round()
                .max(1.0),
            (bg_h * self.scale).round().max(1.0),
        ];
    }

    fn render_block_by_type(
        &mut self,
        doc: &DocumentSnapshot,
        block: &folio_core::Block,
        state: &BlockPassState,
    ) -> f32 {
        match &block.data {
            BlockData::Divider => self.render_divider_block(state),
            BlockData::DocumentMetadata(_) => {
                let card_h = folio_core::DOCUMENT_METADATA_HEIGHT_PX;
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
            BlockData::Quote { .. } => self.render_quote_block(block, state),
            BlockData::Callout { kind, .. } => self.render_callout_block(block, *kind, state),
            BlockData::BulletItem { .. } => self.render_bullet_block(block, state),
            BlockData::NumberedItem { .. } => self.render_numbered_block(doc, block, state),
            BlockData::BibliographyEntry { .. } => self.render_bibliography_block(block, state),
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
            return render_gfm_table(self, headers, rows, state.block_y, state.is_dimmed);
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
        let h = self.render_standard_prose(
            block,
            state,
            ProsePlacement {
                origin: (self.margin_x + state.indent_x, state.block_y),
                cursor_in_block: state.cursor_in_block,
                bg_override: None,
            },
            &q_typo,
        );
        let bar_h = (h - q_typo.font_size_px * 0.8).max(20.0);
        self.sink.push_rect(
            Rect {
                x: self.margin_x + 4.0,
                y: state.block_y + 3.0,
                width: 3.0,
                height: bar_h,
            },
            self.palette.accent,
            self.scale,
        );
        h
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
        let header_style = GlyphDrawStyle {
            fg: header_fg,
            bg: colors.surface_tint,
            scale: self.scale,
            raster_mode: self.params.raster_mode,
        };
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
        let ord = doc.numbered_ordinal(state.block_idx);
        let marker = format!("{ord}.");
        let mut marker_typo = self.frame_typo.clone();
        marker_typo.measure_px = state.indent_x;
        marker_typo.alignment = AlignmentMode::RaggedRight;
        marker_typo.enable_hyphenation = false;
        let marker_laid = self.layout_engine.layout_plain(&marker, &marker_typo);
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
        let draw_style = GlyphDrawStyle {
            fg: marker_fg,
            bg: marker_bg,
            scale: self.scale,
            raster_mode: self.params.raster_mode,
        };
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
            self.params.labels_epoch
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
                cursor_in_block: placement.cursor_in_block,
                origin: placement.origin,
                is_dimmed: state.is_dimmed,
                is_selected: state.is_selected,
                bg_override: placement.bg_override,
                typo,
            },
        )
    }

    fn emit_drop_indicator(&mut self) {
        let Some(drop_y) = self.params.drop_indicator_y else {
            return;
        };
        self.sink.push_rect(
            Rect {
                x: self.margin_x - 6.0,
                y: drop_y - 1.5,
                width: self.frame_typo.measure_px + 12.0,
                height: 3.0,
            },
            self.palette.accent,
            self.scale,
        );
        self.sink.push_rect(
            Rect {
                x: self.margin_x - 10.0,
                y: drop_y - 3.5,
                width: 7.0,
                height: 7.0,
            },
            self.palette.accent,
            self.scale,
        );
    }

    fn emit_caret_and_preedit(&mut self, caret_visible: bool) {
        let caret_in_viewport = caret_visible
            && self.caret_viewport_rect.y + self.caret_viewport_rect.height > 0.0
            && self.caret_viewport_rect.y < self.params.viewport_height;
        if !(self.params.show_caret && caret_in_viewport && self.params.selected_blocks.is_empty())
        {
            return;
        }

        if let Some(ref preedit) = self.params.ime_preedit
            && !preedit.is_empty()
        {
            let preedit_w =
                (preedit.chars().count() as f32 * self.frame_typo.font_size_px * 0.55).max(16.0);
            self.sink.push_rect(
                Rect {
                    x: self.caret_viewport_rect.x,
                    y: self.caret_viewport_rect.y + self.caret_viewport_rect.height - 2.0,
                    width: preedit_w,
                    height: 2.0,
                },
                self.palette.accent,
                self.scale,
            );
        }
        self.sink.push_rect(
            Rect {
                x: self.caret_viewport_rect.x,
                y: self.caret_viewport_rect.y + 2.0,
                width: 2.0,
                height: (self.caret_viewport_rect.height - 4.0).max(14.0),
            },
            self.palette.caret,
            self.scale,
        );
    }
}

fn mono_framed_typography(frame_typo: &TypographyConfig, size_mult: f32) -> TypographyConfig {
    let mut code_typo = frame_typo.clone();
    code_typo.article_font = ArticleFont::IaWriterMono;
    code_typo.font_size_px = (frame_typo.font_size_px * size_mult).max(12.0);
    code_typo.alignment = AlignmentMode::RaggedRight;
    code_typo.enable_hyphenation = false;
    code_typo.enable_ligatures = false;
    code_typo.measure_px = (frame_typo.measure_px - 28.0).max(160.0);
    code_typo
}

fn block_grip_y(data: &BlockData, frame_typo: &TypographyConfig, block_y: f32) -> f32 {
    match data {
        BlockData::Heading { level, .. } => {
            let scale_h = match *level {
                1 => 1.72,
                2 => 1.42,
                3 => 1.22,
                _ => 1.08,
            };
            let lh = frame_typo.font_size_px * scale_h * frame_typo.line_height_mult;
            block_y + (lh * 0.5 - 12.0).max(2.0)
        }
        BlockData::Code { .. }
        | BlockData::Latex { .. }
        | BlockData::Table { .. }
        | BlockData::Image { .. }
        | BlockData::Video { .. }
        | BlockData::DocumentMetadata(_) => block_y + 6.0,
        BlockData::Divider => block_y + 2.0,
        _ => block_y + 2.0,
    }
}
