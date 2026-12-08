//! Headless CPU quad and glyph instance builder for the direct wgpu document canvas.

use crate::theme::{PaperTheme, ThemePalette};
use bytemuck::{Pod, Zeroable};
use folio_core::{
    BlockKind, CitationToken, DocumentBuffer, EditorSession, InlineObject, RunStyle, parse_block,
    project_block,
};
use folio_typo::{
    GlyphAtlas, GlyphKey, MathLayout, MathLayoutEngine, ParagraphLayoutEngine, PositionedGlyph,
    RasterMode, Rect, TypographyConfig,
};
use std::ops::Range;

/// Focus dimming intensity outside the active cursor block or sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusDimmingMode {
    #[default]
    Off,
    Paragraph,
    Sentence,
}

impl FocusDimmingMode {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Paragraph => "Paragraph",
            Self::Sentence => "Sentence",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Paragraph,
            Self::Paragraph => Self::Sentence,
            Self::Sentence => Self::Off,
        }
    }
}

/// GPU instance vertex payload shared by solid rectangles (`kind = 0`), grayscale glyphs
/// (`kind = 1`), and RGB LCD subpixel glyphs (`kind = 2`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuQuad {
    /// Destination rect in physical pixels `[x, y, w, h]`.
    pub pos_size: [f32; 4],
    /// Normalized atlas UV rect `[u0, v0, u1, v1]` (unused for solid rects).
    pub uv_rect: [f32; 4],
    /// Foreground sRGB `[r, g, b, a]`.
    pub fg_color: [f32; 4],
    /// Background sRGB `[r, g, b, a]` directly beneath this glyph (for exact WGSL linear-light blending).
    pub bg_color: [f32; 4],
    /// `0 = solid rect`, `1 = grayscale glyph`, `2 = RGB LCD subpixel glyph`.
    pub kind: u32,
    pub _pad: [u32; 3],
}

/// Frame parameters passed into `build_document_frame`.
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
}

/// Complete CPU-prepared frame ready for `DocumentPrimitive::prepare` and GPU draw.
#[derive(Debug, Clone)]
pub struct PreparedDocumentFrame {
    pub quads: Vec<GpuQuad>,
    pub visible_blocks: Range<usize>,
    /// Caret rectangle in logical viewport coordinates (used for IME cursor area & autocomplete popup).
    pub caret_viewport_rect: Rect,
    /// Suggested scroll_y when `typewriter_scroll` is active.
    pub target_scroll_y: f64,
    pub glyph_count: usize,
    pub rect_count: usize,
}

