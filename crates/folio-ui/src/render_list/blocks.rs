//! Structured non-prose block renderers: framed editable blocks (code, active LaTeX, active
//! table), display LaTeX equations, image blocks (loaded and placeholder), and GFM tables.

use folio_core::{BlockData, CitationToken, project_block_data};
use folio_typo::{
    AlignmentMode, Rect, TODO_BLOCK_GAP_PX, TODO_BOTTOM_PAD_PX, TODO_BOX_MIN_H_PX, TODO_NOTE_Y_PX,
    TODO_PAD_X_PX, TypographyConfig, effective_block_typography,
};

use super::decorations::{GlyphDrawStyle, VectorIconDraw};
use super::icons_vec;
use super::prose::{emit_inline_code_pills, emit_range_highlight};
use super::{
    BlockPassState, FrameContext, ProsePlacement, VisibleImageRect, VisibleVideoRect,
    compute_image_display_rect,
};

/// Spec for rendering a framed editable source block (code, active LaTeX, active table).
pub(super) struct FramedBlockSpec<'a> {
    pub(super) data: &'a BlockData,
    pub(super) badge: &'a str,
    pub(super) block_idx: usize,
    pub(super) cursor_in_block: Option<usize>,
    pub(super) origin_y: f32,
    pub(super) is_dimmed: bool,
    pub(super) code_typo: &'a TypographyConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaBlockKind {
    Image,
    Video,
}

/// Spec for rendering an image or video block (loaded media frame + optional caption, or placeholder card).
pub(super) struct MediaBlockSpec<'a> {
    pub(super) kind: MediaBlockKind,
    pub(super) block_idx: usize,
    pub(super) alt: &'a str,
    pub(super) path: &'a str,
    pub(super) block_y: f32,
    pub(super) is_active: bool,
    pub(super) is_dimmed: bool,
    pub(super) is_selected: bool,
}

pub(super) fn render_framed_editable_block<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &FramedBlockSpec<'_>,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let origin_x = ctx.margin_x;
    let origin_y = spec.origin_y;
    let measure = ctx.frame_typo.measure_px;
    let proj = project_block_data(spec.data, spec.cursor_in_block, |_| None);
    let laid = ctx
        .layout_engine
        .layout_projection_cached(&proj, spec.code_typo);
    let pad = 14.0_f32;
    let content_h =
        (laid.total_height - laid.paragraph_gap_px).max(spec.code_typo.font_size_px * 1.5);
    let box_h = content_h + pad * 2.0;

    let frame_rect = Rect {
        x: origin_x,
        y: origin_y,
        width: measure,
        height: box_h,
    };
    ctx.sink
        .push_rect(frame_rect, ctx.palette.code_bg, ctx.scale);
    let border_col = if spec.cursor_in_block.is_some() {
        ctx.palette.accent
    } else {
        ctx.palette.border
    };
    ctx.sink
        .push_frame_border(frame_rect, border_col, ctx.scale);

    emit_frame_badge(ctx, spec.badge, spec.code_typo, origin_y);

    let raw_len = spec.data.editable_len();
    let block_hl = ctx.block_selection_and_search_ranges(spec.block_idx, raw_len, &proj);
    let sel_disp = block_hl.sel;
    let search_disp = block_hl.isearch;
    let panel_search_disp = block_hl.panel_search;

    let fg = if spec.is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.ink
    };
    let draw_style = GlyphDrawStyle {
        fg,
        bg: ctx.palette.code_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    let text_origin = (origin_x + pad, origin_y + pad);

    for line in &laid.lines {
        if let Some(ref sr) = sel_disp {
            emit_range_highlight(
                line,
                sr,
                text_origin,
                (ctx.palette.selection, ctx.scale),
                &mut ctx.sink,
            );
        }
        if let Some(ref mr) = search_disp {
            emit_range_highlight(
                line,
                mr,
                text_origin,
                (ctx.palette.search_match, ctx.scale),
                &mut ctx.sink,
            );
        }
        for (mr, is_focused) in &panel_search_disp {
            if mr.start < mr.end {
                let col = if *is_focused {
                    ctx.palette.search_focus_match
                } else {
                    ctx.palette.search_match
                };
                emit_range_highlight(line, mr, text_origin, (col, ctx.scale), &mut ctx.sink);
            }
        }
        for g in &line.glyphs {
            ctx.sink
                .emit_positioned_glyph(g, text_origin, draw_style, ctx.atlas);
        }
    }

    if let Some(raw_c) = spec.cursor_in_block {
        let disp_c = proj.raw_to_display(raw_c);
        let local = laid.caret_rect_for_display_byte(disp_c);
        ctx.caret_viewport_rect = Rect {
            x: origin_x + pad + local.x,
            y: origin_y + pad + local.y,
            width: local.width,
            height: local.height,
        };
    }

    box_h + 14.0
}

