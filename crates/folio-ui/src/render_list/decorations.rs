//! Low-level GPU quad emission, glyph rasterization, math layout emission, spellcheck underlines,
//! active-word ghosts, and text range helpers shared across block renderers.

use crate::theme::ThemePalette;
use folio_core::{BlockData, DocPos, RunStyle, project_block_data};
use folio_spell::{ActiveWordGhost, GhostKind, ScriptLintKind, SpellIssueKind, SpellSpan};
use folio_typo::{
    AlignmentMode, GlyphAtlas, GlyphKey, GlyphRequest, MathLayout, ParagraphLayoutEngine,
    PositionedGlyph, PositionedParagraph, RasterMode, Rect, TypographyConfig,
};
use std::ops::Range;

use super::{CachedBlockQuads, GpuQuad, VisibleCitationRect, VisibleLinkRect};

/// Accumulator for GPU quads and primitive counters emitted during a single frame or cached block.
pub(super) struct QuadSink {
    pub(super) quads: Vec<GpuQuad>,
    pub(super) rect_count: usize,
    pub(super) glyph_count: usize,
}

impl QuadSink {
    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            quads: Vec::with_capacity(cap),
            rect_count: 0,
            glyph_count: 0,
        }
    }

    pub(super) fn push_rect(&mut self, rect: Rect, color: [f32; 4], scale: f32) {
        self.quads.push(GpuQuad {
            pos_size: [
                rect.x * scale,
                rect.y * scale,
                (rect.width * scale).max(1.0),
                (rect.height * scale).max(1.0),
            ],
            uv_rect: [0.0; 4],
            fg_color: color,
            bg_color: color,
            kind: 0,
            _pad: [0; 3],
        });
        self.rect_count += 1;
    }

    pub(super) fn push_frame_border(&mut self, rect: Rect, border_col: [f32; 4], scale: f32) {
        self.push_frame_border_width(rect, 1.0, border_col, scale);
    }

    pub(super) fn push_frame_border_width(
        &mut self,
        rect: Rect,
        thickness: f32,
        border_col: [f32; 4],
        scale: f32,
    ) {
        self.push_rect(
            Rect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: thickness,
            },
            border_col,
            scale,
        );
        self.push_rect(
            Rect {
                x: rect.x,
                y: rect.y + rect.height - thickness,
                width: rect.width,
                height: thickness,
            },
            border_col,
            scale,
        );
        self.push_rect(
            Rect {
                x: rect.x,
                y: rect.y,
                width: thickness,
                height: rect.height,
            },
            border_col,
            scale,
        );
        self.push_rect(
            Rect {
                x: rect.x + rect.width - thickness,
                y: rect.y,
                width: thickness,
                height: rect.height,
            },
            border_col,
            scale,
        );
    }

    pub(super) fn push_wavy_underline(
        &mut self,
        origin: (f32, f32),
        width: f32,
        color: [f32; 4],
        scale: f32,
    ) {
        let w_phys = (width * scale).max(2.0);
        let h_phys = (4.5 * scale).max(4.5);
        let x_phys = (origin.0 * scale).round();
        let y_phys = (origin.1 * scale).round();
        let period = (5.5 * scale).max(4.0);
        let phase_x = x_phys.rem_euclid(period);
        self.quads.push(GpuQuad {
            pos_size: [x_phys, y_phys, w_phys, h_phys],
            uv_rect: [phase_x, 0.0, phase_x + w_phys, h_phys],
            fg_color: color,
            bg_color: [period, 0.68 * scale, h_phys, 0.0],
            kind: 3,
            _pad: [0; 3],
        });
        self.rect_count += 1;
    }

    /// Emits an analytical anti-aliased rounded rectangle (`stroke > 0.0` for hairline border,
    /// `stroke <= 0.0` for solid fill).
    pub(super) fn push_rounded_rect(
        &mut self,
        rect: Rect,
        radius_stroke: (f32, f32),
        color: [f32; 4],
        scale: f32,
    ) -> usize {
        let slot = self.quads.len();
        let (pos_size, uv_rect, bg_color) =
            rounded_rect_quad_geom(rect, radius_stroke.0, radius_stroke.1, scale);
        self.quads.push(GpuQuad {
            pos_size,
            uv_rect,
            fg_color: color,
            bg_color,
            kind: 5,
            _pad: [0; 3],
        });
        self.rect_count += 1;
        slot
    }

    pub(super) fn update_rounded_rect_bounds(
        &mut self,
        slot: usize,
        rect: Rect,
        radius_stroke: (f32, f32),
        scale: f32,
    ) {
        let (pos_size, uv_rect, bg_color) =
            rounded_rect_quad_geom(rect, radius_stroke.0, radius_stroke.1, scale);
        self.quads[slot].pos_size = pos_size;
        self.quads[slot].uv_rect = uv_rect;
        self.quads[slot].bg_color = bg_color;
    }
}

