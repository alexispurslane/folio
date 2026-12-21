//! Positioned visual line assembly from Knuth-Plass broken lines and shaped atom scratch buffers.

use crate::good_rag::{RAG_TRACKING_LIMIT_EM, RAG_WORD_SPACE_LIMIT};
use crate::knuth_plass::{AlignmentMode, BrokenLine, KpItem};
use crate::layout::{
    BoxPayload, CaretSpan, HyphenMetricsCache, InlineObjPlacement, PositionedGlyph,
    PositionedInlineObject, PositionedLine, RawGlyph, Rect, RunFont, ShapedAtom, TypographyConfig,
    uses_good_rag,
};
use folio_core::RunStyle;
use std::ops::Range;

pub(crate) struct HardLineContext<'a> {
    pub(crate) kp_items: &'a [KpItem<BoxPayload>],
    pub(crate) glue_ranges: &'a [Option<Range<usize>>],
    pub(crate) atoms: &'a [ShapedAtom],
    pub(crate) raw_glyphs: &'a [RawGlyph],
    pub(crate) run_fonts: &'a [RunFont],
    pub(crate) inline_objs: &'a [InlineObjPlacement],
    pub(crate) config: &'a TypographyConfig,
    pub(crate) hard_line_start: usize,
}

fn compute_line_height(items: &[KpItem<BoxPayload>], ctx: &HardLineContext<'_>) -> f32 {
    let mut max_font_size = ctx.config.font_size_px;
    let mut max_obj_height = 0.0_f32;
    for item in items {
        let KpItem::Box { payload, .. } = item else {
            continue;
        };
        for atom in &ctx.atoms[payload.atom_start as usize..payload.atom_end as usize] {
            let rf = &ctx.run_fonts[atom.run_font_idx as usize];
            max_font_size = max_font_size.max(rf.font_size);
            if let Some(obj_idx) = atom.inline_obj_idx
                && let Some((_, _, _, h)) = ctx.inline_objs.get(obj_idx as usize)
            {
                max_obj_height = max_obj_height.max(*h);
            }
        }
    }
    (max_font_size * ctx.config.line_height_mult)
        .max(max_obj_height + 6.0)
        .max(12.0)
}

fn adjusted_glue_width(width: f32, stretch: f32, shrink: f32, justified_ratio: Option<f32>) -> f32 {
    let Some(ratio) = justified_ratio else {
        return width;
    };
    if ratio >= 0.0 {
        width + ratio * stretch
    } else {
        (width + ratio * shrink).max(width * 0.5)
    }
}

struct LineAssembler {
    y_top: f32,
    line_height: f32,
    baseline_y: f32,
    x: f32,
    glyphs: Vec<PositionedGlyph>,
    inline_boxes: Vec<PositionedInlineObject>,
    caret_spans: Vec<CaretSpan>,
    byte_start: Option<usize>,
    byte_end: usize,
    last_glyph_atom: Option<(u32, RunStyle)>,
}

impl LineAssembler {
    fn new(y_top: f32, line_height: f32, start_x: f32, hard_line_start: usize) -> Self {
        Self {
            y_top,
            line_height,
            baseline_y: y_top + line_height * 0.74,
            x: start_x,
            glyphs: Vec::new(),
            inline_boxes: Vec::new(),
            caret_spans: Vec::new(),
            byte_start: None,
            byte_end: hard_line_start,
            last_glyph_atom: None,
        }
    }

    fn emit_box(&mut self, payload: BoxPayload, ctx: &HardLineContext<'_>, rag_tracking_px: f32) {
        for atom in &ctx.atoms[payload.atom_start as usize..payload.atom_end as usize] {
            self.emit_atom(atom, ctx, rag_tracking_px);
        }
    }

