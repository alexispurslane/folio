//! Live typography specimen renderer for the Settings Font Preview card.
//!
//! Renders a short heading and prose paragraph directly through Folio's own
//! `ParagraphLayoutEngine` (HarfRust + Parley + Knuth-Plass + hyphenation + hanging punctuation)
//! and `GlyphAtlas` (Skrifa + Zeno) into an RGBA8 image handle so the preview matches the real
//! document canvas pixel for pixel across every bundled typeface and theme.

use crate::theme::PaperTheme;
use folio_core::{BlockData, project_block_data};
use folio_typo::{
    AlignmentMode, ArticleFont, GlyphAtlas, GlyphKey, GlyphRequest, HeadingAlignment,
    ParagraphLayoutEngine, RasterMode, TypographyConfig, effective_block_typography,
};
use iced::widget::image;
use std::collections::VecDeque;
use std::sync::OnceLock;

const PREVIEW_HEADING: &str = "Print Typography";
const PREVIEW_BODY: &str = "The *quick* brown fox jumps over **fine** ligatures (fi, fl, ffi) across balanced, optical lines.";
const PREVIEW_ATLAS_W: u32 = 512;
const PREVIEW_ATLAS_H: u32 = 256;
const FONT_PREVIEW_LRU_LIMIT: usize = 16;
const LINEAR_TO_SRGB_LUT_STEPS: usize = 4096;

/// Cache key identifying a unique rendered font specimen bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontPreviewKey {
    pub article_font: ArticleFont,
    pub font_size_q: u32,
    pub line_height_q: u32,
    pub alignment: AlignmentMode,
    pub heading_alignment: HeadingAlignment,
    pub enable_ligatures: bool,
    pub enable_hyphenation: bool,
    pub enable_hanging_punctuation: bool,
    pub theme: PaperTheme,
    pub width_logical: u32,
    pub height_logical: u32,
    pub scale_q: u32,
}

impl FontPreviewKey {
    pub fn from_state(
        typo: &TypographyConfig,
        theme: PaperTheme,
        width_logical: u32,
        height_logical: u32,
        scale_factor: f32,
    ) -> Self {
        Self {
            article_font: typo.article_font,
            font_size_q: (typo.font_size_px * 10.0).round() as u32,
            line_height_q: (typo.line_height_mult * 100.0).round() as u32,
            alignment: typo.alignment,
            heading_alignment: typo.heading_alignment,
            enable_ligatures: typo.enable_ligatures,
            enable_hyphenation: typo.enable_hyphenation,
            enable_hanging_punctuation: typo.enable_hanging_punctuation,
            theme,
            width_logical,
            height_logical,
            scale_q: (scale_factor.clamp(1.0, 3.0) * 100.0).round() as u32,
        }
    }
}

/// Logical dimensions and display scale factor for rendering a font preview specimen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontPreviewViewport {
    pub width_logical: u32,
    pub height_logical: u32,
    pub scale_factor: f32,
}

/// Raw RGBA8 specimen output ready to upload as an Iced `image::Handle` or verify in tests.
#[derive(Debug, Clone)]
pub struct RenderedFontPreview {
    pub width: u32,
    pub height: u32,
    pub logical_height: u32,
    pub rgba: Vec<u8>,
}

struct GlyphBlitTarget<'a> {
    rgba: &'a mut [u8],
    width: u32,
    height: u32,
    fg_lin: [f32; 3],
}

