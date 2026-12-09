//! Document viewport frame builder translating visible typed `Block`s into GPU quad batches
//! (glyphs, syntax accents, inline code pills, selection/search highlights, code/LaTeX/image
//! frames, GFM tables, auto-numbered lists, drop indicator, and live caret geometry).

use crate::theme::{PaperTheme, ThemePalette};
use bytemuck::{Pod, Zeroable};
use folio_core::{
    BlockData, BlockType, CitationToken, DocPos, DocumentBuffer, EditorSession, RunStyle,
    project_block_data,
};
use folio_spell::{ActiveWordGhost, GhostKind, SharedSpellCache, SpellSpan};
use folio_typo::{
    AlignmentMode, ArticleFont, BULLET_INDENT_PX, BlockCacheKey, BlockCacheLookup, GlyphAtlas,
    GlyphKey, MathLayout, MathLayoutEngine, NUMBERED_INDENT_PX, ParagraphLayoutEngine,
    PositionedGlyph, PositionedParagraph, QUOTE_INDENT_PX, RasterMode, Rect, SharedBlockCache,
    TypographyConfig, clamped_frame_typography, effective_block_typography,
};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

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

/// Parameters controlling how one document viewport frame is rendered.
#[derive(Debug, Clone)]
pub struct DocumentFrameParams {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub scroll_y: f64,
    pub scale_factor: f32,
    pub theme: PaperTheme,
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
}

/// Output of `build_document_frame`, ready to submit to `wgpu` and inspect in tests.
#[derive(Debug, Clone)]
pub struct PreparedDocumentFrame {
    pub quads: Vec<GpuQuad>,
    pub visible_blocks: Range<usize>,
    pub block_rects: Vec<VisibleBlockRect>,
    pub image_rects: Vec<VisibleImageRect>,
    pub citation_rects: Vec<VisibleCitationRect>,
    pub caret_viewport_rect: Rect,
    pub target_scroll_y: f64,
    pub glyph_count: usize,
    pub rect_count: usize,
}

/// Style identity determining whether a `Full` entry's block-local GPU quads stay valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockQuadStyleKey {
    pub theme: PaperTheme,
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

/// Cached `Full` stage payload for one inactive prose block: block-local GPU quads (emitted at
/// `(origin_x_frac / scale, 0.0)`) and local inline citation rects.
#[derive(Debug, Clone)]
pub struct CachedBlockQuads {
    pub quads: Vec<GpuQuad>,
    pub glyph_count: usize,
    pub rect_count: usize,
    pub citation_rects: Vec<LocalCitationRect>,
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
        BlockData::Code { .. } => (14.0, 14.0),
        BlockData::Latex { .. } if focused => (14.0, 14.0),
        BlockData::Table { .. } if focused => (14.0, 14.0),
        _ => (0.0, 0.0),
    }
}

