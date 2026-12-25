//! Structured non-prose block renderers: framed editable blocks (code, active LaTeX, active
//! table), display LaTeX equations, image blocks (loaded and placeholder), and GFM tables.

use folio_core::{BlockData, CitationToken, project_block_data};
use folio_typo::{AlignmentMode, ArticleFont, Rect, TypographyConfig};

use super::decorations::GlyphDrawStyle;
use super::prose::{GlyphBgInputs, emit_inline_code_pills, emit_range_highlight, resolve_glyph_bg};
use super::{
    FrameContext, VisibleImageRect, VisibleVideoRect, compute_image_display_rect,
};
use std::ops::Range;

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
    pub(super) block_id: u64,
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
    let whole_block_selected = ctx.params.selected_blocks.contains(&spec.block_idx);
    let text_origin = (origin_x + pad, origin_y + pad);

    ctx.record_selection_endpoint_carets((spec.block_idx, raw_len), &proj, &laid, text_origin);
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
            let bg = resolve_glyph_bg(
                &GlyphBgInputs {
                    glyph_range: &g.display_byte_range,
                    panel_search: &panel_search_disp,
                    isearch: search_disp.as_ref(),
                    selection: sel_disp.as_ref(),
                    spell_focus: None,
                    whole_block_selected,
                    inline_flashes: &[],
                    whole_block_flash: None,
                    base_bg: ctx.palette.code_bg,
                },
                &ctx.palette,
            );
            let draw_style = GlyphDrawStyle::new(fg, bg, ctx.scale, ctx.params.raster_mode)
                .with_dim(if spec.is_dimmed { 1.0 } else { 0.0 });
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
    let bl = ctx.layout_engine.layout_plain_cached(badge, &badge_typo);
    let Some(first_line) = bl.lines.first() else {
        return;
    };
    let measure = ctx.frame_typo.measure_px;
    let bx = (ctx.margin_x + measure - first_line.width - 10.0).max(ctx.margin_x + 10.0);
    let draw_style = GlyphDrawStyle::new(
        ctx.palette.muted_ink,
        ctx.palette.code_bg,
        ctx.scale,
        ctx.params.raster_mode,
    );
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
            .layout_plain_cached("Empty LaTeX block (click to write equation)", &ph_typo);
        let draw_style = GlyphDrawStyle::new(
            ctx.palette.muted_ink,
            ctx.palette.code_bg,
            ctx.scale,
            ctx.params.raster_mode,
        );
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
    let ml = math_eng.layout_cached(tex, ctx.frame_typo.font_size_px * 1.15, true);
    let h = (ml.total_height() + 28.0).max(40.0);
    let origin_x = ctx.margin_x + ((measure - ml.width) * 0.5).max(0.0);
    let baseline_y = block_y + 12.0 + ml.ascent;
    let fg = if is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.ink
    };
    let draw_style = GlyphDrawStyle::new(fg, ctx.palette.paper, ctx.scale, ctx.params.raster_mode)
        .with_dim(if is_dimmed { 1.0 } else { 0.0 });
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
        && let Some(&(nat_w, nat_h)) = ctx.image_dimensions.get(trimmed_path)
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
            block_id: spec.block_id,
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
    let laid = ctx.layout_engine.layout_plain_cached(caption, &cap_typo);
    let cap_bg = if spec.is_selected {
        ctx.palette.selection
    } else {
        ctx.palette.paper
    };
    let draw_style =
        GlyphDrawStyle::new(ctx.palette.muted_ink, cap_bg, ctx.scale, ctx.params.raster_mode);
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
    let title_style =
        GlyphDrawStyle::new(fg, ctx.palette.code_bg, ctx.scale, ctx.params.raster_mode)
            .with_dim(if spec.is_dimmed { 1.0 } else { 0.0 });
    let l1 = ctx.layout_engine.layout_plain_cached(title, &t_typo);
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
    let sub_style = GlyphDrawStyle::new(
        ctx.palette.muted_ink,
        ctx.palette.code_bg,
        ctx.scale,
        ctx.params.raster_mode,
    );
    let l2 = ctx.layout_engine.layout_plain_cached(subtitle, &t_typo);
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
    pass: (usize, f32, bool),
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (block_idx, origin_y, is_dimmed) = pass;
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
    let raw_search_spans = collect_table_raw_search_spans(ctx, block_idx);

    let mut row_raw_pos = 0usize;
    render_table_header_row(
        ctx,
        headers,
        &cell_typo,
        (origin_y, col_w, row_h, row_raw_pos),
        (fg, &raw_search_spans),
    );
    row_raw_pos += pipe_row_byte_len(headers);

    let mut y = origin_y + row_h + 2.0;
    for row in rows {
        row_raw_pos += 1; // '\n'
        render_table_body_row(
            ctx,
            row,
            &cell_typo,
            (y, col_w, cols, row_raw_pos),
            (fg, &raw_search_spans),
        );
        row_raw_pos += pipe_row_byte_len(row);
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

fn collect_table_raw_search_spans<F>(
    ctx: &FrameContext<'_, F>,
    block_idx: usize,
) -> Vec<(Range<usize>, bool)> {
    let mut spans = Vec::new();
    if let Some(ov) = ctx.active_search_highlights() {
        let (slice, base) = ov.spans_for_block(block_idx);
        for (i, s) in slice.iter().enumerate() {
            spans.push((
                (s.start as usize)..(s.end as usize),
                ov.focused_idx == Some(base + i),
            ));
        }
    }
    spans
}

fn escaped_table_cell_byte_len(cell: &str) -> usize {
    cell.len() + cell.bytes().filter(|&b| b == b'|').count()
}

fn pipe_row_byte_len(cells: &[String]) -> usize {
    let mut len = 2; // "| "
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            len += 3; // " | "
        }
        len += escaped_table_cell_byte_len(cell);
    }
    len + 2 // " |"
}

