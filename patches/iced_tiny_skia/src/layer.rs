use crate::Primitive;
use crate::core::renderer::Quad;
use crate::core::{
    self, Background, Color, Point, Rectangle, Svg, Transformation,
};
use crate::graphics::damage;
use crate::graphics::layer;
use crate::graphics::text::{Editor, Paragraph, Text};
use crate::graphics::{self, Image};

use std::sync::Arc;

pub type Stack = layer::Stack<Layer>;

/// Specification for a BGRA8 strip blit relative to a logical pane origin.
///
/// Alpha convention:
/// - When `is_opaque == true`, every pixel in `pixels` must have alpha `0xFF` (`0xFF_RR_GG_BB`
///   in little-endian `u32`, bytes `[B, G, R, 0xFF]`) and is copied directly with `copy_from_slice`.
/// - When `is_opaque == false`, pixels are premultiplied BGRA8 (`[pb, pg, pr, a]` with
///   `pb, pg, pr <= a`) and are composited onto the destination with `SourceOver`.
///
/// Placement convention:
/// - `pane_bounds` is the logical pane rectangle before layer transformation.
/// - `offset_x_px` and `offset_y_px` are exact integer physical pixel offsets relative to the
///   pane's snapped physical origin `(pane_ox, pane_oy)` at `source_scale`.
#[derive(Debug, Clone, Copy)]
pub struct BgraBlitSpec {
    pub pane_bounds: Rectangle,
    pub clip_bounds: Rectangle,
    pub offset_x_px: i32,
    pub offset_y_px: i32,
    pub width: u32,
    pub height: u32,
    pub source_scale: f32,
    pub is_opaque: bool,
}

/// Pre-swizzled BGRA8 pixel buffer submitted directly to `iced_tiny_skia`,
/// bypassing `image::RgbaImage`, `raster::Cache`, `tiny_skia::Pattern`, and `clip_mask`.
///
/// See [`BgraBlitSpec`] for the exact alpha and physical-offset placement conventions.
#[derive(Debug, Clone)]
pub struct OpaqueBgraBlit {
    pub pane_bounds: Rectangle,
    pub clip_bounds: Rectangle,
    pub offset_x_px: i32,
    pub offset_y_px: i32,
    pub width: u32,
    pub height: u32,
    pub source_scale: f32,
    pub is_opaque: bool,
    pub pixels: Arc<[u32]>,
}

impl OpaqueBgraBlit {
    /// Returns the logical bounding rectangle covering this blit's physical placement.
    ///
    /// Expands by `1.0` logical pixel on each side when `source_scale` or `pane_bounds` origin
    /// is fractional so damage tracking always covers rounded physical edges.
    pub fn logical_bounds(&self) -> Rectangle {
        let inv_scale = 1.0 / self.source_scale.max(0.5);
        let base = Rectangle {
            x: self.pane_bounds.x + (self.offset_x_px as f32) * inv_scale,
            y: self.pane_bounds.y + (self.offset_y_px as f32) * inv_scale,
            width: (self.width as f32) * inv_scale,
            height: (self.height as f32) * inv_scale,
        };
        let is_fractional = (self.source_scale - self.source_scale.round()).abs() > 1e-4
            || (self.pane_bounds.x - self.pane_bounds.x.round()).abs() > 1e-4
            || (self.pane_bounds.y - self.pane_bounds.y.round()).abs() > 1e-4;
        if is_fractional {
            base.expand(1.0)
        } else {
            base
        }
    }
}

impl PartialEq for OpaqueBgraBlit {
    fn eq(&self, other: &Self) -> bool {
        self.pane_bounds == other.pane_bounds
            && self.clip_bounds == other.clip_bounds
            && self.offset_x_px == other.offset_x_px
            && self.offset_y_px == other.offset_y_px
            && self.width == other.width
            && self.height == other.height
            && self.source_scale.to_bits() == other.source_scale.to_bits()
            && self.is_opaque == other.is_opaque
            && Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub bounds: Rectangle,
    pub quads: Vec<(Quad, Background)>,
    pub primitives: Vec<Item<Primitive>>,
    pub blits: Vec<OpaqueBgraBlit>,
    pub images: Vec<Image>,
    pub text: Vec<Item<Text>>,
}

impl Layer {
    pub fn draw_quad(
        &mut self,
        mut quad: Quad,
        background: Background,
        transformation: Transformation,
    ) {
        let invisible_bg =
            matches!(background, Background::Color(c) if c.a <= 0.0);
        if invisible_bg && quad.border.width <= 0.0 && quad.shadow.color.a <= 0.0 {
            return;
        }
        quad.bounds = quad.bounds * transformation;
        self.quads.push((quad, background));
    }