/// Builds the complete GPU quad list for the currently visible viewport of `doc`.
///
/// Only visible blocks intersecting `[scroll_y, scroll_y + viewport_height]` are projected,
/// shaped, or quad-emitted, filling only stages missing from `block_cache`.
#[allow(clippy::too_many_arguments)]
pub fn build_document_frame<F>(
    doc: &mut DocumentBuffer,
    session: &EditorSession,
    layout_engine: &mut ParagraphLayoutEngine,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    block_cache: &UiBlockCache,
    params: &DocumentFrameParams,
    resolve_citation: F,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let palette = params.theme.palette();
    let scale = params.scale_factor.max(0.5);
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let measure = frame_typo.measure_px;
    let margin_x = ((params.viewport_width - measure) * 0.5).max(48.0);
    let top_pad = 48.0_f32;

    let mut quads = Vec::with_capacity(2048);
    let mut glyph_count = 0usize;
    let mut rect_count = 0usize;

    // 1. Paper background fill.
    push_rect(
        &mut quads,
        &mut rect_count,
        0.0,
        0.0,
        params.viewport_width,
        params.viewport_height,
        palette.paper,
        scale,
    );

    let active_pos = doc.clamp_pos(session.cursor);
    let active_block = active_pos.block;

    // Typewriter scroll centers the active block vertically at ~42% of viewport height.
    let mut effective_scroll = params.scroll_y.max(0.0);
    if params.typewriter_scroll {
        let active_y = doc.block_y_offset(active_block) + f64::from(top_pad);
        effective_scroll = (active_y - f64::from(params.viewport_height) * 0.42).max(0.0);
    }

    let doc_top = (effective_scroll - f64::from(top_pad)).max(0.0);
    let visible_seed = doc.visible_blocks(doc_top, f64::from(params.viewport_height) + 180.0);
    let visible_start = visible_seed.start;

    let selection = if params.selected_blocks.is_empty() {
        session.selection()
    } else {
        None
    };
    let search_match = session
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone());

    let mut caret_viewport_rect = Rect {
        x: margin_x,
        y: top_pad,
        width: 2.0,
        height: frame_typo.font_size_px * frame_typo.line_height_mult,
    };
    let mut caret_visible = false;

    let mut measured_updates: Vec<(usize, u64, f32)> = Vec::new();
    let mut block_rects: Vec<VisibleBlockRect> = Vec::with_capacity(visible_seed.len() + 4);
    let mut image_rects: Vec<VisibleImageRect> = Vec::new();
    let mut citation_rects: Vec<VisibleCitationRect> = Vec::new();
    let target_scroll_y = effective_scroll;

    let dragging_multi = params
        .dragging_block
        .is_some_and(|d| params.selected_blocks.contains(&d));

    // Accumulate exact measured Y across visible blocks on the very same frame so editing a
    // block never causes a 1-frame vertical bounce on blocks below it.
    let mut running_y = if visible_start < doc.block_count() {
        doc.block_y_offset(visible_start) + f64::from(top_pad) - effective_scroll
    } else {
        f64::from(top_pad) - effective_scroll
    };
    let total_blocks = doc.block_count();
    let mut block_idx = visible_start;

    // 2. Render only the visible typed blocks (`O(visible)` even on 200,000-word files).
    while block_idx < total_blocks
        && (block_idx < visible_seed.end || running_y < f64::from(params.viewport_height) + 80.0)
    {
        let block_arc = doc.block(block_idx).clone();
        let data = &block_arc.data;
        let block_y = running_y;
        let block_y_f32 = block_y as f32;
        let is_active = block_idx == active_block;
        let cursor_in_block = is_active.then_some(active_pos.offset);
        let is_selected_block = params.selected_blocks.contains(&block_idx);
        let is_dragged_block =
            params.dragging_block == Some(block_idx) || (dragging_multi && is_selected_block);
        let is_dimmed_block =
            (params.focus_dimming != FocusDimmingMode::Off && !is_active) || is_dragged_block;

        let selected_bg_slot = if is_selected_block {
            let slot = quads.len();
            push_rect(
                &mut quads,
                &mut rect_count,
                margin_x - 8.0,
                block_y_f32 - 3.0,
                measure + 16.0,
                0.0,
                palette.selection,
                scale,
            );
            Some(slot)
        } else {
            None
        };

        let (indent_x, top_inner_y) = block_content_insets(data, is_active);

        if is_active
            && !matches!(
                data,
                BlockData::Image { .. } | BlockData::BibliographyEntry { .. }
            )
        {
            caret_visible = true;
        }

        let measured_height = match data {
            BlockData::Divider => {
                let h = 28.0_f32;
                let rule_color = if is_active {
                    palette.accent
                } else {
                    palette.border
                };
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    margin_x + measure * 0.12,
                    block_y_f32 + h * 0.45,
                    measure * 0.76,
                    if is_active { 2.0 } else { 1.5 },
                    rule_color,
                    scale,
                );
                if is_active {
                    caret_viewport_rect = Rect {
                        x: margin_x,
                        y: block_y_f32 + 4.0,
                        width: 2.0,
                        height: 20.0,
                    };
                }
                h
            }

            BlockData::Latex { tex } if !is_active => {
                let tex_str = tex.to_string();
                render_latex_display(
                    &tex_str,
                    margin_x,
                    block_y_f32,
                    measure,
                    is_dimmed_block,
                    &palette,
                    &frame_typo,
                    params.raster_mode,
                    scale,
                    layout_engine,
                    math_engine,
                    atlas,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                )
            }

            BlockData::Latex { tex } => {
                let tex_str = tex.to_string();
                // Active LaTeX block: editable monospace box + live rendered preview right below!
                let mut code_typo = frame_typo.clone();
                code_typo.article_font = ArticleFont::IaWriterMono;
                code_typo.font_size_px = (frame_typo.font_size_px * 0.88).max(12.0);
                code_typo.alignment = AlignmentMode::RaggedRight;
                code_typo.enable_hyphenation = false;
                code_typo.enable_ligatures = false;
                code_typo.measure_px = (measure - 28.0).max(160.0);

                let box_h = render_framed_editable_block(
                    data,
                    "LaTeX",
                    block_idx,
                    cursor_in_block,
                    margin_x,
                    block_y_f32,
                    measure,
                    is_dimmed_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &code_typo,
                    layout_engine,
                    atlas,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut caret_viewport_rect,
                );

                let preview_h = if !tex_str.trim().is_empty() {
                    render_latex_display(
                        &tex_str,
                        margin_x,
                        block_y_f32 + box_h,
                        measure,
                        false,
                        &palette,
                        &frame_typo,
                        params.raster_mode,
                        scale,
                        layout_engine,
                        math_engine,
                        atlas,
                        &mut quads,
                        &mut rect_count,
                        &mut glyph_count,
                    )
                } else {
                    0.0
                };
                box_h + preview_h
            }

            BlockData::Code { language, .. } => {
                let mut code_typo = frame_typo.clone();
                code_typo.article_font = ArticleFont::IaWriterMono;
                code_typo.font_size_px = (frame_typo.font_size_px * 0.86).max(12.0);
                code_typo.alignment = AlignmentMode::RaggedRight;
                code_typo.enable_hyphenation = false;
                code_typo.enable_ligatures = false;
                code_typo.measure_px = (measure - 28.0).max(160.0);
                let badge = if language.trim().is_empty() {
                    "code"
                } else {
                    language.trim()
                };
                render_framed_editable_block(
                    data,
                    badge,
                    block_idx,
                    cursor_in_block,
                    margin_x,
                    block_y_f32,
                    measure,
                    is_dimmed_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &code_typo,
                    layout_engine,
                    atlas,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut caret_viewport_rect,
                )
            }

            BlockData::Table { headers, rows, .. } if !is_active => render_gfm_table(
                headers,
                rows,
                margin_x,
                block_y_f32,
                measure,
                is_dimmed_block,
                &palette,
                &frame_typo,
                params.raster_mode,
                scale,
                layout_engine,
                atlas,
                &mut quads,
                &mut rect_count,
                &mut glyph_count,
            ),

            BlockData::Table { .. } => {
                let mut code_typo = frame_typo.clone();
                code_typo.article_font = ArticleFont::IaWriterMono;
                code_typo.font_size_px = (frame_typo.font_size_px * 0.84).max(12.0);
                code_typo.alignment = AlignmentMode::RaggedRight;
                code_typo.enable_hyphenation = false;
                code_typo.enable_ligatures = false;
                code_typo.measure_px = (measure - 28.0).max(160.0);
                render_framed_editable_block(
                    data,
                    "Table",
                    block_idx,
                    cursor_in_block,
                    margin_x,
                    block_y_f32,
                    measure,
                    is_dimmed_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &code_typo,
                    layout_engine,
                    atlas,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut caret_viewport_rect,
                )
            }

            BlockData::Image { alt, path, .. } => {
                if is_active {
                    caret_viewport_rect = Rect {
                        x: margin_x,
                        y: block_y_f32,
                        width: 2.0,
                        height: 24.0,
                    };
                }
                render_image_block(
                    block_idx,
                    alt,
                    path,
                    margin_x,
                    block_y_f32,
                    measure,
                    is_active,
                    is_dimmed_block,
                    is_selected_block,
                    &params.image_dimensions,
                    &palette,
                    &frame_typo,
                    params.raster_mode,
                    scale,
                    layout_engine,
                    atlas,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut image_rects,
                )
            }

            BlockData::Quote { .. } => {
                let q_typo = effective_block_typography(data, &frame_typo)
                    .expect("Quote must have prose typography");
                let effective_labels_epoch = if block_arc.citations.is_empty() {
                    0
                } else {
                    params.labels_epoch
                };
                let h = render_prose_block(
                    data,
                    block_arc.generation,
                    effective_labels_epoch,
                    block_idx,
                    cursor_in_block,
                    margin_x + indent_x,
                    block_y_f32,
                    is_dimmed_block,
                    is_selected_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &q_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    block_cache,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut citation_rects,
                    &mut caret_viewport_rect,
                );
                let bar_h = (h - q_typo.font_size_px * 0.8).max(20.0);
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    margin_x + 4.0,
                    block_y_f32 + 3.0,
                    3.0,
                    bar_h,
                    palette.accent,
                    scale,
                );
                h
            }

            BlockData::BulletItem { .. } => {
                let list_typo = effective_block_typography(data, &frame_typo)
                    .expect("BulletItem must have prose typography");
                let effective_labels_epoch = if block_arc.citations.is_empty() {
                    0
                } else {
                    params.labels_epoch
                };
                let dot_y =
                    block_y_f32 + (list_typo.font_size_px * list_typo.line_height_mult) * 0.44;
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    margin_x + 7.0,
                    dot_y,
                    4.5,
                    4.5,
                    if is_dimmed_block {
                        palette.dimmed_ink
                    } else {
                        palette.muted_ink
                    },
                    scale,
                );
                render_prose_block(
                    data,
                    block_arc.generation,
                    effective_labels_epoch,
                    block_idx,
                    cursor_in_block,
                    margin_x + indent_x,
                    block_y_f32,
                    is_dimmed_block,
                    is_selected_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &list_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    block_cache,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut citation_rects,
                    &mut caret_viewport_rect,
                )
            }

            BlockData::NumberedItem { .. } => {
                let ord = doc.numbered_ordinal(block_idx);
                let marker = format!("{ord}.");
                let mut marker_typo = frame_typo.clone();
                marker_typo.measure_px = indent_x;
                marker_typo.alignment = AlignmentMode::RaggedRight;
                marker_typo.enable_hyphenation = false;
                let marker_laid = layout_engine.layout_plain(&marker, &marker_typo);
                let marker_fg = if is_dimmed_block {
                    palette.dimmed_ink
                } else {
                    palette.muted_ink
                };
                let marker_bg = if is_selected_block {
                    palette.selection
                } else {
                    palette.paper
                };
                if let Some(first_line) = marker_laid.lines.first() {
                    for g in &first_line.glyphs {
                        emit_positioned_glyph(
                            g,
                            margin_x + 2.0,
                            block_y_f32,
                            marker_fg,
                            marker_bg,
                            scale,
                            params.raster_mode,
                            atlas,
                            &mut quads,
                            &mut glyph_count,
                        );
                    }
                }

                let list_typo = effective_block_typography(data, &frame_typo)
                    .expect("NumberedItem must have prose typography");
                let effective_labels_epoch = if block_arc.citations.is_empty() {
                    0
                } else {
                    params.labels_epoch
                };
                render_prose_block(
                    data,
                    block_arc.generation,
                    effective_labels_epoch,
                    block_idx,
                    cursor_in_block,
                    margin_x + indent_x,
                    block_y_f32,
                    is_dimmed_block,
                    is_selected_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &list_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    block_cache,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut citation_rects,
                    &mut caret_viewport_rect,
                )
            }

            BlockData::BibliographyEntry { .. } => {
                let bib_typo = effective_block_typography(data, &frame_typo)
                    .expect("BibliographyEntry must have prose typography");
                let effective_labels_epoch = if block_arc.citations.is_empty() {
                    0
                } else {
                    params.labels_epoch
                };
                let h = render_prose_block(
                    data,
                    block_arc.generation,
                    effective_labels_epoch,
                    block_idx,
                    None,
                    margin_x,
                    block_y_f32,
                    is_dimmed_block,
                    is_selected_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &bib_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    block_cache,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut citation_rects,
                    &mut caret_viewport_rect,
                );
                if is_active {
                    caret_viewport_rect = Rect {
                        x: margin_x,
                        y: block_y_f32,
                        width: 2.0,
                        height: (h - 10.0).max(18.0),
                    };
                    push_rect(
                        &mut quads,
                        &mut rect_count,
                        margin_x - 8.0,
                        block_y_f32 + 2.0,
                        2.0,
                        (h - 10.0).max(18.0),
                        palette.accent,
                        scale,
                    );
                }
                h
            }

            BlockData::Text { .. } | BlockData::Heading { .. } => {
                let effective_labels_epoch = if block_arc.citations.is_empty() {
                    0
                } else {
                    params.labels_epoch
                };
                render_prose_block(
                    data,
                    block_arc.generation,
                    effective_labels_epoch,
                    block_idx,
                    cursor_in_block,
                    margin_x,
                    block_y_f32,
                    is_dimmed_block,
                    is_selected_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &frame_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    block_cache,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut citation_rects,
                    &mut caret_viewport_rect,
                )
            }
        };

        if let Some(slot) = selected_bg_slot {
            let bg_h = (measured_height - 4.0).max(24.0);
            quads[slot].pos_size = [
                ((margin_x - 8.0) * scale).round(),
                ((block_y_f32 - 3.0) * scale).round(),
                ((measure + 16.0) * scale).round().max(1.0),
                (bg_h * scale).round().max(1.0),
            ];
        }

        let grip_y = match data {
            BlockData::Heading { level, .. } => {
                let scale_h = match *level {
                    1 => 1.72,
                    2 => 1.42,
                    3 => 1.22,
                    _ => 1.08,
                };
                let lh = frame_typo.font_size_px * scale_h * frame_typo.line_height_mult;
                block_y_f32 + (lh * 0.5 - 12.0).max(2.0)
            }
            BlockData::Code { .. }
            | BlockData::Latex { .. }
            | BlockData::Table { .. }
            | BlockData::Image { .. } => block_y_f32 + 6.0,
            BlockData::Divider => block_y_f32 + 2.0,
            _ => block_y_f32 + 2.0,
        };

        block_rects.push(VisibleBlockRect {
            block_idx,
            block_type: data.block_type(),
            x: margin_x,
            y: block_y_f32,
            width: measure,
            height: measured_height,
            content_indent_x: indent_x,
            content_top_pad_y: top_inner_y,
            grip_y,
        });

        measured_updates.push((block_idx, block_arc.generation, measured_height));
        running_y += f64::from(measured_height);
        block_idx += 1;
    }

    let visible = visible_start..block_idx;

    // Apply synchronous measured heights back to the BlockSumTree for exact scrollbar stability.
    for (idx, generation, height) in measured_updates {
        let _ = doc.apply_measured_height(idx, generation, height);
    }

    // 3. Draw horizontal drop-target indicator line when reordering blocks via the left gripper.
    if let Some(drop_y) = params.drop_indicator_y {
        push_rect(
            &mut quads,
            &mut rect_count,
            margin_x - 6.0,
            drop_y - 1.5,
            measure + 12.0,
            3.0,
            palette.accent,
            scale,
        );
        push_rect(
            &mut quads,
            &mut rect_count,
            margin_x - 10.0,
            drop_y - 3.5,
            7.0,
            7.0,
            palette.accent,
            scale,
        );
    }

    // 4. Draw IME preedit underline and crisp vertical caret ONLY when the active block and caret
    // are actually inside the visible viewport and no whole-block selection is active.
    let caret_in_viewport = caret_visible
        && caret_viewport_rect.y + caret_viewport_rect.height > 0.0
        && caret_viewport_rect.y < params.viewport_height;
    if params.show_caret && caret_in_viewport && params.selected_blocks.is_empty() {
        if let Some(ref preedit) = params.ime_preedit
            && !preedit.is_empty()
        {
            let preedit_w =
                (preedit.chars().count() as f32 * frame_typo.font_size_px * 0.55).max(16.0);
            push_rect(
                &mut quads,
                &mut rect_count,
                caret_viewport_rect.x,
                caret_viewport_rect.y + caret_viewport_rect.height - 2.0,
                preedit_w,
                2.0,
                palette.accent,
                scale,
            );
        }
        push_rect(
            &mut quads,
            &mut rect_count,
            caret_viewport_rect.x,
            caret_viewport_rect.y + 2.0,
            2.0,
            (caret_viewport_rect.height - 4.0).max(14.0),
            palette.caret,
            scale,
        );
    }

    PreparedDocumentFrame {
        quads,
        visible_blocks: visible,
        block_rects,
        image_rects,
        citation_rects,
        caret_viewport_rect,
        target_scroll_y,
        glyph_count,
        rect_count,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_prose_block<F>(
    data: &BlockData,
    block_generation: u64,
    effective_labels_epoch: u64,
    block_idx: usize,
    cursor_in_block: Option<usize>,
    origin_x: f32,
    origin_y: f32,
    is_dimmed_block: bool,
    is_selected_block: bool,
    selection: &Option<Range<DocPos>>,
    search_match: &Option<Range<DocPos>>,
    palette: &ThemePalette,
    params: &DocumentFrameParams,
    typo: &TypographyConfig,
    layout_engine: &mut ParagraphLayoutEngine,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    block_cache: &UiBlockCache,
    resolve_citation: &F,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
    citation_rects: &mut Vec<VisibleCitationRect>,
    caret_viewport_rect: &mut Rect,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let scale = params.scale_factor.max(0.5);
    let cache_key = BlockCacheKey::new(block_generation, effective_labels_epoch, typo);
    let has_selection_overlap = selection
        .as_ref()
        .is_some_and(|r| r.start.block <= block_idx && block_idx <= r.end.block);
    let has_search_overlap = search_match
        .as_ref()
        .is_some_and(|r| r.start.block <= block_idx && block_idx <= r.end.block);
    let focused_spell_range = params
        .spell
        .focused_issue
        .as_ref()
        .and_then(|(b, r)| (*b == block_idx).then_some(r.clone()));
    let spell_spans: Option<Arc<[SpellSpan]>> = if params.spell.enabled {
        params
            .spell
            .cache
            .as_ref()
            .and_then(|c| c.block_spans(block_generation, params.spell.dict_epoch))
    } else {
        None
    };
    let spell_slice: &[SpellSpan] = spell_spans.as_deref().unwrap_or(&[]);

    // Three-state fast path for inactive, unhighlighted prose blocks:
    // NotCached -> shape + emit Full, Shaped -> emit Full, Full -> shift & copy quads only.
    if cursor_in_block.is_none()
        && !has_selection_overlap
        && !has_search_overlap
        && focused_spell_range.is_none()
    {
        let ox_phys = origin_x * scale;
        let ox_floor = ox_phys.floor();
        let ox_frac = ox_phys - ox_floor;
        let oy_round = (origin_y * scale).round();
        let mut style_key = BlockQuadStyleKey {
            theme: params.theme,
            scale_bits: scale.to_bits(),
            raster_mode: params.raster_mode,
            atlas_epoch: atlas.epoch(),
            is_dimmed_block,
            is_selected_block,
            origin_x_frac_bits: ox_frac.to_bits(),
            has_math_engine: math_engine.is_some(),
            spell_state_hash: hash_spell_spans(spell_slice),
        };

        let (laid, full) = match block_cache.lookup(cache_key, style_key) {
            BlockCacheLookup::Full { layout, full, .. } => (layout, full),
            BlockCacheLookup::Shaped { projection, layout } => {
                let (final_epoch, built) = emit_static_block_quads(
                    &projection,
                    &layout,
                    ox_frac / scale,
                    is_dimmed_block,
                    is_selected_block,
                    spell_slice,
                    palette,
                    typo,
                    scale,
                    params.raster_mode,
                    math_engine,
                    atlas,
                );
                style_key.atlas_epoch = final_epoch;
                block_cache.promote_full(
                    cache_key,
                    style_key,
                    projection,
                    Arc::clone(&layout),
                    Arc::clone(&built),
                );
                (layout, built)
            }
            BlockCacheLookup::NotCached => {
                let projection = Arc::new(project_block_data(data, None, resolve_citation));
                let layout = layout_engine.layout_projection_cached(&projection, typo);
                let (final_epoch, built) = emit_static_block_quads(
                    &projection,
                    &layout,
                    ox_frac / scale,
                    is_dimmed_block,
                    is_selected_block,
                    spell_slice,
                    palette,
                    typo,
                    scale,
                    params.raster_mode,
                    math_engine,
                    atlas,
                );
                style_key.atlas_epoch = final_epoch;
                block_cache.promote_full(
                    cache_key,
                    style_key,
                    projection,
                    Arc::clone(&layout),
                    Arc::clone(&built),
                );
                (layout, built)
            }
        };

        append_shifted_cached_quads(
            &full,
            ox_floor,
            oy_round,
            origin_x,
            origin_y,
            block_idx,
            quads,
            rect_count,
            glyph_count,
            citation_rects,
        );
        return laid.total_height;
    }

    // Live overlay path (active cursor block, or inactive block overlapping a selection/search):
    // Inactive blocks still reuse Shaped from block_cache without modifying static Full entries.
    let (proj, laid) = if cursor_in_block.is_none() {
        if let Some(hit) = block_cache.lookup_shaped(cache_key) {
            hit
        } else {
            let p = Arc::new(project_block_data(data, None, resolve_citation));
            let l = layout_engine.layout_projection_cached(&p, typo);
            block_cache.promote_shaped(cache_key, Arc::clone(&p), Arc::clone(&l));
            (p, l)
        }
    } else {
        let p = Arc::new(project_block_data(data, cursor_in_block, resolve_citation));
        let l = layout_engine.layout_projection_cached(&p, typo);
        (p, l)
    };

    let active_sentence_disp: Option<Range<usize>> = if params.focus_dimming
        == FocusDimmingMode::Sentence
        && let Some(raw_c) = cursor_in_block
    {
        let disp_c = proj.raw_to_display(raw_c);
        Some(sentence_range_around(&proj.display_text, disp_c))
    } else {
        None
    };

    let raw_len = data.editable_len();
    let sel_disp = selection
        .as_ref()
        .and_then(|r| intersect_docpos_to_display(r, block_idx, raw_len, &proj));
    let search_disp = search_match
        .as_ref()
        .and_then(|r| intersect_docpos_to_display(r, block_idx, raw_len, &proj));
    let spell_focus_disp = focused_spell_range.as_ref().map(|r| {
        let s = proj.raw_to_display(r.start.min(raw_len));
        let e = proj.raw_to_display(r.end.min(raw_len));
        s..e
    });

    let sel_covers_whole_empty = selection
        .as_ref()
        .is_some_and(|r| raw_len == 0 && r.start.block <= block_idx && r.end.block > block_idx);

    for line in &laid.lines {
        if let Some(ref sfr) = spell_focus_disp {
            emit_range_highlight(
                line,
                sfr,
                origin_x,
                origin_y,
                palette.spell_focus_bg,
                scale,
                quads,
                rect_count,
            );
        }
        if let Some(ref sr) = sel_disp {
            emit_range_highlight(
                line,
                sr,
                origin_x,
                origin_y,
                palette.selection,
                scale,
                quads,
                rect_count,
            );
        } else if sel_covers_whole_empty {
            push_rect(
                quads,
                rect_count,
                origin_x,
                origin_y + line.y_top,
                10.0,
                line.line_height,
                palette.selection,
                scale,
            );
        }
        if let Some(ref mr) = search_disp {
            emit_range_highlight(
                line,
                mr,
                origin_x,
                origin_y,
                palette.search_match,
                scale,
                quads,
                rect_count,
            );
        }

        emit_inline_code_pills(
            line,
            origin_x,
            origin_y,
            palette.code_bg,
            scale,
            quads,
            rect_count,
        );

        for g in &line.glyphs {
            let dimmed_sentence = active_sentence_disp.as_ref().is_some_and(|sr| {
                g.display_byte_range.end <= sr.start || g.display_byte_range.start >= sr.end
            });
            let in_sel = sel_disp.as_ref().is_some_and(|sr| {
                g.display_byte_range.start < sr.end && g.display_byte_range.end > sr.start
            });
            let bg = if in_sel || is_selected_block {
                palette.selection
            } else if g.style.code {
                palette.code_bg
            } else {
                palette.paper
            };
            let fg = choose_glyph_color(g.style, is_dimmed_block || dimmed_sentence, palette);

            emit_positioned_glyph(
                g,
                origin_x,
                origin_y,
                fg,
                bg,
                scale,
                params.raster_mode,
                atlas,
                quads,
                glyph_count,
            );

            if g.style.strikethrough {
                push_rect(
                    quads,
                    rect_count,
                    origin_x + g.x,
                    origin_y + line.baseline_y - g.font_size * 0.28,
                    g.advance,
                    1.2,
                    fg,
                    scale,
                );
            }
            if g.style.link {
                push_rect(
                    quads,
                    rect_count,
                    origin_x + g.x,
                    origin_y + line.baseline_y + 2.5,
                    g.advance,
                    1.0,
                    palette.accent,
                    scale,
                );
            }
        }

        for ib in &line.inline_boxes {
            match &ib.object {
                folio_core::InlineObject::Math { tex } => {
                    if let Some(math_eng) = math_engine {
                        let ml = math_eng.layout(tex, typo.font_size_px, false);
                        let fg = if is_dimmed_block {
                            palette.dimmed_ink
                        } else {
                            palette.ink
                        };
                        emit_math_layout(
                            &ml,
                            origin_x + ib.rect.x,
                            origin_y + ib.baseline_y,
                            fg,
                            palette.paper,
                            scale,
                            params.raster_mode,
                            atlas,
                            quads,
                            rect_count,
                            glyph_count,
                        );
                    }
                }
                folio_core::InlineObject::Image { .. } => {
                    push_rect(
                        quads,
                        rect_count,
                        origin_x + ib.rect.x,
                        origin_y + ib.rect.y,
                        ib.rect.width,
                        ib.rect.height,
                        palette.code_bg,
                        scale,
                    );
                }
            }
        }
    }

    if !proj.citations.is_empty() {
        for cspan in &proj.citations {
            for line in &laid.lines {
                let mut min_x = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                for g in &line.glyphs {
                    if g.display_byte_range.start < cspan.display_range.end
                        && g.display_byte_range.end > cspan.display_range.start
                    {
                        min_x = min_x.min(g.x);
                        max_x = max_x.max(g.x + g.advance);
                    }
                }
                if min_x.is_finite() && max_x > min_x {
                    citation_rects.push(VisibleCitationRect {
                        block_idx,
                        keys: cspan.keys.clone(),
                        x: origin_x + min_x,
                        y: origin_y + line.y_top,
                        width: (max_x - min_x).max(8.0),
                        height: line.line_height.max(16.0),
                    });
                }
            }
        }
    }

    if !spell_slice.is_empty() {
        emit_spell_underlines(
            &proj,
            &laid,
            spell_slice,
            cursor_in_block,
            focused_spell_range.as_ref(),
            origin_x,
            origin_y,
            palette.spell_error,
            scale,
            quads,
            rect_count,
        );
    }

    if let Some(raw_c) = cursor_in_block {
        let disp_c = proj.raw_to_display(raw_c);
        let local = laid.caret_rect_for_display_byte(disp_c);
        *caret_viewport_rect = Rect {
            x: origin_x + local.x,
            y: origin_y + local.y,
            width: local.width,
            height: local.height,
        };

        if let Some(ref ghost) = params.spell.active_ghost
            && ghost.block == block_idx
            && ghost.word_raw_range.end == raw_c
        {
            emit_active_word_ghost(
                ghost,
                &laid,
                local,
                origin_x,
                origin_y,
                typo,
                palette,
                scale,
                params.raster_mode,
                layout_engine,
                atlas,
                quads,
                rect_count,
                glyph_count,
            );
        }
    }

    laid.total_height
}

/// Emits block-local GPU quads and inline citation rects for an inactive prose block, retrying
/// once if `GlyphAtlas::clear()` fires mid-block so no `Full` cache entry ever holds mixed-epoch UVs.
#[allow(clippy::too_many_arguments)]
fn emit_static_block_quads(
    proj: &folio_core::DisplayProjection,
    laid: &PositionedParagraph,
    local_origin_x: f32,
    is_dimmed_block: bool,
    is_selected_block: bool,
    spell_spans: &[SpellSpan],
    palette: &ThemePalette,
    typo: &TypographyConfig,
    scale: f32,
    raster_mode: RasterMode,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
) -> (u64, Arc<CachedBlockQuads>) {
    for _attempt in 0..2 {
        let epoch_before = atlas.epoch();
        let built = emit_static_block_quads_once(
            proj,
            laid,
            local_origin_x,
            is_dimmed_block,
            is_selected_block,
            spell_spans,
            palette,
            typo,
            scale,
            raster_mode,
            math_engine,
            atlas,
        );
        if atlas.epoch() == epoch_before {
            return (epoch_before, Arc::new(built));
        }
    }
    let final_epoch = atlas.epoch();
    let built = emit_static_block_quads_once(
        proj,
        laid,
        local_origin_x,
        is_dimmed_block,
        is_selected_block,
        spell_spans,
        palette,
        typo,
        scale,
        raster_mode,
        math_engine,
        atlas,
    );
    (final_epoch, Arc::new(built))
}

#[allow(clippy::too_many_arguments)]
fn emit_static_block_quads_once(
    proj: &folio_core::DisplayProjection,
    laid: &PositionedParagraph,
    local_origin_x: f32,
    is_dimmed_block: bool,
    is_selected_block: bool,
    spell_spans: &[SpellSpan],
    palette: &ThemePalette,
    typo: &TypographyConfig,
    scale: f32,
    raster_mode: RasterMode,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
) -> CachedBlockQuads {
    let est_glyphs: usize = laid.lines.iter().map(|l| l.glyphs.len()).sum();
    let mut quads = Vec::with_capacity(est_glyphs + 8);
    let mut rect_count = 0usize;
    let mut glyph_count = 0usize;
    let mut citation_rects = Vec::new();

    for line in &laid.lines {
        emit_inline_code_pills(
            line,
            local_origin_x,
            0.0,
            palette.code_bg,
            scale,
            &mut quads,
            &mut rect_count,
        );

        for g in &line.glyphs {
            let bg = if is_selected_block {
                palette.selection
            } else if g.style.code {
                palette.code_bg
            } else {
                palette.paper
            };
            let fg = choose_glyph_color(g.style, is_dimmed_block, palette);

            emit_positioned_glyph(
                g,
                local_origin_x,
                0.0,
                fg,
                bg,
                scale,
                raster_mode,
                atlas,
                &mut quads,
                &mut glyph_count,
            );

            if g.style.strikethrough {
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    local_origin_x + g.x,
                    line.baseline_y - g.font_size * 0.28,
                    g.advance,
                    1.2,
                    fg,
                    scale,
                );
            }
            if g.style.link {
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    local_origin_x + g.x,
                    line.baseline_y + 2.5,
                    g.advance,
                    1.0,
                    palette.accent,
                    scale,
                );
            }
        }

        for ib in &line.inline_boxes {
            match &ib.object {
                folio_core::InlineObject::Math { tex } => {
                    if let Some(math_eng) = math_engine {
                        let ml = math_eng.layout(tex, typo.font_size_px, false);
                        let fg = if is_dimmed_block {
                            palette.dimmed_ink
                        } else {
                            palette.ink
                        };
                        emit_math_layout(
                            &ml,
                            local_origin_x + ib.rect.x,
                            ib.baseline_y,
                            fg,
                            palette.paper,
                            scale,
                            raster_mode,
                            atlas,
                            &mut quads,
                            &mut rect_count,
                            &mut glyph_count,
                        );
                    }
                }
                folio_core::InlineObject::Image { .. } => {
                    push_rect(
                        &mut quads,
                        &mut rect_count,
                        local_origin_x + ib.rect.x,
                        ib.rect.y,
                        ib.rect.width,
                        ib.rect.height,
                        palette.code_bg,
                        scale,
                    );
                }
            }
        }
    }

    if !proj.citations.is_empty() {
        for cspan in &proj.citations {
            for line in &laid.lines {
                let mut min_x = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                for g in &line.glyphs {
                    if g.display_byte_range.start < cspan.display_range.end
                        && g.display_byte_range.end > cspan.display_range.start
                    {
                        min_x = min_x.min(g.x);
                        max_x = max_x.max(g.x + g.advance);
                    }
                }
                if min_x.is_finite() && max_x > min_x {
                    citation_rects.push(LocalCitationRect {
                        keys: cspan.keys.clone(),
                        x: min_x,
                        y: line.y_top,
                        width: (max_x - min_x).max(8.0),
                        height: line.line_height.max(16.0),
                    });
                }
            }
        }
    }

    if !spell_spans.is_empty() {
        emit_spell_underlines(
            proj,
            laid,
            spell_spans,
            None,
            None,
            local_origin_x,
            0.0,
            palette.spell_error,
            scale,
            &mut quads,
            &mut rect_count,
        );
    }

    CachedBlockQuads {
        quads,
        glyph_count,
        rect_count,
        citation_rects,
    }
}

