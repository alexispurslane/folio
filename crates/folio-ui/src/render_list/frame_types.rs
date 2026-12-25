//! Public frame parameter, output, and visible geometry types for the document frame builder.

use crate::theme::PaperTheme;
use bytemuck::{Pod, Zeroable};
use folio_core::{
    BlockFlags, BlockType, DocPos, EditorSession, MeasuredHeightEntry, SearchMatchSpan,
};
use folio_spell::{ActiveWordGhost, SharedSpellCache};
use folio_typo::{RasterMode, Rect, SharedBlockCache, TypographyConfig};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// Viewport-local start and end caret rects for rendering and hit-testing touch selection handles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionHandleEndpoints {
    pub start_caret: Rect,
    pub end_caret: Rect,
}

/// Compact cursor, selection, and incremental-search state read by the document frame builder
/// without cloning `EditorSession` or its kill ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameCursorState {
    pub cursor: DocPos,
    pub selection: Option<Range<DocPos>>,
    pub isearch_match: Option<Range<DocPos>>,
    pub show_touch_handles: bool,
}

impl FrameCursorState {
    pub fn from_session(session: &EditorSession) -> Self {
        Self {
            cursor: session.cursor,
            selection: session.selection(),
            isearch_match: session
                .isearch
                .as_ref()
                .and_then(|s| s.matched_range.clone()),
            show_touch_handles: false,
        }
    }

    /// Enables or disables rendering of touch teardrop selection drag handles for this frame.
    pub const fn with_touch_handles(mut self, show: bool) -> Self {
        self.show_touch_handles = show;
        self
    }
}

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

/// Ephemeral per-pane canvas focus filter isolating one indexed entity or block flag set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FocusFilter {
    #[default]
    None,
    Entity {
        canonical_name: String,
    },
    Flags(BlockFlags),
}

impl FocusFilter {
    /// Returns `true` when no focus filter is active.
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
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

/// Stable Iced widget ID for the top-edge `+` insert bar above block `0`.
pub const BLOCK_INSERT_TOP_BUTTON_ID: &str = "block-insert-bar-top";

/// Stable Iced widget ID for the bottom-edge `+` insert bar below a hovered block.
pub const BLOCK_INSERT_BOTTOM_BUTTON_ID: &str = "block-insert-bar-bottom";

/// Which insertion edge of a hovered block should display the single calm `+` divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockInsertEdge {
    /// Above block `0` (`insert_at = 0`).
    Top,
    /// Below the hovered block (`insert_at = block_idx + 1`).
    #[default]
    Bottom,
}

/// Viewport geometry for one visible block paired with its active `+` insertion edge.
///
/// Invariant: `insert_edge == BlockInsertEdge::Top` is only ever constructed when
/// `Self::allows_top_insert(rect)` holds (`rect.block_idx == 0` and not `DocumentMetadata`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoveredBlock {
    pub rect: VisibleBlockRect,
    pub insert_edge: BlockInsertEdge,
}

impl HoveredBlock {
    /// Returns true when a block may show a top-of-document `+` insertion bar (`insert_at = 0`).
    ///
    /// Singleton `DocumentMetadata` is locked to index `0`, so nothing can be inserted above it.
    pub fn allows_top_insert(rect: VisibleBlockRect) -> bool {
        rect.block_idx == 0 && rect.block_type != BlockType::DocumentMetadata
    }

    /// Pairs `rect` with `insert_edge`, normalizing `Top` to `Bottom` whenever
    /// `Self::allows_top_insert(rect)` is false.
    pub fn new(rect: VisibleBlockRect, insert_edge: BlockInsertEdge) -> Self {
        let normalized = match insert_edge {
            BlockInsertEdge::Top if Self::allows_top_insert(rect) => BlockInsertEdge::Top,
            _ => BlockInsertEdge::Bottom,
        };
        Self {
            rect,
            insert_edge: normalized,
        }
    }

