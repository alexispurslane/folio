use crate::core::{Color, Rectangle, Size};
use crate::graphics::compositor::{self, Information};
use crate::graphics::damage;
use crate::graphics::error::{self, Error};
use crate::graphics::{self, Shell, Viewport};
use crate::{Layer, Renderer, Settings};

use std::collections::VecDeque;
use std::num::NonZeroU32;

pub struct Compositor {
    context: softbuffer::Context<Box<dyn compositor::Display>>,
    settings: Settings,
}

pub struct Surface {
    window: softbuffer::Surface<
        Box<dyn compositor::Display>,
        Box<dyn compositor::Window>,
    >,
    clip_mask: tiny_skia::Mask,
    history: FrameHistory,
}

struct FrameHistory {
    layer_stack: VecDeque<(Vec<Layer>, Color)>,
    max_age: u8,
}

#[derive(Debug, PartialEq)]
struct FramePlan {
    redraw_damage: Vec<Rectangle>,
    surface_damage: Vec<Rectangle>,
}

impl FrameHistory {
    fn new() -> Self {
        Self {
            layer_stack: VecDeque::new(),
            max_age: 3,
        }
    }

    fn clear(&mut self) {
        self.layer_stack.clear();
    }

    fn plan_frame(
        &mut self,
        age: u8,
        current_layers: &[Layer],
        background_color: Color,
        logical_size: Size,
    ) -> FramePlan {
        self.max_age = self.max_age.max(age);
        self.layer_stack.truncate(self.max_age as usize);

        let logical_bounds = Rectangle::with_size(logical_size);
        let back_frame = if age > 0 {
            self.layer_stack.get(age as usize - 1)
        } else {
            None
        };

        let redraw_damage = diff_frame(
            back_frame,
            current_layers,
            background_color,
            logical_bounds,
        );
        // Wayland `wl_surface.damage_buffer` is relative to the previously committed front buffer
        // (`layer_stack.front()`), not the recycled back buffer (`age` frames ago).
        let surface_damage = if age == 0 {
            vec![logical_bounds]
        } else if age == 1 {
            redraw_damage.clone()
        } else {
            diff_frame(
                self.layer_stack.front(),
                current_layers,
                background_color,
                logical_bounds,
            )
        };

        if redraw_damage.is_empty() {
            if let Some(frame) = back_frame.cloned() {
                self.layer_stack.push_front(frame);
            }
        } else {
            self.layer_stack
                .push_front((current_layers.to_vec(), background_color));
        }

        FramePlan {
            redraw_damage,
            surface_damage,
        }
    }
}

fn diff_frame(
    previous: Option<&(Vec<Layer>, Color)>,
    current_layers: &[Layer],
    background_color: Color,
    logical_bounds: Rectangle,
) -> Vec<Rectangle> {
    let raw = previous
        .and_then(|(last_layers, last_bg)| {
            (*last_bg == background_color).then(|| {
                damage::diff(
                    last_layers,
                    current_layers,
                    Layer::content_bounds,
                    Layer::damage,
                )
            })
        })
        .unwrap_or_else(|| vec![logical_bounds]);

    if raw.is_empty() {
        Vec::new()
    } else {
        collapse_subsumed_damage(damage::group(raw, logical_bounds), logical_bounds)
    }
}

impl crate::graphics::Compositor for Compositor {
    type Renderer = Renderer;
    type Surface = Surface;