fn blit_atlas_glyph(
    target: &mut GlyphBlitTarget<'_>,
    atlas: &GlyphAtlas,
    ag: &folio_typo::AtlasGlyph,
    dst_origin: (i32, i32),
) {
    let (dst_x0, dst_y0) = dst_origin;
    let atlas_w = atlas.dimensions().0 as usize;
    let atlas_px = atlas.pixels();
    let phys_w = target.width as i32;
    let phys_h = target.height as i32;

    for row in 0..ag.height as i32 {
        let dy = dst_y0 + row;
        if dy < 0 || dy >= phys_h {
            continue;
        }
        let src_row = (ag.atlas_y as usize + row as usize) * atlas_w;
        let dst_row = (dy as usize) * (target.width as usize);
        for col in 0..ag.width as i32 {
            let dx = dst_x0 + col;
            if dx < 0 || dx >= phys_w {
                continue;
            }
            let src_idx = (src_row + ag.atlas_x as usize + col as usize) * 4;
            let dst_idx = (dst_row + dx as usize) * 4;
            let (cov, fg_r, fg_g, fg_b) = if ag.is_color {
                (
                    f32::from(atlas_px[src_idx + 3]) / 255.0,
                    srgb_u8_to_linear(atlas_px[src_idx]),
                    srgb_u8_to_linear(atlas_px[src_idx + 1]),
                    srgb_u8_to_linear(atlas_px[src_idx + 2]),
                )
            } else {
                (
                    f32::from(atlas_px[src_idx]) / 255.0,
                    target.fg_lin[0],
                    target.fg_lin[1],
                    target.fg_lin[2],
                )
            };
            if cov <= 0.0 {
                continue;
            }
            // Linear-light blend over the existing pixel so overlapping glyph boxes
            // composite cleanly without haloing.
            let cur_r = srgb_u8_to_linear(target.rgba[dst_idx]);
            let cur_g = srgb_u8_to_linear(target.rgba[dst_idx + 1]);
            let cur_b = srgb_u8_to_linear(target.rgba[dst_idx + 2]);
            let inv = 1.0 - cov;
            target.rgba[dst_idx] = linear_to_srgb_u8(cur_r * inv + fg_r * cov);
            target.rgba[dst_idx + 1] = linear_to_srgb_u8(cur_g * inv + fg_g * cov);
            target.rgba[dst_idx + 2] = linear_to_srgb_u8(cur_b * inv + fg_b * cov);
            target.rgba[dst_idx + 3] = 255;
        }
    }
}

struct LaidOutPreviewBlock {
    shaped: folio_typo::PositionedParagraph,
    top_trim: f32,
    used_h: f32,
}

fn layout_preview_block(
    layout_engine: &mut ParagraphLayoutEngine,
    block: &BlockData,
    preview_typo: &TypographyConfig,
) -> Option<LaidOutPreviewBlock> {
    let block_typo = effective_block_typography(block, preview_typo)?;
    let proj = project_block_data(block, None, |_| None);
    let shaped = layout_engine.layout_projection(&proj, &block_typo);
    let top_trim = shaped.lines.first().map_or(0.0, |l| l.y_top);
    let used_h = shaped.lines.last().map_or(shaped.total_height, |l| {
        (l.y_top - top_trim) + l.line_height
    });
    Some(LaidOutPreviewBlock {
        shaped,
        top_trim,
        used_h,
    })
}

fn blit_preview_block(
    target: &mut GlyphBlitTarget<'_>,
    atlas: &mut GlyphAtlas,
    laid: &LaidOutPreviewBlock,
    origin: (f32, f32, f32),
) {
    let (pad_x, cursor_y, scale) = origin;
    for line in &laid.shaped.lines {
        let baseline_phys_y = ((cursor_y + (line.baseline_y - laid.top_trim)) * scale).round();
        for g in &line.glyphs {
            let phys_x = (pad_x + g.x) * scale;
            let phys_size = g.font_size * scale;
            let (key, snapped_x) = GlyphKey::from_position(
                GlyphRequest {
                    font_id: g.font_id(),
                    font_data: g.font_data.data(),
                    font_index: g.font_index,
                    glyph_id: g.glyph_id,
                    font_size: phys_size,
                    normalized_coords: g.normalized_coords.as_slice(),
                },
                phys_x,
                RasterMode::Grayscale,
            );
            let ag = match atlas.get_or_rasterize_with_coords(
                g.font_data.data(),
                key,
                g.normalized_coords.as_slice(),
            ) {
                Some(ag) => ag,
                None if atlas.cached_count() > 0 => {
                    atlas.clear();
                    let Some(ag) = atlas.get_or_rasterize_with_coords(
                        g.font_data.data(),
                        key,
                        g.normalized_coords.as_slice(),
                    ) else {
                        continue;
                    };
                    ag
                }
                None => continue,
            };
            if ag.width == 0 || ag.height == 0 {
                continue;
            }
            let dst_x0 = snapped_x as i32 + ag.placement_left;
            let dst_y0 = baseline_phys_y as i32 - ag.placement_top;
            blit_atlas_glyph(target, atlas, &ag, (dst_x0, dst_y0));
        }
    }
}