fn rounded_rect_quad_geom(
    rect: Rect,
    radius: f32,
    stroke: f32,
    scale: f32,
) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let x_phys = (rect.x * scale).round();
    let y_phys = (rect.y * scale).round();
    let w_phys = (rect.width * scale).round().max(2.0);
    let h_phys = (rect.height * scale).round().max(2.0);
    let r_phys = (radius * scale).max(0.0);
    let s_phys = if stroke > 0.0 {
        (stroke * scale).max(1.0)
    } else {
        0.0
    };
    (
        [x_phys, y_phys, w_phys, h_phys],
        [0.0, 0.0, w_phys, h_phys],
        [w_phys, h_phys, r_phys, s_phys],
    )
}

impl QuadSink {

    pub(super) fn emit_positioned_glyph(
        &mut self,
        g: &PositionedGlyph,
        origin: (f32, f32),
        style: GlyphDrawStyle,
        atlas: &mut GlyphAtlas,
    ) {
        let phys_x = (origin.0 + g.x) * style.scale;
        let phys_y = (origin.1 + g.y) * style.scale;
        let (key, snapped_x) = GlyphKey::from_position(
            GlyphRequest {
                font_id: g.font_id(),
                font_data: g.font_data.data(),
                font_index: g.font_index,
                glyph_id: g.glyph_id,
                font_size: g.font_size * style.scale,
                normalized_coords: g.normalized_coords.as_slice(),
            },
            phys_x,
            style.raster_mode,
        );
        if let Some(ag) = atlas.get_or_rasterize_with_coords(
            g.font_data.data(),
            key,
            g.normalized_coords.as_slice(),
        ) {
            self.push_atlas_glyph(ag, atlas.dimensions(), (snapped_x, phys_y), style);
        }
    }

    pub(super) fn emit_vector_icon(
        &mut self,
        icon: VectorIconDraw<'_>,
        origin_logical: (f32, f32),
        style: GlyphDrawStyle,
        atlas: &mut GlyphAtlas,
    ) {
        let size_phys = (icon.size_logical * style.scale).max(4.0);
        if let Some(ag) = atlas.get_or_rasterize_vector_icon(
            icon.icon_id,
            size_phys,
            icon.stroke_width_24,
            icon.commands,
        ) {
            let pos_phys = (
                (origin_logical.0 * style.scale).round(),
                (origin_logical.1 * style.scale).round(),
            );
            self.push_atlas_glyph(ag, atlas.dimensions(), pos_phys, style);
        }
    }

