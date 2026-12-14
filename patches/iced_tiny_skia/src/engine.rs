use crate::Primitive;
use crate::core::renderer::Quad;
use crate::core::{
    Background, Color, Gradient, Rectangle, Size, Transformation,
};
use crate::graphics::{Image, Text};
use crate::layer::OpaqueBgraBlit;
use crate::text;

/// Tracks a `tiny_skia::Mask` lazily so clipping masks are only materialized when an item
/// actually crosses its clip rectangle, clearing only the previously dirtied region.
pub(crate) struct ClipMaskState<'a> {
    mask: &'a mut tiny_skia::Mask,
    active_rect: Option<Rectangle>,
    dirty_rect: Option<[usize; 4]>,
}

impl<'a> ClipMaskState<'a> {
    pub(crate) fn new(mask: &'a mut tiny_skia::Mask) -> Self {
        Self {
            mask,
            active_rect: None,
            dirty_rect: None,
        }
    }

    pub(crate) fn prepare(&mut self, bounds: Rectangle) -> &tiny_skia::Mask {
        if self.active_rect == Some(bounds) {
            return self.mask;
        }
        self.clear_dirty();
        let w = self.mask.width() as usize;
        let h = self.mask.height() as usize;
        let x0 = (bounds.x.floor().max(0.0) as usize).min(w);
        let y0 = (bounds.y.floor().max(0.0) as usize).min(h);
        let x1 = ((bounds.x + bounds.width).ceil().max(0.0) as usize).min(w);
        let y1 = ((bounds.y + bounds.height).ceil().max(0.0) as usize).min(h);
        if x0 < x1 && y0 < y1 {
            let data = self.mask.data_mut();
            for y in y0..y1 {
                let row = y * w;
                data[row + x0..row + x1].fill(255);
            }
            self.dirty_rect = Some([x0, y0, x1, y1]);
        }
        self.active_rect = Some(bounds);
        self.mask
    }

    pub(crate) fn clear_dirty(&mut self) {
        if let Some([x0, y0, x1, y1]) = self.dirty_rect.take() {
            let w = self.mask.width() as usize;
            let data = self.mask.data_mut();
            for y in y0..y1 {
                let row = y * w;
                data[row + x0..row + x1].fill(0);
            }
        }
        self.active_rect = None;
    }
}

#[derive(Debug)]
pub struct Engine {
    text_pipeline: text::Pipeline,