/// Renders a live typography specimen at true 1:1 `typo.font_size_px` and
/// `typo.line_height_mult` into an RGBA8 buffer at `viewport.scale_factor` resolution.
///
/// `viewport.height_logical` acts as a minimum height; the returned `logical_height`
/// expands when larger point sizes or line heights require more vertical room so
/// every line renders unclipped and unscaled.
pub fn render_font_preview_rgba(
    layout_engine: &mut ParagraphLayoutEngine,
    typo: &TypographyConfig,
    theme: PaperTheme,
    viewport: FontPreviewViewport,
) -> RenderedFontPreview {
    let mut atlas = GlyphAtlas::new(PREVIEW_ATLAS_W, PREVIEW_ATLAS_H);
    render_font_preview_rgba_with_atlas(layout_engine, &mut atlas, typo, theme, viewport)
}

fn render_font_preview_rgba_with_atlas(
    layout_engine: &mut ParagraphLayoutEngine,
    atlas: &mut GlyphAtlas,
    typo: &TypographyConfig,
    theme: PaperTheme,
    viewport: FontPreviewViewport,
) -> RenderedFontPreview {
    let scale = viewport.scale_factor.clamp(1.0, 3.0);
    let pad_x = 16.0_f32;
    let pad_y = 14.0_f32;
    let block_gap = (typo.font_size_px * 0.42).round().max(6.0);
    let inner_w = (viewport.width_logical as f32 - pad_x * 2.0).max(160.0);

    // Render at exact 1:1 document font size and line height (no artificial scaling or clamping).
    let preview_typo = TypographyConfig {
        article_font: typo.article_font,
        font_size_px: typo.font_size_px,
        line_height_mult: typo.line_height_mult,
        measure_px: inner_w,
        alignment: typo.alignment,
        heading_alignment: typo.heading_alignment,
        enable_ligatures: typo.enable_ligatures,
        enable_hyphenation: typo.enable_hyphenation,
        enable_hanging_punctuation: typo.enable_hanging_punctuation,
        hanging_indent_px: 0.0,
        display_scale: 1.0,
        ..TypographyConfig::default()
    };

    let heading_block = BlockData::heading(3, PREVIEW_HEADING);
    let body_block = BlockData::text(PREVIEW_BODY);
    let laid_blocks: Vec<LaidOutPreviewBlock> = [&heading_block, &body_block]
        .into_iter()
        .filter_map(|b| layout_preview_block(layout_engine, b, &preview_typo))
        .collect();

    let mut content_h = pad_y;
    for (idx, laid) in laid_blocks.iter().enumerate() {
        if idx > 0 {
            content_h += block_gap;
        }
        content_h += laid.used_h;
    }
    let logical_height = ((content_h + pad_y).ceil() as u32).max(viewport.height_logical);
    let phys_w = ((viewport.width_logical as f32) * scale).round().max(1.0) as u32;
    let phys_h = ((logical_height as f32) * scale).round().max(1.0) as u32;

    let palette = theme.palette();
    let fg_lin = [
        srgb_to_linear(palette.ink[0]),
        srgb_to_linear(palette.ink[1]),
        srgb_to_linear(palette.ink[2]),
    ];

    let bg_u8 = [
        (palette.paper[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (palette.paper[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (palette.paper[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        255u8,
    ];
    let pixel_count = (phys_w as usize) * (phys_h as usize);
    let mut rgba = vec![0u8; pixel_count * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        *px = bg_u8;
    }

    let mut cursor_y = pad_y;
    let mut target = GlyphBlitTarget {
        rgba: &mut rgba,
        width: phys_w,
        height: phys_h,
        fg_lin,
    };

    for (idx, laid) in laid_blocks.iter().enumerate() {
        if idx > 0 {
            cursor_y += block_gap;
        }
        blit_preview_block(&mut target, atlas, laid, (pad_x, cursor_y, scale));
        cursor_y += laid.used_h;
    }

    RenderedFontPreview {
        width: phys_w,
        height: phys_h,
        logical_height,
        rgba,
    }
}

/// Bounded 16-entry LRU cache of rendered font specimens sharing one compact 512x256 `GlyphAtlas`.
pub struct FontPreviewCache {
    atlas: GlyphAtlas,
    entries: VecDeque<(FontPreviewKey, image::Handle, u32)>,
}

impl Default for FontPreviewCache {
    fn default() -> Self {
        Self::new()
    }
}

impl FontPreviewCache {
    #[must_use]
    pub fn new() -> Self {
        Self {
            atlas: GlyphAtlas::new(PREVIEW_ATLAS_W, PREVIEW_ATLAS_H),
            entries: VecDeque::with_capacity(FONT_PREVIEW_LRU_LIMIT),
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks up `key` in the bounded LRU cache, promoting a hit to most-recently-used.
    pub fn get(&mut self, key: &FontPreviewKey) -> Option<(image::Handle, u32)> {
        let pos = self.entries.iter().position(|(k, _, _)| k == key)?;
        let entry = self.entries.remove(pos)?;
        let out = (entry.1.clone(), entry.2);
        self.entries.push_back(entry);
        Some(out)
    }

    /// Returns `(key, handle, logical_height, cache_hit)` for the requested specimen,
    /// reusing the compact persistent `GlyphAtlas` on cache misses.
    pub fn get_or_render(
        &mut self,
        layout_engine: &mut ParagraphLayoutEngine,
        typo: &TypographyConfig,
        theme: PaperTheme,
        viewport: FontPreviewViewport,
    ) -> (FontPreviewKey, image::Handle, u32, bool) {
        let key = FontPreviewKey::from_state(
            typo,
            theme,
            viewport.width_logical,
            viewport.height_logical,
            viewport.scale_factor,
        );
        if let Some((handle, logical_h)) = self.get(&key) {
            return (key, handle, logical_h, true);
        }
        let rendered = render_font_preview_rgba_with_atlas(
            layout_engine,
            &mut self.atlas,
            typo,
            theme,
            viewport,
        );
        let handle = image::Handle::from_rgba(rendered.width, rendered.height, rendered.rgba);
        let logical_h = rendered.logical_height;
        if self.entries.len() >= FONT_PREVIEW_LRU_LIMIT {
            self.entries.pop_front();
        }
        self.entries.push_back((key, handle.clone(), logical_h));
        (key, handle, logical_h, false)
    }
}

/// Converts an 8-bit sRGB channel `[0..=255]` to linear light via a 256-entry LUT.
#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    let table = LUT.get_or_init(|| {
        std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0))
    });
    table[usize::from(v)]
}

/// Converts a linear light value in `[0.0, 1.0]` to an 8-bit sRGB channel via a 4,097-entry LUT.
#[inline]
pub fn linear_to_srgb_u8(c: f32) -> u8 {
    static LUT: OnceLock<[u8; LINEAR_TO_SRGB_LUT_STEPS + 1]> = OnceLock::new();
    let table = LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let lin = i as f32 / LINEAR_TO_SRGB_LUT_STEPS as f32;
            (linear_to_srgb(lin).clamp(0.0, 1.0) * 255.0).round() as u8
        })
    });
    let idx = (c.clamp(0.0, 1.0) * LINEAR_TO_SRGB_LUT_STEPS as f32).round() as usize;
    table[idx.min(LINEAR_TO_SRGB_LUT_STEPS)]
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}
