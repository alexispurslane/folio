//! Pure-CPU high-DPI PNG block rasterizer for Markdown tables and display LaTeX equations
//! (used by Substack publishing to convert blocks that Substack cannot render natively).

use crate::atlas::{AtlasGlyph, GlyphAtlas, GlyphKey, GlyphRequest, RasterMode};
use crate::fonts::{ArticleFont, FontLibrary};
use crate::knuth_plass::AlignmentMode;
use crate::layout::{ParagraphLayoutEngine, PositionedParagraph, TypographyConfig};
use crate::math::{MathLayout, MathLayoutEngine};
use folio_core::{BlockData, DisplayProjection, InlineObject, project_block_data};
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage, codecs::png::PngEncoder};
use std::sync::Arc;

const PAPER_BG: [u8; 4] = [255, 255, 255, 255];
const HEADER_BG: [u8; 4] = [245, 245, 247, 255];
const ZEBRA_BG: [u8; 4] = [250, 250, 251, 255];
const BORDER_COL: [u8; 4] = [220, 222, 226, 255];
const HEADER_BORDER_COL: [u8; 4] = [176, 180, 188, 255];
const INK_COL: [u8; 4] = [26, 26, 28, 255];

const MAX_CANVAS_W_PX: u32 = 2048;
const MAX_CANVAS_H_PX: u32 = 4096;
const MAX_TABLE_COLS: usize = 32;
const MAX_TABLE_ROWS: usize = 250;
const TABLE_OUTER_PAD_PT: f32 = 12.0;
const TABLE_CELL_PAD_X_PT: f32 = 12.0;
const TABLE_CELL_PAD_Y_PT: f32 = 9.0;
const MATH_PAD_X_PT: f32 = 20.0;
const MATH_PAD_Y_PT: f32 = 16.0;
const MATH_LINE_GAP_PT: f32 = 12.0;

/// Encoded PNG output and exact pixel dimensions produced by [`rasterize_table_png`] or
/// [`rasterize_math_png`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedBlockPng {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Layout and scale options for CPU block PNG rasterization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockRasterOptions {
    /// Logical width budget in CSS points (defaults to `680.0`, matching Substack's essay column).
    pub max_width_pt: f32,
    /// Base logical body font size in CSS points (defaults to `16.0`).
    pub font_size_pt: f32,
    /// Device pixel scale factor (defaults to `2.0` for crisp Retina rendering).
    pub scale: f32,
}

impl Default for BlockRasterOptions {
    fn default() -> Self {
        Self {
            max_width_pt: 680.0,
            font_size_pt: 16.0,
            scale: 2.0,
        }
    }
}

impl BlockRasterOptions {
    fn sanitized(self) -> Self {
        let defaults = Self::default();
        Self {
            max_width_pt: if self.max_width_pt.is_finite() {
                self.max_width_pt.clamp(200.0, 960.0)
            } else {
                defaults.max_width_pt
            },
            font_size_pt: if self.font_size_pt.is_finite() {
                self.font_size_pt.clamp(10.0, 32.0)
            } else {
                defaults.font_size_pt
            },
            scale: if self.scale.is_finite() {
                self.scale.clamp(1.0, 3.0)
            } else {
                defaults.scale
            },
        }
    }
}

struct CpuCanvas {
    image: RgbaImage,
    atlas: GlyphAtlas,
    scale: f32,
}

struct ParagraphDrawOpts<'a> {
    clip_x_pt: Option<(f32, f32)>,
    math: Option<&'a MathLayoutEngine>,
    inline_math_size_pt: f32,
}

impl CpuCanvas {
    fn new(width_pt: f32, height_pt: f32, scale: f32) -> Self {
        let width = ((width_pt * scale).ceil().max(16.0) as u32).min(MAX_CANVAS_W_PX);
        let height = ((height_pt * scale).ceil().max(16.0) as u32).min(MAX_CANVAS_H_PX);
        let image = RgbaImage::from_pixel(width, height, Rgba(PAPER_BG));
        Self {
            image,
            atlas: GlyphAtlas::new(1024, 1024),
            scale,
        }
    }

    fn fill_rect(&mut self, rect_pt: (f32, f32, f32, f32), color: [u8; 4]) {
        self.fill_rect_clipped(rect_pt, color, None);
    }