    #[cfg(feature = "image")]
    pub(crate) raster_pipeline: crate::raster::Pipeline,
    #[cfg(feature = "svg")]
    pub(crate) vector_pipeline: crate::vector::Pipeline,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            text_pipeline: text::Pipeline::new(),
            #[cfg(feature = "image")]
            raster_pipeline: crate::raster::Pipeline::new(),
            #[cfg(feature = "svg")]
            vector_pipeline: crate::vector::Pipeline::new(),
        }
    }

    pub fn draw_quad(
        &mut self,
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMaskState<'_>,
        clip_bounds: Rectangle,
    ) {
        let physical_bounds = quad.bounds * transformation;
        let shadow = quad.shadow;
        let has_shadow = shadow.color.a > 0.0;
        let shadow_bounds = has_shadow.then(|| {
            Rectangle {
                x: quad.bounds.x + shadow.offset.x - shadow.blur_radius,
                y: quad.bounds.y + shadow.offset.y - shadow.blur_radius,
                width: quad.bounds.width + shadow.blur_radius * 2.0,
                height: quad.bounds.height + shadow.blur_radius * 2.0,
            } * transformation
        });

        let total_bounds = match shadow_bounds {
            Some(sb) => physical_bounds.union(&sb),
            None => physical_bounds,
        };
        if !clip_bounds.intersects(&total_bounds) {
            return;
        }

        let transform = into_transform(transformation);

        // Make sure the border radius is not larger than the bounds
        let border_width = quad
            .border
            .width
            .min(quad.bounds.width / 2.0)
            .min(quad.bounds.height / 2.0);

        let mut fill_border_radius = <[f32; 4]>::from(quad.border.radius);

        for radius in &mut fill_border_radius {
            *radius = (*radius)
                .min(quad.bounds.width / 2.0)
                .min(quad.bounds.height / 2.0);
        }

        if let Some(sb) = shadow_bounds {
            draw_clipped_shadow(
                pixels,
                physical_bounds,
                sb,
                clip_bounds,
                shadow,
                fill_border_radius,
                transformation.scale_factor(),
                matches!(background, Background::Color(c) if c.a >= 0.998),
            );
        }

        if !clip_bounds.intersects(&physical_bounds) {
            return;
        }

        let path = rounded_rectangle(quad.bounds, fill_border_radius);
        let clip_mask = (!physical_bounds.is_within(&clip_bounds))
            .then(|| clip_mask.prepare(clip_bounds));

        pixels.fill_path(
            &path,
            &tiny_skia::Paint {
                shader: match background {
                    Background::Color(color) => {
                        tiny_skia::Shader::SolidColor(into_color(*color))
                    }
                    Background::Gradient(Gradient::Linear(linear)) => {
                        let (start, end) =
                            linear.angle.to_distance(&quad.bounds);

                        let stops: Vec<tiny_skia::GradientStop> = linear
                            .stops
                            .into_iter()
                            .flatten()
                            .map(|stop| {
                                tiny_skia::GradientStop::new(
                                    stop.offset,
                                    tiny_skia::Color::from_rgba(
                                        stop.color.b,
                                        stop.color.g,
                                        stop.color.r,
                                        stop.color.a,
                                    )
                                    .expect("Create color"),
                                )
                            })
                            .collect();

                        tiny_skia::LinearGradient::new(
                            tiny_skia::Point {
                                x: start.x,
                                y: start.y,
                            },
                            tiny_skia::Point { x: end.x, y: end.y },
                            if stops.is_empty() {
                                vec![tiny_skia::GradientStop::new(
                                    0.0,
                                    tiny_skia::Color::BLACK,
                                )]
                            } else {
                                stops
                            },
                            tiny_skia::SpreadMode::Pad,
                            tiny_skia::Transform::identity(),
                        )
                        .expect("Create linear gradient")
                    }
                },
                anti_alias: true,
                ..tiny_skia::Paint::default()
            },
            tiny_skia::FillRule::EvenOdd,
            transform,
            clip_mask,
        );

        if border_width > 0.0 {
            // Border path is offset by half the border width
            let border_bounds = Rectangle {
                x: quad.bounds.x + border_width / 2.0,
                y: quad.bounds.y + border_width / 2.0,
                width: quad.bounds.width - border_width,
                height: quad.bounds.height - border_width,
            };

            // Make sure the border radius is correct
            let mut border_radius = <[f32; 4]>::from(quad.border.radius);
            let mut is_simple_border = true;

            for radius in &mut border_radius {
                *radius = if *radius == 0.0 {
                    // Path should handle this fine
                    0.0
                } else if *radius > border_width / 2.0 {
                    *radius - border_width / 2.0
                } else {
                    is_simple_border = false;
                    0.0
                }
                .min(border_bounds.width / 2.0)
                .min(border_bounds.height / 2.0);
            }

            // Stroking a path works well in this case
            if is_simple_border {
                let border_path =
                    rounded_rectangle(border_bounds, border_radius);

                pixels.stroke_path(
                    &border_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            quad.border.color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    clip_mask,
                );
            } else {
                // Draw corners that have too small border radii as having no border radius,
                // but mask them with the rounded rectangle with the correct border radius.
                let mut temp_pixmap = tiny_skia::Pixmap::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let mut quad_mask = tiny_skia::Mask::new(
                    quad.bounds.width as u32,
                    quad.bounds.height as u32,
                )
                .unwrap();

                let zero_bounds = Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: quad.bounds.width,
                    height: quad.bounds.height,
                };
                let path = rounded_rectangle(zero_bounds, fill_border_radius);

                quad_mask.fill_path(
                    &path,
                    tiny_skia::FillRule::EvenOdd,
                    true,
                    transform,
                );
                let path_bounds = Rectangle {
                    x: border_width / 2.0,
                    y: border_width / 2.0,
                    width: quad.bounds.width - border_width,
                    height: quad.bounds.height - border_width,
                };

                let border_radius_path =
                    rounded_rectangle(path_bounds, border_radius);

                temp_pixmap.stroke_path(
                    &border_radius_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            quad.border.color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    transform,
                    Some(&quad_mask),
                );

                pixels.draw_pixmap(
                    quad.bounds.x as i32,
                    quad.bounds.y as i32,
                    temp_pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    transform,
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_text(
        &mut self,
        text: &Text,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMaskState<'_>,
        clip_bounds: Rectangle,
    ) {
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, paragraph.min_bounds)
                        * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                self.text_pipeline.draw_paragraph(
                    paragraph,
                    *position,
                    *color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, editor.bounds) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                self.text_pipeline.draw_editor(
                    editor,
                    *position,
                    *color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                clip_bounds: local_clip_bounds,
            } => {
                let physical_bounds = *local_clip_bounds * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                self.text_pipeline.draw_cached(
                    content,
                    *bounds,
                    *color,
                    *size,
                    *line_height,
                    *font,
                    *align_x,
                    *align_y,
                    *shaping,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Raw {
                raw,
                transformation: local_transformation,
            } => {
                let Some(buffer) = raw.buffer.upgrade() else {
                    return;
                };

                let transformation = transformation * *local_transformation;
                let (width, height) = buffer.size();

                let physical_bounds = Rectangle::new(
                    raw.position,
                    Size::new(
                        width.unwrap_or(clip_bounds.width),
                        height.unwrap_or(clip_bounds.height),
                    ),
                ) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                self.text_pipeline.draw_raw(
                    &buffer,
                    raw.position,
                    raw.color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
        }
    }

    pub fn draw_primitive(
        &mut self,
        primitive: &Primitive,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut ClipMaskState<'_>,
        clip_bounds: Rectangle,
    ) {
        match primitive {
            Primitive::Fill { path, paint, rule } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x(),
                        y: bounds.y(),
                        width: bounds.width(),
                        height: bounds.height(),
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                pixels.fill_path(
                    path,
                    paint,
                    *rule,
                    into_transform(transformation),
                    clip_mask,
                );
            }
            Primitive::Stroke {
                path,
                paint,
                stroke,
            } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x() - stroke.width / 2.0,
                        y: bounds.y() - stroke.width / 2.0,
                        width: bounds.width() + stroke.width,
                        height: bounds.height() + stroke.width,
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));

                pixels.stroke_path(
                    path,
                    paint,
                    stroke,
                    into_transform(transformation),
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_opaque_bgra(
        &mut self,
        blit: &OpaqueBgraBlit,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
    ) {
        let physical_bounds = blit.bounds * transformation;
        let Some(visible) = physical_bounds
            .intersection(&(blit.clip_bounds * transformation))
            .and_then(|r| r.intersection(&clip_bounds))
        else {
            return;
        };

        let dst_w = pixels.width() as usize;
        let dst_h = pixels.height() as usize;
        let src_w = blit.width as usize;
        let src_h = blit.height as usize;
        if src_w == 0 || src_h == 0 || blit.pixels.len() < src_w * src_h {
            return;
        }

        let origin_x = physical_bounds.x.round() as i32;
        let origin_y = physical_bounds.y.round() as i32;
        let dx0 = (visible.x.floor().max(0.0) as i32).max(origin_x).min(dst_w as i32);
        let dy0 = (visible.y.floor().max(0.0) as i32).max(origin_y).min(dst_h as i32);
        let dx1 = ((visible.x + visible.width).ceil().max(0.0) as i32)
            .min(origin_x.saturating_add(physical_bounds.width.round().max(1.0) as i32))
            .min(dst_w as i32);
        let dy1 = ((visible.y + visible.height).ceil().max(0.0) as i32)
            .min(origin_y.saturating_add(physical_bounds.height.round().max(1.0) as i32))
            .min(dst_h as i32);
        if dx0 >= dx1 || dy0 >= dy1 {
            return;
        }

        let phys_w = physical_bounds.width.round().max(1.0) as usize;
        let phys_h = physical_bounds.height.round().max(1.0) as usize;
        let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());

        if phys_w == src_w && phys_h == src_h {
            let sx0 = (dx0 - origin_x) as usize;
            let sy0 = (dy0 - origin_y) as usize;
            let copy_w = ((dx1 - dx0) as usize).min(src_w.saturating_sub(sx0));
            let copy_h = ((dy1 - dy0) as usize).min(src_h.saturating_sub(sy0));
            let dx0_u = dx0 as usize;
            let dy0_u = dy0 as usize;
            for row in 0..copy_h {
                let s_off = (sy0 + row) * src_w + sx0;
                let d_off = (dy0_u + row) * dst_w + dx0_u;
                dst_u32[d_off..d_off + copy_w]
                    .copy_from_slice(&blit.pixels[s_off..s_off + copy_w]);
            }
        } else {
            let scale_x = (src_w as f32) / (phys_w as f32);
            let scale_y = (src_h as f32) / (phys_h as f32);
            for dy in dy0..dy1 {
                let sy = ((((dy - origin_y) as f32) * scale_y) as usize).min(src_h - 1);
                let s_row = sy * src_w;
                let d_row = (dy as usize) * dst_w;
                for dx in dx0..dx1 {
                    let sx = ((((dx - origin_x) as f32) * scale_x) as usize).min(src_w - 1);
                    dst_u32[d_row + dx as usize] = blit.pixels[s_row + sx];
                }
            }
        }
    }

    pub fn draw_image(
        &mut self,
        image: &Image,
        _transformation: Transformation,
        _pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut ClipMaskState<'_>,
        _clip_bounds: Rectangle,
    ) {
        match image {
            #[cfg(feature = "image")]
            Image::Raster { image, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&_clip_bounds))
                    .then(|| _clip_mask.prepare(_clip_bounds));

                let center = physical_bounds.center();
                let radians = f32::from(image.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    *bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(feature = "svg")]
            Image::Vector { svg, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&_clip_bounds))
                    .then(|| _clip_mask.prepare(_clip_bounds));

                let center = physical_bounds.center();
                let radians = f32::from(svg.rotation);

                let transform = into_transform(_transformation).post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.vector_pipeline.draw(
                    &svg.handle,
                    svg.color,
                    *bounds,
                    svg.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(not(feature = "image"))]
            Image::Raster { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
            #[cfg(not(feature = "svg"))]
            Image::Vector { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
        }
    }

    pub fn trim(&mut self) {
        self.text_pipeline.trim_cache();

        #[cfg(feature = "image")]
        self.raster_pipeline.trim_cache();

        #[cfg(feature = "svg")]
        self.vector_pipeline.trim_cache();
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

fn into_transform(transformation: Transformation) -> tiny_skia::Transform {
    let translation = transformation.translation();

    tiny_skia::Transform {
        sx: transformation.scale_factor(),
        kx: 0.0,
        ky: 0.0,
        sy: transformation.scale_factor(),
        tx: translation.x,
        ty: translation.y,
    }
}

fn rounded_rectangle(
    bounds: Rectangle,
    border_radius: [f32; 4],
) -> tiny_skia::Path {
    let [top_left, top_right, bottom_right, bottom_left] = border_radius;

    if top_left == 0.0
        && top_right == 0.0
        && bottom_right == 0.0
        && bottom_left == 0.0
    {
        return tiny_skia::PathBuilder::from_rect(
            tiny_skia::Rect::from_xywh(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            )
            .expect("Build quad rectangle"),
        );
    }

    if top_left == top_right
        && top_left == bottom_right
        && top_left == bottom_left
        && top_left == bounds.width / 2.0
        && top_left == bounds.height / 2.0
    {
        return tiny_skia::PathBuilder::from_circle(
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
            top_left,
        )
        .expect("Build circle path");
    }

    let mut builder = tiny_skia::PathBuilder::new();

    builder.move_to(bounds.x + top_left, bounds.y);
    builder.line_to(bounds.x + bounds.width - top_right, bounds.y);

    if top_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width - top_right,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y + top_right,
            top_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bounds.width,
        bounds.y + bounds.height - bottom_right,
    );

    if bottom_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width,
            bounds.y + bounds.height - bottom_right,
            bounds.x + bounds.width - bottom_right,
            bounds.y + bounds.height,
            bottom_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bottom_left,
        bounds.y + bounds.height,
    );

    if bottom_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bottom_left,
            bounds.y + bounds.height,
            bounds.x,
            bounds.y + bounds.height - bottom_left,
            bottom_left,
        );
    }

    maybe_line_to(&mut builder, bounds.x, bounds.y + top_left);

    if top_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x,
            bounds.y + top_left,
            bounds.x + top_left,
            bounds.y,
            top_left,
        );
    }

    builder.finish().expect("Build rounded rectangle path")
}