fn emit_frame_badge<F>(
    ctx: &mut FrameContext<'_, F>,
    badge: &str,
    code_typo: &TypographyConfig,
    origin_y: f32,
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    if badge.is_empty() {
        return;
    }
    let mut badge_typo = code_typo.clone();
    badge_typo.font_size_px = 11.0;
    badge_typo.measure_px = 120.0;
    let bl = ctx.layout_engine.layout_plain(badge, &badge_typo);
    let Some(first_line) = bl.lines.first() else {
        return;
    };
    let measure = ctx.frame_typo.measure_px;
    let bx = (ctx.margin_x + measure - first_line.width - 10.0).max(ctx.margin_x + 10.0);
    let draw_style = GlyphDrawStyle {
        fg: ctx.palette.muted_ink,
        bg: ctx.palette.code_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    for g in &first_line.glyphs {
        ctx.sink
            .emit_positioned_glyph(g, (bx, origin_y + 4.0), draw_style, ctx.atlas);
    }
}

pub(super) fn render_latex_display<F>(
    ctx: &mut FrameContext<'_, F>,
    tex: &str,
    block_y: f32,
    is_dimmed: bool,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let measure = ctx.frame_typo.measure_px;
    if tex.trim().is_empty() {
        let h = 44.0_f32;
        ctx.sink.push_rect(
            Rect {
                x: ctx.margin_x,
                y: block_y,
                width: measure,
                height: h,
            },
            ctx.palette.code_bg,
            ctx.scale,
        );
        let mut ph_typo = ctx.frame_typo.clone();
        ph_typo.font_size_px = 13.5;
        ph_typo.alignment = AlignmentMode::RaggedRight;
        ph_typo.measure_px = (measure - 24.0).max(120.0);
        let laid = ctx
            .layout_engine
            .layout_plain("Empty LaTeX block (click to write equation)", &ph_typo);
        let draw_style = GlyphDrawStyle {
            fg: ctx.palette.muted_ink,
            bg: ctx.palette.code_bg,
            scale: ctx.scale,
            raster_mode: ctx.params.raster_mode,
        };
        if let Some(line) = laid.lines.first() {
            for g in &line.glyphs {
                ctx.sink.emit_positioned_glyph(
                    g,
                    (ctx.margin_x + 14.0, block_y + 10.0),
                    draw_style,
                    ctx.atlas,
                );
            }
        }
        return h + 14.0;
    }

    let Some(math_eng) = ctx.math_engine else {
        return 44.0;
    };
    let ml = math_eng.layout(tex, ctx.frame_typo.font_size_px * 1.15, true);
    let h = (ml.total_height() + 28.0).max(40.0);
    let origin_x = ctx.margin_x + ((measure - ml.width) * 0.5).max(0.0);
    let baseline_y = block_y + 12.0 + ml.ascent;
    let fg = if is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.ink
    };
    let draw_style = GlyphDrawStyle {
        fg,
        bg: ctx.palette.paper,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    ctx.sink
        .emit_math_layout(&ml, (origin_x, baseline_y), draw_style, ctx.atlas);
    h
}

pub(super) fn render_media_block<F>(ctx: &mut FrameContext<'_, F>, spec: &MediaBlockSpec<'_>) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let trimmed_path = spec.path.trim();
    if !trimmed_path.is_empty()
        && let Some(&(nat_w, nat_h)) = ctx.params.image_dimensions.get(trimmed_path)
        && nat_w > 0
        && nat_h > 0
    {
        return render_loaded_media(ctx, spec, trimmed_path, (nat_w, nat_h));
    }
    render_media_placeholder(ctx, spec, trimmed_path)
}