    /// Pairs `rect` with its bottom insertion edge (`insert_at = rect.block_idx + 1`).
    pub fn bottom(rect: VisibleBlockRect) -> Self {
        Self {
            rect,
            insert_edge: BlockInsertEdge::Bottom,
        }
    }

    /// Returns the document block insertion index targeted by this hover's `+` divider.
    pub fn insert_at(self) -> usize {
        match self.insert_edge {
            BlockInsertEdge::Top if Self::allows_top_insert(self.rect) => 0,
            _ => self.rect.block_idx + 1,
        }
    }
}

/// Viewport geometry for one visible block, used by hover chrome (left drag gripper,
/// `+` inserter) and accurate mouse hit-testing.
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
    pub block_id: u64,
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Viewport geometry for one visible transclusion block used by the upper-right document chooser button.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleTransclusionRect {
    pub block_idx: usize,
    pub span_end: usize,
    pub target: String,
    pub needs_attention: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Horizontal drop-target indicator shown during gripper block drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropIndicator {
    pub y: f32,
    pub invalid: bool,
}

/// Per-frame transclusion hover inputs passed into `build_document_frame`.
#[derive(Debug, Clone, Default)]
pub struct TransclusionFrameParams {
    pub doc_id: u64,
    pub hovered_block: Option<usize>,
}

/// Visual tone distinguishing normal, quoted, and faintly dimmed transcluded quads in `UiBlockCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BlockRenderTone {
    #[default]
    Normal,
    Quote,
    Transcluded,
    TranscludedQuote,
}

impl BlockRenderTone {
    #[inline]
    pub const fn from_flags(in_transclusion: bool, is_quote: bool) -> Self {
        match (in_transclusion, is_quote) {
            (false, false) => Self::Normal,
            (false, true) => Self::Quote,
            (true, false) => Self::Transcluded,
            (true, true) => Self::TranscludedQuote,
        }
    }

    #[inline]
    pub const fn is_quote(self) -> bool {
        matches!(self, Self::Quote | Self::TranscludedQuote)
    }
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

/// Which optional attribute groups are currently visible inside the inline `DocumentMetadata` card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetadataCardSections {
    pub show_scholarly: bool,
    pub show_title_page: bool,
}

/// Resolves which sections the inline `DocumentMetadata` card displays.
///
/// - When `has_script_blocks` is `true`, screenplay title-page fields are primary and
///   scholarly fields appear when manually expanded or already populated.
/// - When `has_script_blocks` is `false`, scholarly fields are primary and title-page
///   fields appear when manually expanded or already populated.
pub fn resolve_metadata_card_sections(
    meta: &folio_core::DocumentMetadata,
    has_script_blocks: bool,
    toggled_secondary: bool,
) -> MetadataCardSections {
    if has_script_blocks {
        MetadataCardSections {
            show_title_page: true,
            show_scholarly: toggled_secondary || meta.has_scholarly_fields(),
        }
    } else {
        MetadataCardSections {
            show_scholarly: true,
            show_title_page: toggled_secondary || meta.has_title_page_fields(),
        }
    }
}

/// Exact logical card height (pixels) for the active section combination so every field and
/// disclosure button fits inside `VisibleMetadataRect` without clipping or excess whitespace.
pub const fn document_metadata_card_height_px(sections: MetadataCardSections) -> f32 {
    match (sections.show_scholarly, sections.show_title_page) {
        (true, true) => 542.0,
        (true, false) => 408.0,
        (false, true) => 362.0,
        (false, false) => 220.0,
    }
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

/// Semantic target kind for an unfocused clickable inline span on the document canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VisibleLinkKind {
    #[default]
    Link,
    Entity,
}

/// Viewport geometry for one unfocused inline link or entity tag span, used for pointer hover
/// previews and direct single-click navigation.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleLinkRect {
    pub block_idx: usize,
    pub raw_range: Range<usize>,
    pub target: String,
    pub kind: VisibleLinkKind,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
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
    pub doc_version: u64,
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub focused_idx: Option<usize>,
}