    fn fill_rect_clipped(
        &mut self,
        rect_pt: (f32, f32, f32, f32),
        color: [u8; 4],
        clip_x_px: Option<(i32, i32)>,
    ) {
        let (x_pt, y_pt, w_pt, h_pt) = rect_pt;
        let canvas_w = self.image.width() as i32;
        let (clip_min_x, clip_max_x) = match clip_x_px {
            Some((lo, hi)) => (lo.clamp(0, canvas_w), hi.clamp(0, canvas_w)),
            None => (0, canvas_w),
        };
        let x0 = ((x_pt * self.scale).round() as i32).clamp(clip_min_x, clip_max_x) as u32;
        let y0 = (y_pt * self.scale).round().max(0.0) as u32;
        let x1 = (((x_pt + w_pt) * self.scale).round() as i32)
            .clamp(clip_min_x, clip_max_x) as u32;
        let y1 = ((y_pt + h_pt) * self.scale)
            .round()
            .max(0.0)
            .min(self.image.height() as f32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for py in y0..y1 {
            for px in x0..x1 {
                blend_pixel(self.image.get_pixel_mut(px, py), color, 255);
            }
        }
    }

    fn draw_glyph(
        &mut self,
        req: GlyphRequest<'_>,
        pos_pt: (f32, f32),
        color: [u8; 4],
        clip_x_px: Option<(i32, i32)>,
    ) {
        if !pos_pt.0.is_finite() || !pos_pt.1.is_finite() {
            return;
        }
        let phys_x = pos_pt.0 * self.scale;
        let phys_y = pos_pt.1 * self.scale;
        let (key, snapped_x) = GlyphKey::from_position(req, phys_x, RasterMode::Grayscale);
        let Some(entry) = self.atlas.get_or_rasterize_with_coords(
            req.font_data,
            key,
            req.normalized_coords,
        ) else {
            return;
        };
        if entry.width == 0 || entry.height == 0 {
            return;
        }
        let dst_x = (snapped_x.round() as i32).saturating_add(entry.placement_left);
        let dst_y = (phys_y.round() as i32).saturating_sub(entry.placement_top);
        self.blit_atlas_entry(entry, (dst_x, dst_y), color, clip_x_px);
    }

    fn blit_atlas_entry(
        &mut self,
        entry: AtlasGlyph,
        dst: (i32, i32),
        color: [u8; 4],
        clip_x_px: Option<(i32, i32)>,
    ) {
        let (atlas_w, _) = self.atlas.dimensions();
        let atlas_pixels = self.atlas.pixels();
        let canvas_w = self.image.width() as i32;
        let canvas_h = self.image.height() as i32;
        let (min_x, max_x) = match clip_x_px {
            Some((lo, hi)) => (lo.clamp(0, canvas_w), hi.clamp(0, canvas_w)),
            None => (0, canvas_w),
        };
        if min_x >= max_x {
            return;
        }

        for gy in 0..entry.height {
            let cy = dst.1.saturating_add(gy as i32);
            if cy < 0 || cy >= canvas_h {
                continue;
            }
            for gx in 0..entry.width {
                let cx = dst.0.saturating_add(gx as i32);
                if cx < min_x || cx >= max_x {
                    continue;
                }
                let src_idx = (((entry.atlas_y + gy) * atlas_w + (entry.atlas_x + gx)) * 4) as usize;
                let dst_px = self.image.get_pixel_mut(cx as u32, cy as u32);
                blit_atlas_pixel(dst_px, &atlas_pixels[src_idx..src_idx + 4], entry.is_color, color);
            }
        }
    }

    fn draw_paragraph(
        &mut self,
        laid: &PositionedParagraph,
        origin_pt: (f32, f32),
        color: [u8; 4],
        opts: ParagraphDrawOpts<'_>,
    ) {
        let clip_x_px = opts.clip_x_pt.map(|(x0, x1)| {
            (
                (x0 * self.scale).floor() as i32,
                (x1 * self.scale).ceil() as i32,
            )
        });
        for line in &laid.lines {
            for g in &line.glyphs {
                let req = GlyphRequest {
                    font_id: g.font_id(),
                    font_data: g.font_data.data(),
                    font_index: g.font_index,
                    glyph_id: g.glyph_id,
                    font_size: g.font_size * self.scale,
                    normalized_coords: g.normalized_coords.as_slice(),
                };
                self.draw_glyph(
                    req,
                    (origin_pt.0 + g.x, origin_pt.1 + g.y),
                    color,
                    clip_x_px,
                );
                if g.style.is_strikethrough() {
                    self.fill_rect_clipped(
                        (
                            origin_pt.0 + g.x,
                            origin_pt.1 + line.baseline_y - g.font_size * 0.28,
                            g.advance,
                            1.2,
                        ),
                        color,
                        clip_x_px,
                    );
                }
                if g.style.is_underline() || g.style.is_link() {
                    self.fill_rect_clipped(
                        (
                            origin_pt.0 + g.x,
                            origin_pt.1 + line.baseline_y + 2.5,
                            g.advance,
                            1.0,
                        ),
                        color,
                        clip_x_px,
                    );
                }
            }
            for ib in &line.inline_boxes {
                if let InlineObject::Math { tex } = &ib.object
                    && let Some(math_eng) = opts.math
                {
                    let ml = math_eng.layout(tex, opts.inline_math_size_pt, false);
                    self.draw_math_layout(
                        &ml,
                        (origin_pt.0 + ib.rect.x, origin_pt.1 + ib.baseline_y),
                        color,
                        clip_x_px,
                    );
                }
            }
        }
    }

    fn draw_math_layout(
        &mut self,
        ml: &MathLayout,
        origin_pt: (f32, f32),
        color: [u8; 4],
        clip_x_px: Option<(i32, i32)>,
    ) {
        for rule in &ml.rules {
            self.fill_rect_clipped(
                (
                    origin_pt.0 + rule.x,
                    origin_pt.1 + rule.y,
                    rule.width.max(1.0 / self.scale),
                    rule.height.max(1.0 / self.scale),
                ),
                color,
                clip_x_px,
            );
        }
        for g in &ml.glyphs {
            let req = GlyphRequest {
                font_id: g.font_id,
                font_data: &g.font_data,
                font_index: g.font_index,
                glyph_id: g.glyph_id,
                font_size: g.font_size * self.scale,
                normalized_coords: &[],
            };
            self.draw_glyph(
                req,
                (origin_pt.0 + g.x, origin_pt.1 + g.y),
                color,
                clip_x_px,
            );
        }
    }

    fn encode_png(self) -> Result<RenderedBlockPng, String> {
        let width = self.image.width();
        let height = self.image.height();
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(&mut png_bytes);
        encoder
            .write_image(self.image.as_raw(), width, height, ExtendedColorType::Rgba8)
            .map_err(|err| format!("PNG encoding failed: {err}"))?;
        Ok(RenderedBlockPng {
            png_bytes,
            width,
            height,
        })
    }
}

fn blit_atlas_pixel(dst: &mut Rgba<u8>, atlas_rgba: &[u8], is_color: bool, tint: [u8; 4]) {
    let cov = atlas_rgba[3];
    if cov == 0 {
        return;
    }
    let src_col = if is_color {
        [atlas_rgba[0], atlas_rgba[1], atlas_rgba[2], 255]
    } else {
        tint
    };
    blend_pixel(dst, src_col, cov);
}

fn blend_pixel(dst: &mut Rgba<u8>, src: [u8; 4], coverage: u8) {
    let alpha = (u32::from(coverage) * u32::from(src[3]) + 127) / 255;
    if alpha == 0 {
        return;
    }
    if alpha >= 255 {
        *dst = Rgba([src[0], src[1], src[2], 255]);
        return;
    }
    let inv = 255 - alpha;
    dst[0] = ((u32::from(src[0]) * alpha + u32::from(dst[0]) * inv + 127) / 255) as u8;
    dst[1] = ((u32::from(src[1]) * alpha + u32::from(dst[1]) * inv + 127) / 255) as u8;
    dst[2] = ((u32::from(src[2]) * alpha + u32::from(dst[2]) * inv + 127) / 255) as u8;
    dst[3] = 255;
}

fn base_cell_typography(opts: BlockRasterOptions, measure_px: f32) -> TypographyConfig {
    TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: (opts.font_size_pt * 0.88).max(11.0),
        line_height_mult: 1.42,
        measure_px: measure_px.max(48.0),
        alignment: AlignmentMode::RaggedRight,
        enable_hyphenation: false,
        enable_hanging_punctuation: false,
        display_scale: opts.scale,
        ..TypographyConfig::default()
    }
}