fn render_loaded_media<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &MediaBlockSpec<'_>,
    trimmed_path: &str,
    natural_size: (u32, u32),
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let measure = ctx.frame_typo.measure_px;
    let (img_x, img_y, img_w, img_h) = compute_image_display_rect(
        ctx.margin_x,
        measure,
        spec.block_y,
        natural_size.0,
        natural_size.1,
    );

    let accented = spec.is_active || spec.is_selected;
    let border_col = if accented {
        ctx.palette.accent
    } else {
        ctx.palette.border
    };
    let border_w = if accented { 2.0 } else { 1.0 };

    ctx.sink.push_rect(
        Rect {
            x: img_x - border_w,
            y: img_y - border_w,
            width: img_w + border_w * 2.0,
            height: img_h + border_w * 2.0,
        },
        border_col,
        ctx.scale,
    );
    ctx.sink.push_rect(
        Rect {
            x: img_x,
            y: img_y,
            width: img_w,
            height: img_h,
        },
        ctx.palette.code_bg,
        ctx.scale,
    );

    match spec.kind {
        MediaBlockKind::Image => ctx.image_rects.push(VisibleImageRect {
            block_idx: spec.block_idx,
            path: trimmed_path.to_owned(),
            x: img_x,
            y: img_y,
            width: img_w,
            height: img_h,
        }),
        MediaBlockKind::Video => ctx.video_rects.push(VisibleVideoRect {
            block_idx: spec.block_idx,
            path: trimmed_path.to_owned(),
            x: img_x,
            y: img_y,
            width: img_w,
            height: img_h,
        }),
    }

    let caption = spec.alt.trim();
    if caption.is_empty() {
        return img_h + 20.0;
    }

    let mut cap_typo = ctx.frame_typo.clone();
    cap_typo.font_size_px = 12.5;
    cap_typo.alignment = AlignmentMode::RaggedRight;
    cap_typo.measure_px = measure;
    let laid = ctx.layout_engine.layout_plain(caption, &cap_typo);
    let cap_bg = if spec.is_selected {
        ctx.palette.selection
    } else {
        ctx.palette.paper
    };
    let draw_style = GlyphDrawStyle {
        fg: ctx.palette.muted_ink,
        bg: cap_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    if let Some(line) = laid.lines.first() {
        let cx = ctx.margin_x + ((measure - line.width) * 0.5).max(0.0);
        for g in &line.glyphs {
            ctx.sink
                .emit_positioned_glyph(g, (cx, img_y + img_h + 6.0), draw_style, ctx.atlas);
        }
    }
    img_h + 40.0
}

fn render_media_placeholder<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &MediaBlockSpec<'_>,
    trimmed_path: &str,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let measure = ctx.frame_typo.measure_px;
    let h = 68.0_f32;
    let border_col = if spec.is_active || spec.is_selected {
        ctx.palette.accent
    } else {
        ctx.palette.border
    };
    let frame_rect = Rect {
        x: ctx.margin_x,
        y: spec.block_y,
        width: measure,
        height: h,
    };
    ctx.sink
        .push_rect(frame_rect, ctx.palette.code_bg, ctx.scale);
    ctx.sink
        .push_frame_border(frame_rect, border_col, ctx.scale);

    let (default_title, empty_prompt) = match spec.kind {
        MediaBlockKind::Image => (
            "Image block",
            "Hover and click Replace image… to pick an image file",
        ),
        MediaBlockKind::Video => (
            "Video block",
            "Hover and click Replace video… to pick a video file",
        ),
    };
    let title = if spec.alt.trim().is_empty() {
        default_title
    } else {
        spec.alt.trim()
    };
    let subtitle = if trimmed_path.is_empty() {
        empty_prompt
    } else {
        trimmed_path
    };

    let mut t_typo = ctx.frame_typo.clone();
    t_typo.font_size_px = 14.0;
    t_typo.alignment = AlignmentMode::RaggedRight;
    t_typo.measure_px = (measure - 28.0).max(120.0);
    let fg = if spec.is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.ink
    };
    let title_style = GlyphDrawStyle {
        fg,
        bg: ctx.palette.code_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    let l1 = ctx.layout_engine.layout_plain(title, &t_typo);
    if let Some(line) = l1.lines.first() {
        for g in &line.glyphs {
            ctx.sink.emit_positioned_glyph(
                g,
                (ctx.margin_x + 14.0, spec.block_y + 10.0),
                title_style,
                ctx.atlas,
            );
        }
    }

    t_typo.font_size_px = 12.0;
    let sub_style = GlyphDrawStyle {
        fg: ctx.palette.muted_ink,
        bg: ctx.palette.code_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    let l2 = ctx.layout_engine.layout_plain(subtitle, &t_typo);
    if let Some(line) = l2.lines.first() {
        for g in &line.glyphs {
            ctx.sink.emit_positioned_glyph(
                g,
                (ctx.margin_x + 14.0, spec.block_y + 36.0),
                sub_style,
                ctx.atlas,
            );
        }
    }
    h + 14.0
}

pub(super) fn render_gfm_table<F>(
    ctx: &mut FrameContext<'_, F>,
    headers: &[String],
    rows: &[Vec<String>],
    origin_y: f32,
    is_dimmed: bool,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let measure = ctx.frame_typo.measure_px;
    let cols = headers.len().max(1);
    let col_w = measure / cols as f32;
    let row_h = (ctx.frame_typo.font_size_px * 1.9).max(30.0);
    let mut cell_typo = ctx.frame_typo.clone();
    cell_typo.font_size_px = (ctx.frame_typo.font_size_px * 0.88).max(12.0);
    cell_typo.measure_px = (col_w - 16.0).max(40.0);
    cell_typo.alignment = AlignmentMode::RaggedRight;
    cell_typo.enable_hyphenation = false;

    let fg = if is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.ink
    };

    render_table_header_row(ctx, headers, &cell_typo, (origin_y, col_w, row_h), fg);

    let mut y = origin_y + row_h + 2.0;
    for row in rows {
        render_table_body_row(ctx, row, &cell_typo, (y, col_w, cols), fg);
        y += row_h;
        ctx.sink.push_rect(
            Rect {
                x: ctx.margin_x,
                y,
                width: measure,
                height: 1.0,
            },
            ctx.palette.border,
            ctx.scale,
        );
    }

    (y - origin_y) + 16.0
}