impl SearchHighlightOverlay {
    /// Builds an overlay from explicit `SearchHighlightSpan` test fixtures.
    pub fn from_spans(doc_id: u64, spans: Vec<SearchHighlightSpan>) -> Self {
        Self::from_spans_at_version(doc_id, 0, spans)
    }

    /// Builds a version-pinned overlay from explicit `SearchHighlightSpan` test fixtures.
    pub fn from_spans_at_version(
        doc_id: u64,
        doc_version: u64,
        spans: Vec<SearchHighlightSpan>,
    ) -> Self {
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
            doc_version,
            matches: Arc::new(matches),
            focused_idx,
        }
    }

    /// Returns `true` when this overlay is non-empty and matches `(doc_id, doc_version)`.
    pub fn matches_snapshot(&self, doc_id: u64, doc_version: u64) -> bool {
        self.doc_id == doc_id && self.doc_version == doc_version && !self.is_empty()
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

/// Maximum concurrent optical range flashes tracked per document pane (`O(1)`, zero-alloc).
pub const MAX_CANVAS_RANGE_FLASHES: usize = 4;

/// Maximum concurrent smoothly easing vertical parting gaps tracked per document pane.
pub const MAX_PARTING_GAPS: usize = 4;

/// One smoothly easing vertical shift applied to all blocks `>= before_block`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EasingBlockGap {
    pub before_block: usize,
    /// Signed pixel offset (`> 0.0` opens a pocket, `< 0.0` closes a vacated source slot).
    pub delta_px: f32,
}

/// Unified `O(viewport)` optical vertical parting offsets serving both command-rail pockets
/// and drag-and-drop block insertion pockets without mutating `DocumentBuffer` heights.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BlockPartingMotion {
    pub frame_first_block: usize,
    pub frame_last_block: usize,
    /// Previous framed block range while cross-parting smoothly between blocks.
    pub prev_frame_range: Option<(usize, usize)>,
    /// Eased cross-parting progress in `[0.0, 1.0]` (`1.0` = settled on `frame_first_block..=frame_last_block`).
    pub frame_blend: f32,
    /// Upward shift in logical pixels (`>= 0.0`) applied to blocks `< frame_first_block`.
    pub above_px: f32,
    /// Downward shift in logical pixels (`>= 0.0`) applied to blocks `> frame_last_block`.
    pub below_px: f32,
    /// Signed vertical offset applied to blocks in `frame_first_block..=frame_last_block`.
    pub focus_offset_y: f32,
    /// Easing insertion/collapse gaps applied to blocks `>= gap.before_block`.
    pub gaps: [Option<EasingBlockGap>; MAX_PARTING_GAPS],
    /// Collapse progress (`0.0` = visible in place, `1.0` = hidden/collapsed) of dragged source blocks.
    pub drag_source_collapse: f32,
}

fn range_parting_offset(
    block_idx: usize,
    range: (usize, usize),
    above_px: f32,
    below_px: f32,
    focus_offset_y: f32,
) -> f32 {
    if above_px > 0.0 && block_idx < range.0 {
        -above_px
    } else if below_px > 0.0 && block_idx > range.1 {
        below_px
    } else if (above_px > 0.0 || below_px > 0.0 || focus_offset_y.abs() > 0.001)
        && block_idx >= range.0
        && block_idx <= range.1
    {
        focus_offset_y
    } else {
        0.0
    }
}

impl BlockPartingMotion {
    /// Returns the total signed optical Y offset (logical pixels) applied to `block_idx`.
    #[must_use]
    pub fn y_offset_for(&self, block_idx: usize) -> f32 {
        let target = range_parting_offset(
            block_idx,
            (self.frame_first_block, self.frame_last_block),
            self.above_px,
            self.below_px,
            self.focus_offset_y,
        );
        let mut offset = match self.prev_frame_range {
            Some(prev_range) if self.frame_blend < 1.0 => {
                let prev = range_parting_offset(block_idx, prev_range, self.above_px, self.below_px, 0.0);
                let u = self.frame_blend.clamp(0.0, 1.0);
                prev + (target - prev) * u
            }
            _ => target,
        };
        for gap in self.gaps.iter().flatten() {
            if block_idx >= gap.before_block {
                offset += gap.delta_px;
            }
        }
        offset
    }