fn project_markdown_table_cell(text: &str, bold: bool) -> DisplayProjection {
    let trimmed = text.trim();
    let data = BlockData::text(trimmed);
    let mut proj = project_block_data(&data, None, |_| None);
    if bold {
        apply_bold_to_projection(&mut proj);
    }
    proj
}

fn apply_bold_to_projection(proj: &mut DisplayProjection) {
    for run in &mut proj.runs {
        run.style.set_bold(true);
    }
}

fn layout_projected_cell(
    engine: &mut ParagraphLayoutEngine,
    cell: &DisplayProjection,
    bold: bool,
    cfg: &TypographyConfig,
) -> PositionedParagraph {
    if bold {
        let mut bolded = cell.clone();
        apply_bold_to_projection(&mut bolded);
        engine.layout_projection(&bolded, cfg)
    } else {
        engine.layout_projection(cell, cfg)
    }
}

fn compute_column_widths(
    engine: &mut ParagraphLayoutEngine,
    headers: &[DisplayProjection],
    rows: &[Vec<DisplayProjection>],
    table_w_pt: f32,
    opts: BlockRasterOptions,
) -> Vec<f32> {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let probe_cfg = base_cell_typography(opts, table_w_pt);
    let max_per_col = table_w_pt / col_count as f32;
    let min_col = (table_w_pt / (col_count as f32 * 2.4))
        .clamp(20.0, 120.0)
        .min(max_per_col);
    let mut weights = vec![min_col; col_count];

    for (c, h) in headers.iter().enumerate().take(col_count) {
        let laid = layout_projected_cell(engine, h, true, &probe_cfg);
        let w = laid
            .lines
            .iter()
            .map(|l| l.width)
            .fold(0.0_f32, f32::max)
            + TABLE_CELL_PAD_X_PT * 2.0;
        weights[c] = weights[c].max(w);
    }
    for row in rows {
        for (c, cell) in row.iter().enumerate().take(col_count) {
            let laid = layout_projected_cell(engine, cell, false, &probe_cfg);
            let w = laid
                .lines
                .iter()
                .map(|l| l.width)
                .fold(0.0_f32, f32::max)
                + TABLE_CELL_PAD_X_PT * 2.0;
            weights[c] = weights[c].max(w);
        }
    }

    let sum: f32 = weights.iter().sum();
    if sum <= 0.0 {
        return vec![max_per_col; col_count];
    }
    let cap = (table_w_pt * 0.65).max(max_per_col);
    let clamped: Vec<f32> = weights.into_iter().map(|w| w.min(cap)).collect();
    let clamped_sum: f32 = clamped.iter().sum();
    let scale = table_w_pt / clamped_sum.max(1.0);
    let floor_w = 48.0_f32.min(max_per_col);
    let floored: Vec<f32> = clamped
        .into_iter()
        .map(|w| (w * scale).max(floor_w))
        .collect();
    let floored_sum: f32 = floored.iter().sum();
    if floored_sum > table_w_pt && floored_sum > 0.0 {
        let renorm = table_w_pt / floored_sum;
        floored.into_iter().map(|w| w * renorm).collect()
    } else {
        floored
    }
}