    pub fn draw_paragraph(
        &mut self,
        paragraph: &Paragraph,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let paragraph = Text::Paragraph {
            paragraph: paragraph.downgrade(),
            position,
            color,
            clip_bounds,
            transformation,
        };

        self.text.push(Item::Live(paragraph));
    }

    pub fn draw_editor(
        &mut self,
        editor: &Editor,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let editor = Text::Editor {
            editor: editor.downgrade(),
            position,
            color,
            clip_bounds,
            transformation,
        };

        self.text.push(Item::Live(editor));
    }

    pub fn draw_text(
        &mut self,
        text: core::Text,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let text = Text::Cached {
            content: text.content,
            bounds: Rectangle::new(position, text.bounds) * transformation,
            color,
            size: text.size * transformation.scale_factor(),
            line_height: text.line_height.to_absolute(text.size)
                * transformation.scale_factor(),
            font: text.font,
            align_x: text.align_x,
            align_y: text.align_y,
            shaping: text.shaping,
            clip_bounds: clip_bounds * transformation,
        };

        self.text.push(Item::Live(text));
    }

    pub fn draw_text_raw(
        &mut self,
        raw: graphics::text::Raw,
        transformation: Transformation,
    ) {
        let raw = Text::Raw {
            raw,
            transformation,
        };

        self.text.push(Item::Live(raw));
    }

    pub fn draw_text_group(
        &mut self,
        text: Vec<Text>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        self.text
            .push(Item::Group(text, clip_bounds, transformation));
    }

    pub fn draw_text_cache(
        &mut self,
        text: Arc<[Text]>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        self.text
            .push(Item::Cached(text, clip_bounds, transformation));
    }

    pub fn draw_image(&mut self, image: Image, transformation: Transformation) {
        match image {
            Image::Raster {
                image,
                bounds,
                clip_bounds,
            } => {
                self.draw_raster(image, bounds, clip_bounds, transformation);
            }
            Image::Vector {
                svg,
                bounds,
                clip_bounds,
            } => {
                self.draw_svg(svg, bounds, clip_bounds, transformation);
            }
        }
    }

    pub fn draw_raster(
        &mut self,
        image: core::Image,
        bounds: Rectangle,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let image = Image::Raster {
            image: core::Image {
                border_radius: image.border_radius
                    * transformation.scale_factor(),
                ..image
            },
            bounds: bounds * transformation,
            clip_bounds: clip_bounds * transformation,
        };

        self.images.push(image);
    }

    pub fn draw_svg(
        &mut self,
        svg: Svg,
        bounds: Rectangle,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let svg = Image::Vector {
            svg,
            bounds: bounds * transformation,
            clip_bounds: clip_bounds * transformation,
        };

        self.images.push(svg);
    }

    pub fn draw_opaque_bgra(
        &mut self,
        spec: BgraBlitSpec,
        pixels: Arc<[u32]>,
        transformation: Transformation,
    ) {
        self.blits.push(OpaqueBgraBlit {
            pane_bounds: spec.pane_bounds * transformation,
            clip_bounds: spec.clip_bounds * transformation,
            offset_x_px: spec.offset_x_px,
            offset_y_px: spec.offset_y_px,
            width: spec.width,
            height: spec.height,
            source_scale: spec.source_scale,
            is_opaque: spec.is_opaque,
            pixels,
        });
    }

    pub fn draw_primitive_group(
        &mut self,
        primitives: Vec<Primitive>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        self.primitives.push(Item::Group(
            primitives,
            clip_bounds * transformation,
            transformation,
        ));
    }

    pub fn draw_primitive_cache(
        &mut self,
        primitives: Arc<[Primitive]>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        self.primitives.push(Item::Cached(
            primitives,
            clip_bounds * transformation,
            transformation,
        ));
    }