    pub(super) fn emit_math_layout(
        &mut self,
        ml: &MathLayout,
        origin: (f32, f32),
        style: GlyphDrawStyle,
        atlas: &mut GlyphAtlas,
    ) {
        for rule in &ml.rules {
            self.push_rect(
                Rect {
                    x: origin.0 + rule.x,
                    y: origin.1 + rule.y,
                    width: rule.width,
                    height: rule.height.max(1.0),
                },
                style.fg,
                style.scale,
            );
        }

        for mg in &ml.glyphs {
            let phys_x = (origin.0 + mg.x) * style.scale;
            let phys_y = (origin.1 + mg.y) * style.scale;
            let (key, snapped_x) = GlyphKey::from_position(
                GlyphRequest {
                    font_id: mg.font_id,
                    font_data: &mg.font_data,
                    font_index: mg.font_index,
                    glyph_id: mg.glyph_id,
                    font_size: mg.font_size * style.scale,
                    normalized_coords: &[],
                },
                phys_x,
                style.raster_mode,
            );
            if let Some(ag) = atlas.get_or_rasterize(&mg.font_data, key) {
                self.push_atlas_glyph(ag, atlas.dimensions(), (snapped_x, phys_y), style);
            }
        }
    }

    fn push_atlas_glyph(
        &mut self,
        ag: folio_typo::AtlasGlyph,
        atlas_dims: (u32, u32),
        pos_phys: (f32, f32),
        style: GlyphDrawStyle,
    ) {
        let inv_aw = 1.0 / atlas_dims.0 as f32;
        let inv_ah = 1.0 / atlas_dims.1 as f32;
        let gx = pos_phys.0 + ag.placement_left as f32;
        let gy = pos_phys.1.round() - ag.placement_top as f32;
        let mut fg_color = style.fg;
        if ag.is_color && style.dim_factor > 0.0 {
            fg_color[3] *= 1.0 - style.dim_factor.clamp(0.0, 1.0) * 0.65;
        }
        self.quads.push(GpuQuad {
            pos_size: [gx, gy, ag.width as f32, ag.height as f32],
            uv_rect: [
                ag.atlas_x as f32 * inv_aw,
                ag.atlas_y as f32 * inv_ah,
                (ag.atlas_x + ag.width) as f32 * inv_aw,
                (ag.atlas_y + ag.height) as f32 * inv_ah,
            ],
            fg_color,
            bg_color: style.bg,
            kind: if ag.is_color {
                4
            } else if ag.is_lcd {
                2
            } else {
                1
            },
            _pad: [0; 3],
        });
        self.glyph_count += 1;
    }
}

/// Parameters describing one geometric `zeno` icon to rasterize and emit into the frame.
pub(super) struct VectorIconDraw<'a> {
    pub(super) icon_id: u32,
    pub(super) size_logical: f32,
    pub(super) stroke_width_24: f32,
    pub(super) commands: &'a [zeno::Command],
}

/// Color, scale, rasterization mode, and optional color-emoji dimming blend (`0.0..=1.0`).
#[derive(Debug, Clone, Copy)]
pub(super) struct GlyphDrawStyle {
    pub(super) fg: [f32; 4],
    pub(super) bg: [f32; 4],
    pub(super) scale: f32,
    pub(super) raster_mode: RasterMode,
    pub(super) dim_factor: f32,
}

impl GlyphDrawStyle {
    pub(super) const fn new(
        fg: [f32; 4],
        bg: [f32; 4],
        scale: f32,
        raster_mode: RasterMode,
    ) -> Self {
        Self {
            fg,
            bg,
            scale,
            raster_mode,
            dim_factor: 0.0,
        }
    }

    pub(super) const fn with_dim(mut self, dim_factor: f32) -> Self {
        self.dim_factor = dim_factor;
        self
    }
}

/// Parameters for emitting spellcheck wavy underlines across one block.
pub(super) struct SpellUnderlineParams<'a> {
    pub(super) proj: &'a folio_core::DisplayProjection,
    pub(super) laid: &'a PositionedParagraph,
    pub(super) spans: &'a [SpellSpan],
    pub(super) cursor_in_block: Option<usize>,
    pub(super) focused_range: Option<&'a Range<usize>>,
    pub(super) autocorrect_range: Option<&'a Range<usize>>,
    pub(super) origin: (f32, f32),
    pub(super) color: [f32; 4],
    pub(super) warning_color: [f32; 4],
    pub(super) scale: f32,
}