fn measure_paragraph_height(laid: &PositionedParagraph, min_line_h: f32) -> f32 {
    if laid.lines.is_empty() {
        min_line_h
    } else {
        (laid.total_height - laid.paragraph_gap_px).max(min_line_h)
    }
}

struct LaidTableRow {
    cells: Vec<PositionedParagraph>,
    height_pt: f32,
}

fn layout_table_row(
    engine: &mut ParagraphLayoutEngine,
    raw_cells: &[DisplayProjection],
    col_widths: &[f32],
    bold: bool,
    opts: BlockRasterOptions,
) -> LaidTableRow {
    let min_line_h = (opts.font_size_pt * 0.88 * 1.42).max(16.0);
    let empty_cell = DisplayProjection::from_styled_runs(String::new(), Vec::new());
    let mut cells = Vec::with_capacity(col_widths.len());
    let mut max_content_h = min_line_h;
    for (c, &col_w) in col_widths.iter().enumerate() {
        let cell_proj = raw_cells.get(c).unwrap_or(&empty_cell);
        let pad_x = TABLE_CELL_PAD_X_PT.min((col_w * 0.25).max(2.0));
        let cfg = base_cell_typography(opts, (col_w - pad_x * 2.0).max(16.0));
        let laid = layout_projected_cell(engine, cell_proj, bold, &cfg);
        max_content_h = max_content_h.max(measure_paragraph_height(&laid, min_line_h));
        cells.push(laid);
    }
    LaidTableRow {
        cells,
        height_pt: max_content_h + TABLE_CELL_PAD_Y_PT * 2.0,
    }
}

