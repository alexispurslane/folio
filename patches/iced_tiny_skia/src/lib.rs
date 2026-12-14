#![allow(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
pub mod window;

mod engine;
mod layer;
mod primitive;
mod settings;
mod text;

#[cfg(feature = "image")]
mod raster;

#[cfg(feature = "svg")]
mod vector;

#[cfg(feature = "geometry")]
pub mod geometry;

use iced_debug as debug;
pub use iced_graphics as graphics;
pub use iced_graphics::core;

pub use layer::{BgraBlitSpec, Layer, OpaqueBgraBlit};
pub use primitive::Primitive;
pub use settings::Settings;

#[cfg(feature = "geometry")]
pub use geometry::Geometry;

use crate::core::renderer;
use crate::core::{
    Background, Color, Font, Pixels, Point, Rectangle, Size, Transformation,
};
use crate::engine::Engine;
use crate::graphics::Viewport;
use crate::graphics::compositor;
use crate::graphics::text::{Editor, Paragraph};

/// A [`tiny-skia`] graphics renderer for [`iced`].
///
/// [`tiny-skia`]: https://github.com/RazrFalcon/tiny-skia
/// [`iced`]: https://github.com/iced-rs/iced
#[derive(Debug)]
pub struct Renderer {
    default_font: Font,
    default_text_size: Pixels,
    layers: layer::Stack,
    engine: Engine, // TODO: Shared engine
    last_scale_factor: f32,
    scale_observed: bool,
}

impl Renderer {
    pub fn new(default_font: Font, default_text_size: Pixels) -> Self {
        Self {
            default_font,
            default_text_size,
            layers: layer::Stack::new(),
            engine: Engine::new(),
            last_scale_factor: 1.0,
            scale_observed: false,
        }
    }

    pub fn scale_factor(&self) -> f32 {
        self.last_scale_factor
    }

    pub fn has_observed_scale(&self) -> bool {
        self.scale_observed
    }

    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.last_scale_factor = scale_factor;
            self.scale_observed = true;
        }
    }

    pub fn layers(&mut self) -> &[Layer] {
        self.layers.flush();
        self.layers.as_slice()
    }

    pub fn draw_opaque_bgra(
        &mut self,
        spec: BgraBlitSpec,
        pixels: std::sync::Arc<[u32]>,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_opaque_bgra(spec, pixels, transformation);
    }

    pub fn draw(
        &mut self,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        viewport: &Viewport,
        damage: &[Rectangle],
        background_color: Color,
    ) {
        let scale_factor = viewport.scale_factor();
        self.last_scale_factor = scale_factor;
        self.scale_observed = true;

        self.layers.flush();
        let mut clip_state = engine::ClipMaskState::new(clip_mask);

        for &damage_bounds in damage {
            let damage_bounds = damage_bounds * scale_factor;
            let dst_w = pixels.width() as usize;
            let dst_h = pixels.height() as usize;
            let cover = find_opaque_cover(
                self.layers.as_slice(),
                damage_bounds,
                scale_factor,
                dst_w,
                dst_h,
            );

            match cover {
                OpaqueCover::None => {
                    engine::clear_rect_solid(pixels, damage_bounds, background_color);
                }
                OpaqueCover::RoundedRootCorners(corners) => {
                    for corner in corners.into_iter().flatten() {
                        engine::clear_rect_solid(pixels, corner, background_color);
                    }
                }
                OpaqueCover::Quad { .. } | OpaqueCover::Blit { .. } => {}
            }

            let start_layer = match cover {
                OpaqueCover::Quad { layer_idx, .. } | OpaqueCover::Blit { layer_idx, .. } => {
                    layer_idx
                }
                OpaqueCover::None | OpaqueCover::RoundedRootCorners(_) => 0,
            };

            for (layer_idx, layer) in self.layers.iter().enumerate().skip(start_layer) {
                let Some(layer_bounds) =
                    damage_bounds.intersection(&(layer.bounds * scale_factor))
                else {
                    continue;
                };

                let (quad_start, skip_primitives, blit_start) = match cover {
                    OpaqueCover::Quad {
                        layer_idx: occ_l,
                        quad_idx,
                    } if occ_l == layer_idx => (quad_idx, false, 0),
                    OpaqueCover::Blit {
                        layer_idx: occ_l,
                        blit_idx,
                    } if occ_l == layer_idx => (layer.quads.len(), true, blit_idx),
                    _ => (0, false, 0),
                };

                if quad_start < layer.quads.len() {
                    let render_span = debug::render(debug::Primitive::Quad);
                    for (quad, background) in &layer.quads[quad_start..] {
                        self.engine.draw_quad(
                            quad,
                            background,
                            Transformation::scale(scale_factor),
                            pixels,
                            &mut clip_state,
                            layer_bounds,
                        );
                    }
                    render_span.finish();
                }

                if !skip_primitives && !layer.primitives.is_empty() {
                    let render_span = debug::render(debug::Primitive::Triangle);

                    for group in &layer.primitives {
                        let Some(group_bounds) = (group.clip_bounds()
                            * scale_factor)
                            .intersection(&layer_bounds)
                        else {
                            continue;
                        };

                        for primitive in group.as_slice() {
                            self.engine.draw_primitive(
                                primitive,
                                Transformation::scale(scale_factor)
                                    * group.transformation(),
                                pixels,
                                &mut clip_state,
                                group_bounds,
                            );
                        }
                    }

                    render_span.finish();
                }

                if blit_start < layer.blits.len() {
                    let render_span = debug::render(debug::Primitive::Image);
                    for blit in &layer.blits[blit_start..] {
                        self.engine.draw_opaque_bgra(
                            blit,
                            Transformation::scale(scale_factor),
                            pixels,
                            layer_bounds,
                        );
                    }
                    render_span.finish();
                }

                if !layer.images.is_empty() {
                    let render_span = debug::render(debug::Primitive::Image);

                    for image in &layer.images {
                        self.engine.draw_image(
                            image,
                            Transformation::scale(scale_factor),
                            pixels,
                            &mut clip_state,
                            layer_bounds,
                        );
                    }

                    render_span.finish();
                }

                if !layer.text.is_empty() {
                    let render_span = debug::render(debug::Primitive::Image);

                    for group in &layer.text {
                        for text in group.as_slice() {
                            self.engine.draw_text(
                                text,
                                Transformation::scale(scale_factor)
                                    * group.transformation(),
                                pixels,
                                &mut clip_state,
                                layer_bounds,
                            );
                        }
                    }

                    render_span.finish();
                }
            }
        }

        clip_state.clear_dirty();
        self.engine.trim();
    }
}