    /// Returns the signed optical Y offset applied to the top edge of insertion gap `drop_idx`
    /// (accounting for collapsed source slots strictly above `drop_idx`, excluding the pocket itself).
    #[must_use]
    pub fn y_offset_for_gap_top(&self, drop_idx: usize) -> f32 {
        let mut offset = 0.0_f32;
        for gap in self.gaps.iter().flatten() {
            if gap.before_block < drop_idx || (gap.before_block == drop_idx && gap.delta_px < 0.0) {
                offset += gap.delta_px;
            }
        }
        offset
    }

    /// Maximum upward expansion needed by the visible-block lookahead window.
    #[must_use]
    pub fn extra_top_px(&self) -> f32 {
        let gap_up: f32 = self
            .gaps
            .iter()
            .flatten()
            .filter(|g| g.delta_px < 0.0)
            .map(|g| -g.delta_px)
            .sum();
        self.above_px.max(0.0) + gap_up
    }

    /// Maximum downward expansion needed by the visible-block lookahead window.
    #[must_use]
    pub fn extra_bottom_px(&self) -> f32 {
        let gap_down: f32 = self
            .gaps
            .iter()
            .flatten()
            .filter(|g| g.delta_px > 0.0)
            .map(|g| g.delta_px)
            .sum();
        self.below_px.max(0.0) + gap_down
    }
}

/// Optional translucent full-height ghost preview of dragged block(s) rendered directly below
/// the blue `drop_indicator` line inside an eased drag pocket.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragGhostFrameParams {
    pub drop_idx: usize,
    pub drop_y: f32,
    pub total_height_px: f32,
    pub opacity: f32,
    pub open_progress: f32,
}

/// Target span of an optical canvas highlight flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashScope {
    /// Raw byte range `start_byte..end_byte` inside one block.
    InlineRange {
        block_idx: usize,
        start_byte: usize,
        end_byte: usize,
    },
    /// Inclusive range of whole blocks `first_block..=last_block`.
    WholeBlocks {
        first_block: usize,
        last_block: usize,
    },
}

/// Semantic style of an optical canvas highlight flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashKind {
    /// Faint yellow wash over a traversed >1-char motion delta that fades to transparent.
    MotionDelta,
    /// Bright yellow highlight over a newly added >1-char selection delta that crossfades into `palette.selection`.
    SelectionDeltaCrossfade,
    /// Warm yellow confirmation wash over mutated selection or whole block(s) that fades to resting surface.
    ActionChange,
}

/// One active time-bounded optical highlight flash rendered on the document canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasRangeFlash {
    pub scope: FlashScope,
    pub kind: FlashKind,
    /// Remaining intensity in `[0.0, 1.0]` (`1.0` at trigger, easing smoothly to `0.0`).
    pub progress: f32,
}