/// Renders a GFM Markdown table (`headers`, `rows`) onto a light-paper high-DPI PNG.
pub fn rasterize_table_png(
    headers: &[String],
    rows: &[Vec<String>],
    fonts: &FontLibrary,
    options: &BlockRasterOptions,
) -> Result<RenderedBlockPng, String> {
    let header_projs: Vec<DisplayProjection> = headers
        .iter()
        .map(|h| project_markdown_table_cell(h, true))
        .collect();
    let row_projs: Vec<Vec<DisplayProjection>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| project_markdown_table_cell(cell, false))
                .collect()
        })
        .collect();
    rasterize_styled_table_png(&header_projs, &row_projs, fonts, options)
}

/// Renders a table whose cells are already projected into [`DisplayProjection`] runs (avoiding
/// double-parsing Markdown syntax while preserving bold, italic, code, and strikethrough spans).
pub fn rasterize_styled_table_png(
    headers: &[DisplayProjection],
    rows: &[Vec<DisplayProjection>],
    fonts: &FontLibrary,
    options: &BlockRasterOptions,
) -> Result<RenderedBlockPng, String> {
    let has_content = !headers.is_empty() || rows.iter().any(|r| !r.is_empty());
    if !has_content {
        return Err("Table is empty".to_owned());
    }
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if col_count > MAX_TABLE_COLS {
        return Err(format!(
            "Table has {col_count} columns, exceeding the {MAX_TABLE_COLS}-column PNG limit."
        ));
    }
    if rows.len() > MAX_TABLE_ROWS {
        return Err(format!(
            "Table has {} rows, exceeding the {MAX_TABLE_ROWS}-row PNG limit.",
            rows.len()
        ));
    }
    let opts = options.sanitized();
    let table_w_pt = (opts.max_width_pt - TABLE_OUTER_PAD_PT * 2.0).max(160.0);

    let mut engine = ParagraphLayoutEngine::new(fonts.clone());
    let col_widths = compute_column_widths(&mut engine, headers, rows, table_w_pt, opts);
    let total_table_w: f32 = col_widths.iter().sum();

    let header_row = (!headers.is_empty())
        .then(|| layout_table_row(&mut engine, headers, &col_widths, true, opts));
    let body_rows: Vec<LaidTableRow> = rows
        .iter()
        .map(|row| layout_table_row(&mut engine, row, &col_widths, false, opts))
        .collect();

    let header_h = header_row.as_ref().map_or(0.0, |r| r.height_pt + 1.5);
    let body_h: f32 = body_rows.iter().map(|r| r.height_pt + 1.0).sum();
    let total_w_pt = total_table_w + TABLE_OUTER_PAD_PT * 2.0;
    let total_h_pt = header_h + body_h + TABLE_OUTER_PAD_PT * 2.0;
    let effective_scale = fit_canvas_scale(total_w_pt, total_h_pt, opts.scale, "Table")?;

    let math_eng = fonts
        .math_font_data
        .as_ref()
        .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
    let cell_font_pt = (opts.font_size_pt * 0.88).max(11.0);
    let mut canvas = CpuCanvas::new(total_w_pt, total_h_pt, effective_scale);
    let ox = TABLE_OUTER_PAD_PT;
    let mut y = TABLE_OUTER_PAD_PT;

    if let Some(ref h_row) = header_row {
        canvas.fill_rect((ox, y, total_table_w, h_row.height_pt), HEADER_BG);
        draw_table_row_cells(
            &mut canvas,
            h_row,
            &col_widths,
            (ox, y),
            (math_eng.as_ref(), cell_font_pt),
        );
        y += h_row.height_pt;
        canvas.fill_rect((ox, y, total_table_w, 1.5), HEADER_BORDER_COL);
        y += 1.5;
    }

    for (idx, row) in body_rows.iter().enumerate() {
        if idx % 2 == 1 {
            canvas.fill_rect((ox, y, total_table_w, row.height_pt), ZEBRA_BG);
        }
        draw_table_row_cells(
            &mut canvas,
            row,
            &col_widths,
            (ox, y),
            (math_eng.as_ref(), cell_font_pt),
        );
        y += row.height_pt;
        canvas.fill_rect((ox, y, total_table_w, 1.0), BORDER_COL);
        y += 1.0;
    }

    // Outer frame painted after fills so HEADER_BG never overwrites the 1pt top hairline.
    let frame_h = (y - TABLE_OUTER_PAD_PT).max(1.0);
    canvas.fill_rect((ox, TABLE_OUTER_PAD_PT, total_table_w, 1.0), BORDER_COL);
    canvas.fill_rect((ox, TABLE_OUTER_PAD_PT, 1.0, frame_h), BORDER_COL);
    canvas.fill_rect(
        (ox + total_table_w - 1.0, TABLE_OUTER_PAD_PT, 1.0, frame_h),
        BORDER_COL,
    );

    canvas.encode_png()
}