    async fn with_backend(
        settings: graphics::Settings,
        display: impl compositor::Display,
        _compatible_window: impl compositor::Window,
        _shell: Shell,
        backend: Option<&str>,
    ) -> Result<Self, Error> {
        match backend {
            None | Some("tiny-skia") | Some("tiny_skia") => {
                Ok(new(settings.into(), display))
            }
            Some(backend) => Err(Error::GraphicsAdapterNotFound {
                backend: "tiny-skia",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: backend.to_owned(),
                },
            }),
        }
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(
            self.settings.default_font,
            self.settings.default_text_size,
        )
    }

    fn create_surface<W: compositor::Window + Clone>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let window = softbuffer::Surface::new(
            &self.context,
            Box::new(window.clone()) as _,
        )
        .expect("Create softbuffer surface for window");

        let mut surface = Surface {
            window,
            clip_mask: tiny_skia::Mask::new(1, 1).expect("Create clip mask"),
            history: FrameHistory::new(),
        };

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(
        &mut self,
        surface: &mut Self::Surface,
        width: u32,
        height: u32,
    ) {
        surface
            .window
            .resize(
                NonZeroU32::new(width).expect("Non-zero width"),
                NonZeroU32::new(height).expect("Non-zero height"),
            )
            .expect("Resize surface");

        surface.clip_mask =
            tiny_skia::Mask::new(width, height).expect("Create clip mask");
        surface.history.clear();
    }

    fn information(&self) -> Information {
        Information {
            adapter: String::from("CPU"),
            backend: String::from("tiny-skia"),
        }
    }

    fn present(
        &mut self,
        renderer: &mut Self::Renderer,
        surface: &mut Self::Surface,
        viewport: &Viewport,
        background_color: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), compositor::SurfaceError> {
        present(
            renderer,
            surface,
            viewport,
            background_color,
            on_pre_present,
        )
    }

    fn screenshot(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        screenshot(renderer, viewport, background_color)
    }
}

pub fn new(
    settings: Settings,
    display: impl compositor::Display,
) -> Compositor {
    #[allow(unsafe_code)]
    let context = softbuffer::Context::new(Box::new(display) as _)
        .expect("Create softbuffer context");

    Compositor { context, settings }
}

pub fn present(
    renderer: &mut Renderer,
    surface: &mut Surface,
    viewport: &Viewport,
    background_color: Color,
    on_pre_present: impl FnOnce(),
) -> Result<(), compositor::SurfaceError> {
    let physical_size = viewport.physical_size();
    let scale_factor = viewport.scale_factor();
    renderer.set_scale_factor(scale_factor);

    let mut buffer = surface
        .window
        .buffer_mut()
        .map_err(|_| compositor::SurfaceError::Lost)?;

    let age = buffer.age();
    let plan = surface.history.plan_frame(
        age,
        renderer.layers(),
        background_color,
        viewport.logical_size(),
    );

    if !plan.redraw_damage.is_empty() {
        let mut pixels = tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut buffer),
            physical_size.width,
            physical_size.height,
        )
        .expect("Create pixel map");

        renderer.draw(
            &mut pixels,
            &mut surface.clip_mask,
            viewport,
            &plan.redraw_damage,
            background_color,
        );
    }

    let present_damage =
        logical_to_present_damage(&plan.surface_damage, scale_factor, physical_size);

    on_pre_present();
    if present_damage.is_empty() {
        buffer.present().map_err(|_| compositor::SurfaceError::Lost)
    } else {
        buffer
            .present_with_damage(&present_damage)
            .map_err(|_| compositor::SurfaceError::Lost)
    }
}

fn logical_to_present_damage(
    damage: &[Rectangle],
    scale_factor: f32,
    physical_size: Size<u32>,
) -> Vec<softbuffer::Rect> {
    let mut present_damage = Vec::with_capacity(damage.len());
    for rect in damage {
        let phys = *rect * scale_factor;
        let x0 = (phys.x.floor().max(0.0) as u32).min(physical_size.width);
        let y0 = (phys.y.floor().max(0.0) as u32).min(physical_size.height);
        let x1 = ((phys.x + phys.width).ceil().max(0.0) as u32).min(physical_size.width);
        let y1 = ((phys.y + phys.height).ceil().max(0.0) as u32).min(physical_size.height);
        if let (Some(w), Some(h)) = (
            NonZeroU32::new(x1.saturating_sub(x0)),
            NonZeroU32::new(y1.saturating_sub(y0)),
        ) {
            present_damage.push(softbuffer::Rect {
                x: x0,
                y: y0,
                width: w,
                height: h,
            });
        }
    }
    present_damage
}

