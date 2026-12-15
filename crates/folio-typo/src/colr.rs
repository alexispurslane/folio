//! Pure-Rust OpenType `COLR`/`CPAL` color glyph rasterizer using `skrifa::color` and `zeno`.

use crate::atlas::ZenoPen;
use skrifa::color::{Brush, ColorPainter, CompositeMode, Transform as ColrTransform};
use skrifa::instance::{LocationRef, NormalizedCoord, Size as SkrifaSize};
use skrifa::outline::DrawSettings;
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use zeno::{Command, Format, Mask, Origin, Style, Vector};

/// Maximum nesting depth of COLR transforms/clips accepted from a single glyph.
const MAX_COLR_LAYERS: usize = 512;

/// Rasterized RGBA8 bitmap and placement metrics for one `COLR`/`CPAL` color glyph.
pub(crate) struct RenderedColrGlyph {
    pub(crate) rgba: Vec<u8>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) placement_left: i32,
    pub(crate) placement_top: i32,
}

struct PaintedLayer {
    commands: Vec<Command>,
    rgba: [u8; 4],
}

enum ClipShape {
    Commands(Vec<Command>),
    Empty,
}

struct ColrLayerCollector<'a> {
    font: &'a FontRef<'a>,
    location: LocationRef<'a>,
    scale: f32,
    palette: Vec<[u8; 4]>,
    transforms: Vec<ColrTransform>,
    clips: Vec<ClipShape>,
    layers: Vec<PaintedLayer>,
}

impl<'a> ColrLayerCollector<'a> {
    fn current_transform(&self) -> ColrTransform {
        self.transforms
            .last()
            .copied()
            .unwrap_or(identity_transform())
    }

    fn resolve_palette_rgba(&self, palette_index: u16, alpha: f32) -> [u8; 4] {
        let base = if palette_index == 0xFFFF {
            [0, 0, 0, 255]
        } else {
            self.palette
                .get(usize::from(palette_index))
                .copied()
                .unwrap_or([0, 0, 0, 255])
        };
        let a = (f32::from(base[3]) * alpha.clamp(0.0, 1.0))
            .round()
            .clamp(0.0, 255.0) as u8;
        [base[0], base[1], base[2], a]
    }

    fn resolve_brush_rgba(&self, brush: &Brush<'_>) -> Option<[u8; 4]> {
        match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => Some(self.resolve_palette_rgba(*palette_index, *alpha)),
            Brush::LinearGradient { color_stops, .. }
            | Brush::RadialGradient { color_stops, .. }
            | Brush::SweepGradient { color_stops, .. } => {
                let stop = color_stops.first()?;
                Some(self.resolve_palette_rgba(stop.palette_index, stop.alpha))
            }
        }
    }

    fn outline_commands_for_glyph(&self, glyph_id: GlyphId) -> Option<Vec<Command>> {
        let outline = self.font.outline_glyphs().get(glyph_id)?;
        let mut pen = ZenoPen::default();
        let settings = DrawSettings::unhinted(SkrifaSize::unscaled(), self.location);
        outline.draw(settings, &mut pen).ok()?;
        if pen.commands.is_empty() {
            return None;
        }
        let xf = self.current_transform();
        let scale = self.scale;
        Some(transform_commands(&pen.commands, xf, scale))
    }
}

impl ColorPainter for ColrLayerCollector<'_> {
    fn push_transform(&mut self, transform: ColrTransform) {
        let next = multiply_transform(self.current_transform(), transform);
        self.transforms.push(next);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let shape = self
            .outline_commands_for_glyph(glyph_id)
            .map_or(ClipShape::Empty, ClipShape::Commands);
        self.clips.push(shape);
    }

    fn push_clip_box(&mut self, clip_box: skrifa::raw::types::BoundingBox<f32>) {
        let xf = self.current_transform();
        let s = self.scale;
        let p0 = apply_point(clip_box.x_min, clip_box.y_min, xf, s);
        let p1 = apply_point(clip_box.x_max, clip_box.y_min, xf, s);
        let p2 = apply_point(clip_box.x_max, clip_box.y_max, xf, s);
        let p3 = apply_point(clip_box.x_min, clip_box.y_max, xf, s);
        let cmds = vec![
            Command::MoveTo(p0),
            Command::LineTo(p1),
            Command::LineTo(p2),
            Command::LineTo(p3),
            Command::Close,
        ];
        self.clips.push(ClipShape::Commands(cmds));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        if self.layers.len() >= MAX_COLR_LAYERS {
            return;
        }
        let Some(rgba) = self.resolve_brush_rgba(&brush) else {
            return;
        };
        if rgba[3] == 0 {
            return;
        }
        let Some(ClipShape::Commands(cmds)) = self.clips.last() else {
            return;
        };
        if !cmds.is_empty() {
            self.layers.push(PaintedLayer {
                commands: cmds.clone(),
                rgba,
            });
        }
    }

    fn fill_glyph(
        &mut self,
        glyph_id: GlyphId,
        _brush_transform: Option<ColrTransform>,
        brush: Brush<'_>,
    ) {
        if self.layers.len() >= MAX_COLR_LAYERS {
            return;
        }
        let Some(rgba) = self.resolve_brush_rgba(&brush) else {
            return;
        };
        if rgba[3] == 0 {
            return;
        }
        if let Some(commands) = self.outline_commands_for_glyph(glyph_id) {
            self.layers.push(PaintedLayer { commands, rgba });
        }
    }

    fn push_layer(&mut self, _composite_mode: CompositeMode) {}
}