fn cell_search_display_ranges(
    raw_spans: &[(Range<usize>, bool)],
    cell_raw_start: usize,
    cell_raw_len: usize,
    proj: &folio_core::DisplayProjection,
    raw_bias: isize,
) -> Vec<(Range<usize>, bool)> {
    if raw_spans.is_empty() {
        return Vec::new();
    }
    let cell_raw_end = cell_raw_start + cell_raw_len;
    let mut out = Vec::new();
    for (r, is_focused) in raw_spans {
        if r.end <= cell_raw_start || r.start >= cell_raw_end {
            continue;
        }
        let lo = r.start.saturating_sub(cell_raw_start);
        let hi = r.end.min(cell_raw_end) - cell_raw_start;
        let mapped_lo = (lo as isize + raw_bias).max(0) as usize;
        let mapped_hi = (hi as isize + raw_bias).max(0) as usize;
        let disp = proj.raw_range_to_display_range(mapped_lo..mapped_hi);
        if disp.start < disp.end {
            out.push((disp, *is_focused));
        }
    }
    out
}

fn render_table_header_row<F>(
    ctx: &mut FrameContext<'_, F>,
    headers: &[String],
    cell_typo: &TypographyConfig,
    geom: (f32, f32, f32, usize),
    style_and_spans: ([f32; 4], &[(Range<usize>, bool)]),
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (origin_y, col_w, row_h, row_raw_start) = geom;
    let (fg, raw_spans) = style_and_spans;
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

    let mut cell_raw_pos = row_raw_start + 2; // "| "
    for (c_idx, h_text) in headers.iter().enumerate() {
        if c_idx > 0 {
            cell_raw_pos += 3; // " | "
        }
        let cell_raw_len = escaped_table_cell_byte_len(h_text);
        let cell_x = ctx.margin_x + c_idx as f32 * col_w + 10.0;
        let trimmed = h_text.trim();
        let lead_trim = h_text.len().saturating_sub(h_text.trim_start().len());
        let bold_md = format!("**{trimmed}**");
        let data = BlockData::text(bold_md);
        let proj_h = project_block_data(&data, None, |_| None);
        let laid = ctx
            .layout_engine
            .layout_projection_cached(&proj_h, cell_typo);
        if let Some(first_line) = laid.lines.first() {
            let cell_hl = cell_search_display_ranges(
                raw_spans,
                cell_raw_pos,
                cell_raw_len,
                &proj_h,
                2 - lead_trim as isize,
            );
            let origin = (cell_x, origin_y + 4.0);
            for (mr, is_focused) in &cell_hl {
                let col = if *is_focused {
                    ctx.palette.search_focus_match
                } else {
                    ctx.palette.search_match
                };
                emit_range_highlight(first_line, mr, origin, (col, ctx.scale), &mut ctx.sink);
            }
            for g in &first_line.glyphs {
                let bg = resolve_glyph_bg(
                    &GlyphBgInputs {
                        glyph_range: &g.display_byte_range,
                        panel_search: &cell_hl,
                        isearch: None,
                        selection: None,
                        spell_focus: None,
                        whole_block_selected: false,
                        inline_flashes: &[],
                        whole_block_flash: None,
                        base_bg: ctx.palette.chrome_bg,
                    },
                    &ctx.palette,
                );
                let draw_style = GlyphDrawStyle::new(fg, bg, ctx.scale, ctx.params.raster_mode)
                    .with_dim(if fg == ctx.palette.dimmed_ink { 1.0 } else { 0.0 });
                ctx.sink
                    .emit_positioned_glyph(g, origin, draw_style, ctx.atlas);
            }
        }
        cell_raw_pos += cell_raw_len;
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
    geom: (f32, f32, usize, usize),
    style_and_spans: ([f32; 4], &[(Range<usize>, bool)]),
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (y, col_w, cols, row_raw_start) = geom;
    let (fg, raw_spans) = style_and_spans;
    let mut cell_raw_pos = row_raw_start + 2; // "| "
    for (c_idx, cell_text) in row.iter().enumerate().take(cols) {
        if c_idx > 0 {
            cell_raw_pos += 3; // " | "
        }
        let cell_raw_len = escaped_table_cell_byte_len(cell_text);
        let cell_x = ctx.margin_x + c_idx as f32 * col_w + 10.0;
        let data = BlockData::text(cell_text);
        let proj_c = project_block_data(&data, None, |_| None);
        let laid = ctx
            .layout_engine
            .layout_projection_cached(&proj_c, cell_typo);
        if let Some(first_line) = laid.lines.first() {
            let origin = (cell_x, y + 4.0);
            let cell_hl =
                cell_search_display_ranges(raw_spans, cell_raw_pos, cell_raw_len, &proj_c, 0);
            emit_inline_code_pills(
                first_line,
                origin,
                (ctx.palette.code_bg, ctx.scale),
                &mut ctx.sink,
            );
            for (mr, is_focused) in &cell_hl {
                let col = if *is_focused {
                    ctx.palette.search_focus_match
                } else {
                    ctx.palette.search_match
                };
                emit_range_highlight(first_line, mr, origin, (col, ctx.scale), &mut ctx.sink);
            }
            emit_table_cell_glyphs(ctx, first_line, origin, fg, &cell_hl);
        }
        cell_raw_pos += cell_raw_len;
    }
}

fn emit_table_cell_glyphs<F>(
    ctx: &mut FrameContext<'_, F>,
    line: &folio_typo::PositionedLine,
    origin: (f32, f32),
    fg: [f32; 4],
    cell_hl: &[(Range<usize>, bool)],
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    for g in &line.glyphs {
        let base_bg = if g.style.is_code() {
            ctx.palette.code_bg
        } else {
            ctx.palette.paper
        };
        let bg = resolve_glyph_bg(
            &GlyphBgInputs {
                glyph_range: &g.display_byte_range,
                panel_search: cell_hl,
                isearch: None,
                selection: None,
                spell_focus: None,
                whole_block_selected: false,
                inline_flashes: &[],
                whole_block_flash: None,
                base_bg,
            },
            &ctx.palette,
        );
        let draw_style = GlyphDrawStyle::new(fg, bg, ctx.scale, ctx.params.raster_mode)
            .with_dim(if fg == ctx.palette.dimmed_ink { 1.0 } else { 0.0 });
        ctx.sink
            .emit_positioned_glyph(g, origin, draw_style, ctx.atlas);
    }
}

impl<F> FrameContext<'_, F> {
    pub(super) fn emit_drop_indicator(&mut self) {
        let Some(ind) = self.params.drop_indicator else {
            return;
        };
        let drop_y = if !ind.invalid
            && let Some(ghost) = self.params.motion.drag_ghost
        {
            ghost.drop_y
        } else {
            ind.y
        };
        if ind.invalid {
            let mut err = self.palette.spell_error;
            err[3] = 0.65;
            let start_x = self.margin_x - 6.0;
            let end_x = start_x + self.frame_typo.measure_px + 12.0;
            let mut x = start_x;
            while x < end_x {
                let seg_w = (end_x - x).min(10.0);
                self.sink.push_rect(
                    Rect {
                        x,
                        y: drop_y - 1.0,
                        width: seg_w,
                        height: 2.0,
                    },
                    err,
                    self.scale,
                );
                x += 16.0;
            }
            return;
        }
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

    pub(super) fn emit_caret_and_preedit(&mut self, caret_visible: bool) {
        let caret_in_viewport = caret_visible
            && self.caret_viewport_rect.y + self.caret_viewport_rect.height > 0.0
            && self.caret_viewport_rect.y < self.params.viewport_height;
        if !(self.params.show_caret && caret_in_viewport && self.params.selected_blocks.is_empty())
        {
            return;
        }

        let draw_rect = match self.params.motion.caret_glide {
            Some((from, progress)) => {
                let is_macro = self.params.motion.caret_glide_macro;
                let current = crate::motion::resolve_caret_glide_rect_with_snap(
                    from,
                    self.caret_viewport_rect,
                    progress,
                    is_macro,
                );
                let tail_alpha = 0.24 * (1.0 - progress.clamp(0.0, 1.0));
                let x0 = from.x.min(current.x);
                let x1 = from.x.max(current.x);
                if is_macro
                    && tail_alpha > 0.01
                    && (from.y - current.y).abs() < current.height * 0.6
                    && x1 - x0 > 4.0
                {
                    let c = self.palette.caret;
                    self.sink.push_rect(
                        Rect {
                            x: x0,
                            y: current.y + 4.0,
                            width: x1 - x0,
                            height: (current.height - 8.0).max(8.0),
                        },
                        [c[0], c[1], c[2], tail_alpha],
                        self.scale,
                    );
                }
                current
            }
            None => self.caret_viewport_rect,
        };

        if let Some(ref preedit) = self.params.ime_preedit
            && !preedit.is_empty()
        {
            let preedit_w =
                (preedit.chars().count() as f32 * self.frame_typo.font_size_px * 0.55).max(16.0);
            self.sink.push_rect(
                Rect {
                    x: draw_rect.x,
                    y: draw_rect.y + draw_rect.height - 2.0,
                    width: preedit_w,
                    height: 2.0,
                },
                self.palette.accent,
                self.scale,
            );
        }
        self.sink.push_rect(
            Rect {
                x: draw_rect.x,
                y: draw_rect.y + 2.0,
                width: 2.0,
                height: (draw_rect.height - 4.0).max(14.0),
            },
            self.palette.caret,
            self.scale,
        );
    }

    pub(super) fn record_selection_endpoint_carets(
        &mut self,
        block_span: (usize, usize),
        proj: &folio_core::DisplayProjection,
        laid: &folio_typo::PositionedParagraph,
        origin: (f32, f32),
    ) {
        let (block_idx, raw_len) = block_span;
        let (start_pos, end_pos) = if let Some(ref sel) = self.selection {
            (sel.start, sel.end)
        } else if let (Some(&first), Some(&last)) = (
            self.params.selected_blocks.iter().next(),
            self.params.selected_blocks.iter().next_back(),
        ) {
            (
                folio_core::DocPos::new(first, 0),
                folio_core::DocPos::new(last, usize::MAX),
            )
        } else {
            return;
        };
        if block_idx == start_pos.block {
            let disp_start = proj.raw_to_display(start_pos.offset.min(raw_len));
            let local = laid.caret_rect_for_display_byte(disp_start);
            self.selection_start_caret = Some(Rect {
                x: origin.0 + local.x,
                y: origin.1 + local.y,
                width: local.width,
                height: local.height,
            });
        }
        if block_idx == end_pos.block {
            let disp_end = proj.raw_to_display(end_pos.offset.min(raw_len));
            let local = laid.caret_rect_for_display_byte(disp_end);
            self.selection_end_caret = Some(Rect {
                x: origin.0 + local.x,
                y: origin.1 + local.y,
                width: local.width,
                height: local.height,
            });
        }
    }

    /// Resolves viewport-local selection handle carets for both inline selections and promoted
    /// whole-block selections, preserving an on-screen handle even when the opposite endpoint has
    /// scrolled outside the viewport or lands on a non-prose block.
    pub(super) fn resolve_selection_handle_endpoints(
        &self,
        doc: &folio_core::DocumentSnapshot,
        block_rects: &[super::VisibleBlockRect],
        effective_scroll: f64,
        top_pad: f32,
    ) -> Option<super::SelectionHandleEndpoints> {
        let (start_block, end_block) = if let Some(ref sel) = self.selection {
            (sel.start.block, sel.end.block)
        } else if let (Some(&first), Some(&last)) = (
            self.params.selected_blocks.iter().next(),
            self.params.selected_blocks.iter().next_back(),
        ) {
            (first, last)
        } else {
            return None;
        };
        let line_h = self.frame_typo.font_size_px * self.frame_typo.line_height_mult;
        let visible_bound_caret = |block_idx: usize, is_end: bool| -> Option<Rect> {
            let br = block_rects.iter().find(|r| r.block_idx == block_idx)?;
            let h = line_h.min(br.height).max(14.0);
            Some(Rect {
                x: if is_end { br.x + br.width } else { br.x },
                y: if is_end {
                    br.y + (br.height - h).max(0.0)
                } else {
                    br.y
                },
                width: 2.0,
                height: h,
            })
        };
        let start_visible = self
            .selection_start_caret
            .or_else(|| visible_bound_caret(start_block, false));
        let end_visible = self
            .selection_end_caret
            .or_else(|| visible_bound_caret(end_block, true));
        if start_visible.is_none() && end_visible.is_none() {
            return None;
        }
        let offscreen_caret = |block_idx: usize| -> Rect {
            let clamped = block_idx.min(doc.block_count().saturating_sub(1));
            let y = (doc.block_y_offset(clamped) + f64::from(top_pad) - effective_scroll) as f32;
            Rect {
                x: self.margin_x,
                y,
                width: 2.0,
                height: line_h,
            }
        };
        Some(super::SelectionHandleEndpoints {
            start_caret: start_visible.unwrap_or_else(|| offscreen_caret(start_block)),
            end_caret: end_visible.unwrap_or_else(|| offscreen_caret(end_block)),
        })
    }

    pub(super) fn emit_touch_selection_handles(
        &mut self,
        handles: super::SelectionHandleEndpoints,
    ) {
        use crate::doc_widget::{
            SelectionHandleKind, TOUCH_HANDLE_KNOB_DIAMETER_PX, selection_handle_knob_center,
        };
        let d = TOUCH_HANDLE_KNOB_DIAMETER_PX;
        let r = d * 0.5;
        let halo_d = d + 3.0;
        let halo_r = halo_d * 0.5;
        for (caret, which) in [
            (handles.start_caret, SelectionHandleKind::Start),
            (handles.end_caret, SelectionHandleKind::End),
        ] {
            if caret.y + caret.height + d + 12.0 <= 0.0 || caret.y >= self.params.viewport_height {
                continue;
            }
            let (cx, cy) = selection_handle_knob_center(caret, which);
            self.sink.push_rect(
                Rect {
                    x: caret.x,
                    y: caret.y,
                    width: 2.0,
                    height: caret.height.max(14.0),
                },
                self.palette.accent,
                self.scale,
            );
            self.sink.push_rounded_rect(
                Rect {
                    x: cx - halo_r,
                    y: cy - halo_r,
                    width: halo_d,
                    height: halo_d,
                },
                (halo_r, 0.0),
                self.palette.paper,
                self.scale,
            );
            self.sink.push_rounded_rect(
                Rect {
                    x: cx - r,
                    y: cy - r,
                    width: d,
                    height: d,
                },
                (r, 0.0),
                self.palette.accent,
                self.scale,
            );
        }
    }
}

pub(super) fn mono_framed_typography(
    frame_typo: &TypographyConfig,
    size_mult: f32,
) -> TypographyConfig {
    let mut code_typo = frame_typo.clone();
    code_typo.article_font = ArticleFont::IaWriterMono;
    code_typo.font_size_px = (frame_typo.font_size_px * size_mult).max(12.0);
    code_typo.alignment = AlignmentMode::RaggedRight;
    code_typo.enable_hyphenation = false;
    code_typo.enable_ligatures = false;
    code_typo.measure_px = (frame_typo.measure_px - 28.0).max(160.0);
    code_typo
}

pub(super) fn block_grip_y(data: &BlockData, frame_typo: &TypographyConfig, block_y: f32) -> f32 {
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
        | BlockData::Transclusion { .. }
        | BlockData::DocumentMetadata(_) => block_y + 6.0,
        BlockData::Divider => block_y + 2.0,
        BlockData::Script { kind, .. } => {
            block_y + super::screenplay::script_block_insets(frame_typo, *kind).1 + 2.0
        }
        _ => block_y + 2.0,
    }
}