    /// Returns at most one tight union damage rectangle covering every drawn item in this layer
    /// (clipped to `self.bounds`), so adding or removing a popup/overlay layer with
    /// `Rectangle::INFINITE` bounds or dozens of grid tiles damages only the widget's union area
    /// in a single rectangle rather than fragmenting damage across hundreds of tiny sub-rects.
    pub fn content_bounds(&self) -> Vec<Rectangle> {
        let mut union: Option<Rectangle> = None;
        let mut include = |r: Rectangle| {
            if let Some(clipped) = r.intersection(&self.bounds)
                && clipped.width > 0.0
                && clipped.height > 0.0
            {
                union = Some(match union {
                    Some(acc) => acc.union(&clipped),
                    None => clipped,
                });
            }
        };
        for (quad, _) in &self.quads {
            include(quad_damage_rect(quad));
        }
        for blit in &self.blits {
            if let Some(r) = blit.logical_bounds().intersection(&blit.clip_bounds) {
                include(r);
            }
        }
        for image in &self.images {
            include(image.bounds().expand(1.0));
        }
        for item in &self.primitives {
            match item {
                Item::Live(p) => include(p.visible_bounds()),
                Item::Group(prims, group_bounds, t) => {
                    for p in prims {
                        if let Some(r) =
                            (p.visible_bounds() * *t).intersection(group_bounds)
                        {
                            include(r);
                        }
                    }
                }
                Item::Cached(_, bounds, _) => include(*bounds),
            }
        }
        for item in &self.text {
            let t = item.transformation();
            for text in item.as_slice() {
                if let Some(b) = text.visible_bounds() {
                    include((b * t).expand(1.0));
                }
            }
        }
        union.into_iter().collect()
    }

    pub fn damage(previous: &Self, current: &Self) -> Vec<Rectangle> {
        if previous.bounds != current.bounds {
            let mut out = previous.content_bounds();
            out.extend(current.content_bounds());
            return out;
        }

        let mut damage = damage::list(
            &previous.quads,
            &current.quads,
            |(quad, _)| {
                quad_damage_rect(quad)
                    .intersection(&current.bounds)
                    .into_iter()
                    .collect()
            },
            |(quad_a, background_a), (quad_b, background_b)| {
                quad_a == quad_b && background_a == background_b
            },
        );

        let text = damage::diff(
            &previous.text,
            &current.text,
            |item| {
                item.as_slice()
                    .iter()
                    .filter_map(Text::visible_bounds)
                    .map(|bounds| bounds * item.transformation())
                    .collect()
            },
            |text_a, text_b| {
                damage::list(
                    text_a.as_slice(),
                    text_b.as_slice(),
                    |text| {
                        text.visible_bounds()
                            .into_iter()
                            .map(|bounds| bounds * text_a.transformation())
                            .collect()
                    },
                    |text_a, text_b| text_a == text_b,
                )
            },
        );

        let primitives = damage::list(
            &previous.primitives,
            &current.primitives,
            |item| match item {
                Item::Live(primitive) => vec![primitive.visible_bounds()],
                Item::Group(primitives, group_bounds, transformation) => {
                    primitives
                        .as_slice()
                        .iter()
                        .map(Primitive::visible_bounds)
                        .map(|bounds| bounds * *transformation)
                        .filter_map(|bounds| bounds.intersection(group_bounds))
                        .collect()
                }
                Item::Cached(_primitives, bounds, _transformation) => {
                    vec![*bounds]
                }
            },
            |primitive_a, primitive_b| match (primitive_a, primitive_b) {
                (
                    Item::Cached(cache_a, bounds_a, transformation_a),
                    Item::Cached(cache_b, bounds_b, transformation_b),
                ) => {
                    Arc::ptr_eq(cache_a, cache_b)
                        && bounds_a == bounds_b
                        && transformation_a == transformation_b
                }
                _ => false,
            },
        );

        // Diff opaque BGRA strip blits position-independently so inserting or removing one strip
        // (e.g. caret appearing/disappearing on an empty line or focus change) never shifts
        // indices and marks every subsequent unchanged strip as damaged.
        let mut blits = Vec::new();
        let blit_rect = |blit: &OpaqueBgraBlit| {
            blit.logical_bounds()
                .intersection(&blit.clip_bounds)
                .and_then(|r| r.intersection(&current.bounds))
        };
        for prev in &previous.blits {
            if !current.blits.contains(prev)
                && let Some(r) = blit_rect(prev)
            {
                blits.push(r);
            }
        }
        for curr in &current.blits {
            if !previous.blits.contains(curr)
                && let Some(r) = blit_rect(curr)
            {
                blits.push(r);
            }
        }

        let images = damage::list(
            &previous.images,
            &current.images,
            |image| vec![image.bounds().expand(1.0)],
            Image::eq,
        );

        damage.extend(text);
        damage.extend(primitives);
        damage.extend(blits);
        damage.extend(images);
        damage
    }
}

fn quad_damage_rect(quad: &Quad) -> Rectangle {
    let base = quad.bounds.expand(1.0);
    if quad.shadow.color.a > 0.0 {
        let s = quad.shadow;
        let shadow_rect = Rectangle {
            x: quad.bounds.x + s.offset.x - s.blur_radius - 1.0,
            y: quad.bounds.y + s.offset.y - s.blur_radius - 1.0,
            width: quad.bounds.width + s.blur_radius * 2.0 + 2.0,
            height: quad.bounds.height + s.blur_radius * 2.0 + 2.0,
        };
        base.union(&shadow_rect)
    } else {
        base
    }
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            bounds: Rectangle::INFINITE,
            quads: Vec::new(),
            primitives: Vec::new(),
            blits: Vec::new(),
            text: Vec::new(),
            images: Vec::new(),
        }
    }
}

