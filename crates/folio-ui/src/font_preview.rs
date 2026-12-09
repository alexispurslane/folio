//! Live typography specimen renderer for the Settings Font Preview card.
//!
//! Renders a short heading and prose paragraph directly through Folio's own
//! `ParagraphLayoutEngine` (HarfRust + Parley + Knuth-Plass + hyphenation + hanging punctuation)
//! and `GlyphAtlas` (Skrifa + Zeno) into an RGBA8 image handle so the preview matches the real
//! document canvas pixel for pixel across every bundled typeface and theme.

use crate::theme::PaperTheme;
use folio_core::{BlockData, project_block_data};
use folio_typo::{
    AlignmentMode, ArticleFont, GlyphAtlas, GlyphKey, GlyphRequest, ParagraphLayoutEngine,
    RasterMode, TypographyConfig, effective_block_typography,
};
use iced::widget::image;

const PREVIEW_HEADING: &str = "Print Typography";
const PREVIEW_BODY: &str = "The *quick* brown fox jumps over **fine** ligatures (fi, fl, ffi) across balanced, optical lines.";

/// Cache key identifying a unique rendered font specimen bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontPreviewKey {
    pub article_font: ArticleFont,
    pub font_size_q: u32,
    pub line_height_q: u32,
    pub alignment: AlignmentMode,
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
            let cov = f32::from(atlas_px[src_idx]) / 255.0;
            if cov <= 0.0 {
                continue;
            }
            let dst_idx = (dst_row + dx as usize) * 4;
            // Linear-light blend over the existing pixel so overlapping glyph boxes
            // composite cleanly without haloing.
            let cur_r = srgb_to_linear(f32::from(target.rgba[dst_idx]) / 255.0);
            let cur_g = srgb_to_linear(f32::from(target.rgba[dst_idx + 1]) / 255.0);
            let cur_b = srgb_to_linear(f32::from(target.rgba[dst_idx + 2]) / 255.0);
            let inv = 1.0 - cov;
            let out_r = linear_to_srgb(cur_r * inv + target.fg_lin[0] * cov);
            let out_g = linear_to_srgb(cur_g * inv + target.fg_lin[1] * cov);
            let out_b = linear_to_srgb(cur_b * inv + target.fg_lin[2] * cov);
            target.rgba[dst_idx] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            target.rgba[dst_idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
            target.rgba[dst_idx + 2] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
            target.rgba[dst_idx + 3] = 255;
        }
    }
}

/// Renders a live typography specimen into an RGBA8 buffer at `viewport.scale_factor` resolution.
pub fn render_font_preview_rgba(
    layout_engine: &mut ParagraphLayoutEngine,
    typo: &TypographyConfig,
    theme: PaperTheme,
    viewport: FontPreviewViewport,
) -> RenderedFontPreview {
    let scale = viewport.scale_factor.clamp(1.0, 3.0);
    let phys_w = ((viewport.width_logical as f32) * scale).round().max(1.0) as u32;
    let phys_h = ((viewport.height_logical as f32) * scale).round().max(1.0) as u32;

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
    let mut rgba = Vec::with_capacity((phys_w as usize) * (phys_h as usize) * 4);
    for _ in 0..(phys_w as usize * phys_h as usize) {
        rgba.extend_from_slice(&bg_u8);
    }

    let pad_x = 16.0_f32;
    let pad_y = 11.0_f32;
    let inner_w = (viewport.width_logical as f32 - pad_x * 2.0).max(160.0);

    // Clamp preview size and leading gently so even extreme settings (28 pt / 2.4x) stay
    // legible and unclipped inside the fixed-height specimen box while clearly showing changes.
    let preview_size = (typo.font_size_px * 0.74).clamp(11.0, 16.2);
    let preview_leading = typo.line_height_mult.clamp(1.15, 1.78);
    let preview_typo = TypographyConfig {
        article_font: typo.article_font,
        font_size_px: preview_size,
        line_height_mult: preview_leading,
        measure_px: inner_w,
        alignment: typo.alignment,
        enable_ligatures: typo.enable_ligatures,
        enable_hyphenation: typo.enable_hyphenation,
        enable_hanging_punctuation: typo.enable_hanging_punctuation,
        hanging_indent_px: 0.0,
        display_scale: 1.0,
    };

    let heading_block = BlockData::heading(2, PREVIEW_HEADING);
    let body_block = BlockData::text(PREVIEW_BODY);

    let mut atlas = GlyphAtlas::new(512, 512);
    let mut cursor_y = pad_y;
    let mut target = GlyphBlitTarget {
        rgba: &mut rgba,
        width: phys_w,
        height: phys_h,
        fg_lin,
    };

    for block in [&heading_block, &body_block] {
        let Some(mut block_typo) = effective_block_typography(block, &preview_typo) else {
            continue;
        };
        if matches!(block, BlockData::Heading { .. }) {
            block_typo.font_size_px = (preview_size * 1.16).clamp(13.5, 19.5);
            block_typo.line_height_mult = 1.18;
        }
        let proj = project_block_data(block, None, |_| None);
        let shaped = layout_engine.layout_projection(&proj, &block_typo);
        // Trim any intrinsic top block margin from Heading layout so the specimen starts cleanly at `pad_y`.
        let top_trim = shaped.lines.first().map_or(0.0, |l| l.y_top);

        for line in &shaped.lines {
            let baseline_phys_y = ((cursor_y + (line.baseline_y - top_trim)) * scale).round();
            for g in &line.glyphs {
                let phys_x = (pad_x + g.x) * scale;
                let phys_size = g.font_size * scale;
                let (key, snapped_x) = GlyphKey::from_position(
                    GlyphRequest {
                        font_data: &g.font_data,
                        font_index: g.font_index,
                        glyph_id: g.glyph_id,
                        font_size: phys_size,
                        normalized_coords: g.normalized_coords.as_slice(),
                    },
                    phys_x,
                    RasterMode::Grayscale,
                );
                let Some(ag) = atlas.get_or_rasterize_with_coords(
                    &g.font_data,
                    key,
                    g.normalized_coords.as_slice(),
                ) else {
                    continue;
                };
                if ag.width == 0 || ag.height == 0 {
                    continue;
                }
                let dst_x0 = snapped_x as i32 + ag.placement_left;
                let dst_y0 = baseline_phys_y as i32 - ag.placement_top;
                blit_atlas_glyph(&mut target, &atlas, &ag, (dst_x0, dst_y0));
            }
        }
        let used_h = shaped.lines.last().map_or(shaped.total_height, |l| {
            (l.y_top - top_trim) + l.line_height
        });
        cursor_y += used_h + 7.0;
    }

    RenderedFontPreview {
        width: phys_w,
        height: phys_h,
        rgba,
    }
}

/// Convenience helper returning a ready-to-render Iced `image::Handle`.
pub fn render_font_preview_handle(
    layout_engine: &mut ParagraphLayoutEngine,
    typo: &TypographyConfig,
    theme: PaperTheme,
    viewport: FontPreviewViewport,
) -> image::Handle {
    let rendered = render_font_preview_rgba(layout_engine, typo, theme, viewport);
    image::Handle::from_rgba(rendered.width, rendered.height, rendered.rgba)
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