/// Attempts to rasterize `gid` from `font`'s `COLR`/`CPAL` tables into a tight RGBA8 bitmap.
/// Returns `None` if `gid` is not a color glyph, has empty geometry, or exceeds `(max_w, max_h)`.
pub(crate) fn rasterize_colr_glyph(
    font: &FontRef<'_>,
    gid: GlyphId,
    target_px: f32,
    normalized_coords: &[i16],
    max_dims: (u32, u32),
) -> Option<RenderedColrGlyph> {
    let color_glyph = font.color_glyphs().get(gid)?;
    let palette = read_cpal_palette_zero(font)?;
    let upem = f32::from(font.head().ok()?.units_per_em());
    if !upem.is_finite() || upem <= 0.0 || !target_px.is_finite() || target_px <= 0.0 {
        return None;
    }

    let skrifa_coords: Vec<NormalizedCoord> = normalized_coords
        .iter()
        .copied()
        .map(NormalizedCoord::from_bits)
        .collect();
    let location = if skrifa_coords.is_empty() {
        LocationRef::default()
    } else {
        LocationRef::new(&skrifa_coords)
    };

    let mut collector = ColrLayerCollector {
        font,
        location,
        scale: target_px / upem,
        palette,
        transforms: vec![identity_transform()],
        clips: Vec::new(),
        layers: Vec::new(),
    };
    color_glyph.paint(location, &mut collector).ok()?;
    if collector.layers.is_empty() {
        return None;
    }

    let (min_x, max_x, min_y, max_y) = compute_layers_bounds(&collector.layers)?;
    let width = u32::try_from(max_x.checked_sub(min_x)?).ok()?;
    let height = u32::try_from(max_y.checked_sub(min_y)?).ok()?;
    if width == 0 || height == 0 || width > max_dims.0 || height > max_dims.1 {
        return None;
    }

    let buf_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mut rgba = vec![0u8; buf_len];

    for layer in &collector.layers {
        let (raw_mask, placement) = Mask::new(&layer.commands)
            .format(Format::Alpha)
            .origin(Origin::BottomLeft)
            .render();
        if placement.width == 0 || placement.height == 0 {
            continue;
        }
        // Compensate for zeno 0.3.3 `Origin::BottomLeft` auto-size quirk (`top == bounds.min.y`).
        let layer_top = placement.top + placement.height as i32;
        let dst_x0 = placement.left - min_x;
        let dst_y0 = max_y - layer_top;
        composite_mask_layer(
            &mut rgba,
            (width, height),
            MaskBlit {
                mask: &raw_mask,
                width: placement.width,
                height: placement.height,
                offset_x: dst_x0,
                offset_y: dst_y0,
                src_rgba: layer.rgba,
            },
        );
    }

    Some(RenderedColrGlyph {
        rgba,
        width,
        height,
        placement_left: min_x,
        placement_top: max_y,
    })
}

fn read_cpal_palette_zero(font: &FontRef<'_>) -> Option<Vec<[u8; 4]>> {
    let cpal = font.cpal().ok()?;
    let num_entries = usize::from(cpal.num_palette_entries());
    if num_entries == 0 {
        return None;
    }
    let start = usize::from(cpal.color_record_indices().first()?.get());
    let records = cpal.color_records_array()?.ok()?;
    let slice = records.get(start..start.checked_add(num_entries)?)?;
    Some(
        slice
            .iter()
            .map(|c| [c.red, c.green, c.blue, c.alpha])
            .collect(),
    )
}