/// Parameters for rendering an inline word completion or autocorrect ghost at the caret.
pub(super) struct WordGhostParams<'a> {
    pub(super) ghost: &'a ActiveWordGhost,
    pub(super) laid: &'a PositionedParagraph,
    pub(super) local_caret: Rect,
    pub(super) origin: (f32, f32),
    pub(super) typo: &'a TypographyConfig,
    pub(super) palette: &'a ThemePalette,
    pub(super) scale: f32,
    pub(super) raster_mode: RasterMode,
}

/// Physical and logical offsets used to stamp a cached block into the viewport frame.
pub(super) struct CachedQuadShift {
    pub(super) shift_x_phys: f32,
    pub(super) shift_y_phys: f32,
    pub(super) origin_x_logical: f32,
    pub(super) origin_y_logical: f32,
    pub(super) block_idx: usize,
}

fn spell_kind_tag(kind: SpellIssueKind) -> u64 {
    match kind {
        SpellIssueKind::Spelling => 0,
        SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue) => 1,
        SpellIssueKind::ScriptLint(ScriptLintKind::OrphanParenthetical) => 2,
        SpellIssueKind::ScriptLint(ScriptLintKind::ConsecutiveSpaces) => 3,
        SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift) => 4,
    }
}

pub(super) fn hash_spell_spans(spans: &[SpellSpan]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for sp in spans {
        for v in [
            sp.raw_range.start as u64,
            sp.raw_range.end as u64,
            spell_kind_tag(sp.kind),
        ] {
            h ^= v;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    if h == 0 { 1 } else { h }
}

pub(super) fn emit_spell_underlines(params: &SpellUnderlineParams<'_>, sink: &mut QuadSink) {
    let mut emitted_autocorrect = false;
    for sp in params.spans {
        let is_focused = params.focused_range.is_some_and(|fr| fr == &sp.raw_range);
        let is_autocorrect = params
            .autocorrect_range
            .is_some_and(|ar| ar == &sp.raw_range);
        if is_autocorrect {
            emitted_autocorrect = true;
        }
        if !is_focused
            && !is_autocorrect
            && let Some(raw_c) = params.cursor_in_block
            && sp.raw_range.start <= raw_c
            && raw_c <= sp.raw_range.end
        {
            // Suppress wavy underline on the word actively being typed unless it has an active
            // autocorrect replacement ghost (`→ correction`) or is explicitly focused.
            continue;
        }
        let disp_range = params.proj.raw_range_to_display_range(sp.raw_range.clone());
        if disp_range.start >= disp_range.end {
            continue;
        }
        let color = match sp.kind {
            SpellIssueKind::Spelling => params.color,
            SpellIssueKind::ScriptLint(_) => params.warning_color,
        };
        emit_span_wavy_lines(params, disp_range, color, sink);
    }
    if !emitted_autocorrect && let Some(ar) = params.autocorrect_range {
        let disp_range = params.proj.raw_range_to_display_range(ar.clone());
        if disp_range.start < disp_range.end {
            emit_span_wavy_lines(params, disp_range, params.color, sink);
        }
    }
}

fn emit_span_wavy_lines(
    params: &SpellUnderlineParams<'_>,
    disp_range: Range<usize>,
    color: [f32; 4],
    sink: &mut QuadSink,
) {
    for line in &params.laid.lines {
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for g in &line.glyphs {
            if g.display_byte_range.start < disp_range.end
                && g.display_byte_range.end > disp_range.start
            {
                min_x = min_x.min(g.x);
                max_x = max_x.max(g.x + g.advance);
            }
        }
        // Also inspect `caret_spans` so whitespace-only script lint spans (such as
        // `ScriptLintKind::ConsecutiveSpaces`) draw exact wavy underlines across glue spaces.
        for cs in &line.caret_spans {
            if cs.display_byte_range.start < disp_range.end
                && cs.display_byte_range.end > disp_range.start
            {
                min_x = min_x.min(cs.x_start);
                max_x = max_x.max(cs.x_end);
            }
        }
        if min_x.is_finite() && max_x > min_x {
            sink.push_wavy_underline(
                (
                    params.origin.0 + min_x,
                    params.origin.1 + line.baseline_y + 1.8,
                ),
                max_x - min_x,
                color,
                params.scale,
            );
        }
    }
}

pub(super) fn emit_active_word_ghost(
    params: &WordGhostParams<'_>,
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    sink: &mut QuadSink,
) {
    let text = params.ghost.replacement_text();
    if text.is_empty() {
        return;
    }

    // Locate the line containing the caret so ghost glyphs sit on the exact same baseline.
    let active_line = params.laid.lines.iter().min_by(|a, b| {
        let da = (a.y_top - params.local_caret.y).abs();
        let db = (b.y_top - params.local_caret.y).abs();
        da.total_cmp(&db)
    });
    let Some(line) = active_line else {
        return;
    };

    let has_trailing_glyphs = line
        .glyphs
        .iter()
        .any(|g| g.x >= params.local_caret.x - 0.5 && g.advance > 0.0);

    let mut ghost_typo = params.typo.clone();
    ghost_typo.alignment = AlignmentMode::RaggedRight;
    ghost_typo.enable_hyphenation = false;
    ghost_typo.measure_px = 600.0;

    let ghost_proj = project_block_data(&BlockData::text(&text), None, |_| None);
    let ghost_laid = layout_engine.layout_projection_cached(&ghost_proj, &ghost_typo);
    let Some(g_line) = ghost_laid.lines.first() else {
        return;
    };

    let replacement_w: f32 = g_line.glyphs.last().map(|g| g.x + g.advance).unwrap_or(0.0);
    if replacement_w <= 0.5 {
        return;
    }

    let font_px = params.typo.font_size_px.max(10.0);
    let is_autocorrect = params.ghost.kind == GhostKind::Autocorrect;
    let lead_gap = if is_autocorrect {
        (font_px * 0.14).max(2.0)
    } else {
        0.0
    };
    let arrow_w = if is_autocorrect {
        (font_px * 0.56).clamp(8.0, 14.0)
    } else {
        0.0
    };
    let trail_gap = if is_autocorrect {
        (font_px * 0.24).max(3.0)
    } else {
        0.0
    };
    let arrow_prefix_w = lead_gap + arrow_w + trail_gap;
    let ghost_w = arrow_prefix_w + replacement_w;

    let ghost_x = params.origin.0 + params.local_caret.x + 2.0;
    let baseline_y = params.origin.1 + line.baseline_y;
    let baseline_shift_y = baseline_y - g_line.baseline_y;

    // When editing mid-line (glyphs exist to the right of the caret) or showing an autocorrect
    // hint, back the ghost with a subtle paper pill so it never collides visually with prose.
    let bg_color = if has_trailing_glyphs || is_autocorrect {
        let pad_x = 4.0;
        let pill_x = ghost_x - pad_x * 0.5;
        let pill_y = params.origin.1 + line.y_top + 2.0;
        let pill_w = ghost_w + pad_x * 1.5;
        let pill_h = (line.line_height - 4.0).max(16.0);
        sink.push_rect(
            Rect {
                x: pill_x - 1.0,
                y: pill_y - 1.0,
                width: pill_w + 2.0,
                height: pill_h + 2.0,
            },
            params.palette.border,
            params.scale,
        );
        sink.push_rect(
            Rect {
                x: pill_x,
                y: pill_y,
                width: pill_w,
                height: pill_h,
            },
            params.palette.paper,
            params.scale,
        );
        params.palette.paper
    } else {
        params.palette.paper
    };

    let fg_color = match params.ghost.kind {
        GhostKind::Completion => params.palette.dimmed_ink,
        GhostKind::Autocorrect => params.palette.muted_ink,
    };

    if is_autocorrect {
        // Font-independent vector right arrow centered vertically on x-height so Courier Prime,
        // STIX Two Text, and all bundled presets render an identical crisp arrow before the word.
        let arrow_x = ghost_x + lead_gap;
        let mid_y = baseline_y - font_px * 0.30;
        let stroke = (font_px * 0.08).clamp(1.2, 2.0);
        let head_len = (arrow_w * 0.34).clamp(2.8, 5.0);
        let head_half = (font_px * 0.19).clamp(2.6, 4.5);
        let tip_x = arrow_x + arrow_w;
        sink.push_rect(
            Rect {
                x: arrow_x,
                y: mid_y - stroke * 0.5,
                width: (arrow_w - stroke * 0.5).max(2.0),
                height: stroke,
            },
            fg_color,
            params.scale,
        );
        const HEAD_STEPS: usize = 3;
        for step in 1..=HEAD_STEPS {
            let t = step as f32 / HEAD_STEPS as f32;
            let bx = tip_x - t * head_len - stroke * 0.5;
            let dy = t * head_half;
            sink.push_rect(
                Rect {
                    x: bx,
                    y: mid_y - dy - stroke * 0.5,
                    width: stroke,
                    height: stroke,
                },
                fg_color,
                params.scale,
            );
            sink.push_rect(
                Rect {
                    x: bx,
                    y: mid_y + dy - stroke * 0.5,
                    width: stroke,
                    height: stroke,
                },
                fg_color,
                params.scale,
            );
        }
    }

    let draw_style = GlyphDrawStyle::new(fg_color, bg_color, params.scale, params.raster_mode);
    let repl_x = ghost_x + arrow_prefix_w;
    for g in &g_line.glyphs {
        sink.emit_positioned_glyph(g, (repl_x, baseline_shift_y), draw_style, atlas);
    }
}

pub(super) fn append_shifted_cached_quads(
    cached: &CachedBlockQuads,
    shift: CachedQuadShift,
    sink: &mut QuadSink,
    citation_rects: &mut Vec<VisibleCitationRect>,
    link_rects: &mut Vec<VisibleLinkRect>,
) {
    sink.quads.reserve(cached.quads.len());
    for q in &cached.quads {
        let mut shifted = *q;
        shifted.pos_size[0] += shift.shift_x_phys;
        shifted.pos_size[1] += shift.shift_y_phys;
        if shifted.kind == 3 {
            let period = shifted.bg_color[0].max(4.0);
            let phase_x = shifted.pos_size[0].rem_euclid(period);
            let w_phys = shifted.pos_size[2];
            shifted.uv_rect[0] = phase_x;
            shifted.uv_rect[2] = phase_x + w_phys;
        }
        sink.quads.push(shifted);
    }
    sink.rect_count += cached.rect_count;
    sink.glyph_count += cached.glyph_count;
    for cr in &cached.citation_rects {
        citation_rects.push(VisibleCitationRect {
            block_idx: shift.block_idx,
            keys: cr.keys.clone(),
            x: shift.origin_x_logical + cr.x,
            y: shift.origin_y_logical + cr.y,
            width: cr.width,
            height: cr.height,
        });
    }
    for lr in &cached.link_rects {
        link_rects.push(VisibleLinkRect {
            block_idx: shift.block_idx,
            raw_range: lr.raw_range.clone(),
            target: lr.target.clone(),
            kind: lr.kind,
            x: shift.origin_x_logical + lr.x,
            y: shift.origin_y_logical + lr.y,
            width: lr.width,
            height: lr.height,
        });
    }
}

pub(super) fn choose_glyph_color(
    style: RunStyle,
    dimmed: bool,
    is_quote: bool,
    palette: &ThemePalette,
) -> [f32; 4] {
    if dimmed {
        return palette.dimmed_ink;
    }
    if style.is_syntax_marker() {
        return palette.muted_ink;
    }
    if style.is_citation() || style.is_link() || style.is_footnote_ref() {
        return palette.accent;
    }
    if style.is_entity_tag() {
        return palette.entity_tag_colors(false).0;
    }
    if is_quote {
        return palette.quote_ink();
    }
    palette.ink
}

/// Emits quiet dotted underlines beneath every unfocused `[[Entity]]` span in `proj.entity_tags`.
///
/// Plain-prose Aho-Corasick mentions are not in `proj.entity_tags` and remain completely unstyled.
pub(super) fn emit_entity_tag_underlines(
    proj: &folio_core::DisplayProjection,
    laid: &PositionedParagraph,
    origin: (f32, f32),
    color_scale: ([f32; 4], f32),
    sink: &mut QuadSink,
) {
    if proj.entity_tags.is_empty() {
        return;
    }
    const DOT_WIDTH_PX: f32 = 1.5;
    const DOT_STEP_PX: f32 = 3.5;
    let (color, scale) = color_scale;

    for tag in &proj.entity_tags {
        for line in &laid.lines {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            for g in &line.glyphs {
                if g.display_byte_range.start < tag.display_range.end
                    && g.display_byte_range.end > tag.display_range.start
                {
                    min_x = min_x.min(g.x);
                    max_x = max_x.max(g.x + g.advance);
                }
            }
            if !min_x.is_finite() || max_x <= min_x {
                continue;
            }
            let y = origin.1 + line.baseline_y + 2.5;
            let mut x = min_x;
            while x < max_x {
                let w = DOT_WIDTH_PX.min(max_x - x).max(1.0);
                sink.push_rect(
                    Rect {
                        x: origin.0 + x,
                        y,
                        width: w,
                        height: 1.0,
                    },
                    color,
                    scale,
                );
                x += DOT_STEP_PX;
            }
        }
    }
}

pub(super) fn intersect_docpos_to_display(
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
    let disp = proj.raw_range_to_display_range(raw_start..raw_end);
    (disp.start < disp.end).then_some(disp)
}

pub(super) fn sentence_range_around(text: &str, byte_pos: usize) -> Range<usize> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r11_color_emoji_dim_factor_reduces_alpha_without_affecting_monochrome_glyphs() {
        let mut sink = QuadSink::with_capacity(4);
        let color_ag = folio_typo::AtlasGlyph {
            atlas_x: 0,
            atlas_y: 0,
            width: 16,
            height: 16,
            placement_left: 0,
            placement_top: 14,
            is_lcd: false,
            is_color: true,
        };
        let mono_ag = folio_typo::AtlasGlyph {
            is_color: false,
            ..color_ag
        };
        let base_fg = [0.2, 0.2, 0.2, 1.0];
        let base_bg = [0.98, 0.98, 0.96, 1.0];

        sink.push_atlas_glyph(
            color_ag,
            (256, 256),
            (10.0, 20.0),
            GlyphDrawStyle::new(base_fg, base_bg, 1.0, RasterMode::Grayscale).with_dim(0.0),
        );
        sink.push_atlas_glyph(
            color_ag,
            (256, 256),
            (30.0, 20.0),
            GlyphDrawStyle::new(base_fg, base_bg, 1.0, RasterMode::Grayscale).with_dim(1.0),
        );
        sink.push_atlas_glyph(
            mono_ag,
            (256, 256),
            (50.0, 20.0),
            GlyphDrawStyle::new(base_fg, base_bg, 1.0, RasterMode::Grayscale).with_dim(1.0),
        );

        assert_eq!(sink.quads[0].kind, 4);
        assert!((sink.quads[0].fg_color[3] - 1.0).abs() < 1e-4);
        assert_eq!(sink.quads[1].kind, 4);
        assert!(
            sink.quads[1].fg_color[3] < 0.5,
            "dimmed color emoji must lower fg_color.a for shader dimming"
        );
        assert_eq!(sink.quads[2].kind, 1);
        assert!(
            (sink.quads[2].fg_color[3] - 1.0).abs() < 1e-4,
            "monochrome glyphs keep full alpha (dimming is carried in dimmed_ink RGB)"
        );
    }
}