fn hash_spell_spans(spans: &[SpellSpan]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for sp in spans {
        for v in [sp.raw_range.start as u64, sp.raw_range.end as u64] {
            h ^= v;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    if h == 0 { 1 } else { h }
}

#[allow(clippy::too_many_arguments)]
fn emit_spell_underlines(
    proj: &folio_core::DisplayProjection,
    laid: &PositionedParagraph,
    spans: &[SpellSpan],
    cursor_in_block: Option<usize>,
    focused_range: Option<&Range<usize>>,
    origin_x: f32,
    origin_y: f32,
    color: [f32; 4],
    scale: f32,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
) {
    for sp in spans {
        let is_focused = focused_range.is_some_and(|fr| fr == &sp.raw_range);
        if !is_focused
            && let Some(raw_c) = cursor_in_block
            && sp.raw_range.start <= raw_c
            && raw_c <= sp.raw_range.end
        {
            // Suppress wavy underline on the word actively being typed under the caret.
            continue;
        }
        let disp_start = proj.raw_to_display(sp.raw_range.start);
        let disp_end = proj.raw_to_display(sp.raw_range.end);
        if disp_start >= disp_end {
            continue;
        }
        for line in &laid.lines {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            for g in &line.glyphs {
                if g.display_byte_range.start < disp_end && g.display_byte_range.end > disp_start {
                    min_x = min_x.min(g.x);
                    max_x = max_x.max(g.x + g.advance);
                }
            }
            if min_x.is_finite() && max_x > min_x {
                push_wavy_underline(
                    quads,
                    rect_count,
                    origin_x + min_x,
                    origin_y + line.baseline_y + 1.8,
                    max_x - min_x,
                    color,
                    scale,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_wavy_underline(
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    x: f32,
    y: f32,
    w: f32,
    color: [f32; 4],
    scale: f32,
) {
    let w_phys = (w * scale).max(2.0);
    let h_phys = (3.6 * scale).max(3.6);
    let x_phys = (x * scale).round();
    let y_phys = (y * scale).round();
    quads.push(GpuQuad {
        pos_size: [x_phys, y_phys, w_phys, h_phys],
        uv_rect: [0.0, 0.0, w_phys, h_phys],
        fg_color: color,
        bg_color: [5.5 * scale, 0.68 * scale, h_phys, 0.0],
        kind: 3,
        _pad: [0; 3],
    });
    *rect_count += 1;
}

#[allow(clippy::too_many_arguments)]
fn emit_active_word_ghost(
    ghost: &ActiveWordGhost,
    laid: &PositionedParagraph,
    local_caret: Rect,
    origin_x: f32,
    origin_y: f32,
    typo: &TypographyConfig,
    palette: &ThemePalette,
    scale: f32,
    raster_mode: RasterMode,
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
) {
    let text = ghost.display_ghost_text();
    if text.is_empty() {
        return;
    }

    // Locate the line containing the caret so ghost glyphs sit on the exact same baseline.
    let active_line = laid.lines.iter().min_by(|a, b| {
        let da = (a.y_top - local_caret.y).abs();
        let db = (b.y_top - local_caret.y).abs();
        da.total_cmp(&db)
    });
    let Some(line) = active_line else {
        return;
    };

    let has_trailing_glyphs = line
        .glyphs
        .iter()
        .any(|g| g.x >= local_caret.x - 0.5 && g.advance > 0.0);

    let mut ghost_typo = typo.clone();
    ghost_typo.alignment = AlignmentMode::RaggedRight;
    ghost_typo.enable_hyphenation = false;
    ghost_typo.measure_px = 600.0;

    let ghost_proj = project_block_data(&BlockData::text(&text), None, |_| None);
    let ghost_laid = layout_engine.layout_projection(&ghost_proj, &ghost_typo);
    let Some(g_line) = ghost_laid.lines.first() else {
        return;
    };

    let ghost_w: f32 = g_line.glyphs.last().map(|g| g.x + g.advance).unwrap_or(0.0);
    if ghost_w <= 0.5 {
        return;
    }

    let ghost_x = origin_x + local_caret.x + 2.0;
    let baseline_shift_y = origin_y + line.baseline_y - g_line.baseline_y;

    // When editing mid-line (glyphs exist to the right of the caret) or showing an autocorrect
    // hint, back the ghost with a subtle paper pill so it never collides visually with prose.
    let bg_color = if has_trailing_glyphs || ghost.kind == GhostKind::Autocorrect {
        let pad_x = 4.0;
        let pill_x = ghost_x - pad_x * 0.5;
        let pill_y = origin_y + line.y_top + 2.0;
        let pill_w = ghost_w + pad_x * 1.5;
        let pill_h = (line.line_height - 4.0).max(16.0);
        push_rect(
            quads,
            rect_count,
            pill_x - 1.0,
            pill_y - 1.0,
            pill_w + 2.0,
            pill_h + 2.0,
            palette.border,
            scale,
        );
        push_rect(
            quads,
            rect_count,
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            palette.paper,
            scale,
        );
        palette.paper
    } else {
        palette.paper
    };

    let fg_color = match ghost.kind {
        GhostKind::Completion => palette.dimmed_ink,
        GhostKind::Autocorrect => palette.muted_ink,
    };

    for g in &g_line.glyphs {
        emit_positioned_glyph(
            g,
            ghost_x,
            baseline_shift_y,
            fg_color,
            bg_color,
            scale,
            raster_mode,
            atlas,
            quads,
            glyph_count,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn append_shifted_cached_quads(
    cached: &CachedBlockQuads,
    shift_x_phys: f32,
    shift_y_phys: f32,
    origin_x_logical: f32,
    origin_y_logical: f32,
    block_idx: usize,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
    citation_rects: &mut Vec<VisibleCitationRect>,
) {
    quads.reserve(cached.quads.len());
    for q in &cached.quads {
        let mut shifted = *q;
        shifted.pos_size[0] += shift_x_phys;
        shifted.pos_size[1] += shift_y_phys;
        quads.push(shifted);
    }
    *rect_count += cached.rect_count;
    *glyph_count += cached.glyph_count;
    for cr in &cached.citation_rects {
        citation_rects.push(VisibleCitationRect {
            block_idx,
            keys: cr.keys.clone(),
            x: origin_x_logical + cr.x,
            y: origin_y_logical + cr.y,
            width: cr.width,
            height: cr.height,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_framed_editable_block(
    data: &BlockData,
    badge: &str,
    block_idx: usize,
    cursor_in_block: Option<usize>,
    origin_x: f32,
    origin_y: f32,
    measure: f32,
    is_dimmed_block: bool,
    selection: &Option<Range<DocPos>>,
    search_match: &Option<Range<DocPos>>,
    palette: &ThemePalette,
    params: &DocumentFrameParams,
    code_typo: &TypographyConfig,
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
    caret_viewport_rect: &mut Rect,
) -> f32 {
    let scale = params.scale_factor.max(0.5);
    let proj = project_block_data(data, cursor_in_block, |_| None);
    let laid = layout_engine.layout_projection_cached(&proj, code_typo);
    let pad = 14.0_f32;
    let content_h = (laid.total_height - laid.paragraph_gap_px).max(code_typo.font_size_px * 1.5);
    let box_h = content_h + pad * 2.0;

    // Tinted frame background + subtle border.
    push_rect(
        quads,
        rect_count,
        origin_x,
        origin_y,
        measure,
        box_h,
        palette.code_bg,
        scale,
    );
    let border_col = if cursor_in_block.is_some() {
        palette.accent
    } else {
        palette.border
    };
    push_rect(
        quads, rect_count, origin_x, origin_y, measure, 1.0, border_col, scale,
    );
    push_rect(
        quads,
        rect_count,
        origin_x,
        origin_y + box_h - 1.0,
        measure,
        1.0,
        border_col,
        scale,
    );
    push_rect(
        quads, rect_count, origin_x, origin_y, 1.0, box_h, border_col, scale,
    );
    push_rect(
        quads,
        rect_count,
        origin_x + measure - 1.0,
        origin_y,
        1.0,
        box_h,
        border_col,
        scale,
    );

    // Subtle top-right block type / language badge.
    if !badge.is_empty() {
        let mut badge_typo = code_typo.clone();
        badge_typo.font_size_px = 11.0;
        badge_typo.measure_px = 120.0;
        let bl = layout_engine.layout_plain(badge, &badge_typo);
        if let Some(first_line) = bl.lines.first() {
            let bx = (origin_x + measure - first_line.width - 10.0).max(origin_x + 10.0);
            for g in &first_line.glyphs {
                emit_positioned_glyph(
                    g,
                    bx,
                    origin_y + 4.0,
                    palette.muted_ink,
                    palette.code_bg,
                    scale,
                    params.raster_mode,
                    atlas,
                    quads,
                    glyph_count,
                );
            }
        }
    }

    let raw_len = data.editable_len();
    let sel_disp = selection
        .as_ref()
        .and_then(|r| intersect_docpos_to_display(r, block_idx, raw_len, &proj));
    let search_disp = search_match
        .as_ref()
        .and_then(|r| intersect_docpos_to_display(r, block_idx, raw_len, &proj));

    let fg = if is_dimmed_block {
        palette.dimmed_ink
    } else {
        palette.ink
    };

    for line in &laid.lines {
        if let Some(ref sr) = sel_disp {
            emit_range_highlight(
                line,
                sr,
                origin_x + pad,
                origin_y + pad,
                palette.selection,
                scale,
                quads,
                rect_count,
            );
        }
        if let Some(ref mr) = search_disp {
            emit_range_highlight(
                line,
                mr,
                origin_x + pad,
                origin_y + pad,
                palette.search_match,
                scale,
                quads,
                rect_count,
            );
        }
        for g in &line.glyphs {
            emit_positioned_glyph(
                g,
                origin_x + pad,
                origin_y + pad,
                fg,
                palette.code_bg,
                scale,
                params.raster_mode,
                atlas,
                quads,
                glyph_count,
            );
        }
    }

    if let Some(raw_c) = cursor_in_block {
        let disp_c = proj.raw_to_display(raw_c);
        let local = laid.caret_rect_for_display_byte(disp_c);
        *caret_viewport_rect = Rect {
            x: origin_x + pad + local.x,
            y: origin_y + pad + local.y,
            width: local.width,
            height: local.height,
        };
    }

    box_h + 14.0
}

#[allow(clippy::too_many_arguments)]
fn render_latex_display(
    tex: &str,
    margin_x: f32,
    block_y: f32,
    measure: f32,
    is_dimmed_block: bool,
    palette: &ThemePalette,
    frame_typo: &TypographyConfig,
    raster_mode: RasterMode,
    scale: f32,
    layout_engine: &mut ParagraphLayoutEngine,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
) -> f32 {
    if tex.trim().is_empty() {
        let h = 44.0_f32;
        push_rect(
            quads,
            rect_count,
            margin_x,
            block_y,
            measure,
            h,
            palette.code_bg,
            scale,
        );
        let mut ph_typo = frame_typo.clone();
        ph_typo.font_size_px = 13.5;
        ph_typo.alignment = AlignmentMode::RaggedRight;
        ph_typo.measure_px = (measure - 24.0).max(120.0);
        let laid =
            layout_engine.layout_plain("Empty LaTeX block (click to write equation)", &ph_typo);
        if let Some(line) = laid.lines.first() {
            for g in &line.glyphs {
                emit_positioned_glyph(
                    g,
                    margin_x + 14.0,
                    block_y + 10.0,
                    palette.muted_ink,
                    palette.code_bg,
                    scale,
                    raster_mode,
                    atlas,
                    quads,
                    glyph_count,
                );
            }
        }
        return h + 14.0;
    }

    if let Some(math_eng) = math_engine {
        let ml = math_eng.layout(tex, frame_typo.font_size_px * 1.15, true);
        let h = (ml.total_height() + 28.0).max(40.0);
        let origin_x = margin_x + ((measure - ml.width) * 0.5).max(0.0);
        let baseline_y = block_y + 12.0 + ml.ascent;
        let fg = if is_dimmed_block {
            palette.dimmed_ink
        } else {
            palette.ink
        };
        emit_math_layout(
            &ml,
            origin_x,
            baseline_y,
            fg,
            palette.paper,
            scale,
            raster_mode,
            atlas,
            quads,
            rect_count,
            glyph_count,
        );
        h
    } else {
        44.0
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

#[allow(clippy::too_many_arguments)]
fn render_image_block(
    block_idx: usize,
    alt: &str,
    path: &str,
    margin_x: f32,
    block_y: f32,
    measure: f32,
    is_active: bool,
    is_dimmed_block: bool,
    is_selected_block: bool,
    image_dimensions: &HashMap<String, (u32, u32)>,
    palette: &ThemePalette,
    frame_typo: &TypographyConfig,
    raster_mode: RasterMode,
    scale: f32,
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
    image_rects: &mut Vec<VisibleImageRect>,
) -> f32 {
    let trimmed_path = path.trim();
    if !trimmed_path.is_empty()
        && let Some(&(nat_w, nat_h)) = image_dimensions.get(trimmed_path)
        && nat_w > 0
        && nat_h > 0
    {
        let (img_x, img_y, img_w, img_h) =
            compute_image_display_rect(margin_x, measure, block_y, nat_w, nat_h);

        // Subtle frame background and crisp border (accented when focused).
        let border_col = if is_active || is_selected_block {
            palette.accent
        } else {
            palette.border
        };
        let border_w = if is_active || is_selected_block {
            2.0
        } else {
            1.0
        };
        push_rect(
            quads,
            rect_count,
            img_x - border_w,
            img_y - border_w,
            img_w + border_w * 2.0,
            img_h + border_w * 2.0,
            border_col,
            scale,
        );
        push_rect(
            quads,
            rect_count,
            img_x,
            img_y,
            img_w,
            img_h,
            palette.code_bg,
            scale,
        );

        image_rects.push(VisibleImageRect {
            block_idx,
            path: trimmed_path.to_owned(),
            x: img_x,
            y: img_y,
            width: img_w,
            height: img_h,
        });

        let caption = alt.trim();
        if !caption.is_empty() {
            let mut cap_typo = frame_typo.clone();
            cap_typo.font_size_px = 12.5;
            cap_typo.alignment = AlignmentMode::RaggedRight;
            cap_typo.measure_px = measure;
            let laid = layout_engine.layout_plain(caption, &cap_typo);
            let cap_bg = if is_selected_block {
                palette.selection
            } else {
                palette.paper
            };
            if let Some(line) = laid.lines.first() {
                let cx = margin_x + ((measure - line.width) * 0.5).max(0.0);
                for g in &line.glyphs {
                    emit_positioned_glyph(
                        g,
                        cx,
                        img_y + img_h + 6.0,
                        palette.muted_ink,
                        cap_bg,
                        scale,
                        raster_mode,
                        atlas,
                        quads,
                        glyph_count,
                    );
                }
            }
            return img_h + 40.0;
        }
        return img_h + 20.0;
    }

    let h = 68.0_f32;
    let border_col = if is_active || is_selected_block {
        palette.accent
    } else {
        palette.border
    };
    push_rect(
        quads,
        rect_count,
        margin_x,
        block_y,
        measure,
        h,
        palette.code_bg,
        scale,
    );
    push_rect(
        quads, rect_count, margin_x, block_y, measure, 1.0, border_col, scale,
    );
    push_rect(
        quads,
        rect_count,
        margin_x,
        block_y + h - 1.0,
        measure,
        1.0,
        border_col,
        scale,
    );
    push_rect(
        quads, rect_count, margin_x, block_y, 1.0, h, border_col, scale,
    );
    push_rect(
        quads,
        rect_count,
        margin_x + measure - 1.0,
        block_y,
        1.0,
        h,
        border_col,
        scale,
    );

    let title = if alt.trim().is_empty() {
        "Image block"
    } else {
        alt.trim()
    };
    let subtitle = if trimmed_path.is_empty() {
        "Hover and click Replace image… to pick an image file"
    } else {
        trimmed_path
    };

    let mut t_typo = frame_typo.clone();
    t_typo.font_size_px = 14.0;
    t_typo.alignment = AlignmentMode::RaggedRight;
    t_typo.measure_px = (measure - 28.0).max(120.0);
    let fg = if is_dimmed_block {
        palette.dimmed_ink
    } else {
        palette.ink
    };
    let l1 = layout_engine.layout_plain(title, &t_typo);
    if let Some(line) = l1.lines.first() {
        for g in &line.glyphs {
            emit_positioned_glyph(
                g,
                margin_x + 14.0,
                block_y + 10.0,
                fg,
                palette.code_bg,
                scale,
                raster_mode,
                atlas,
                quads,
                glyph_count,
            );
        }
    }
    t_typo.font_size_px = 12.0;
    let l2 = layout_engine.layout_plain(subtitle, &t_typo);
    if let Some(line) = l2.lines.first() {
        for g in &line.glyphs {
            emit_positioned_glyph(
                g,
                margin_x + 14.0,
                block_y + 36.0,
                palette.muted_ink,
                palette.code_bg,
                scale,
                raster_mode,
                atlas,
                quads,
                glyph_count,
            );
        }
    }
    h + 14.0
}

#[allow(clippy::too_many_arguments)]
fn render_gfm_table(
    headers: &[String],
    rows: &[Vec<String>],
    origin_x: f32,
    origin_y: f32,
    measure: f32,
    is_dimmed_block: bool,
    palette: &ThemePalette,
    frame_typo: &TypographyConfig,
    raster_mode: RasterMode,
    scale: f32,
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
) -> f32 {
    let cols = headers.len().max(1);
    let col_w = measure / cols as f32;
    let row_h = (frame_typo.font_size_px * 1.9).max(30.0);
    let mut cell_typo = frame_typo.clone();
    cell_typo.font_size_px = (frame_typo.font_size_px * 0.88).max(12.0);
    cell_typo.measure_px = (col_w - 16.0).max(40.0);
    cell_typo.alignment = AlignmentMode::RaggedRight;
    cell_typo.enable_hyphenation = false;

    push_rect(
        quads,
        rect_count,
        origin_x,
        origin_y,
        measure,
        row_h,
        palette.chrome_bg,
        scale,
    );

    let fg = if is_dimmed_block {
        palette.dimmed_ink
    } else {
        palette.ink
    };

    for (c_idx, h_text) in headers.iter().enumerate() {
        let cell_x = origin_x + c_idx as f32 * col_w + 10.0;
        let bold_md = format!("**{}**", h_text.trim());
        let data = BlockData::text(bold_md);
        let proj_h = project_block_data(&data, None, |_| None);
        let laid = layout_engine.layout_projection_cached(&proj_h, &cell_typo);
        if let Some(first_line) = laid.lines.first() {
            for g in &first_line.glyphs {
                emit_positioned_glyph(
                    g,
                    cell_x,
                    origin_y + 4.0,
                    fg,
                    palette.chrome_bg,
                    scale,
                    raster_mode,
                    atlas,
                    quads,
                    glyph_count,
                );
            }
        }
    }

    push_rect(
        quads,
        rect_count,
        origin_x,
        origin_y + row_h,
        measure,
        1.5,
        palette.border,
        scale,
    );

    let mut y = origin_y + row_h + 2.0;
    for row in rows {
        for (c_idx, cell_text) in row.iter().enumerate().take(cols) {
            let cell_x = origin_x + c_idx as f32 * col_w + 10.0;
            let data = BlockData::text(cell_text);
            let proj_c = project_block_data(&data, None, |_| None);
            let laid = layout_engine.layout_projection_cached(&proj_c, &cell_typo);
            if let Some(first_line) = laid.lines.first() {
                emit_inline_code_pills(
                    first_line,
                    cell_x,
                    y + 4.0,
                    palette.code_bg,
                    scale,
                    quads,
                    rect_count,
                );
                for g in &first_line.glyphs {
                    let bg = if g.style.code {
                        palette.code_bg
                    } else {
                        palette.paper
                    };
                    emit_positioned_glyph(
                        g,
                        cell_x,
                        y + 4.0,
                        fg,
                        bg,
                        scale,
                        raster_mode,
                        atlas,
                        quads,
                        glyph_count,
                    );
                }
            }
        }
        y += row_h;
        push_rect(
            quads,
            rect_count,
            origin_x,
            y,
            measure,
            1.0,
            palette.border,
            scale,
        );
    }

    (y - origin_y) + 16.0
}

#[allow(clippy::too_many_arguments)]
fn emit_math_layout(
    ml: &MathLayout,
    origin_x: f32,
    baseline_y: f32,
    fg: [f32; 4],
    bg: [f32; 4],
    scale: f32,
    raster_mode: RasterMode,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
) {
    for rule in &ml.rules {
        push_rect(
            quads,
            rect_count,
            origin_x + rule.x,
            baseline_y + rule.y,
            rule.width,
            rule.height.max(1.0),
            fg,
            scale,
        );
    }

    for mg in &ml.glyphs {
        let phys_x = (origin_x + mg.x) * scale;
        let phys_y = (baseline_y + mg.y) * scale;
        let (key, snapped_x) = GlyphKey::from_position(
            &mg.font_data,
            mg.font_index,
            mg.glyph_id,
            mg.font_size * scale,
            phys_x,
            raster_mode,
        );
        if let Some(ag) = atlas.get_or_rasterize(&mg.font_data, key) {
            let (aw, ah) = atlas.dimensions();
            let inv_aw = 1.0 / aw as f32;
            let inv_ah = 1.0 / ah as f32;
            let gx = snapped_x + ag.placement_left as f32;
            let gy = phys_y.round() - ag.placement_top as f32;
            quads.push(GpuQuad {
                pos_size: [gx, gy, ag.width as f32, ag.height as f32],
                uv_rect: [
                    ag.atlas_x as f32 * inv_aw,
                    ag.atlas_y as f32 * inv_ah,
                    (ag.atlas_x + ag.width) as f32 * inv_aw,
                    (ag.atlas_y + ag.height) as f32 * inv_ah,
                ],
                fg_color: fg,
                bg_color: bg,
                kind: if ag.is_lcd { 2 } else { 1 },
                _pad: [0; 3],
            });
            *glyph_count += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_positioned_glyph(
    g: &PositionedGlyph,
    origin_x: f32,
    origin_y: f32,
    fg: [f32; 4],
    bg: [f32; 4],
    scale: f32,
    raster_mode: RasterMode,
    atlas: &mut GlyphAtlas,
    quads: &mut Vec<GpuQuad>,
    glyph_count: &mut usize,
) {
    let phys_x = (origin_x + g.x) * scale;
    let phys_y = (origin_y + g.y) * scale;
    let (key, snapped_x) = GlyphKey::from_position_with_coords(
        &g.font_data,
        g.font_index,
        g.glyph_id,
        g.font_size * scale,
        phys_x,
        raster_mode,
        g.normalized_coords.as_slice(),
    );
    if let Some(ag) =
        atlas.get_or_rasterize_with_coords(&g.font_data, key, g.normalized_coords.as_slice())
    {
        let (aw, ah) = atlas.dimensions();
        let inv_aw = 1.0 / aw as f32;
        let inv_ah = 1.0 / ah as f32;
        let gx = snapped_x + ag.placement_left as f32;
        let gy = phys_y.round() - ag.placement_top as f32;
        quads.push(GpuQuad {
            pos_size: [gx, gy, ag.width as f32, ag.height as f32],
            uv_rect: [
                ag.atlas_x as f32 * inv_aw,
                ag.atlas_y as f32 * inv_ah,
                (ag.atlas_x + ag.width) as f32 * inv_aw,
                (ag.atlas_y + ag.height) as f32 * inv_ah,
            ],
            fg_color: fg,
            bg_color: bg,
            kind: if ag.is_lcd { 2 } else { 1 },
            _pad: [0; 3],
        });
        *glyph_count += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_inline_code_pills(
    line: &folio_typo::PositionedLine,
    origin_x: f32,
    origin_y: f32,
    color: [f32; 4],
    scale: f32,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
) {
    let mut run_start: Option<f32> = None;
    let mut run_end: f32 = 0.0;
    let pad_x = 3.5_f32;
    let pill_y = origin_y + line.y_top + 3.0;
    let pill_h = (line.line_height - 6.0).max(14.0);

    for g in &line.glyphs {
        if g.style.code {
            match run_start {
                Some(_) if g.x - run_end <= 10.0 => {
                    run_end = run_end.max(g.x + g.advance);
                }
                Some(s) => {
                    push_rect(
                        quads,
                        rect_count,
                        origin_x + s - pad_x,
                        pill_y,
                        (run_end - s) + pad_x * 2.0,
                        pill_h,
                        color,
                        scale,
                    );
                    run_start = Some(g.x);
                    run_end = g.x + g.advance;
                }
                None => {
                    run_start = Some(g.x);
                    run_end = g.x + g.advance;
                }
            }
        } else if let Some(s) = run_start.take() {
            push_rect(
                quads,
                rect_count,
                origin_x + s - pad_x,
                pill_y,
                (run_end - s) + pad_x * 2.0,
                pill_h,
                color,
                scale,
            );
        }
    }
    if let Some(s) = run_start {
        push_rect(
            quads,
            rect_count,
            origin_x + s - pad_x,
            pill_y,
            (run_end - s) + pad_x * 2.0,
            pill_h,
            color,
            scale,
        );
    }
}

/// Highlights `range` using `line.caret_spans` so selections advance pixel-by-pixel across
/// every glyph, justified space, trailing space, inline math box, and blank line.
#[allow(clippy::too_many_arguments)]
fn emit_range_highlight(
    line: &folio_typo::PositionedLine,
    range: &Range<usize>,
    origin_x: f32,
    origin_y: f32,
    color: [f32; 4],
    scale: f32,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for span in &line.caret_spans {
        let s = span.display_byte_range.start;
        let e = span.display_byte_range.end;
        if s < range.end && e > range.start {
            let total = (e - s).max(1) as f32;
            let f0 = (range.start.saturating_sub(s) as f32 / total).clamp(0.0, 1.0);
            let f1 = (range.end.min(e).saturating_sub(s) as f32 / total).clamp(0.0, 1.0);
            let sx = span.x_start + (span.x_end - span.x_start) * f0;
            let ex = span.x_start + (span.x_end - span.x_start) * f1;
            min_x = min_x.min(sx);
            max_x = max_x.max(ex);
        }
    }
    if min_x < max_x {
        push_rect(
            quads,
            rect_count,
            origin_x + min_x,
            origin_y + line.y_top,
            max_x - min_x,
            line.line_height,
            color,
            scale,
        );
    } else if line.caret_spans.is_empty()
        && range.start <= line.display_byte_range.start
        && range.end > line.display_byte_range.start
    {
        push_rect(
            quads,
            rect_count,
            origin_x,
            origin_y + line.y_top,
            10.0,
            line.line_height,
            color,
            scale,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn push_rect(
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    scale: f32,
) {
    quads.push(GpuQuad {
        pos_size: [
            x * scale,
            y * scale,
            (w * scale).max(1.0),
            (h * scale).max(1.0),
        ],
        uv_rect: [0.0; 4],
        fg_color: color,
        bg_color: color,
        kind: 0,
        _pad: [0; 3],
    });
    *rect_count += 1;
}

fn choose_glyph_color(style: RunStyle, dimmed: bool, palette: &ThemePalette) -> [f32; 4] {
    if dimmed {
        return palette.dimmed_ink;
    }
    if style.syntax_marker {
        return palette.muted_ink;
    }
    if style.citation || style.link || style.footnote_ref {
        return palette.accent;
    }
    palette.ink
}

fn intersect_docpos_to_display(
    sel: &Range<DocPos>,
    block_idx: usize,
    raw_len: usize,
    proj: &folio_core::DisplayProjection,
) -> Option<Range<usize>> {
    if block_idx < sel.start.block || block_idx > sel.end.block {
        return None;
    }
    let raw_start = if block_idx == sel.start.block {
        sel.start.offset.min(raw_len)
    } else {
        0
    };
    let raw_end = if block_idx == sel.end.block {
        sel.end.offset.min(raw_len)
    } else {
        raw_len
    };
    if raw_start >= raw_end {
        return None;
    }
    let ds = proj.raw_to_display(raw_start);
    let de = proj.raw_to_display(raw_end);
    (ds < de).then_some(ds..de)
}

fn sentence_range_around(text: &str, byte_pos: usize) -> Range<usize> {
    let clamped = byte_pos.min(text.len());
    let mut start = 0usize;
    for (idx, ch) in text[..clamped].char_indices().rev() {
        if matches!(ch, '.' | '!' | '?' | '\n') {
            start = idx + ch.len_utf8();
            break;
        }
    }
    let mut end = text.len();
    for (rel, ch) in text[clamped..].char_indices() {
        if matches!(ch, '.' | '!' | '?' | '\n') {
            end = clamped + rel + ch.len_utf8();
            break;
        }
    }
    start..end
}