impl core::Renderer for Renderer {
    fn start_layer(&mut self, bounds: Rectangle) {
        self.layers.push_clip(bounds);
    }

    fn end_layer(&mut self) {
        self.layers.pop_clip();
    }

    fn start_transformation(&mut self, transformation: Transformation) {
        self.layers.push_transformation(transformation);
    }

    fn end_transformation(&mut self) {
        self.layers.pop_transformation();
    }

    fn fill_quad(
        &mut self,
        quad: renderer::Quad,
        background: impl Into<Background>,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_quad(quad, background.into(), transformation);
    }

    fn reset(&mut self, new_bounds: Rectangle) {
        self.layers.reset(new_bounds);
    }

    fn allocate_image(
        &mut self,
        _handle: &core::image::Handle,
        callback: impl FnOnce(Result<core::image::Allocation, core::image::Error>)
        + Send
        + 'static,
    ) {
        #[cfg(feature = "image")]
        #[allow(unsafe_code)]
        // TODO: Concurrency
        callback(self.engine.raster_pipeline.load(_handle));

        #[cfg(not(feature = "image"))]
        callback(Err(core::image::Error::Unsupported));
    }
}

impl core::text::Renderer for Renderer {
    type Font = Font;
    type Paragraph = Paragraph;
    type Editor = Editor;

    const ICON_FONT: Font = Font::with_name("Iced-Icons");
    const CHECKMARK_ICON: char = '\u{f00c}';
    const ARROW_DOWN_ICON: char = '\u{e800}';
    const ICED_LOGO: char = '\u{e801}';
    const SCROLL_UP_ICON: char = '\u{e802}';
    const SCROLL_DOWN_ICON: char = '\u{e803}';
    const SCROLL_LEFT_ICON: char = '\u{e804}';
    const SCROLL_RIGHT_ICON: char = '\u{e805}';

    fn default_font(&self) -> Self::Font {
        self.default_font
    }

    fn default_size(&self) -> Pixels {
        self.default_text_size
    }

    fn fill_paragraph(
        &mut self,
        text: &Self::Paragraph,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();

        layer.draw_paragraph(
            text,
            position,
            color,
            clip_bounds,
            transformation,
        );
    }

    fn fill_editor(
        &mut self,
        editor: &Self::Editor,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_editor(editor, position, color, clip_bounds, transformation);
    }

    fn fill_text(
        &mut self,
        text: core::Text,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text(text, position, color, clip_bounds, transformation);
    }
}

impl graphics::text::Renderer for Renderer {
    fn fill_raw(&mut self, raw: graphics::text::Raw) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text_raw(raw, transformation);
    }
}

#[cfg(feature = "geometry")]
impl graphics::geometry::Renderer for Renderer {
    type Geometry = Geometry;
    type Frame = geometry::Frame;

    fn new_frame(&self, bounds: Rectangle) -> Self::Frame {
        geometry::Frame::new(bounds)
    }

    fn draw_geometry(&mut self, geometry: Self::Geometry) {
        let (layer, transformation) = self.layers.current_mut();

        match geometry {
            Geometry::Live {
                primitives,
                images,
                text,
                clip_bounds,
            } => {
                layer.draw_primitive_group(
                    primitives,
                    clip_bounds,
                    transformation,
                );

                for image in images {
                    layer.draw_image(image, transformation);
                }

                layer.draw_text_group(text, clip_bounds, transformation);
            }
            Geometry::Cache(cache) => {
                layer.draw_primitive_cache(
                    cache.primitives,
                    cache.clip_bounds,
                    transformation,
                );

                for image in cache.images.iter() {
                    layer.draw_image(image.clone(), transformation);
                }

                layer.draw_text_cache(
                    cache.text,
                    cache.clip_bounds,
                    transformation,
                );
            }
        }
    }
}