fn render_table_header_row<F>(
    ctx: &mut FrameContext<'_, F>,
    headers: &[String],
    cell_typo: &TypographyConfig,
    geom: (f32, f32, f32),
    fg: [f32; 4],
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (origin_y, col_w, row_h) = geom;
    let measure = ctx.frame_typo.measure_px;
    ctx.sink.push_rect(
        Rect {
            x: ctx.margin_x,
            y: origin_y,
            width: measure,
            height: row_h,
        },
        ctx.palette.chrome_bg,
        ctx.scale,
    );

    let draw_style = GlyphDrawStyle {
        fg,
        bg: ctx.palette.chrome_bg,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };

    for (c_idx, h_text) in headers.iter().enumerate() {
        let cell_x = ctx.margin_x + c_idx as f32 * col_w + 10.0;
        let bold_md = format!("**{}**", h_text.trim());
        let data = BlockData::text(bold_md);
        let proj_h = project_block_data(&data, None, |_| None);
        let laid = ctx
            .layout_engine
            .layout_projection_cached(&proj_h, cell_typo);
        let Some(first_line) = laid.lines.first() else {
            continue;
        };
        for g in &first_line.glyphs {
            ctx.sink
                .emit_positioned_glyph(g, (cell_x, origin_y + 4.0), draw_style, ctx.atlas);
        }
    }

    ctx.sink.push_rect(
        Rect {
            x: ctx.margin_x,
            y: origin_y + row_h,
            width: measure,
            height: 1.5,
        },
        ctx.palette.border,
        ctx.scale,
    );
}

fn render_table_body_row<F>(
    ctx: &mut FrameContext<'_, F>,
    row: &[String],
    cell_typo: &TypographyConfig,
    geom: (f32, f32, usize),
    fg: [f32; 4],
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (y, col_w, cols) = geom;
    for (c_idx, cell_text) in row.iter().enumerate().take(cols) {
        let cell_x = ctx.margin_x + c_idx as f32 * col_w + 10.0;
        let data = BlockData::text(cell_text);
        let proj_c = project_block_data(&data, None, |_| None);
        let laid = ctx
            .layout_engine
            .layout_projection_cached(&proj_c, cell_typo);
        let Some(first_line) = laid.lines.first() else {
            continue;
        };
        emit_inline_code_pills(
            first_line,
            (cell_x, y + 4.0),
            (ctx.palette.code_bg, ctx.scale),
            &mut ctx.sink,
        );
        emit_table_cell_glyphs(ctx, first_line, (cell_x, y + 4.0), fg);
    }
}