    fn emit_atom(&mut self, atom: &ShapedAtom, ctx: &HardLineContext<'_>, rag_tracking_px: f32) {
        self.byte_start = Some(
            self.byte_start
                .map_or(atom.byte_range.start, |cur| cur.min(atom.byte_range.start)),
        );
        self.byte_end = self.byte_end.max(atom.byte_range.end);

        if let Some(obj_idx) = atom.inline_obj_idx
            && let Some((_, obj, w, h)) = ctx.inline_objs.get(obj_idx as usize)
        {
            self.inline_boxes.push(PositionedInlineObject {
                rect: Rect {
                    x: self.x,
                    y: self.baseline_y - h * 0.8,
                    width: *w,
                    height: *h,
                },
                baseline_y: self.baseline_y,
                object: obj.clone(),
                display_byte_range: atom.byte_range.clone(),
            });
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + *w,
                display_byte_range: atom.byte_range.clone(),
                is_rtl: false,
            });
            self.x += *w;
            return;
        }

        let rf = &ctx.run_fonts[atom.run_font_idx as usize];
        if atom.is_space {
            let space_w = (atom.advance.max(rf.font_size * 0.25) + rag_tracking_px).max(0.0);
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + space_w,
                display_byte_range: atom.byte_range.clone(),
                is_rtl: false,
            });
            self.x += space_w;
            return;
        }

        let mut gx = self.x;
        let glyph_slice =
            &ctx.raw_glyphs[atom.glyph_range.start as usize..atom.glyph_range.end as usize];
        for rg in glyph_slice {
            self.glyphs.push(PositionedGlyph {
                font_data: rf.font_data.clone(),
                font_index: rf.font_index,
                font_size: rf.font_size,
                normalized_coords: rf.normalized_coords,
                glyph_id: rg.id,
                x: gx + rg.x_offset,
                y: self.baseline_y - rg.y_offset,
                advance: rg.advance,
                style: atom.style,
                display_byte_range: atom.byte_range.clone(),
            });
            gx += rg.advance;
        }
        let span_w = if atom.advance > 0.0 {
            atom.advance
        } else {
            (gx - self.x).max(0.0)
        };
        let tracked_span_w = (span_w + rag_tracking_px).max(0.0);
        self.caret_spans.push(CaretSpan {
            x_start: self.x,
            x_end: self.x + tracked_span_w,
            display_byte_range: atom.byte_range.clone(),
            is_rtl: false,
        });
        self.last_glyph_atom = Some((atom.run_font_idx, atom.style));
        self.x += (atom.advance + rag_tracking_px).max(0.0);
    }

    fn emit_glue(&mut self, width: f32, range: Option<&Range<usize>>) {
        if let Some(gr) = range {
            self.byte_start = Some(
                self.byte_start
                    .map_or(gr.start, |cur| cur.min(gr.start)),
            );
            self.byte_end = self.byte_end.max(gr.end);
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + width,
                display_byte_range: gr.clone(),
                is_rtl: false,
            });
        }
        self.x += width;
    }

    fn append_wrap_space(&mut self, x_start: f32, width: f32, range: &Range<usize>) {
        self.byte_end = self.byte_end.max(range.end);
        self.caret_spans.push(CaretSpan {
            x_start,
            x_end: x_start + width,
            display_byte_range: range.clone(),
            is_rtl: false,
        });
    }

    fn append_discretionary_hyphen(
        &mut self,
        run_fonts: &[RunFont],
        hyphen_cache: &mut HyphenMetricsCache,
    ) {
        let Some((rf_idx, style)) = self.last_glyph_atom.take() else {
            return;
        };
        let rf = &run_fonts[rf_idx as usize];
        let Some((gid, adv)) = hyphen_cache.lookup(rf) else {
            return;
        };
        self.glyphs.push(PositionedGlyph {
            font_data: rf.font_data.clone(),
            font_index: rf.font_index,
            font_size: rf.font_size,
            normalized_coords: rf.normalized_coords,
            glyph_id: gid,
            x: self.x,
            y: self.baseline_y,
            advance: adv,
            style,
            display_byte_range: self.byte_end..self.byte_end,
        });
        self.x += adv;
    }

    fn shift_x(&mut self, dx: f32) {
        if dx.abs() <= 1e-4 {
            return;
        }
        for g in &mut self.glyphs {
            g.x += dx;
        }
        for ib in &mut self.inline_boxes {
            ib.rect.x += dx;
        }
        for cs in &mut self.caret_spans {
            cs.x_start += dx;
            cs.x_end += dx;
        }
        self.x += dx;
    }

    fn finish(
        self,
        bl: &BrokenLine,
        default_start: usize,
        geom: (f32, f32, f32),
    ) -> PositionedLine {
        let (x_origin, left_hang_px, width) = geom;
        let byte_start = self.byte_start.unwrap_or(default_start);
        PositionedLine {
            y_top: self.y_top,
            baseline_y: self.baseline_y,
            line_height: self.line_height,
            x_origin,
            width,
            left_hang_px,
            right_hang_px: bl.right_hang_px,
            ends_with_hyphen: bl.ends_with_hyphen,
            display_byte_range: byte_start..self.byte_end,
            glyphs: self.glyphs,
            inline_boxes: self.inline_boxes,
            caret_spans: self.caret_spans,
        }
    }
}