/// Coalesces damage rectangles so `renderer.draw` never double-paints overlapping regions or
/// fragmented strips: drops subsumed rects and merges any pair that overlaps or whose union adds
/// at most `MERGE_WASTE_PX` pixels of extra area (fixing `damage::group`'s radial-order misses).
pub(crate) fn collapse_subsumed_damage(
    rects: Vec<Rectangle>,
    viewport_bounds: Rectangle,
) -> Vec<Rectangle> {
    const MERGE_WASTE_PX: f32 = 20_000.0;
    if rects.len() <= 1 {
        return rects;
    }
    if rects.iter().any(|r| viewport_bounds.is_within(r)) {
        return vec![viewport_bounds];
    }
    let mut out: Vec<Rectangle> = Vec::with_capacity(rects.len());
    for (i, r) in rects.iter().enumerate() {
        let subsumed = rects.iter().enumerate().any(|(j, other)| {
            if i == j {
                return false;
            }
            if r == other {
                return j < i;
            }
            r.is_within(other)
        });
        if !subsumed {
            out.push(*r);
        }
    }
    let mut merged = true;
    while merged && out.len() > 1 {
        merged = false;
        'outer: for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                let a = out[i];
                let b = out[j];
                let u = a.union(&b);
                let waste = u.area() - a.area() - b.area();
                if a.intersects(&b) || waste <= MERGE_WASTE_PX {
                    out[i] = u;
                    let _ = out.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    if out.iter().any(|r| viewport_bounds.is_within(r)) {
        return vec![viewport_bounds];
    }
    out
}

pub fn screenshot(
    renderer: &mut Renderer,
    viewport: &Viewport,
    background_color: Color,
) -> Vec<u8> {
    let size = viewport.physical_size();

    let mut offscreen_buffer: Vec<u32> =
        vec![0; size.width as usize * size.height as usize];

    let mut clip_mask = tiny_skia::Mask::new(size.width, size.height)
        .expect("Create clip mask");

    renderer.draw(
        &mut tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut offscreen_buffer),
            size.width,
            size.height,
        )
        .expect("Create offscreen pixel map"),
        &mut clip_mask,
        viewport,
        &[Rectangle::with_size(Size::new(
            size.width as f32,
            size.height as f32,
        ))],
        background_color,
    );

    offscreen_buffer.iter().fold(
        Vec::with_capacity(offscreen_buffer.len() * 4),
        |mut acc, pixel| {
            const A_MASK: u32 = 0xFF_00_00_00;
            const R_MASK: u32 = 0x00_FF_00_00;
            const G_MASK: u32 = 0x00_00_FF_00;
            const B_MASK: u32 = 0x00_00_00_FF;

            let a = ((A_MASK & pixel) >> 24) as u8;
            let r = ((R_MASK & pixel) >> 16) as u8;
            let g = ((G_MASK & pixel) >> 8) as u8;
            let b = (B_MASK & pixel) as u8;

            acc.extend([r, g, b, a]);
            acc
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{
        FrameHistory, FramePlan, collapse_subsumed_damage, logical_to_present_damage,
    };
    use crate::Layer;
    use crate::core::renderer::Quad;
    use crate::core::{Background, Color, Point, Rectangle, Size, Transformation};

    fn layer_with_quad(rect: Rectangle, color: Color) -> Layer {
        let mut layer = Layer {
            bounds: Rectangle::with_size(Size::new(800.0, 600.0)),
            quads: Vec::new(),
            primitives: Vec::new(),
            blits: Vec::new(),
            images: Vec::new(),
            text: Vec::new(),
        };
        layer.draw_quad(
            Quad {
                bounds: rect,
                ..Quad::default()
            },
            Background::Color(color),
            Transformation::IDENTITY,
        );
        layer
    }

    #[test]
    fn age_zero_forces_full_damage_even_when_layers_match() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let full = Rectangle::with_size(viewport);
        let layers = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 10.0), Size::new(50.0, 50.0)),
            Color::WHITE,
        )];

        let first = history.plan_frame(0, &layers, Color::BLACK, viewport);
        assert_eq!(
            first,
            FramePlan {
                redraw_damage: vec![full],
                surface_damage: vec![full],
            }
        );

        // Surface buffer was lost or recreated (age == 0): must force a full redraw
        // even though the layers and background color are identical to the previous frame.
        let lost = history.plan_frame(0, &layers, Color::BLACK, viewport);
        assert_eq!(
            lost,
            FramePlan {
                redraw_damage: vec![full],
                surface_damage: vec![full],
            }
        );
    }

    #[test]
    fn positive_age_with_identical_layers_reuses_buffer_and_still_presents() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let layers = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 10.0), Size::new(50.0, 50.0)),
            Color::WHITE,
        )];

        let _ = history.plan_frame(0, &layers, Color::BLACK, viewport);

        // On non-composited X11 Expose, age == 1 with identical layers must skip
        // rasterization AND still present the intact buffer.
        let plan = history.plan_frame(1, &layers, Color::BLACK, viewport);
        assert_eq!(
            plan,
            FramePlan {
                redraw_damage: Vec::new(),
                surface_damage: Vec::new(),
            }
        );
    }

    #[test]
    fn positive_age_with_background_color_change_forces_full_damage() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let full = Rectangle::with_size(viewport);
        let layers = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 10.0), Size::new(50.0, 50.0)),
            Color::WHITE,
        )];

        let _ = history.plan_frame(0, &layers, Color::BLACK, viewport);
        let plan = history.plan_frame(1, &layers, Color::WHITE, viewport);
        assert_eq!(
            plan,
            FramePlan {
                redraw_damage: vec![full],
                surface_damage: vec![full],
            }
        );
    }

    #[test]
    fn double_buffered_background_change_repaints_stale_back_buffer() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let full = Rectangle::with_size(viewport);
        let layers = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 10.0), Size::new(50.0, 50.0)),
            Color::WHITE,
        )];

        // Frame 1 (buffer A): BLACK background.
        let _ = history.plan_frame(0, &layers, Color::BLACK, viewport);
        // Frame 2 (buffer B): WHITE background.
        let _ = history.plan_frame(0, &layers, Color::WHITE, viewport);
        // Frame 3 (buffer A returns with age == 2): still holds BLACK, so must redraw WHITE;
        // surface_damage vs front buffer (Frame 2, already WHITE) is empty.
        let plan = history.plan_frame(2, &layers, Color::WHITE, viewport);
        assert_eq!(plan.redraw_damage, vec![full]);
        assert!(plan.surface_damage.is_empty());
    }

    #[test]
    fn double_buffered_narrowing_reports_front_buffer_surface_damage() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        // Frame 1 (buffer B): heading strip extends to x = 400.
        let frame1 = vec![layer_with_quad(
            Rectangle::new(Point::new(100.0, 40.0), Size::new(300.0, 32.0)),
            Color::WHITE,
        )];
        // Frame 2 (buffer A, currently displayed front buffer): typing widens heading to x = 480.
        let frame2 = vec![layer_with_quad(
            Rectangle::new(Point::new(100.0, 40.0), Size::new(380.0, 32.0)),
            Color::WHITE,
        )];
        // Frame 3 (buffer B recycled at age == 2): word wraps so heading narrows to x = 320.
        let frame3 = vec![layer_with_quad(
            Rectangle::new(Point::new(100.0, 40.0), Size::new(220.0, 32.0)),
            Color::WHITE,
        )];

        let _ = history.plan_frame(0, &frame1, Color::BLACK, viewport);
        let _ = history.plan_frame(0, &frame2, Color::BLACK, viewport);
        let plan = history.plan_frame(2, &frame3, Color::BLACK, viewport);

        // Back buffer (frame1) only needs [99..401] repainted, because [401..481] is already clean
        // in buffer B.
        assert_eq!(plan.redraw_damage.len(), 1);
        assert!(
            plan.redraw_damage[0].x + plan.redraw_damage[0].width <= 402.0,
            "redraw_damage only reflects back buffer B: {:?}",
            plan.redraw_damage
        );
        // Front buffer (frame2) had pixels out to x = 480, so Wayland surface_damage MUST cover
        // through >= 480 to erase the stale tail on screen.
        assert_eq!(plan.surface_damage.len(), 1);
        assert!(
            plan.surface_damage[0].x + plan.surface_damage[0].width >= 480.0,
            "surface_damage must cover front buffer A's wider tail out to x=480, got {:?}",
            plan.surface_damage
        );
    }

    #[test]
    fn double_buffered_alternating_frame_skips_redraw_but_reports_surface_damage() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let caret_on = vec![layer_with_quad(
            Rectangle::new(Point::new(200.0, 80.0), Size::new(2.0, 20.0)),
            Color::BLACK,
        )];
        let caret_off = vec![Layer {
            bounds: Rectangle::with_size(viewport),
            ..Layer::default()
        }];

        let _ = history.plan_frame(0, &caret_on, Color::WHITE, viewport);
        let _ = history.plan_frame(0, &caret_off, Color::WHITE, viewport);
        // Buffer A returns with caret already ON (age == 2): skip redraw, damage caret rect on surface.
        let plan = history.plan_frame(2, &caret_on, Color::WHITE, viewport);
        assert!(plan.redraw_damage.is_empty());
        assert_eq!(plan.surface_damage.len(), 1);
        assert!(plan.surface_damage[0].x <= 200.0 && plan.surface_damage[0].x + plan.surface_damage[0].width >= 202.0);
    }

    #[test]
    fn positive_age_with_changed_quad_returns_partial_damage_and_physical_rects() {
        let mut history = FrameHistory::new();
        let viewport = Size::new(800.0, 600.0);
        let layers_a = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 20.0), Size::new(40.0, 30.0)),
            Color::WHITE,
        )];
        let layers_b = vec![layer_with_quad(
            Rectangle::new(Point::new(10.0, 20.0), Size::new(40.0, 30.0)),
            Color::from_rgb(0.2, 0.4, 0.8),
        )];

        let _ = history.plan_frame(0, &layers_a, Color::BLACK, viewport);
        let plan = history.plan_frame(1, &layers_b, Color::BLACK, viewport);

        assert_eq!(plan.redraw_damage.len(), 1);
        assert_eq!(
            plan.redraw_damage[0],
            Rectangle::new(Point::new(9.0, 19.0), Size::new(42.0, 32.0))
        );
        assert_eq!(plan.surface_damage, plan.redraw_damage);

        let present = logical_to_present_damage(&plan.surface_damage, 2.0, Size::new(1600, 1200));
        assert_eq!(present.len(), 1);
        assert_eq!(present[0].x, 18);
        assert_eq!(present[0].y, 38);
        assert_eq!(present[0].width.get(), 84);
        assert_eq!(present[0].height.get(), 64);
    }

    #[test]
    fn collapse_subsumed_damage_drops_nested_merges_overlapping_and_keeps_distant() {
        let bounds = Rectangle::with_size(Size::new(1000.0, 1000.0));
        let outer = Rectangle::new(Point::new(10.0, 10.0), Size::new(100.0, 100.0));
        let inner = Rectangle::new(Point::new(20.0, 20.0), Size::new(30.0, 30.0));
        let overlapping = Rectangle::new(Point::new(90.0, 10.0), Size::new(50.0, 100.0));
        let distant = Rectangle::new(Point::new(700.0, 700.0), Size::new(50.0, 50.0));

        let result = collapse_subsumed_damage(vec![outer, inner, overlapping, distant], bounds);
        assert_eq!(result.len(), 2);
        let merged = outer.union(&overlapping);
        assert!(result.contains(&merged));
        assert!(result.contains(&distant));
    }
}