fn fit_canvas_scale(
    total_w_pt: f32,
    total_h_pt: f32,
    requested_scale: f32,
    subject: &str,
) -> Result<f32, String> {
    let max_w = MAX_CANVAS_W_PX as f32 / total_w_pt.max(1.0);
    let max_h = MAX_CANVAS_H_PX as f32 / total_h_pt.max(1.0);
    let mut effective = requested_scale.min(max_w).min(max_h);
    if !effective.is_finite() || effective < 1.0 {
        return Err(format!(
            "{subject} exceeds maximum PNG dimensions ({MAX_CANVAS_W_PX}x{MAX_CANVAS_H_PX} px)."
        ));
    }
    // Step down 1 ULP if floating-point rounding would push `.ceil()` above the hard cap.
    while effective > 1.0
        && ((total_w_pt * effective).ceil() > MAX_CANVAS_W_PX as f32
            || (total_h_pt * effective).ceil() > MAX_CANVAS_H_PX as f32)
    {
        effective = f32::from_bits(effective.to_bits().saturating_sub(1));
    }
    Ok(effective)
}

fn draw_table_row_cells(
    canvas: &mut CpuCanvas,
    row: &LaidTableRow,
    col_widths: &[f32],
    origin_pt: (f32, f32),
    math_ctx: (Option<&MathLayoutEngine>, f32),
) {
    let (math, inline_math_size_pt) = math_ctx;
    let mut cx = origin_pt.0;
    for (cell, &col_w) in row.cells.iter().zip(col_widths.iter()) {
        let pad_x = TABLE_CELL_PAD_X_PT.min((col_w * 0.25).max(2.0));
        canvas.draw_paragraph(
            cell,
            (cx + pad_x, origin_pt.1 + TABLE_CELL_PAD_Y_PT),
            INK_COL,
            ParagraphDrawOpts {
                clip_x_pt: Some((cx + 1.0, cx + col_w - 1.0)),
                math,
                inline_math_size_pt,
            },
        );
        cx += col_w;
    }
}

fn match_env_command(rest: &str, cmd: &str) -> Option<usize> {
    if !rest.starts_with(cmd) {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut j = cmd.len();
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if bytes.get(j) != Some(&b'{') {
        return None;
    }
    j += 1;
    while j < bytes.len() && bytes[j] != b'}' {
        j += 1;
    }
    Some(if j < bytes.len() { j + 1 } else { j })
}

fn push_non_empty_math_line<'a>(tex: &'a str, start: usize, end: usize, lines: &mut Vec<&'a str>) {
    let trimmed = tex[start..end].trim();
    if !trimmed.is_empty() {
        lines.push(trimmed);
    }
}

