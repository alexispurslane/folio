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

        let scale = transformation.scale_factor();
        let phys_radii = [
            fill_border_radius[0] * scale,
            fill_border_radius[1] * scale,
            fill_border_radius[2] * scale,
            fill_border_radius[3] * scale,
        ];

        match background {
            Background::Color(color) => {
                if color.a > 0.0 {
                    fill_solid_clipped_quad(
                        pixels,
                        physical_bounds,
                        clip_bounds,
                        phys_radii,
                        *color,
                    );
                }
            }
            Background::Gradient(Gradient::Linear(linear)) => {
                let path = rounded_rectangle(quad.bounds, fill_border_radius);
                let clip_mask_ref = (!physical_bounds.is_within(&clip_bounds))
                    .then(|| clip_mask.prepare(clip_bounds));
                let (start, end) = linear.angle.to_distance(&quad.bounds);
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

                pixels.fill_path(
                    &path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::LinearGradient::new(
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
                        .expect("Create linear gradient"),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    tiny_skia::FillRule::EvenOdd,
                    transform,
                    clip_mask_ref,
                );
            }
        }

        if border_width > 0.0 && quad.border.color.a > 0.0 {
            stroke_solid_clipped_border(
                pixels,
                physical_bounds,
                clip_bounds,
                phys_radii,
                border_width * scale,
                quad.border.color,
            );
        }
    }

    pub fn draw_text(
        &mut self,
        text: &Text,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut ClipMaskState<'_>,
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

                self.text_pipeline.draw_paragraph(
                    paragraph,
                    *position,
                    *color,
                    pixels,
                    clip_bounds,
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

                self.text_pipeline.draw_editor(
                    editor,
                    *position,
                    *color,
                    pixels,
                    clip_bounds,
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

                let Some(clip_bounds) = clip_bounds.intersection(&physical_bounds) else {
                    return;
                };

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
                    clip_bounds,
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

                self.text_pipeline.draw_raw(
                    &buffer,
                    raw.position,
                    raw.color,
                    pixels,
                    clip_bounds,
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
        let dst_w = pixels.width() as usize;
        let dst_h = pixels.height() as usize;
        let src_w = blit.width as usize;
        let src_h = blit.height as usize;
        if src_w == 0 || src_h == 0 || blit.pixels.len() < src_w * src_h {
            return;
        }

        let scale = transformation.scale_factor();
        let translation = transformation.translation();
        let pane_ox = (blit.pane_bounds.x * scale + translation.x).round() as i32;
        let pane_oy = (blit.pane_bounds.y * scale + translation.y).round() as i32;
        let (origin_x, origin_y, phys_w, phys_h) = if (blit.source_scale - scale).abs() < 1e-4 {
            (
                pane_ox.saturating_add(blit.offset_x_px),
                pane_oy.saturating_add(blit.offset_y_px),
                src_w,
                src_h,
            )
        } else {
            let ratio = scale / blit.source_scale.max(0.5);
            let ox = pane_ox.saturating_add(((blit.offset_x_px as f32) * ratio).round() as i32);
            let oy = pane_oy.saturating_add(((blit.offset_y_px as f32) * ratio).round() as i32);
            let pw = ((src_w as f32) * ratio).round().max(1.0) as usize;
            let ph = ((src_h as f32) * ratio).round().max(1.0) as usize;
            (ox, oy, pw, ph)
        };

        let bc = blit.clip_bounds * transformation;
        let bc_x0 = bc.x.round() as i32;
        let bc_y0 = bc.y.round() as i32;
        let bc_x1 = (bc.x + bc.width).round() as i32;
        let bc_y1 = (bc.y + bc.height).round() as i32;

        let dmg_x0 = clip_bounds.x.floor().max(0.0) as i32;
        let dmg_y0 = clip_bounds.y.floor().max(0.0) as i32;
        let dmg_x1 = (clip_bounds.x + clip_bounds.width).ceil().max(0.0) as i32;
        let dmg_y1 = (clip_bounds.y + clip_bounds.height).ceil().max(0.0) as i32;

        let dx0 = origin_x.max(bc_x0).max(dmg_x0).clamp(0, dst_w as i32);
        let dy0 = origin_y.max(bc_y0).max(dmg_y0).clamp(0, dst_h as i32);
        let dx1 = origin_x
            .saturating_add(phys_w as i32)
            .min(bc_x1)
            .min(dmg_x1)
            .clamp(0, dst_w as i32);
        let dy1 = origin_y
            .saturating_add(phys_h as i32)
            .min(bc_y1)
            .min(dmg_y1)
            .clamp(0, dst_h as i32);
        if dx0 >= dx1 || dy0 >= dy1 {
            return;
        }

        let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
        if phys_w == src_w && phys_h == src_h {
            let sx0 = (dx0 - origin_x) as usize;
            let sy0 = (dy0 - origin_y) as usize;
            let copy_w = ((dx1 - dx0) as usize).min(src_w.saturating_sub(sx0));
            let copy_h = ((dy1 - dy0) as usize).min(src_h.saturating_sub(sy0));
            let dx0_u = dx0 as usize;
            let dy0_u = dy0 as usize;
            if blit.is_opaque {
                for row in 0..copy_h {
                    let s_off = (sy0 + row) * src_w + sx0;
                    let d_off = (dy0_u + row) * dst_w + dx0_u;
                    dst_u32[d_off..d_off + copy_w]
                        .copy_from_slice(&blit.pixels[s_off..s_off + copy_w]);
                }
            } else {
                for row in 0..copy_h {
                    let s_off = (sy0 + row) * src_w + sx0;
                    let d_off = (dy0_u + row) * dst_w + dx0_u;
                    for col in 0..copy_w {
                        let [sb, sg, sr, sa] = blit.pixels[s_off + col].to_le_bytes();
                        blend_premul_pixel(
                            &mut dst_u32[d_off + col],
                            u32::from(sb),
                            u32::from(sg),
                            u32::from(sr),
                            u32::from(sa),
                        );
                    }
                }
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
                    let src_px = blit.pixels[s_row + sx];
                    if blit.is_opaque {
                        dst_u32[d_row + dx as usize] = src_px;
                    } else {
                        let [sb, sg, sr, sa] = src_px.to_le_bytes();
                        blend_premul_pixel(
                            &mut dst_u32[d_row + dx as usize],
                            u32::from(sb),
                            u32::from(sg),
                            u32::from(sr),
                            u32::from(sa),
                        );
                    }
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

                let radians = f32::from(image.rotation);
                let is_rotated = radians.abs() > 1e-6;
                let clip_mask = (is_rotated && !physical_bounds.is_within(&_clip_bounds))
                    .then(|| _clip_mask.prepare(_clip_bounds));

                let center = physical_bounds.center();
                let transform = if is_rotated {
                    into_transform(_transformation).post_rotate_at(
                        radians.to_degrees(),
                        center.x,
                        center.y,
                    )
                } else {
                    into_transform(_transformation)
                };

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    *bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    _clip_bounds,
                    clip_mask,
                );
            }
            #[cfg(feature = "svg")]
            Image::Vector { svg, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let radians = f32::from(svg.rotation);
                let is_rotated = radians.abs() > 1e-6;
                let clip_mask = (is_rotated && !physical_bounds.is_within(&_clip_bounds))
                    .then(|| _clip_mask.prepare(_clip_bounds));

                let center = physical_bounds.center();
                let transform = if is_rotated {
                    into_transform(_transformation).post_rotate_at(
                        radians.to_degrees(),
                        center.x,
                        center.y,
                    )
                } else {
                    into_transform(_transformation)
                };

                self.vector_pipeline.draw(
                    &svg.handle,
                    svg.color,
                    *bounds,
                    svg.opacity,
                    _pixels,
                    transform,
                    _clip_bounds,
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

#[allow(dead_code)]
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
    let dst_stride = dst_w as usize;
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());

    // Straight horizontal interior X span where `qx == 0` for all top/bottom radii.
    let top_flat_x0 = (center_x - half_w + radii[0]).ceil() as i32;
    let top_flat_x1 = (center_x + half_w - radii[1]).floor() as i32;
    let bot_flat_x0 = (center_x - half_w + radii[3]).ceil() as i32;
    let bot_flat_x1 = (center_x + half_w - radii[2]).floor() as i32;
    let left_flat_y0 = (center_y - half_h + radii[0]).ceil() as i32;
    let left_flat_y1 = (center_y + half_h - radii[3]).floor() as i32;
    let right_flat_y0 = (center_y - half_h + radii[1]).ceil() as i32;
    let right_flat_y1 = (center_y + half_h - radii[2]).floor() as i32;

    let shadow_alpha_from_dist = |dist: f32| -> u32 {
        let t = ((dist + blur) * inv_2blur).clamp(0.0, 1.0);
        let shadow_alpha = 1.0 - t * t * (3.0 - 2.0 * t);
        let eff_a = base_a * shadow_alpha;
        (eff_a * 255.0 + 0.5) as u32
    };

    for py in sy0..sy1 {
        let dy = (py as f32) - center_y;
        let row_off = (py as usize) * dst_stride;
        let in_inner_y = py >= inner_y0 && py < inner_y1;
        let (flat_x0, flat_x1) = if dy > 0.0 {
            (bot_flat_x0, bot_flat_x1)
        } else {
            (top_flat_x0, top_flat_x1)
        };
        let in_left_flat_y = py >= left_flat_y0 && py < left_flat_y1;
        let in_right_flat_y = py >= right_flat_y0 && py < right_flat_y1;
        let mut px = sx0;
        while px < sx1 {
            if in_inner_y && px == inner_x0.max(sx0) && px < inner_x1 {
                px = inner_x1.min(sx1);
                continue;
            }
            // Fast path: horizontal straight top/bottom shadow band (`qx == 0` across span).
            if !in_inner_y && px >= flat_x0 && px < flat_x1 {
                let span_end = flat_x1.min(sx1);
                let dist = (dy.abs() - half_h).max(0.0);
                let sa = shadow_alpha_from_dist(dist);
                if sa > 0 {
                    let eff_a = (sa as f32) * (1.0 / 255.0);
                    let sb = ((base_b * eff_a + 0.5) as u32).min(sa);
                    let sg = ((base_g * eff_a + 0.5) as u32).min(sa);
                    let sr = ((base_r * eff_a + 0.5) as u32).min(sa);
                    let inv = 255 - sa;
                    let src_rb = (sr << 16) | sb;
                    let src_ag = (sa << 16) | sg;
                    blend_swar_const_slice(
                        &mut dst_u32[row_off + px as usize..row_off + span_end as usize],
                        src_rb,
                        src_ag,
                        inv,
                    );
                }
                px = span_end;
                continue;
            }

            let dx = (px as f32) - center_x;
            let dist = if dx < 0.0 && in_left_flat_y {
                (-dx - half_w).max(0.0)
            } else if dx > 0.0 && in_right_flat_y {
                (dx - half_w).max(0.0)
            } else {
                let radius = match (dx > 0.0, dy > 0.0) {
                    (true, true) => radii[2],
                    (true, false) => radii[1],
                    (false, true) => radii[3],
                    (false, false) => radii[0],
                };
                let qx = (dx.abs() - half_w + radius).max(0.0);
                let qy = (dy.abs() - half_h + radius).max(0.0);
                ((qx * qx + qy * qy).sqrt() - radius).max(0.0)
            };
            let sa = shadow_alpha_from_dist(dist);
            if sa > 0 {
                let eff_a = (sa as f32) * (1.0 / 255.0);
                let sb = ((base_b * eff_a + 0.5) as u32).min(sa);
                let sg = ((base_g * eff_a + 0.5) as u32).min(sa);
                let sr = ((base_r * eff_a + 0.5) as u32).min(sa);
                let inv = 255 - sa;
                let src_rb = (sr << 16) | sb;
                let src_ag = (sa << 16) | sg;
                let dst = &mut dst_u32[row_off + px as usize];
                *dst = blend_swar_u32(*dst, src_rb, src_ag, inv);
            }
            px += 1;
        }
    }
}

#[inline(always)]
fn blend_swar_u32(dst: u32, src_rb: u32, src_ag: u32, inv: u32) -> u32 {
    let drb = dst & 0x00FF_00FF;
    let dag = (dst >> 8) & 0x00FF_00FF;
    let mut rb = drb * inv + 0x0080_0080;
    rb = (rb + ((rb >> 8) & 0x00FF_00FF)) >> 8;
    let mut ag = dag * inv + 0x0080_0080;
    ag = (ag + ((ag >> 8) & 0x00FF_00FF)) >> 8;
    ((src_rb + rb) & 0x00FF_00FF) | (((src_ag + ag) & 0x00FF_00FF) << 8)
}

#[inline]
fn blend_swar_const_slice(slice: &mut [u32], src_rb: u32, src_ag: u32, inv: u32) {
    let mut chunks = slice.chunks_exact_mut(4);
    for chunk in &mut chunks {
        chunk[0] = blend_swar_u32(chunk[0], src_rb, src_ag, inv);
        chunk[1] = blend_swar_u32(chunk[1], src_rb, src_ag, inv);
        chunk[2] = blend_swar_u32(chunk[2], src_rb, src_ag, inv);
        chunk[3] = blend_swar_u32(chunk[3], src_rb, src_ag, inv);
    }
    for px in chunks.into_remainder() {
        *px = blend_swar_u32(*px, src_rb, src_ag, inv);
    }
}

/// Fast exact `/ 255` division for `u32` products in `0..=65025`.
#[inline(always)]
pub(crate) fn div255(v: u32) -> u32 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}

#[inline(always)]
fn color_to_premul_bgra(color: Color) -> ([u8; 4], u32) {
    let a = color.a.clamp(0.0, 1.0);
    let pa = (a * 255.0 + 0.5) as u8;
    let pb = ((color.b.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8).min(pa);
    let pg = ((color.g.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8).min(pa);
    let pr = ((color.r.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8).min(pa);
    let bytes = [pb, pg, pr, pa];
    (bytes, u32::from_le_bytes(bytes))
}

#[inline(always)]
fn blend_premul_pixel(dst: &mut u32, sb: u32, sg: u32, sr: u32, sa: u32) {
    if sa == 0 {
        return;
    }
    if sa >= 255 {
        *dst = u32::from_le_bytes([sb as u8, sg as u8, sr as u8, 255]);
        return;
    }
    let inv = 255 - sa;
    let [db, dg, dr, da] = dst.to_le_bytes();
    let ob = (sb + div255(u32::from(db) * inv)).min(255) as u8;
    let og = (sg + div255(u32::from(dg) * inv)).min(255) as u8;
    let or = (sr + div255(u32::from(dr) * inv)).min(255) as u8;
    let oa = (sa + div255(u32::from(da) * inv)).min(255) as u8;
    *dst = u32::from_le_bytes([ob, og, or, oa]);
}

#[inline(always)]
fn blend_cov_pixel(dst: &mut u32, color: Color, cov: f32) {
    let eff_a = color.a.clamp(0.0, 1.0) * cov;
    let sa = (eff_a * 255.0 + 0.5) as u32;
    if sa == 0 {
        return;
    }
    let sb = (color.b.clamp(0.0, 1.0) * eff_a * 255.0 + 0.5) as u32;
    let sg = (color.g.clamp(0.0, 1.0) * eff_a * 255.0 + 0.5) as u32;
    let sr = (color.r.clamp(0.0, 1.0) * eff_a * 255.0 + 0.5) as u32;
    blend_premul_pixel(dst, sb, sg, sr, sa);
}

/// Clears `rect` directly with `BlendMode::Source` into `pixels`, avoiding `tiny_skia::fill_path`.
pub(crate) fn clear_rect_solid(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    rect: Rectangle,
    color: Color,
) {
    let dst_w = pixels.width() as usize;
    let dst_h = pixels.height() as usize;
    let x0 = (rect.x.floor().max(0.0) as usize).min(dst_w);
    let y0 = (rect.y.floor().max(0.0) as usize).min(dst_h);
    let x1 = ((rect.x + rect.width).ceil().max(0.0) as usize).min(dst_w);
    let y1 = ((rect.y + rect.height).ceil().max(0.0) as usize).min(dst_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (_, packed) = color_to_premul_bgra(color);
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
    for y in y0..y1 {
        let row = y * dst_w;
        dst_u32[row + x0..row + x1].fill(packed);
    }
}

/// Fills an axis-aligned rectangle strictly clipped to `clip_bounds` with exact 1D edge coverage
/// computed strictly from `rect` (never `clip_bounds`) so fractional damage rects never feather
/// underlying opaque quads against the clear color.
fn fill_clipped_rect_aa(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    rect: Rectangle,
    clip_bounds: Rectangle,
    color: Color,
) {
    let dst_w = pixels.width() as usize;
    let dst_h = pixels.height() as usize;
    let cx0 = clip_bounds.x.floor().max(0.0).min(dst_w as f32);
    let cy0 = clip_bounds.y.floor().max(0.0).min(dst_h as f32);
    let cx1 = (clip_bounds.x + clip_bounds.width)
        .ceil()
        .max(0.0)
        .min(dst_w as f32);
    let cy1 = (clip_bounds.y + clip_bounds.height)
        .ceil()
        .max(0.0)
        .min(dst_h as f32);

    let rx0 = rect.x.max(0.0);
    let ry0 = rect.y.max(0.0);
    let rx1 = (rect.x + rect.width).min(dst_w as f32);
    let ry1 = (rect.y + rect.height).min(dst_h as f32);

    let x0 = (rx0.floor().max(cx0) as usize).min(dst_w);
    let y0 = (ry0.floor().max(cy0) as usize).min(dst_h);
    let x1 = (rx1.ceil().min(cx1) as usize).min(dst_w);
    let y1 = (ry1.ceil().min(cy1) as usize).min(dst_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let ([pb, pg, pr, pa], packed) = color_to_premul_bgra(color);
    let is_opaque = pa == 255;
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());

    // Interior fully-covered integer span `[fx0..fx1]` has `cov_x == 1.0`.
    let fx0 = (rx0.ceil() as usize).clamp(x0, x1);
    let fx1 = (rx1.floor() as usize).clamp(fx0, x1);

    // Precompute SWAR pairs for translucent fast loop (0x00RR00BB and 0x00AA00GG).
    let inv = 255u32 - u32::from(pa);
    let src_rb = (u32::from(pr) << 16) | u32::from(pb);
    let src_ag = (u32::from(pa) << 16) | u32::from(pg);

    for y in y0..y1 {
        let cov_y = ((y as f32 + 1.0).min(ry1) - (y as f32).max(ry0)).clamp(0.0, 1.0);
        if cov_y <= 0.0 {
            continue;
        }
        let row = y * dst_w;
        if cov_y >= 1.0 - 1e-5 {
            if x0 < fx0 {
                let cov_x = ((x0 as f32 + 1.0).min(rx1) - (x0 as f32).max(rx0)).clamp(0.0, 1.0);
                blend_cov_pixel(&mut dst_u32[row + x0], color, cov_x);
            }
            if fx0 < fx1 {
                if is_opaque {
                    dst_u32[row + fx0..row + fx1].fill(packed);
                } else {
                    blend_swar_const_slice(
                        &mut dst_u32[row + fx0..row + fx1],
                        src_rb,
                        src_ag,
                        inv,
                    );
                }
            }
            if fx1 < x1 {
                let cov_x = ((fx1 as f32 + 1.0).min(rx1) - (fx1 as f32).max(rx0)).clamp(0.0, 1.0);
                blend_cov_pixel(&mut dst_u32[row + fx1], color, cov_x);
            }
        } else {
            for x in x0..x1 {
                let cov_x = ((x as f32 + 1.0).min(rx1) - (x as f32).max(rx0)).clamp(0.0, 1.0);
                let cov = cov_x * cov_y;
                if cov > 0.0 {
                    blend_cov_pixel(&mut dst_u32[row + x], color, cov);
                }
            }
        }
    }
}

/// Evaluates analytical rounded-rectangle fill coverage at pixel center `(x + 0.5, y + 0.5)`.
#[inline(always)]
fn rounded_rect_cov(
    px: f32,
    py: f32,
    bounds: Rectangle,
    radii: [f32; 4],
) -> f32 {
    let half_w = bounds.width * 0.5;
    let half_h = bounds.height * 0.5;
    let dx = px - (bounds.x + half_w);
    let dy = py - (bounds.y + half_h);
    let r = match (dx > 0.0, dy > 0.0) {
        (true, true) => radii[2],
        (true, false) => radii[1],
        (false, true) => radii[3],
        (false, false) => radii[0],
    };
    let qx = dx.abs() - half_w + r;
    let qy = dy.abs() - half_h + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let dist = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - dist).clamp(0.0, 1.0)
}

/// Directly fills a solid-color quad (square or rounded) strictly clipped to `clip_bounds`,
/// using fast interior fills and evaluating rounded SDF AA only on the visible corner pixels.
fn fill_solid_clipped_quad(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    bounds: Rectangle,
    clip_bounds: Rectangle,
    radii: [f32; 4],
    color: Color,
) {
    let [r0, r1, r2, r3] = radii;
    if r0 <= 0.0 && r1 <= 0.0 && r2 <= 0.0 && r3 <= 0.0 {
        fill_clipped_rect_aa(pixels, bounds, clip_bounds, color);
        return;
    }

    let Some(vis) = bounds.intersection(&clip_bounds) else {
        return;
    };
    let top_band = r0.max(r1);
    let bot_band = r2.max(r3);
    let b_y1 = bounds.y + bounds.height;
    let b_x1 = bounds.x + bounds.width;
    let mid_y0 = (bounds.y + top_band).ceil().min(b_y1);
    let mid_y1 = (b_y1 - bot_band).floor().max(mid_y0);

    // 1. Flat middle band (no corners): pure clipped rectangle fill.
    if mid_y1 > mid_y0 {
        let mid_rect = Rectangle {
            x: bounds.x,
            y: mid_y0,
            width: bounds.width,
            height: mid_y1 - mid_y0,
        };
        fill_clipped_rect_aa(pixels, mid_rect, vis, color);
    }

    // 2. Top corner band: integer-disjoint center span + up to 2 corner SDF boxes.
    if mid_y0 > bounds.y && vis.y < mid_y0 {
        let top_h = mid_y0 - bounds.y;
        let cx0 = if r0 > 0.0 {
            (bounds.x + r0).ceil().min(b_x1)
        } else {
            bounds.x
        };
        let cx1 = if r1 > 0.0 {
            (b_x1 - r1).floor().max(cx0)
        } else {
            b_x1
        };
        if cx1 > cx0 {
            fill_clipped_rect_aa(
                pixels,
                Rectangle {
                    x: cx0,
                    y: bounds.y,
                    width: cx1 - cx0,
                    height: top_h,
                },
                vis,
                color,
            );
        }
        if cx0 > bounds.x {
            fill_rounded_corner_box(
                pixels,
                bounds,
                radii,
                Rectangle {
                    x: bounds.x,
                    y: bounds.y,
                    width: cx0 - bounds.x,
                    height: top_h,
                },
                vis,
                color,
            );
        }
        if b_x1 > cx1 {
            fill_rounded_corner_box(
                pixels,
                bounds,
                radii,
                Rectangle {
                    x: cx1,
                    y: bounds.y,
                    width: b_x1 - cx1,
                    height: top_h,
                },
                vis,
                color,
            );
        }
    }

    // 3. Bottom corner band: integer-disjoint center span + up to 2 corner SDF boxes.
    if b_y1 > mid_y1 && vis.y + vis.height > mid_y1 {
        let bot_h = b_y1 - mid_y1;
        let cx0 = if r3 > 0.0 {
            (bounds.x + r3).ceil().min(b_x1)
        } else {
            bounds.x
        };
        let cx1 = if r2 > 0.0 {
            (b_x1 - r2).floor().max(cx0)
        } else {
            b_x1
        };
        if cx1 > cx0 {
            fill_clipped_rect_aa(
                pixels,
                Rectangle {
                    x: cx0,
                    y: mid_y1,
                    width: cx1 - cx0,
                    height: bot_h,
                },
                vis,
                color,
            );
        }
        if cx0 > bounds.x {
            fill_rounded_corner_box(
                pixels,
                bounds,
                radii,
                Rectangle {
                    x: bounds.x,
                    y: mid_y1,
                    width: cx0 - bounds.x,
                    height: bot_h,
                },
                vis,
                color,
            );
        }
        if b_x1 > cx1 {
            fill_rounded_corner_box(
                pixels,
                bounds,
                radii,
                Rectangle {
                    x: cx1,
                    y: mid_y1,
                    width: b_x1 - cx1,
                    height: bot_h,
                },
                vis,
                color,
            );
        }
    }
}

fn fill_rounded_corner_box(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    quad_bounds: Rectangle,
    radii: [f32; 4],
    corner_box: Rectangle,
    clip_bounds: Rectangle,
    color: Color,
) {
    let Some(vis) = corner_box.intersection(&clip_bounds) else {
        return;
    };
    let dst_w = pixels.width() as usize;
    let dst_h = pixels.height() as usize;
    let x0 = (vis.x.floor().max(0.0) as usize).min(dst_w);
    let y0 = (vis.y.floor().max(0.0) as usize).min(dst_h);
    let x1 = ((vis.x + vis.width).ceil().max(0.0) as usize).min(dst_w);
    let y1 = ((vis.y + vis.height).ceil().max(0.0) as usize).min(dst_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let ([pb, pg, pr, pa], packed) = color_to_premul_bgra(color);
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = y * dst_w;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let cov = rounded_rect_cov(px, py, quad_bounds, radii);
            if cov <= 0.0 {
                continue;
            }
            if cov >= 1.0 - 1e-5 {
                if pa == 255 {
                    dst_u32[row + x] = packed;
                } else {
                    let inv = 255 - u32::from(pa);
                    let src_rb = (u32::from(pr) << 16) | u32::from(pb);
                    let src_ag = (u32::from(pa) << 16) | u32::from(pg);
                    dst_u32[row + x] = blend_swar_u32(dst_u32[row + x], src_rb, src_ag, inv);
                }
            } else {
                let c_u8 = (cov * 255.0 + 0.5) as u32;
                let sa = div255(u32::from(pa) * c_u8);
                if sa > 0 {
                    let sb = div255(u32::from(pb) * c_u8).min(sa);
                    let sg = div255(u32::from(pg) * c_u8).min(sa);
                    let sr = div255(u32::from(pr) * c_u8).min(sa);
                    let inv = 255 - sa;
                    let src_rb = (sr << 16) | sb;
                    let src_ag = (sa << 16) | sg;
                    dst_u32[row + x] = blend_swar_u32(dst_u32[row + x], src_rb, src_ag, inv);
                }
            }
        }
    }
}

/// Directly strokes a solid-color quad border strictly clipped to `clip_bounds`, skipping the
/// border completely in O(1) when `clip_bounds` lies inside the borderless interior.
fn stroke_solid_clipped_border(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    bounds: Rectangle,
    clip_bounds: Rectangle,
    radii: [f32; 4],
    bw: f32,
    color: Color,
) {
    let Some(vis) = bounds.intersection(&clip_bounds) else {
        return;
    };
    let max_r = radii.iter().copied().fold(0.0_f32, f32::max);
    // O(1) interior fast-reject: if the visible clip rect is strictly inside the borderless
    // inner box (and away from all corner arcs), zero border pixels touch `vis`.
    let inner_x0 = bounds.x + bw + 1.0;
    let inner_y0 = bounds.y + bw + 1.0;
    let inner_x1 = bounds.x + bounds.width - bw - 1.0;
    let inner_y1 = bounds.y + bounds.height - bw - 1.0;
    if vis.x >= inner_x0
        && vis.y >= inner_y0
        && vis.x + vis.width <= inner_x1
        && vis.y + vis.height <= inner_y1
    {
        if max_r <= bw {
            return;
        }
        // Check corner boxes `[r_i + 1.0]`.
        let c_tl = Rectangle::new(
            crate::core::Point::new(bounds.x, bounds.y),
            Size::new(radii[0] + 1.0, radii[0] + 1.0),
        );
        let c_tr = Rectangle::new(
            crate::core::Point::new(bounds.x + bounds.width - radii[1] - 1.0, bounds.y),
            Size::new(radii[1] + 1.0, radii[1] + 1.0),
        );
        let c_br = Rectangle::new(
            crate::core::Point::new(
                bounds.x + bounds.width - radii[2] - 1.0,
                bounds.y + bounds.height - radii[2] - 1.0,
            ),
            Size::new(radii[2] + 1.0, radii[2] + 1.0),
        );
        let c_bl = Rectangle::new(
            crate::core::Point::new(bounds.x, bounds.y + bounds.height - radii[3] - 1.0),
            Size::new(radii[3] + 1.0, radii[3] + 1.0),
        );
        if !vis.intersects(&c_tl)
            && !vis.intersects(&c_tr)
            && !vis.intersects(&c_br)
            && !vis.intersects(&c_bl)
        {
            return;
        }
    }

    let [r0, r1, r2, r3] = radii;
    if r0 <= 0.0 && r1 <= 0.0 && r2 <= 0.0 && r3 <= 0.0 {
        // Pure square border: 4 non-overlapping edge rectangles clipped to `vis`.
        let top_h = bw.min(bounds.height);
        fill_clipped_rect_aa(
            pixels,
            Rectangle {
                x: bounds.x,
                y: bounds.y,
                width: bounds.width,
                height: top_h,
            },
            vis,
            color,
        );
        let bot_y = (bounds.y + bounds.height - bw).max(bounds.y + top_h);
        let bot_h = (bounds.y + bounds.height - bot_y).max(0.0);
        if bot_h > 0.0 {
            fill_clipped_rect_aa(
                pixels,
                Rectangle {
                    x: bounds.x,
                    y: bot_y,
                    width: bounds.width,
                    height: bot_h,
                },
                vis,
                color,
            );
        }
        let side_y0 = bounds.y + top_h;
        let side_h = (bot_y - side_y0).max(0.0);
        if side_h > 0.0 {
            let left_w = bw.min(bounds.width);
            fill_clipped_rect_aa(
                pixels,
                Rectangle {
                    x: bounds.x,
                    y: side_y0,
                    width: left_w,
                    height: side_h,
                },
                vis,
                color,
            );
            let right_x = (bounds.x + bounds.width - bw).max(bounds.x + left_w);
            let right_w = (bounds.x + bounds.width - right_x).max(0.0);
            if right_w > 0.0 {
                fill_clipped_rect_aa(
                    pixels,
                    Rectangle {
                        x: right_x,
                        y: side_y0,
                        width: right_w,
                        height: side_h,
                    },
                    vis,
                    color,
                );
            }
        }
        return;
    }

    // Rounded border: straight segments + exact analytical annulus (`outer_cov - inner_cov`) on corners.
    let inner_bounds = Rectangle {
        x: bounds.x + bw,
        y: bounds.y + bw,
        width: (bounds.width - bw * 2.0).max(0.0),
        height: (bounds.height - bw * 2.0).max(0.0),
    };
    let inner_radii = [
        (r0 - bw).max(0.0),
        (r1 - bw).max(0.0),
        (r2 - bw).max(0.0),
        (r3 - bw).max(0.0),
    ];

    let b_x1 = bounds.x + bounds.width;
    let b_y1 = bounds.y + bounds.height;
    let c0_x = (bounds.x + r0.max(bw)).ceil().min(b_x1);
    let c0_y = (bounds.y + r0.max(bw)).ceil().min(b_y1);
    let c1_x = (b_x1 - r1.max(bw)).floor().max(c0_x);
    let c1_y = (bounds.y + r1.max(bw)).ceil().min(b_y1);
    let c3_x = (bounds.x + r3.max(bw)).ceil().min(b_x1);
    let c3_y = (b_y1 - r3.max(bw)).floor().max(c0_y);
    let c2_x = (b_x1 - r2.max(bw)).floor().max(c3_x);
    let c2_y = (b_y1 - r2.max(bw)).floor().max(c1_y);

    // Top straight edge (integer-disjoint from top corners)
    if c1_x > c0_x {
        fill_clipped_rect_aa(
            pixels,
            Rectangle {
                x: c0_x,
                y: bounds.y,
                width: c1_x - c0_x,
                height: bw,
            },
            vis,
            color,
        );
    }
    // Bottom straight edge (integer-disjoint from bottom corners)
    if c2_x > c3_x {
        fill_clipped_rect_aa(
            pixels,
            Rectangle {
                x: c3_x,
                y: b_y1 - bw,
                width: c2_x - c3_x,
                height: bw,
            },
            vis,
            color,
        );
    }
    // Left straight edge
    if c3_y > c0_y {
        fill_clipped_rect_aa(
            pixels,
            Rectangle {
                x: bounds.x,
                y: c0_y,
                width: bw,
                height: c3_y - c0_y,
            },
            vis,
            color,
        );
    }
    // Right straight edge
    if c2_y > c1_y {
        fill_clipped_rect_aa(
            pixels,
            Rectangle {
                x: b_x1 - bw,
                y: c1_y,
                width: bw,
                height: c2_y - c1_y,
            },
            vis,
            color,
        );
    }

    // 4 integer-disjoint corner annulus boxes
    let corners = [
        Rectangle {
            x: bounds.x,
            y: bounds.y,
            width: (c0_x - bounds.x).max(0.0),
            height: (c0_y - bounds.y).max(0.0),
        },
        Rectangle {
            x: c1_x,
            y: bounds.y,
            width: (b_x1 - c1_x).max(0.0),
            height: (c1_y - bounds.y).max(0.0),
        },
        Rectangle {
            x: c2_x,
            y: c2_y,
            width: (b_x1 - c2_x).max(0.0),
            height: (b_y1 - c2_y).max(0.0),
        },
        Rectangle {
            x: bounds.x,
            y: c3_y,
            width: (c3_x - bounds.x).max(0.0),
            height: (b_y1 - c3_y).max(0.0),
        },
    ];
    let dst_w = pixels.width() as usize;
    let dst_h = pixels.height() as usize;
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
    for corner in corners {
        let Some(cv) = corner.intersection(&vis) else {
            continue;
        };
        let x0 = (cv.x.floor().max(0.0) as usize).min(dst_w);
        let y0 = (cv.y.floor().max(0.0) as usize).min(dst_h);
        let x1 = ((cv.x + cv.width).ceil().max(0.0) as usize).min(dst_w);
        let y1 = ((cv.y + cv.height).ceil().max(0.0) as usize).min(dst_h);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let row = y * dst_w;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let outer = rounded_rect_cov(px, py, bounds, radii);
                let inner = if inner_bounds.width > 0.0 && inner_bounds.height > 0.0 {
                    rounded_rect_cov(px, py, inner_bounds, inner_radii)
                } else {
                    0.0
                };
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_cov_pixel(&mut dst_u32[row + x], color, cov);
                }
            }
        }
    }
}