/// Optional per-frame optical motion parameters applied identically by `wgpu` and `cpu_doc`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CanvasMotionParams {
    /// Optional active caret glide `(from_rect, eased_progress)` snapped automatically on jumps.
    pub caret_glide: Option<(Rect, f32)>,
    /// True when `caret_glide` is an exaggerated `> 1 char` macro glide (wider snap threshold + motion ribbon).
    pub caret_glide_macro: bool,
    /// Optional accent marginal landing ink tick `(block_idx, alpha)` after jump navigation.
    pub landing_pulse: Option<(usize, f32)>,
    /// Optional Focus Dimming reading-lamp cross-fade `(outgoing_block, incoming_block, progress)`.
    pub focus_lamp: Option<(usize, usize, f32)>,
    /// Optional interpolated paper surface background during split-pane Tonal Focus Wash transitions.
    pub surface_bg_override: Option<[f32; 4]>,
    /// Up to 4 active optical highlight flashes (motion delta, selection crossfade, action change).
    pub range_flashes: [Option<CanvasRangeFlash>; MAX_CANVAS_RANGE_FLASHES],
    /// Optional eased vertical block parting (shared by command rails and drag-and-drop pockets).
    pub block_parting: Option<BlockPartingMotion>,
    /// Optional full-height translucent ghost preview of dragged block(s) below `drop_indicator`.
    pub drag_ghost: Option<DragGhostFrameParams>,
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
    pub focus_filter: FocusFilter,
    pub typewriter_scroll: bool,
    pub show_page_breaks: bool,
    pub ime_preedit: Option<String>,
    pub show_caret: bool,
    /// Optional horizontal drop indicator during gripper block drag (`invalid` marks disallowed gaps).
    pub drop_indicator: Option<DropIndicator>,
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
    /// Adaptive logical height (pixels) for the inline `DocumentMetadata` form card (`0.0` falls
    /// back to the card's unexpanded height derived from the snapshot).
    pub metadata_card_height_px: f32,
    /// Optional export-accurate screenplay PDF page-break anchors computed off-thread.
    /// Pass `None` when the user hides script page breaks or before the first worker pass.
    pub screenplay_page_breaks: Option<Arc<folio_typo::ScreenplayPageBreakMap>>,
    /// Optional per-frame optical motion parameters (gliding caret, landing tick, lamp fade, wash).
    pub motion: CanvasMotionParams,
    /// Optional lock-free transclusion catalog and hover target for inline document transclusions.
    pub transclusion: TransclusionFrameParams,
}

/// Output of `build_document_frame`, ready to submit to `wgpu` and inspect in tests.
#[derive(Debug, Clone)]
pub struct PreparedDocumentFrame {
    pub quads: Vec<GpuQuad>,
    pub visible_blocks: Range<usize>,
    pub block_rects: Vec<VisibleBlockRect>,
    pub image_rects: Vec<VisibleImageRect>,
    pub video_rects: Vec<VisibleVideoRect>,
    pub transclusion_rects: Vec<VisibleTransclusionRect>,
    pub metadata_rect: Option<VisibleMetadataRect>,
    pub citation_rects: Vec<VisibleCitationRect>,
    pub link_rects: Vec<VisibleLinkRect>,
    pub selection_viewport_rect: Option<Rect>,
    pub selection_handles: Option<SelectionHandleEndpoints>,
    pub word_ghost_viewport_rect: Option<Rect>,
    pub caret_viewport_rect: Rect,
    pub target_scroll_y: f64,
    pub glyph_count: usize,
    pub rect_count: usize,
    pub measured_heights: Vec<MeasuredHeightEntry>,
    /// Visible soft page-break markers `(page_number, viewport_y)` when `show_page_breaks` is on.
    pub page_breaks: Vec<(usize, f32)>,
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
    /// Optional GFM callout variant so inactive `BlockData::Callout` blocks use `Full` quad caching.
    pub callout_kind: Option<folio_core::CalloutKind>,
    /// Visual tone distinguishing normal prose from faintly dimmed transcluded blocks.
    pub tone: BlockRenderTone,
}

/// Zero-clone per-frame borrowed/shared cache overrides supplied by `DocumentWidget::draw()`.
#[derive(Default)]
pub(crate) struct FrameSharedOverrides<'a> {
    pub image_dimensions: Option<&'a HashMap<String, (u32, u32)>>,
    pub entity_focus_matcher: Option<Arc<folio_core::EntityFocusMatcher>>,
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

/// Block-local inline link or entity tag bounding box in logical pixels relative to `(origin_x, origin_y)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalLinkRect {
    pub raw_range: Range<usize>,
    pub target: String,
    pub kind: VisibleLinkKind,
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