fn emit_table_cell_glyphs<F>(
    ctx: &mut FrameContext<'_, F>,
    line: &folio_typo::PositionedLine,
    origin: (f32, f32),
    fg: [f32; 4],
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    for g in &line.glyphs {
        let bg = if g.style.is_code() {
            ctx.palette.code_bg
        } else {
            ctx.palette.paper
        };
        let draw_style = GlyphDrawStyle {
            fg,
            bg,
            scale: ctx.scale,
            raster_mode: ctx.params.raster_mode,
        };
        ctx.sink
            .emit_positioned_glyph(g, origin, draw_style, ctx.atlas);
    }
}

/// Renders a medium-paragraph-sized Todo placeholder block with a warning outline, centered
/// layered traffic cone, and one editable single-line note below the cone.
pub(super) fn render_todo_block<F>(
    ctx: &mut FrameContext<'_, F>,
    block: &folio_core::Block,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let t_typo = effective_block_typography(&block.data, &ctx.frame_typo)
        .expect("Todo must have prose typography");
    let colors = ctx.palette.todo_colors();
    let measure = ctx.frame_typo.measure_px;

    let bg_slot = ctx.sink.quads.len();
    ctx.sink.push_rect(
        Rect {
            x: ctx.margin_x,
            y: state.block_y,
            width: measure,
            height: 0.0,
        },
        colors.surface_tint,
        ctx.scale,
    );

    // Centered three-layer warning traffic cone in the upper-middle of the block.
    let cone_size = 36.0_f32;
    let cone_origin = (
        ctx.margin_x + (measure - cone_size) * 0.5,
        state.block_y + 18.0,
    );
    let layers = icons_vec::todo_cone_layers();
    let layer_colors = [colors.cone_base, colors.cone_orange, colors.cone_stripe];
    for ((icon_id, cmds), fg) in layers.iter().zip(layer_colors) {
        let style = GlyphDrawStyle {
            fg: if state.is_dimmed {
                ctx.palette.dimmed_ink
            } else {
                fg
            },
            bg: colors.surface_tint,
            scale: ctx.scale,
            raster_mode: ctx.params.raster_mode,
        };
        ctx.sink.emit_vector_icon(
            VectorIconDraw {
                icon_id: *icon_id,
                size_logical: cone_size,
                stroke_width_24: 0.0,
                commands: cmds,
            },
            cone_origin,
            style,
            ctx.atlas,
        );
    }

    let note_origin = (ctx.margin_x + TODO_PAD_X_PX, state.block_y + TODO_NOTE_Y_PX);
    let prose_total_h = ctx.render_standard_prose(
        block,
        state,
        ProsePlacement {
            origin: note_origin,
            cursor_in_block: state.cursor_in_block,
            bg_override: Some(colors.surface_tint),
        },
        &t_typo,
    );

    let has_preedit =
        state.is_active && ctx.params.ime_preedit.as_deref().is_some_and(|p| !p.is_empty());
    if block.data.editable_len() == 0 && !has_preedit {
        let ph = ctx
            .layout_engine
            .layout_plain("To do: describe what belongs here", &t_typo);
        let ph_style = GlyphDrawStyle {
            fg: ctx.palette.muted_ink,
            bg: colors.surface_tint,
            scale: ctx.scale,
            raster_mode: ctx.params.raster_mode,
        };
        if let Some(first_line) = ph.lines.first() {
            for g in &first_line.glyphs {
                ctx.sink
                    .emit_positioned_glyph(g, note_origin, ph_style, ctx.atlas);
            }
        }
    }

    let para_gap = t_typo.font_size_px * 0.78;
    let body_h = (prose_total_h - para_gap).max(t_typo.font_size_px * 1.45);
    let box_h = (TODO_NOTE_Y_PX + body_h + TODO_BOTTOM_PAD_PX).max(TODO_BOX_MIN_H_PX);

    ctx.sink.quads[bg_slot].pos_size = [
        ctx.margin_x * ctx.scale,
        state.block_y * ctx.scale,
        (measure * ctx.scale).max(1.0),
        (box_h * ctx.scale).max(1.0),
    ];

    let border_col = if state.is_active {
        colors.active_outline
    } else {
        colors.outline
    };
    ctx.sink.push_frame_border_width(
        Rect {
            x: ctx.margin_x,
            y: state.block_y,
            width: measure,
            height: box_h,
        },
        1.5,
        border_col,
        ctx.scale,
    );
    box_h + TODO_BLOCK_GAP_PX
}