fn compute_layers_bounds(layers: &[PaintedLayer]) -> Option<(i32, i32, i32, i32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for layer in layers {
        let b = zeno::bounds(&layer.commands, Style::default(), None);
        if b.is_empty() {
            continue;
        }
        min_x = min_x.min(b.min.x);
        max_x = max_x.max(b.max.x);
        min_y = min_y.min(b.min.y);
        max_y = max_y.max(b.max.y);
    }
    if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
        return None;
    }
    Some((
        min_x.floor() as i32,
        max_x.ceil() as i32,
        min_y.floor() as i32,
        max_y.ceil() as i32,
    ))
}

struct MaskBlit<'a> {
    mask: &'a [u8],
    width: u32,
    height: u32,
    offset_x: i32,
    offset_y: i32,
    src_rgba: [u8; 4],
}

fn composite_mask_layer(dst: &mut [u8], dst_dims: (u32, u32), blit: MaskBlit<'_>) {
    let (dst_w, dst_h) = dst_dims;
    for my in 0..blit.height {
        let dy = blit.offset_y + my as i32;
        if dy < 0 || dy >= dst_h as i32 {
            continue;
        }
        for mx in 0..blit.width {
            let dx = blit.offset_x + mx as i32;
            if dx < 0 || dx >= dst_w as i32 {
                continue;
            }
            let cov = blit.mask[(my * blit.width + mx) as usize];
            if cov == 0 {
                continue;
            }
            let sa = (u32::from(blit.src_rgba[3]) * u32::from(cov) + 127) / 255;
            if sa == 0 {
                continue;
            }
            let idx = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
            blend_straight_rgba(&mut dst[idx..idx + 4], blit.src_rgba, sa as u8);
        }
    }
}

fn blend_straight_rgba(dst: &mut [u8], src: [u8; 4], src_a: u8) {
    let da = dst[3];
    if da == 0 || src_a == 255 {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = src_a;
        return;
    }
    let sa_f = f32::from(src_a) / 255.0;
    let da_f = f32::from(da) / 255.0;
    let inv_sa = 1.0 - sa_f;
    let out_a = sa_f + da_f * inv_sa;
    if out_a <= 1e-6 {
        return;
    }
    for ch in 0..3 {
        let s = f32::from(src[ch]);
        let d = f32::from(dst[ch]);
        let c = (s * sa_f + d * da_f * inv_sa) / out_a;
        dst[ch] = c.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

const fn identity_transform() -> ColrTransform {
    ColrTransform {
        xx: 1.0,
        yx: 0.0,
        xy: 0.0,
        yy: 1.0,
        dx: 0.0,
        dy: 0.0,
    }
}

fn multiply_transform(a: ColrTransform, b: ColrTransform) -> ColrTransform {
    ColrTransform {
        xx: a.xx * b.xx + a.xy * b.yx,
        yx: a.yx * b.xx + a.yy * b.yx,
        xy: a.xx * b.xy + a.xy * b.yy,
        yy: a.yx * b.xy + a.yy * b.yy,
        dx: a.xx * b.dx + a.xy * b.dy + a.dx,
        dy: a.yx * b.dx + a.yy * b.dy + a.dy,
    }
}

fn apply_point(x: f32, y: f32, xf: ColrTransform, scale: f32) -> Vector {
    let tx = (xf.xx * x + xf.xy * y + xf.dx) * scale;
    let ty = (xf.yx * x + xf.yy * y + xf.dy) * scale;
    Vector::new(tx, ty)
}

fn transform_commands(commands: &[Command], xf: ColrTransform, scale: f32) -> Vec<Command> {
    commands
        .iter()
        .map(|cmd| match *cmd {
            Command::MoveTo(p) => Command::MoveTo(apply_point(p.x, p.y, xf, scale)),
            Command::LineTo(p) => Command::LineTo(apply_point(p.x, p.y, xf, scale)),
            Command::QuadTo(c, p) => Command::QuadTo(
                apply_point(c.x, c.y, xf, scale),
                apply_point(p.x, p.y, xf, scale),
            ),
            Command::CurveTo(c0, c1, p) => Command::CurveTo(
                apply_point(c0.x, c0.y, xf, scale),
                apply_point(c1.x, c1.y, xf, scale),
                apply_point(p.x, p.y, xf, scale),
            ),
            Command::Close => Command::Close,
        })
        .collect()
}
