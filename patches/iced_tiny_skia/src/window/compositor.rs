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
    layer_stack: VecDeque<Vec<Layer>>,
    background_color: Color,
    max_age: u8,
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
            layer_stack: VecDeque::new(),
            background_color: Color::BLACK,
            max_age: 0,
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
        surface.layer_stack.clear();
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

    // If the currently displayed front buffer already holds an identical frame,
    // skip buffer_mut(), drawing, and wl_surface.commit() entirely.
    if surface.background_color == background_color
        && let Some(front_layers) = surface.layer_stack.front()
    {
        let front_damage = damage::diff(
            front_layers,
            renderer.layers(),
            Layer::content_bounds,
            Layer::damage,
        );
        if front_damage.is_empty() {
            return Ok(());
        }
    }

    let mut buffer = surface
        .window
        .buffer_mut()
        .map_err(|_| compositor::SurfaceError::Lost)?;

    let last_layers = {
        let age = buffer.age();

        surface.max_age = surface.max_age.max(age);
        surface.layer_stack.truncate(surface.max_age as usize);

        if age > 0 {
            surface.layer_stack.get(age as usize - 1)
        } else {
            None
        }
    };

    let damage = last_layers
        .and_then(|last_layers| {
            (surface.background_color == background_color).then(|| {
                damage::diff(
                    last_layers,
                    renderer.layers(),
                    Layer::content_bounds,
                    Layer::damage,
                )
            })
        })
        .unwrap_or_else(|| vec![Rectangle::with_size(viewport.logical_size())]);

    let mut present_damage: Vec<softbuffer::Rect> = Vec::new();
    if damage.is_empty() {
        if let Some(last_layers) = last_layers {
            surface.layer_stack.push_front(last_layers.clone());
        }
    } else {
        surface.layer_stack.push_front(renderer.layers().to_vec());
        surface.background_color = background_color;

        let logical_bounds = Rectangle::with_size(viewport.logical_size());
        let damage = collapse_subsumed_damage(
            damage::group(damage, logical_bounds),
            logical_bounds,
        );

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
            &damage,
            background_color,
        );

        present_damage.reserve(damage.len());
        for rect in &damage {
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
    }

    on_pre_present();
    if present_damage.is_empty() {
        buffer.present().map_err(|_| compositor::SurfaceError::Lost)
    } else {
        buffer
            .present_with_damage(&present_damage)
            .map_err(|_| compositor::SurfaceError::Lost)
    }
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