impl graphics::mesh::Renderer for Renderer {
    fn draw_mesh(&mut self, _mesh: graphics::Mesh) {
        log::warn!("iced_tiny_skia does not support drawing meshes");
    }

    fn draw_mesh_cache(&mut self, _cache: iced_graphics::mesh::Cache) {
        log::warn!("iced_tiny_skia does not support drawing meshes");
    }
}

#[cfg(feature = "image")]
impl core::image::Renderer for Renderer {
    type Handle = core::image::Handle;

    fn load_image(
        &self,
        handle: &Self::Handle,
    ) -> Result<core::image::Allocation, core::image::Error> {
        self.engine.raster_pipeline.load(handle)
    }

    fn measure_image(
        &self,
        handle: &Self::Handle,
    ) -> Option<crate::core::Size<u32>> {
        self.engine.raster_pipeline.dimensions(handle)
    }

    fn draw_image(
        &mut self,
        image: core::Image,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_raster(image, bounds, clip_bounds, transformation);
    }
}

#[cfg(feature = "svg")]
impl core::svg::Renderer for Renderer {
    fn measure_svg(
        &self,
        handle: &core::svg::Handle,
    ) -> crate::core::Size<u32> {
        self.engine.vector_pipeline.viewport_dimensions(handle)
    }

    fn draw_svg(
        &mut self,
        svg: core::Svg,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_svg(svg, bounds, clip_bounds, transformation);
    }
}

impl compositor::Default for Renderer {
    type Compositor = window::Compositor;
}

impl renderer::Headless for Renderer {
    async fn new(
        default_font: Font,
        default_text_size: Pixels,
        backend: Option<&str>,
    ) -> Option<Self> {
        if backend.is_some_and(|backend| {
            !["tiny-skia", "tiny_skia"].contains(&backend)
        }) {
            return None;
        }

        Some(Self::new(default_font, default_text_size))
    }

    fn name(&self) -> String {
        "tiny-skia".to_owned()
    }

    fn screenshot(
        &mut self,
        size: Size<u32>,
        scale_factor: f32,
        background_color: Color,
    ) -> Vec<u8> {
        let viewport = Viewport::with_physical_size(size, scale_factor);

        window::compositor::screenshot(self, &viewport, background_color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Renderer as _;
    use crate::core::{Border, Shadow, Vector};

    #[test]
    fn shadow_partial_damage_never_stacks_outside_clip_bounds() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        let size = Size::new(200u32, 160u32);
        let viewport = Viewport::with_physical_size(size, 1.0);
        let bg = Color::from_rgb(0.96, 0.96, 0.94);

        let card = renderer::Quad {
            bounds: Rectangle::new(Point::new(40.0, 30.0), Size::new(120.0, 100.0)),
            border: Border {
                color: Color::from_rgb(0.8, 0.8, 0.8),
                width: 1.0,
                radius: 8.0.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                offset: Vector::new(0.0, 4.0),
                blur_radius: 14.0,
            },
            snap: true,
        };
        renderer.reset(Rectangle::with_size(Size::new(200.0, 160.0)));
        renderer.fill_quad(card, Background::Color(Color::WHITE));

        let mut buffer = vec![0u32; (size.width * size.height) as usize];
        let mut clip_mask = tiny_skia::Mask::new(size.width, size.height).unwrap();
        let full = [Rectangle::with_size(Size::new(200.0, 160.0))];
        renderer.draw(
            &mut tiny_skia::PixmapMut::from_bytes(
                bytemuck::cast_slice_mut(&mut buffer),
                size.width,
                size.height,
            )
            .unwrap(),
            &mut clip_mask,
            &viewport,
            &full,
            bg,
        );
        let baseline = buffer.clone();

        // Simulate 5 partial-damage repaints of a blinking cursor inside the card.
        let caret_damage = [Rectangle::new(Point::new(56.0, 46.0), Size::new(10.0, 18.0))];
        for _ in 0..5 {
            renderer.draw(
                &mut tiny_skia::PixmapMut::from_bytes(
                    bytemuck::cast_slice_mut(&mut buffer),
                    size.width,
                    size.height,
                )
                .unwrap(),
                &mut clip_mask,
                &viewport,
                &caret_damage,
                bg,
            );
        }

        // Every pixel outside caret_damage must remain bit-for-bit identical (no stacked shadow!).
        let mut corrupted = 0usize;
        for y in 0..size.height {
            for x in 0..size.width {
                let in_damage = x >= 56 && x < 66 && y >= 46 && y < 64;
                if !in_damage && buffer[(y * size.width + x) as usize] != baseline[(y * size.width + x) as usize] {
                    corrupted += 1;
                }
            }
        }
        assert_eq!(
            corrupted, 0,
            "partial damage repaint must not modify pixels outside damage rect (found {corrupted} corrupted pixels)"
        );
    }

    #[test]
    fn shadow_damage_includes_full_blur_halo() {
        let mut prev = Layer::default();
        prev.bounds = Rectangle::with_size(Size::new(200.0, 160.0));
        prev.draw_quad(
            renderer::Quad {
                bounds: Rectangle::new(Point::new(50.0, 40.0), Size::new(80.0, 60.0)),
                border: Border::default(),
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.3),
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 16.0,
                },
                snap: true,
            },
            Background::Color(Color::WHITE),
            Transformation::IDENTITY,
        );
        let mut curr = Layer::default();
        curr.bounds = prev.bounds;