/// Builds GPU quad instances for ONLY the visible blocks in `doc`, updating measured heights
/// in `doc` and rasterizing missing glyphs into `atlas`.
pub fn build_document_frame<F>(
    doc: &mut DocumentBuffer,
    session: &EditorSession,
    layout_engine: &mut ParagraphLayoutEngine,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    params: &DocumentFrameParams,
    resolve_citation: F,
) -> PreparedDocumentFrame
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let palette = params.theme.palette();
    let scale = params.scale_factor.max(0.5);
    let top_pad = 48.0_f32;
    let measure = params
        .typo
        .measure_px
        .min((params.viewport_width - 64.0).max(240.0));
    let margin_x = ((params.viewport_width - measure) * 0.5).max(32.0);

    let mut frame_typo = params.typo.clone();
    frame_typo.measure_px = measure;
    frame_typo.display_scale = 1.0;

    let mut quads = Vec::with_capacity(2048);
    let mut rect_count = 0usize;
    let mut glyph_count = 0usize;

    // 1. Solid paper background covering the entire viewport.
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

    let effective_scroll = params.scroll_y.max(0.0);
    let visible = doc.visible_blocks(
        (effective_scroll - f64::from(top_pad)).max(0.0),
        f64::from(params.viewport_height + top_pad * 2.0),
    );
    let active_block = doc.block_at_byte(session.cursor);
    let selection = session.selection();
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
    let mut target_scroll_y = effective_scroll;

    // 2. Render only the visible blocks (`O(visible)` even on 200,000-word files).
    for block_idx in visible.clone() {
        let block_meta = doc.blocks()[block_idx].clone();
        let block_y = doc.block_y_offset(block_idx) + f64::from(top_pad) - effective_scroll;
        let block_y_f32 = block_y as f32;
        let raw_text = doc.slice_block(block_idx).into_owned();
        let parsed = parse_block(&raw_text);

        let cursor_in_block = if block_idx == active_block {
            Some(session.cursor.saturating_sub(block_meta.byte_range.start).min(raw_text.len()))
        } else {
            None
        };
        let is_dimmed_block =
            params.focus_dimming != FocusDimmingMode::Off && block_idx != active_block;

        let measured_height = match &parsed.kind {
            BlockKind::ThematicBreak => {
                let h = 28.0_f32;
                push_rect(
                    &mut quads,
                    &mut rect_count,
                    margin_x + measure * 0.25,
                    block_y_f32 + h * 0.45,
                    measure * 0.5,
                    1.5,
                    palette.border,
                    scale,
                );
                h
            }
            BlockKind::DisplayMath { tex } if cursor_in_block.is_none() => {
                if let Some(math_eng) = math_engine {
                    let ml = math_eng.layout(tex, frame_typo.font_size_px * 1.15, true);
                    let h = (ml.total_height() + 28.0).max(40.0);
                    let origin_x = margin_x + ((measure - ml.width) * 0.5).max(0.0);
                    let baseline_y = block_y_f32 + 12.0 + ml.ascent;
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
                        params.raster_mode,
                        atlas,
                        &mut quads,
                        &mut rect_count,
                        &mut glyph_count,
                    );
                    h
                } else {
                    render_text_block(
                        &raw_text,
                        &parsed,
                        cursor_in_block,
                        &block_meta.byte_range,
                        margin_x,
                        block_y_f32,
                        is_dimmed_block,
                        &selection,
                        &search_match,
                        &palette,
                        params,
                        &frame_typo,
                        layout_engine,
                        math_engine,
                        atlas,
                        &resolve_citation,
                        &mut quads,
                        &mut rect_count,
                        &mut glyph_count,
                        &mut caret_viewport_rect,
                    )
                }
            }
            BlockKind::Table {
                headers,
                rows,
                ..
            } if cursor_in_block.is_none() => render_gfm_table(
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
            BlockKind::CodeBlock { .. } | BlockKind::Frontmatter { .. } => {
                let mut code_typo = frame_typo.clone();
                code_typo.article_font = folio_typo::ArticleFont::IaWriterMono;
                code_typo.font_size_px = frame_typo.font_size_px * 0.88;
                code_typo.enable_hyphenation = false;
                code_typo.alignment = folio_typo::AlignmentMode::RaggedRight;
                code_typo.measure_px = (measure - 24.0).max(160.0);

                render_code_card(
                    &raw_text,
                    &parsed,
                    cursor_in_block,
                    &block_meta.byte_range,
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
            _ => {
                if matches!(parsed.kind, BlockKind::BlockQuote) {
                    let est_h = block_meta.height();
                    push_rect(
                        &mut quads,
                        &mut rect_count,
                        margin_x,
                        block_y_f32 + 2.0,
                        3.0,
                        (est_h - 14.0).max(18.0),
                        palette.border,
                        scale,
                    );
                }
                let is_unordered_list =
                    matches!(parsed.kind, BlockKind::ListItem { ordered: false, .. });
                let mut block_typo = frame_typo.clone();
                let x_off = if matches!(parsed.kind, BlockKind::BlockQuote) {
                    block_typo.measure_px = (measure - 18.0).max(160.0);
                    margin_x + 18.0
                } else if is_unordered_list {
                    let show_dot = cursor_in_block.is_none_or(|c| c > 2);
                    if show_dot {
                        let dot_color = if is_dimmed_block {
                            palette.dimmed_ink
                        } else {
                            palette.muted_ink
                        };
                        let dot_size = 4.5_f32;
                        let first_line_mid_y =
                            block_y_f32 + (frame_typo.font_size_px * frame_typo.line_height_mult) * 0.52;
                        push_rect(
                            &mut quads,
                            &mut rect_count,
                            margin_x + 6.0,
                            first_line_mid_y - dot_size * 0.5,
                            dot_size,
                            dot_size,
                            dot_color,
                            scale,
                        );
                    }
                    block_typo.measure_px = (measure - 22.0).max(160.0);
                    margin_x + 22.0
                } else {
                    margin_x
                };
                render_text_block(
                    &raw_text,
                    &parsed,
                    cursor_in_block,
                    &block_meta.byte_range,
                    x_off,
                    block_y_f32,
                    is_dimmed_block,
                    &selection,
                    &search_match,
                    &palette,
                    params,
                    &block_typo,
                    layout_engine,
                    math_engine,
                    atlas,
                    &resolve_citation,
                    &mut quads,
                    &mut rect_count,
                    &mut glyph_count,
                    &mut caret_viewport_rect,
                )
            }
        };

        // Feed exact measured height back into the Fenwick BlockHeightTree (O(log B)).
        if (block_meta.height() - measured_height).abs() > 0.5 || !block_meta.height_state.is_measured() {
            doc.apply_measured_height(block_idx, block_meta.generation, measured_height);
        }

        if block_idx == active_block && params.typewriter_scroll {
            let caret_doc_y = doc.block_y_offset(block_idx)
                + f64::from(top_pad)
                + f64::from(caret_viewport_rect.y - block_y_f32);
            target_scroll_y = (caret_doc_y - f64::from(params.viewport_height * 0.45)).max(0.0);
        }
    }

    // 3. Draw IME preedit underline and caret beam on top of text.
    if params.show_caret {
        if let Some(ref preedit) = params.ime_preedit
            && !preedit.is_empty()
        {
            let preedit_w = (preedit.chars().count() as f32 * frame_typo.font_size_px * 0.55).max(12.0);
            push_rect(
                &mut quads,
                &mut rect_count,
                caret_viewport_rect.x,
                caret_viewport_rect.y + caret_viewport_rect.height - 3.0,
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
        caret_viewport_rect,
        target_scroll_y,
        glyph_count,
        rect_count,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_block<F>(
    raw_text: &str,
    parsed: &folio_core::ParsedBlock,
    cursor_in_block: Option<usize>,
    block_byte_range: &Range<usize>,
    origin_x: f32,
    origin_y: f32,
    is_dimmed_block: bool,
    selection: &Option<Range<usize>>,
    search_match: &Option<Range<usize>>,
    palette: &ThemePalette,
    params: &DocumentFrameParams,
    typo: &TypographyConfig,
    layout_engine: &mut ParagraphLayoutEngine,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    resolve_citation: &F,
    quads: &mut Vec<GpuQuad>,
    rect_count: &mut usize,
    glyph_count: &mut usize,
    caret_viewport_rect: &mut Rect,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let scale = params.scale_factor.max(0.5);
    let proj = project_block(raw_text, parsed, cursor_in_block, resolve_citation);
    let laid = layout_engine.layout_projection_cached(&proj, typo);

    // Determine active sentence byte range when sentence-level focus dimming is enabled.
    let active_sentence_disp: Option<Range<usize>> = if params.focus_dimming == FocusDimmingMode::Sentence
        && let Some(raw_c) = cursor_in_block
    {
        let disp_c = proj.raw_to_display(raw_c);
        Some(sentence_range_around(&proj.display_text, disp_c))
    } else {
        None
    };

    // Convert document-global selection / search ranges into block-local display ranges.
    let sel_disp = selection.as_ref().and_then(|r| {
        intersect_to_display(r, block_byte_range, &proj)
    });
    let search_disp = search_match.as_ref().and_then(|r| {
        intersect_to_display(r, block_byte_range, &proj)
    });

    for line in &laid.lines {
        // Highlight selection or incremental search spans first.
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

        // Subtle tinted pill background behind inline `code` runs.
        emit_inline_code_pills(
            line,
            origin_x,
            origin_y,
            palette.code_bg,
            scale,
            quads,
            rect_count,
        );

        // Emit rasterized glyphs for this line.
        for g in &line.glyphs {
            let dimmed_sentence = active_sentence_disp
                .as_ref()
                .is_some_and(|sr| g.display_byte_range.end <= sr.start || g.display_byte_range.start >= sr.end);
            let in_sel = sel_disp
                .as_ref()
                .is_some_and(|sr| g.display_byte_range.start < sr.end && g.display_byte_range.end > sr.start);
            let bg = if in_sel {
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
        }

        // Emit inline objects (LaTeX inline math or image cards).
        for ib in &line.inline_boxes {
            match &ib.object {
                InlineObject::Math { tex } => {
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
                InlineObject::Image { .. } => {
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
                    push_rect(
                        quads,
                        rect_count,
                        origin_x + ib.rect.x,
                        origin_y + ib.rect.y + ib.rect.height - 1.5,
                        ib.rect.width,
                        1.5,
                        palette.border,
                        scale,
                    );
                }
            }
        }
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
    }

    laid.total_height
}

#[allow(clippy::too_many_arguments)]
fn render_code_card(
    raw_text: &str,
    parsed: &folio_core::ParsedBlock,
    cursor_in_block: Option<usize>,
    block_byte_range: &Range<usize>,
    origin_x: f32,
    origin_y: f32,
    measure: f32,
    is_dimmed_block: bool,
    selection: &Option<Range<usize>>,
    search_match: &Option<Range<usize>>,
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
    let proj = project_block(raw_text, parsed, cursor_in_block, |_| None);
    let laid = layout_engine.layout_projection_cached(&proj, code_typo);
    let card_h = laid.total_height + 16.0;

    push_rect(
        quads,
        rect_count,
        origin_x,
        origin_y,
        measure,
        card_h - laid.paragraph_gap_px * 0.5,
        palette.code_bg,
        scale,
    );

    let sel_disp = selection
        .as_ref()
        .and_then(|r| intersect_to_display(r, block_byte_range, &proj));
    let search_disp = search_match
        .as_ref()
        .and_then(|r| intersect_to_display(r, block_byte_range, &proj));

    let text_x = origin_x + 12.0;
    let text_y = origin_y + 10.0;
    for line in &laid.lines {
        if let Some(ref sr) = sel_disp {
            emit_range_highlight(line, sr, text_x, text_y, palette.selection, scale, quads, rect_count);
        }
        if let Some(ref mr) = search_disp {
            emit_range_highlight(line, mr, text_x, text_y, palette.search_match, scale, quads, rect_count);
        }
        for g in &line.glyphs {
            let fg = if is_dimmed_block {
                palette.dimmed_ink
            } else {
                palette.ink
            };
            emit_positioned_glyph(
                g,
                text_x,
                text_y,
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
            x: text_x + local.x,
            y: text_y + local.y,
            width: local.width,
            height: local.height,
        };
    }

    card_h
}

#[allow(clippy::too_many_arguments)]
fn render_gfm_table(
    headers: &[String],
    rows: &[Vec<String>],
    origin_x: f32,
    origin_y: f32,
    measure: f32,
    is_dimmed: bool,
    palette: &ThemePalette,
    typo: &TypographyConfig,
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
    let row_h = (typo.font_size_px * 1.85).max(28.0);
    let total_rows = 1 + rows.len();
    let table_h = total_rows as f32 * row_h;

    // Header background tint + horizontal grid lines.
    push_rect(quads, rect_count, origin_x, origin_y, measure, row_h, palette.code_bg, scale);
    for r in 0..=total_rows {
        let thickness = if r == 1 { 1.5 } else { 1.0 };
        push_rect(
            quads,
            rect_count,
            origin_x,
            origin_y + r as f32 * row_h,
            measure,
            thickness,
            palette.border,
            scale,
        );
    }

    let mut cell_typo = typo.clone();
    cell_typo.font_size_px = typo.font_size_px * 0.90;
    cell_typo.measure_px = (col_w - 16.0).max(40.0);
    cell_typo.alignment = folio_typo::AlignmentMode::RaggedRight;
    cell_typo.enable_hyphenation = false;

    let fg = if is_dimmed { palette.dimmed_ink } else { palette.ink };
    for (ci, h_text) in headers.iter().enumerate() {
        let bold_md = format!("**{h_text}**");
        let parsed_h = parse_block(&bold_md);
        let proj_h = project_block(&bold_md, &parsed_h, None, |_| None);
        let laid = layout_engine.layout_projection_cached(&proj_h, &cell_typo);
        if let Some(line) = laid.lines.first() {
            for g in &line.glyphs {
                emit_positioned_glyph(
                    g,
                    origin_x + ci as f32 * col_w + 10.0,
                    origin_y + 4.0,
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
    }

    for (ri, row) in rows.iter().enumerate() {
        let ry = origin_y + (ri + 1) as f32 * row_h + 4.0;
        for (ci, cell) in row.iter().take(cols).enumerate() {
            let parsed_c = parse_block(cell);
            let proj_c = project_block(cell, &parsed_c, None, |_| None);
            let laid = layout_engine.layout_projection_cached(&proj_c, &cell_typo);
            if let Some(line) = laid.lines.first() {
                emit_inline_code_pills(
                    line,
                    origin_x + ci as f32 * col_w + 10.0,
                    ry,
                    palette.code_bg,
                    scale,
                    quads,
                    rect_count,
                );
                for g in &line.glyphs {
                    let bg = if g.style.code {
                        palette.code_bg
                    } else {
                        palette.paper
                    };
                    emit_positioned_glyph(
                        g,
                        origin_x + ci as f32 * col_w + 10.0,
                        ry,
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
    }

    table_h + 16.0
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
    let (aw, ah) = atlas.dimensions();
    let inv_aw = 1.0 / aw as f32;
    let inv_ah = 1.0 / ah as f32;

    for r in &ml.rules {
        push_rect(
            quads,
            rect_count,
            origin_x + r.x,
            baseline_y + r.y,
            r.width,
            r.height.max(1.0),
            fg,
            scale,
        );
    }

    for g in &ml.glyphs {
        let phys_x = (origin_x + g.x) * scale;
        let phys_y = (baseline_y + g.y) * scale;
        let (key, snapped_x) = GlyphKey::from_position(
            &g.font_data,
            g.font_index,
            g.glyph_id,
            g.font_size * scale,
            phys_x,
            raster_mode,
        );
        if let Some(ag) = atlas.get_or_rasterize(&g.font_data, key)
            && ag.width > 0
            && ag.height > 0
        {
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
    if let Some(ag) = atlas.get_or_rasterize_with_coords(
        &g.font_data,
        key,
        g.normalized_coords.as_slice(),
    )
        && ag.width > 0
        && ag.height > 0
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
    for g in &line.glyphs {
        if g.display_byte_range.start < range.end && g.display_byte_range.end > range.start {
            min_x = min_x.min(g.x);
            max_x = max_x.max(g.x + g.advance);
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
        pos_size: [x * scale, y * scale, (w * scale).max(1.0), (h * scale).max(1.0)],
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

fn intersect_to_display(
    doc_range: &Range<usize>,
    block_range: &Range<usize>,
    proj: &folio_core::DisplayProjection,
) -> Option<Range<usize>> {
    let s = doc_range.start.max(block_range.start);
    let e = doc_range.end.min(block_range.end);
    if s >= e {
        return None;
    }
    let ds = proj.raw_to_display(s - block_range.start);
    let de = proj.raw_to_display(e - block_range.start);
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