pub(crate) fn position_broken_line(
    bl: &BrokenLine,
    line_pos: (usize, usize, Option<usize>),
    ctx: &HardLineContext<'_>,
    y_cursor: f32,
    hyphen_cache: &mut HyphenMetricsCache,
) -> PositionedLine {
    let (line_idx, last_line_idx, next_item_start) = line_pos;
    let line_height = compute_line_height(&ctx.kp_items[bl.item_range.clone()], ctx);
    let line_indent = if line_idx > 0 {
        ctx.config.hanging_indent_px.max(0.0)
    } else {
        0.0
    };
    let is_centered = ctx.config.alignment == AlignmentMode::Centered;
    let left_hang = if is_centered { 0.0 } else { bl.left_hang_px };
    let start_x = line_indent - left_hang;
    let mut assembler = LineAssembler::new(y_cursor, line_height, start_x, ctx.hard_line_start);

    let justified_ratio = (ctx.config.alignment == AlignmentMode::Justified
        && line_idx < last_line_idx
        && bl.adjustment_ratio.is_finite())
    .then_some(bl.adjustment_ratio);
    let rag_u = (uses_good_rag(ctx.config)
        && bl.adjustment_ratio.is_finite()
        && bl.adjustment_ratio != 0.0)
        .then_some(bl.adjustment_ratio);
    let rag_tracking_px = rag_u.map_or(0.0, |u| u * RAG_TRACKING_LIMIT_EM * ctx.config.font_size_px);

    for item_idx in bl.item_range.clone() {
        match &ctx.kp_items[item_idx] {
            KpItem::Box { payload, .. } => assembler.emit_box(*payload, ctx, rag_tracking_px),
            KpItem::Glue {
                width,
                stretch,
                shrink,
            } => {
                let w = if let Some(u) = rag_u {
                    (*width * (1.0 + u * RAG_WORD_SPACE_LIMIT) + rag_tracking_px).max(*width * 0.5)
                } else {
                    adjusted_glue_width(*width, *stretch, *shrink, justified_ratio)
                };
                assembler.emit_glue(w, ctx.glue_ranges[item_idx].as_ref());
            }
            KpItem::Penalty { .. } => {}
        }
    }

    // Include every contiguous consumed wrap-boundary space between this line and the next
    // line so caret movement and selection highlights never skip multi-space wraps.
    if line_idx < last_line_idx
        && let Some(next_start) = next_item_start
    {
        let mut wrap_x = assembler.x;
        let limit = next_start.min(ctx.kp_items.len());
        for item_idx in bl.item_range.end..limit {
            if let KpItem::Glue { width, .. } = ctx.kp_items[item_idx]
                && let Some(ref gr) = ctx.glue_ranges[item_idx]
            {
                assembler.append_wrap_space(wrap_x, width, gr);
                wrap_x += width;
            }
        }
    }

    // Append discretionary hyphen glyph when Knuth-Plass broke inside a word.
    if bl.ends_with_hyphen {
        assembler.append_discretionary_hyphen(ctx.run_fonts, hyphen_cache);
    }

    let content_w = (assembler.x - start_x).max(0.0);
    let x_origin = if is_centered {
        let shift = ((ctx.config.measure_px - line_indent - content_w) * 0.5).max(0.0);
        assembler.shift_x(shift);
        line_indent + shift
    } else {
        line_indent
    };

    assembler.finish(
        bl,
        ctx.hard_line_start,
        (x_origin, left_hang, content_w),
    )
}