        let dmg = Layer::damage(&prev, &curr);
        assert!(
            dmg.iter().any(|r| r.x <= 35.0 && r.y + r.height >= 120.0),
            "closing a shadowed quad must damage its full blur+offset halo, got {dmg:?}"
        );
    }

    #[test]
    fn opaque_bgra_blit_renders_exact_pixels_clipped_and_diffs_by_arc_ptr() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        let size = Size::new(64u32, 64u32);
        let viewport = Viewport::with_physical_size(size, 1.0);
        let bg = Color::WHITE;

        // 16x12 opaque crimson block: 0xFF_DC_14_3C (R=0xDC, G=0x14, B=0x3C)
        let crimson = u32::from_le_bytes([0x3C, 0x14, 0xDC, 0xFF]);
        let pixels: std::sync::Arc<[u32]> = std::sync::Arc::from(vec![crimson; 16 * 12]);
        let bounds = Rectangle::new(Point::new(10.0, 8.0), Size::new(16.0, 12.0));
        let clip = Rectangle::new(Point::new(14.0, 10.0), Size::new(8.0, 6.0));
        let spec = BgraBlitSpec {
            pane_bounds: bounds,
            clip_bounds: clip,
            offset_x_px: 0,
            offset_y_px: 0,
            width: 16,
            height: 12,
            source_scale: 1.0,
            is_opaque: true,
        };

        renderer.reset(Rectangle::with_size(Size::new(64.0, 64.0)));
        renderer.draw_opaque_bgra(spec, std::sync::Arc::clone(&pixels));
        let layers_a = renderer.layers().to_vec();

        let rgba = window::compositor::screenshot(&mut renderer, &viewport, bg);
        let px_at = |x: u32, y: u32| -> [u8; 4] {
            let off = ((y * 64 + x) * 4) as usize;
            [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]]
        };
        assert_eq!(px_at(16, 12), [0xDC, 0x14, 0x3C, 0xFF], "inside clip must be crimson");
        assert_eq!(px_at(11, 12), [0xFF, 0xFF, 0xFF, 0xFF], "left of clip must remain white");
        assert_eq!(px_at(23, 12), [0xFF, 0xFF, 0xFF, 0xFF], "right of clip must remain white");

        // Same Arc pointer -> zero damage.
        renderer.reset(Rectangle::with_size(Size::new(64.0, 64.0)));
        renderer.draw_opaque_bgra(spec, std::sync::Arc::clone(&pixels));
        let layers_b = renderer.layers().to_vec();
        assert!(Layer::damage(&layers_a[0], &layers_b[0]).is_empty());

        // New Arc allocation -> exact clipped damage rect (grouped).
        let pixels2: std::sync::Arc<[u32]> = std::sync::Arc::from(vec![crimson; 16 * 12]);
        renderer.reset(Rectangle::with_size(Size::new(64.0, 64.0)));
        renderer.draw_opaque_bgra(spec, pixels2);
        let layers_c = renderer.layers().to_vec();
        let grouped = crate::graphics::damage::group(
            Layer::damage(&layers_a[0], &layers_c[0]),
            Rectangle::with_size(Size::new(64.0, 64.0)),
        );
        assert_eq!(grouped, vec![clip]);
    }

    #[test]
    fn transparent_backdrop_and_popup_layer_damage_stay_tight_and_subsumed_rects_collapse() {
        let mut popup = Layer::default();
        popup.bounds = Rectangle::INFINITE;
        // Invisible click-catcher backdrop must be ignored.
        popup.draw_quad(
            renderer::Quad {
                bounds: Rectangle::new(Point::ORIGIN, Size::new(1600.0, 900.0)),
                border: Border::default(),
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::TRANSPARENT),
            Transformation::IDENTITY,
        );
        assert!(popup.quads.is_empty());

        // Visible 300x200 popup card produces only its tight bounds, not 1600x900.
        popup.draw_quad(
            renderer::Quad {
                bounds: Rectangle::new(Point::new(400.0, 200.0), Size::new(300.0, 200.0)),
                border: Border::default(),
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::WHITE),
            Transformation::IDENTITY,
        );
        let bounds = popup.content_bounds();
        assert_eq!(bounds.len(), 1);
        assert!(bounds[0].width < 310.0 && bounds[0].height < 210.0);

        // Collapsing subsumed rects avoids double-painting when full viewport is already dirty.
        let full = Rectangle::with_size(Size::new(1600.0, 900.0));
        let small = Rectangle::new(Point::new(400.0, 200.0), Size::new(300.0, 32.0));
        let collapsed = window::compositor::collapse_subsumed_damage(vec![small, full], full);
        assert_eq!(collapsed, vec![full]);

        // Overlapping rects coalesce into one union rect so popups are never drawn twice.
        let r1 = Rectangle::new(Point::new(400.0, 200.0), Size::new(400.0, 300.0));
        let r2 = Rectangle::new(Point::new(450.0, 180.0), Size::new(600.0, 32.0));
        let coalesced = window::compositor::collapse_subsumed_damage(vec![r1, r2], full);
        assert_eq!(coalesced, vec![r1.union(&r2)]);
    }

    #[test]
    fn blits_diff_ignores_index_shifts_and_bounds_mismatch_uses_content_union() {
        let full = Rectangle::with_size(Size::new(1600.0, 900.0));
        let p0: std::sync::Arc<[u32]> = std::sync::Arc::from(vec![0xFF_FF_FF_FF; 64 * 32]);
        let p1: std::sync::Arc<[u32]> = std::sync::Arc::from(vec![0xFF_EE_EE_EE; 64 * 32]);
        let p2: std::sync::Arc<[u32]> = std::sync::Arc::from(vec![0xFF_DD_DD_DD; 64 * 32]);
        let r0 = Rectangle::new(Point::new(448.0, 69.0), Size::new(64.0, 32.0));
        let r1 = Rectangle::new(Point::new(448.0, 101.0), Size::new(64.0, 32.0));
        let r2 = Rectangle::new(Point::new(448.0, 133.0), Size::new(64.0, 32.0));

        let mk_spec = |r: Rectangle| BgraBlitSpec {
            pane_bounds: r,
            clip_bounds: full,
            offset_x_px: 0,
            offset_y_px: 0,
            width: 64,
            height: 32,
            source_scale: 1.0,
            is_opaque: true,
        };
        let mut prev = Layer::default();
        prev.bounds = full;
        prev.draw_opaque_bgra(mk_spec(r0), std::sync::Arc::clone(&p0), Transformation::IDENTITY);
        prev.draw_opaque_bgra(mk_spec(r1), std::sync::Arc::clone(&p1), Transformation::IDENTITY);
        prev.draw_opaque_bgra(mk_spec(r2), std::sync::Arc::clone(&p2), Transformation::IDENTITY);

        // Removing r0 shifts r1 and r2 down by 1 index; only r0 must be reported damaged.
        let mut curr = Layer::default();
        curr.bounds = full;
        curr.draw_opaque_bgra(mk_spec(r1), std::sync::Arc::clone(&p1), Transformation::IDENTITY);
        curr.draw_opaque_bgra(mk_spec(r2), std::sync::Arc::clone(&p2), Transformation::IDENTITY);
        assert_eq!(Layer::damage(&prev, &curr), vec![r0]);

        // Empty 1600x900 layer vs tight popup grid layer with 64 tiles must damage 1 union rect,
        // never 1600x900 and never 64 individual tile rects.
        let mut empty = Layer::default();
        empty.bounds = full;
        let mut grid = Layer::default();
        grid.bounds = Rectangle::new(Point::new(460.0, 200.0), Size::new(388.0, 204.0));
        for row in 0..8 {
            for col in 0..8 {
                grid.draw_quad(
                    renderer::Quad {
                        bounds: Rectangle::new(
                            Point::new(464.0 + col as f32 * 46.0, 204.0 + row as f32 * 24.0),
                            Size::new(42.0, 20.0),
                        ),
                        border: Border::default(),
                        shadow: Shadow::default(),
                        snap: true,
                    },
                    Background::Color(Color::WHITE),
                    Transformation::IDENTITY,
                );
            }
        }
        assert_eq!(grid.content_bounds().len(), 1);
        let mismatch_dmg = Layer::damage(&empty, &grid);
        assert_eq!(mismatch_dmg.len(), 1);
        assert!(mismatch_dmg[0].width <= 388.0 && mismatch_dmg[0].height <= 204.0);
    }

    #[test]
    fn fractional_damage_clip_leaves_no_dark_seam_on_opaque_background_quad() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        let size = Size::new(80u32, 60u32);
        let viewport = Viewport::with_physical_size(size, 1.0);
        let full = Rectangle::with_size(Size::new(80.0, 60.0));

        renderer.reset(full);
        renderer.fill_quad(
            renderer::Quad {
                bounds: full,
                border: Border {
                    color: Color::from_rgb8(0xCC, 0xCC, 0xCC),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::WHITE),
        );

        let mut buf = vec![0xFF_FF_FF_FFu32; 80 * 60];
        let mut clip_mask = tiny_skia::Mask::new(80, 60).unwrap();
        let mut pixmap = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buf),
            80,
            60,
        )
        .unwrap();

        // Draw ONLY a fractional interior damage rect with BLACK clear background.
        let frac_dmg = Rectangle::new(Point::new(12.3, 14.7), Size::new(30.4, 18.6));
        renderer.draw(&mut pixmap, &mut clip_mask, &viewport, &[frac_dmg], Color::BLACK);

        // Every pixel inside the rounded quad interior must remain pure white (no black seam!).
        for y in 10..50 {
            for x in 10..70 {
                assert_eq!(
                    buf[y * 80 + x],
                    0xFF_FF_FF_FF,
                    "dark seam leaked at ({x}, {y}): {:#010X}",
                    buf[y * 80 + x]
                );
            }
        }
    }

    #[test]
    fn opaque_cover_skips_clear_and_matches_rounded_root_and_blit_pixels() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        let size = Size::new(64u32, 48u32);
        let viewport = Viewport::with_physical_size(size, 1.0);
        let full = Rectangle::with_size(Size::new(64.0, 48.0));

        // Case 1: Rounded root background quad over blue clear color.
        renderer.reset(full);
        renderer.fill_quad(
            renderer::Quad {
                bounds: full,
                border: Border {
                    color: Color::from_rgb8(0x88, 0x88, 0x88),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(Color::WHITE),
        );
        // Pre-fill framebuffer with garbage magenta to verify every pixel (including outside rounded corners) is overwritten.
        let mut buf = vec![0xFF_FF_00_FFu32; 64 * 48];
        let mut clip_mask = tiny_skia::Mask::new(64, 48).unwrap();
        let mut pixmap = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buf),
            64,
            48,
        )
        .unwrap();
        let clear_col = Color::from_rgb8(0x10, 0x20, 0x30);
        renderer.draw(&mut pixmap, &mut clip_mask, &viewport, &[full], clear_col);
        // Corner pixel (0, 0) lies outside the r=8 arc, so it must hold the exact clear color (BGRA).
        assert_eq!(buf[0], 0xFF_10_20_30);
        // Interior pixel (32, 24) must hold opaque white.
        assert_eq!(buf[24 * 64 + 32], 0xFF_FF_FF_FF);

        // Case 2: OpaqueBgraBlit covering an interior damage rect overwrites every pixel cleanly.
        let strip_rect = Rectangle::new(Point::new(8.0, 8.0), Size::new(40.0, 20.0));
        let strip_px: std::sync::Arc<[u32]> = vec![0xFF_AA_BB_CCu32; 40 * 20].into();
        renderer.draw_opaque_bgra(
            BgraBlitSpec {
                pane_bounds: strip_rect,
                clip_bounds: full,
                offset_x_px: 0,
                offset_y_px: 0,
                width: 40,
                height: 20,
                source_scale: 1.0,
                is_opaque: true,
            },
            strip_px,
        );
        buf.fill(0xFF_FF_00_FF);
        let mut pixmap2 = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buf),
            64,
            48,
        )
        .unwrap();
        renderer.draw(&mut pixmap2, &mut clip_mask, &viewport, &[strip_rect], clear_col);
        for y in 8..28 {
            for x in 8..48 {
                assert_eq!(buf[y * 64 + x], 0xFF_AA_BB_CC);
            }
        }
    }

    #[test]
    fn renderer_records_scale_factor_from_draw_and_set_scale_factor() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        assert!(!renderer.has_observed_scale());
        assert_eq!(renderer.scale_factor(), 1.0);

        renderer.set_scale_factor(1.25);
        assert!(renderer.has_observed_scale());
        assert_eq!(renderer.scale_factor(), 1.25);

        // Non-finite or non-positive scale inputs must be ignored.
        renderer.set_scale_factor(0.0);
        renderer.set_scale_factor(-2.0);
        renderer.set_scale_factor(f32::NAN);
        assert_eq!(renderer.scale_factor(), 1.25);

        let size = Size::new(64u32, 48u32);
        let viewport = Viewport::with_physical_size(size, 1.5);
        renderer.reset(Rectangle::with_size(Size::new(64.0 / 1.5, 48.0 / 1.5)));
        let mut buf = vec![0u32; 64 * 48];
        let mut clip_mask = tiny_skia::Mask::new(64, 48).unwrap();
        let mut pixmap = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buf),
            64,
            48,
        )
        .unwrap();
        renderer.draw(
            &mut pixmap,
            &mut clip_mask,
            &viewport,
            &[Rectangle::with_size(Size::new(64.0 / 1.5, 48.0 / 1.5))],
            Color::WHITE,
        );
        assert!(renderer.has_observed_scale());
        assert_eq!(renderer.scale_factor(), 1.5);
    }

    #[test]
    fn translucent_bgra_blit_alpha_blends_and_never_skips_opaque_clear() {
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        let size = Size::new(64u32, 48u32);
        let viewport = Viewport::with_physical_size(size, 1.0);
        let full = Rectangle::with_size(Size::new(64.0, 48.0));

        // 50% premultiplied red over solid green clear color.
        let half_red = u32::from_le_bytes([0, 0, 128, 128]);
        let transparent = 0u32;
        let mut strip = vec![transparent; 32 * 16];
        for y in 0..16 {
            for x in 0..16 {
                strip[y * 32 + x] = half_red;
            }
        }
        renderer.reset(full);
        let blit_rect = Rectangle::new(Point::new(8.0, 8.0), Size::new(32.0, 16.0));
        renderer.draw_opaque_bgra(
            BgraBlitSpec {
                pane_bounds: blit_rect,
                clip_bounds: full,
                offset_x_px: 0,
                offset_y_px: 0,
                width: 32,
                height: 16,
                source_scale: 1.0,
                is_opaque: false,
            },
            strip.into(),
        );

        let clear_green = Color::from_rgb8(0x00, 0xC0, 0x00);
        // Pre-fill with magenta garbage; because is_opaque == false, clear MUST still run!
        let mut buf = vec![0xFF_FF_00_FFu32; 64 * 48];
        let mut clip_mask = tiny_skia::Mask::new(64, 48).unwrap();
        let mut pixmap = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buf),
            64,
            48,
        )
        .unwrap();
        renderer.draw(&mut pixmap, &mut clip_mask, &viewport, &[blit_rect], clear_green);

        // Right half (transparent pixels in blit) must preserve clear_green (BGRA 0xFF_00_C0_00).
        assert_eq!(buf[12 * 64 + 30], 0xFF_00_C0_00);
        // Left half (50% premul red over green) must blend red and green cleanly.
        let [b, g, r, a] = buf[12 * 64 + 12].to_le_bytes();
        assert_eq!(b, 0);
        assert!(r >= 127 && r <= 129, "expected ~128 red, got {r}");
        assert!(g >= 94 && g <= 97, "expected ~96 green, got {g}");
        assert_eq!(a, 255);
    }

    #[test]
    fn physical_offset_strips_tile_exact_at_fractional_scales_and_scale_fallback_works() {
        for scale in [1.15f32, 1.25f32, 1.5f32, 1.75f32] {
            let pane = Rectangle::new(Point::new(0.0, 67.0), Size::new(100.0, 120.0));
            let win_w = (120.0 * scale).ceil() as u32;
            let win_h = (200.0 * scale).ceil() as u32;
            let viewport = Viewport::with_physical_size(Size::new(win_w, win_h), scale);
            let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
            renderer.reset(Rectangle::with_size(Size::new(
                win_w as f32 / scale,
                win_h as f32 / scale,
            )));

            // Submit 4 adjacent 32-px strips with unique row colors.
            for strip_idx in 0..4i32 {
                let mut px = vec![0u32; 40 * 32];
                for ly in 0..32u32 {
                    let global_y = (strip_idx as u32) * 32 + ly;
                    let col = u32::from_le_bytes([
                        ((global_y * 3) % 251) as u8,
                        ((global_y * 7 + 20) % 251) as u8,
                        ((global_y * 11 + 50) % 251) as u8,
                        255,
                    ]);
                    px[(ly * 40) as usize..((ly + 1) * 40) as usize].fill(col);
                }
                renderer.draw_opaque_bgra(
                    BgraBlitSpec {
                        pane_bounds: pane,
                        clip_bounds: pane,
                        offset_x_px: 10,
                        offset_y_px: strip_idx * 32,
                        width: 40,
                        height: 32,
                        source_scale: scale,
                        is_opaque: true,
                    },
                    px.into(),
                );
            }

            let rgba = window::compositor::screenshot(
                &mut renderer,
                &viewport,
                Color::from_rgb8(0xFF, 0x00, 0xFF),
            );
            let pane_oy = (pane.y * scale).round() as u32;
            for global_y in 0..128u32 {
                let sy = pane_oy + global_y;
                let off = ((sy * win_w + 20) * 4) as usize;
                let actual = [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]];
                let expected = [
                    ((global_y * 11 + 50) % 251) as u8,
                    ((global_y * 7 + 20) % 251) as u8,
                    ((global_y * 3) % 251) as u8,
                    255,
                ];
                assert_eq!(actual, expected, "mismatch at scale={scale}, global_y={global_y}");
            }
        }

        // Transient scale mismatch (source_scale = 1.0 rendered into 1.5x viewport) scales cleanly.
        let pane = Rectangle::new(Point::new(10.0, 10.0), Size::new(40.0, 20.0));
        let viewport = Viewport::with_physical_size(Size::new(90, 60), 1.5);
        let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.0));
        renderer.reset(Rectangle::with_size(Size::new(60.0, 40.0)));
        let blue = u32::from_le_bytes([0xEE, 0x44, 0x11, 0xFF]);
        renderer.draw_opaque_bgra(
            BgraBlitSpec {
                pane_bounds: pane,
                clip_bounds: pane,
                offset_x_px: 0,
                offset_y_px: 0,
                width: 40,
                height: 20,
                source_scale: 1.0,
                is_opaque: true,
            },
            vec![blue; 40 * 20].into(),
        );
        let rgba = window::compositor::screenshot(&mut renderer, &viewport, Color::WHITE);
        let off = ((30 * 90 + 40) * 4) as usize;
        assert_eq!([rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]], [0x11, 0x44, 0xEE, 0xFF]);
    }
}