fn maybe_line_to(path: &mut tiny_skia::PathBuilder, x: f32, y: f32) {
    if path.last_point() != Some(tiny_skia::Point { x, y }) {
        path.line_to(x, y);
    }
}

fn arc_to(
    path: &mut tiny_skia::PathBuilder,
    x_from: f32,
    y_from: f32,
    x_to: f32,
    y_to: f32,
    radius: f32,
) {
    let svg_arc = kurbo::SvgArc {
        from: kurbo::Point::new(f64::from(x_from), f64::from(y_from)),
        to: kurbo::Point::new(f64::from(x_to), f64::from(y_to)),
        radii: kurbo::Vec2::new(f64::from(radius), f64::from(radius)),
        x_rotation: 0.0,
        large_arc: false,
        sweep: true,
    };

    match kurbo::Arc::from_svg_arc(&svg_arc) {
        Some(arc) => {
            arc.to_cubic_beziers(0.1, |p1, p2, p| {
                path.cubic_to(
                    p1.x as f32,
                    p1.y as f32,
                    p2.x as f32,
                    p2.y as f32,
                    p.x as f32,
                    p.y as f32,
                );
            });
        }
        None => {
            path.line_to(x_to, y_to);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_clipped_shadow(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    physical_bounds: Rectangle,
    shadow_bounds: Rectangle,
    clip_bounds: Rectangle,
    shadow: crate::core::Shadow,
    fill_border_radius: [f32; 4],
    scale: f32,
    opaque_background: bool,
) {
    let Some(clipped) = shadow_bounds.intersection(&clip_bounds) else {
        return;
    };
    let dst_w = pixels.width() as i32;
    let dst_h = pixels.height() as i32;
    let sx0 = (clipped.x.floor().max(0.0) as i32).min(dst_w);
    let sy0 = (clipped.y.floor().max(0.0) as i32).min(dst_h);
    let sx1 = ((clipped.x + clipped.width).ceil().max(0.0) as i32).min(dst_w);
    let sy1 = ((clipped.y + clipped.height).ceil().max(0.0) as i32).min(dst_h);
    if sx0 >= sx1 || sy0 >= sy1 {
        return;
    }

    let half_w = physical_bounds.width * 0.5;
    let half_h = physical_bounds.height * 0.5;
    if half_w <= 0.0 || half_h <= 0.0 {
        return;
    }

    let radii = [
        fill_border_radius[0] * scale,
        fill_border_radius[1] * scale,
        fill_border_radius[2] * scale,
        fill_border_radius[3] * scale,
    ];
    let center_x = physical_bounds.x + shadow.offset.x * scale + half_w;
    let center_y = physical_bounds.y + shadow.offset.y * scale + half_h;
    let blur = (shadow.blur_radius * scale).max(0.001);
    let inv_2blur = 0.5 / blur;

    // Pixels strictly inside an opaque card will be immediately overwritten by `fill_path`.
    let (inner_x0, inner_y0, inner_x1, inner_y1) = if opaque_background {
        let max_r = radii.iter().copied().fold(0.0_f32, f32::max).ceil() + 1.0;
        let ix0 = (physical_bounds.x + max_r).ceil() as i32;
        let iy0 = (physical_bounds.y + max_r).ceil() as i32;
        let ix1 = (physical_bounds.x + physical_bounds.width - max_r).floor() as i32;
        let iy1 = (physical_bounds.y + physical_bounds.height - max_r).floor() as i32;
        if ix0 < ix1 && iy0 < iy1 {
            (ix0, iy0, ix1, iy1)
        } else {
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN)
        }
    } else {
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN)
    };

    let base_b = shadow.color.b.clamp(0.0, 1.0) * 255.0;
    let base_g = shadow.color.g.clamp(0.0, 1.0) * 255.0;
    let base_r = shadow.color.r.clamp(0.0, 1.0) * 255.0;
    let base_a = shadow.color.a.clamp(0.0, 1.0);
    let stride = dst_w as usize * 4;
    let data = pixels.data_mut();

    for py in sy0..sy1 {
        let dy = (py as f32) - center_y;
        let row_off = (py as usize) * stride;
        let in_inner_y = py >= inner_y0 && py < inner_y1;
        let mut px = sx0;
        while px < sx1 {
            if in_inner_y && px == inner_x0.max(sx0) && px < inner_x1 {
                px = inner_x1.min(sx1);
                continue;
            }
            let dx = (px as f32) - center_x;
            let radius = match (dx > 0.0, dy > 0.0) {
                (true, true) => radii[2],
                (true, false) => radii[1],
                (false, true) => radii[3],
                (false, false) => radii[0],
            };
            let qx = (dx.abs() - half_w + radius).max(0.0);
            let qy = (dy.abs() - half_h + radius).max(0.0);
            let dist = ((qx * qx + qy * qy).sqrt() - radius).max(0.0);
            let t = ((dist + blur) * inv_2blur).clamp(0.0, 1.0);
            let shadow_alpha = 1.0 - t * t * (3.0 - 2.0 * t);
            let eff_a = base_a * shadow_alpha;
            let sa = (eff_a * 255.0 + 0.5) as u32;
            if sa > 0 {
                let sb = (base_b * eff_a + 0.5) as u32;
                let sg = (base_g * eff_a + 0.5) as u32;
                let sr = (base_r * eff_a + 0.5) as u32;
                let inv = 255 - sa;
                let off = row_off + (px as usize) * 4;
                data[off] = (sb + (u32::from(data[off]) * inv + 127) / 255).min(255) as u8;
                data[off + 1] =
                    (sg + (u32::from(data[off + 1]) * inv + 127) / 255).min(255) as u8;
                data[off + 2] =
                    (sr + (u32::from(data[off + 2]) * inv + 127) / 255).min(255) as u8;
                data[off + 3] =
                    (sa + (u32::from(data[off + 3]) * inv + 127) / 255).min(255) as u8;
            }
            px += 1;
        }
    }
}