impl graphics::Layer for Layer {
    fn with_bounds(bounds: Rectangle) -> Self {
        Self {
            bounds,
            ..Self::default()
        }
    }

    fn bounds(&self) -> Rectangle {
        self.bounds
    }

    fn flush(&mut self) {}

    fn resize(&mut self, bounds: Rectangle) {
        self.bounds = bounds;
    }

    fn reset(&mut self) {
        self.bounds = Rectangle::INFINITE;

        self.quads.clear();
        self.primitives.clear();
        self.blits.clear();
        self.text.clear();
        self.images.clear();
    }

    fn start(&self) -> usize {
        if !self.quads.is_empty() {
            return 1;
        }

        if !self.primitives.is_empty() {
            return 2;
        }

        if !self.blits.is_empty() {
            return 3;
        }

        if !self.images.is_empty() {
            return 4;
        }

        if !self.text.is_empty() {
            return 5;
        }

        usize::MAX
    }

    fn end(&self) -> usize {
        if !self.text.is_empty() {
            return 5;
        }

        if !self.images.is_empty() {
            return 4;
        }

        if !self.blits.is_empty() {
            return 3;
        }

        if !self.primitives.is_empty() {
            return 2;
        }

        if !self.quads.is_empty() {
            return 1;
        }

        0
    }

    fn merge(&mut self, layer: &mut Self) {
        self.quads.append(&mut layer.quads);
        self.primitives.append(&mut layer.primitives);
        self.blits.append(&mut layer.blits);
        self.text.append(&mut layer.text);
        self.images.append(&mut layer.images);
    }
}

#[derive(Debug, Clone)]
pub enum Item<T> {
    Live(T),
    Group(Vec<T>, Rectangle, Transformation),
    Cached(Arc<[T]>, Rectangle, Transformation),
}

impl<T> Item<T> {
    pub fn transformation(&self) -> Transformation {
        match self {
            Item::Live(_) => Transformation::IDENTITY,
            Item::Group(_, _, transformation)
            | Item::Cached(_, _, transformation) => *transformation,
        }
    }

    pub fn clip_bounds(&self) -> Rectangle {
        match self {
            Item::Live(_) => Rectangle::INFINITE,
            Item::Group(_, clip_bounds, _)
            | Item::Cached(_, clip_bounds, _) => *clip_bounds,
        }
    }

    pub fn as_slice(&self) -> &[T] {
        match self {
            Item::Live(item) => std::slice::from_ref(item),
            Item::Group(group, _, _) => group.as_slice(),
            Item::Cached(cache, _, _) => cache,
        }
    }
}