#[derive(Clone, Copy)]
enum OpaqueCover {
    None,
    RoundedRootCorners([Option<Rectangle>; 4]),
    Quad { layer_idx: usize, quad_idx: usize },
    Blit { layer_idx: usize, blit_idx: usize },
}

fn find_opaque_cover(
    layers: &[Layer],
    damage_bounds: Rectangle,
    scale_factor: f32,
    dst_w: usize,
    dst_h: usize,
) -> OpaqueCover {
    let dx0 = (damage_bounds.x.floor().max(0.0) as usize).min(dst_w);
    let dy0 = (damage_bounds.y.floor().max(0.0) as usize).min(dst_h);
    let dx1 = ((damage_bounds.x + damage_bounds.width).ceil().max(0.0) as usize).min(dst_w);
    let dy1 = ((damage_bounds.y + damage_bounds.height).ceil().max(0.0) as usize).min(dst_h);
    if dx0 >= dx1 || dy0 >= dy1 {
        return OpaqueCover::None;
    }
    let fx0 = dx0 as f32;
    let fy0 = dy0 as f32;
    let fx1 = dx1 as f32;
    let fy1 = dy1 as f32;
    let mut best = OpaqueCover::None;

    for (layer_idx, layer) in layers.iter().enumerate() {
        let lb = layer.bounds * scale_factor;
        if lb.x > fx0 || lb.y > fy0 || lb.x + lb.width < fx1 || lb.y + lb.height < fy1 {
            continue;
        }
        for (quad_idx, (quad, bg)) in layer.quads.iter().enumerate() {
            let Background::Color(c) = bg else { continue };
            if c.a < 1.0 - 1e-6 || quad.shadow.color.a > 0.0 {
                continue;
            }
            let pb = quad.bounds * scale_factor;
            if pb.x > fx0 || pb.y > fy0 || pb.x + pb.width < fx1 || pb.y + pb.height < fy1 {
                continue;
            }
            let mut radii = <[f32; 4]>::from(quad.border.radius);
            for r in &mut radii {
                *r = (*r)
                    .min(quad.bounds.width / 2.0)
                    .min(quad.bounds.height / 2.0)
                    * scale_factor;
            }
            let max_r = radii.iter().copied().fold(0.0_f32, f32::max);
            if max_r <= 0.0 {
                best = OpaqueCover::Quad { layer_idx, quad_idx };
                continue;
            }
            let b_x1 = pb.x + pb.width;
            let b_y1 = pb.y + pb.height;
            let mid_y0 = (pb.y + radii[0].max(radii[1])).ceil().min(b_y1);
            let mid_y1 = (b_y1 - radii[2].max(radii[3])).floor().max(mid_y0);
            let left_x = (pb.x + radii[0].max(radii[3])).ceil().min(b_x1);
            let right_x = (b_x1 - radii[1].max(radii[2])).floor().max(left_x);
            if (fy0 >= mid_y0 && fy1 <= mid_y1) || (fx0 >= left_x && fx1 <= right_x) {
                best = OpaqueCover::Quad { layer_idx, quad_idx };
            } else if layer_idx == 0 && quad_idx == 0 && matches!(best, OpaqueCover::None) {
                let top_h = (mid_y0 - pb.y).max(0.0);
                let bot_h = (b_y1 - mid_y1).max(0.0);
                let tl_w = if radii[0] > 0.0 { (pb.x + radii[0]).ceil().min(b_x1) - pb.x } else { 0.0 };
                let tr_x = if radii[1] > 0.0 { (b_x1 - radii[1]).floor().max(pb.x) } else { b_x1 };
                let bl_w = if radii[3] > 0.0 { (pb.x + radii[3]).ceil().min(b_x1) - pb.x } else { 0.0 };
                let br_x = if radii[2] > 0.0 { (b_x1 - radii[2]).floor().max(pb.x) } else { b_x1 };
                let raw = [
                    Rectangle::new(Point::new(pb.x, pb.y), Size::new(tl_w, top_h)),
                    Rectangle::new(Point::new(tr_x, pb.y), Size::new((b_x1 - tr_x).max(0.0), top_h)),
                    Rectangle::new(Point::new(br_x, mid_y1), Size::new((b_x1 - br_x).max(0.0), bot_h)),
                    Rectangle::new(Point::new(pb.x, mid_y1), Size::new(bl_w, bot_h)),
                ];
                let mut corners = [None; 4];
                for (i, c_rect) in raw.into_iter().enumerate() {
                    if c_rect.width > 0.0 && c_rect.height > 0.0 {
                        corners[i] = c_rect.intersection(&damage_bounds);
                    }
                }
                best = OpaqueCover::RoundedRootCorners(corners);
            }
        }
        for (blit_idx, blit) in layer.blits.iter().enumerate() {
            if !blit.is_opaque
                || blit.width == 0
                || blit.height == 0
                || blit.pixels.len() < (blit.width as usize) * (blit.height as usize)
            {
                continue;
            }
            let pane_ox = (blit.pane_bounds.x * scale_factor).round() as i32;
            let pane_oy = (blit.pane_bounds.y * scale_factor).round() as i32;
            let (ox, oy, pw, ph) = if (blit.source_scale - scale_factor).abs() < 1e-4 {
                (
                    pane_ox.saturating_add(blit.offset_x_px),
                    pane_oy.saturating_add(blit.offset_y_px),
                    blit.width as i32,
                    blit.height as i32,
                )
            } else {
                let ratio = scale_factor / blit.source_scale.max(0.5);
                (
                    pane_ox.saturating_add(((blit.offset_x_px as f32) * ratio).round() as i32),
                    pane_oy.saturating_add(((blit.offset_y_px as f32) * ratio).round() as i32),
                    ((blit.width as f32) * ratio).round().max(1.0) as i32,
                    ((blit.height as f32) * ratio).round().max(1.0) as i32,
                )
            };
            let bc = blit.clip_bounds * scale_factor;
            let cov_x0 = ox.max(bc.x.round() as i32);
            let cov_y0 = oy.max(bc.y.round() as i32);
            let cov_x1 = ox.saturating_add(pw).min((bc.x + bc.width).round() as i32);
            let cov_y1 = oy.saturating_add(ph).min((bc.y + bc.height).round() as i32);
            if cov_x0 <= dx0 as i32
                && cov_y0 <= dy0 as i32
                && cov_x1 >= dx1 as i32
                && cov_y1 >= dy1 as i32
            {
                best = OpaqueCover::Blit { layer_idx, blit_idx };
            }
        }
    }
    best
}