fn split_math_lines(tex: &str) -> Vec<&str> {
    let bytes = tex.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut env_depth = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && bytes.get(i + 1) == Some(&b'\\') {
            if env_depth == 0 {
                push_non_empty_math_line(tex, start, i, &mut lines);
                start = i + 2;
            }
            i += 2;
            continue;
        }
        if bytes[i] == b'\\' {
            if let Some(len) = match_env_command(&tex[i..], r"\begin") {
                env_depth += 1;
                i += len;
                continue;
            }
            if let Some(len) = match_env_command(&tex[i..], r"\end") {
                env_depth = env_depth.saturating_sub(1);
                i += len;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'\n' && env_depth == 0 {
            push_non_empty_math_line(tex, start, i, &mut lines);
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }

    push_non_empty_math_line(tex, start, tex.len(), &mut lines);
    lines
}

/// Renders a display LaTeX equation (including multi-line `\\` expressions) onto a light-paper
/// high-DPI PNG using Folio's OpenType `MATH` layout engine.
pub fn rasterize_math_png(
    tex: &str,
    fonts: &FontLibrary,
    options: &BlockRasterOptions,
) -> Result<RenderedBlockPng, String> {
    let lines = split_math_lines(tex);
    if lines.is_empty() {
        return Err("Math expression is empty".to_owned());
    }
    let opts = options.sanitized();
    let max_content_w = (opts.max_width_pt - MATH_PAD_X_PT * 2.0).max(120.0);

    let Some(ref math_font_data) = fonts.math_font_data else {
        return rasterize_math_fallback_text(&lines, fonts, opts, max_content_w);
    };
    let math_eng = MathLayoutEngine::new(Arc::clone(math_font_data), 0);
    let base_size = (opts.font_size_pt * 1.25).clamp(14.0, 28.0);
    let mut layouts: Vec<MathLayout> = lines
        .iter()
        .map(|line| math_eng.layout(line, base_size, true))
        .collect();
    let widest = layouts.iter().map(|ml| ml.width).fold(0.0_f32, f32::max);
    if widest > max_content_w && widest > 1.0 {
        let shrunk = (base_size * (max_content_w / widest)).max(11.0);
        layouts = lines
            .iter()
            .map(|line| math_eng.layout(line, shrunk, true))
            .collect();
    }

    let content_w = layouts
        .iter()
        .map(|ml| ml.width)
        .fold(64.0_f32, f32::max)
        .min(max_content_w);
    let content_h: f32 = layouts.iter().map(MathLayout::total_height).sum::<f32>()
        + MATH_LINE_GAP_PT * layouts.len().saturating_sub(1) as f32;

    let canvas_w_pt = (content_w + MATH_PAD_X_PT * 2.0).max(120.0);
    let canvas_h_pt = (content_h + MATH_PAD_Y_PT * 2.0).max(40.0);
    let effective_scale = fit_canvas_scale(canvas_w_pt, canvas_h_pt, opts.scale, "Math equation")?;

    let mut canvas = CpuCanvas::new(canvas_w_pt, canvas_h_pt, effective_scale);
    let mut y = MATH_PAD_Y_PT;
    for ml in &layouts {
        let ox = ((canvas_w_pt - ml.width) * 0.5).max(MATH_PAD_X_PT);
        let baseline_y = y + ml.ascent;
        canvas.draw_math_layout(ml, (ox, baseline_y), INK_COL, None);
        y += ml.total_height() + MATH_LINE_GAP_PT;
    }

    canvas.encode_png()
}

fn rasterize_math_fallback_text(
    lines: &[&str],
    fonts: &FontLibrary,
    opts: BlockRasterOptions,
    max_content_w: f32,
) -> Result<RenderedBlockPng, String> {
    let mut engine = ParagraphLayoutEngine::new(fonts.clone());
    let mut cfg = base_cell_typography(opts, max_content_w);
    cfg.article_font = ArticleFont::IaWriterMono;
    let joined = lines.join("\n");
    let laid = engine.layout_plain(&joined, &cfg);
    let content_w = laid
        .lines
        .iter()
        .map(|l| l.width)
        .fold(64.0_f32, f32::max)
        .min(max_content_w);
    let content_h = measure_paragraph_height(&laid, opts.font_size_pt * 1.4);
    let canvas_w_pt = (content_w + MATH_PAD_X_PT * 2.0).max(120.0);
    let canvas_h_pt = (content_h + MATH_PAD_Y_PT * 2.0).max(40.0);
    let effective_scale = fit_canvas_scale(canvas_w_pt, canvas_h_pt, opts.scale, "Math equation")?;
    let mut canvas = CpuCanvas::new(canvas_w_pt, canvas_h_pt, effective_scale);
    canvas.draw_paragraph(
        &laid,
        (MATH_PAD_X_PT, MATH_PAD_Y_PT),
        INK_COL,
        ParagraphDrawOpts {
            clip_x_pt: None,
            math: None,
            inline_math_size_pt: cfg.font_size_px,
        },
    );
    canvas.encode_png()
}
