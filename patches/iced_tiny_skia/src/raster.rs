use crate::core::image as raster;
use crate::core::{Rectangle, Size};
use crate::graphics;

use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::hash_map;

const RASTER_CACHE_TTL_FRAMES: u64 = 256;
const RASTER_CACHE_MAX_ENTRIES: usize = 64;

#[derive(Debug)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(Cache::default()),
        }
    }

    pub fn load(
        &self,
        handle: &raster::Handle,
    ) -> Result<raster::Allocation, raster::Error> {
        let mut cache = self.cache.borrow_mut();
        let image = cache.allocate(handle)?;

        #[allow(unsafe_code)]
        Ok(unsafe {
            raster::allocate(handle, Size::new(image.width(), image.height()))
        })
    }

    pub fn dimensions(&self, handle: &raster::Handle) -> Option<Size<u32>> {
        let mut cache = self.cache.borrow_mut();
        let image = cache.allocate(handle).ok()?;

        Some(Size::new(image.width(), image.height()))
    }

    pub fn draw(
        &mut self,
        handle: &raster::Handle,
        filter_method: raster::FilterMethod,
        bounds: Rectangle,
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: tiny_skia::Transform,
        clip_bounds: Rectangle,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        let mut cache = self.cache.borrow_mut();

        // Fast path: for axis-aligned (non-rotated) scaled images, cache the resampled
        // physical-size pixmap once and blit only the visible intersection with `clip_bounds`
        // directly into `pixels` (zero `clip_mask` overhead when partially occluded by overlays).
        let is_axis_aligned = transform.kx == 0.0
            && transform.ky == 0.0
            && transform.sx > 0.0
            && transform.sy > 0.0;
        if is_axis_aligned {
            let phys_w = (bounds.width * transform.sx).round().max(1.0) as u32;
            let phys_h = (bounds.height * transform.sy).round().max(1.0) as u32;
            let phys_x = (bounds.x * transform.sx + transform.tx).round() as i32;
            let phys_y = (bounds.y * transform.sy + transform.ty).round() as i32;
            let quality = match filter_method {
                raster::FilterMethod::Linear => tiny_skia::FilterQuality::Bilinear,
                raster::FilterMethod::Nearest => tiny_skia::FilterQuality::Nearest,
            };
            if let Ok((image, is_opaque)) =
                cache.allocate_scaled(handle, phys_w, phys_h, quality)
            {
                let dst_w = pixels.width() as i32;
                let dst_h = pixels.height() as i32;
                let cx0 = (clip_bounds.x.floor().max(0.0) as i32).min(dst_w);
                let cy0 = (clip_bounds.y.floor().max(0.0) as i32).min(dst_h);
                let cx1 = ((clip_bounds.x + clip_bounds.width).ceil().max(0.0) as i32).min(dst_w);
                let cy1 = ((clip_bounds.y + clip_bounds.height).ceil().max(0.0) as i32).min(dst_h);
                let dx0 = phys_x.max(cx0);
                let dy0 = phys_y.max(cy0);
                let dx1 = phys_x.saturating_add(phys_w as i32).min(cx1);
                let dy1 = phys_y.saturating_add(phys_h as i32).min(cy1);
                if dx0 >= dx1 || dy0 >= dy1 {
                    return;
                }
                let src_u32: &[u32] = bytemuck::cast_slice(image.data());
                let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
                let src_stride = phys_w as usize;
                let dst_stride = dst_w as usize;
                let sx0 = (dx0 - phys_x) as usize;
                let sy0 = (dy0 - phys_y) as usize;
                let copy_w = (dx1 - dx0) as usize;
                let copy_h = (dy1 - dy0) as usize;
                let dx0_u = dx0 as usize;
                let dy0_u = dy0 as usize;

                if is_opaque && opacity >= 1.0 - 1e-6 {
                    for row in 0..copy_h {
                        let s_off = (sy0 + row) * src_stride + sx0;
                        let d_off = (dy0_u + row) * dst_stride + dx0_u;
                        dst_u32[d_off..d_off + copy_w]
                            .copy_from_slice(&src_u32[s_off..s_off + copy_w]);
                    }
                } else {
                    let op_u8 = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
                    for row in 0..copy_h {
                        let s_off = (sy0 + row) * src_stride + sx0;
                        let d_off = (dy0_u + row) * dst_stride + dx0_u;
                        let src_row = &src_u32[s_off..s_off + copy_w];
                        let dst_row = &mut dst_u32[d_off..d_off + copy_w];
                        for (d, &s_px) in dst_row.iter_mut().zip(src_row.iter()) {
                            let [sb, sg, sr, sa] = s_px.to_le_bytes();
                            let sa = crate::engine::div255(u32::from(sa) * op_u8);
                            if sa == 0 {
                                continue;
                            }
                            if sa >= 255 {
                                *d = s_px;
                                continue;
                            }
                            let sb = crate::engine::div255(u32::from(sb) * op_u8);
                            let sg = crate::engine::div255(u32::from(sg) * op_u8);
                            let sr = crate::engine::div255(u32::from(sr) * op_u8);
                            let inv = 255 - sa;
                            let [db, dg, dr, da] = d.to_le_bytes();
                            let ob = (sb + crate::engine::div255(u32::from(db) * inv)).min(255) as u8;
                            let og = (sg + crate::engine::div255(u32::from(dg) * inv)).min(255) as u8;
                            let or = (sr + crate::engine::div255(u32::from(dr) * inv)).min(255) as u8;
                            let oa = (sa + crate::engine::div255(u32::from(da) * inv)).min(255) as u8;
                            *d = u32::from_le_bytes([ob, og, or, oa]);
                        }
                    }
                }
                return;
            }
        }

        let Ok((image, is_opaque)) = cache.allocate_with_opacity(handle) else {
            return;
        };

        let width_scale = bounds.width / image.width() as f32;
        let height_scale = bounds.height / image.height() as f32;

        let transform = transform.pre_scale(width_scale, height_scale);

        let quality = match filter_method {
            raster::FilterMethod::Linear => tiny_skia::FilterQuality::Bilinear,
            raster::FilterMethod::Nearest => tiny_skia::FilterQuality::Nearest,
        };
        let blend_mode = if is_opaque && opacity >= 1.0 - 1e-6 {
            tiny_skia::BlendMode::Source
        } else {
            tiny_skia::BlendMode::SourceOver
        };

        pixels.draw_pixmap(
            (bounds.x / width_scale) as i32,
            (bounds.y / height_scale) as i32,
            image,
            &tiny_skia::PixmapPaint {
                quality,
                opacity,
                blend_mode,
            },
            transform,
            clip_mask,
        );
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

#[derive(Debug, Default)]
struct Cache {
    entries: FxHashMap<raster::Id, Option<Entry>>,
    frame_tick: u64,
}

impl Cache {
    pub fn allocate(
        &mut self,
        handle: &raster::Handle,
    ) -> Result<tiny_skia::PixmapRef<'_>, raster::Error> {
        self.allocate_with_opacity(handle).map(|(pixmap, _)| pixmap)
    }

    pub fn allocate_scaled(
        &mut self,
        handle: &raster::Handle,
        target_w: u32,
        target_h: u32,
        quality: tiny_skia::FilterQuality,
    ) -> Result<(tiny_skia::PixmapRef<'_>, bool), raster::Error> {
        self.ensure_loaded(handle)?;
        let id = handle.id();
        let tick = self.frame_tick;
        let entry = self
            .entries
            .get_mut(&id)
            .and_then(Option::as_mut)
            .expect("Image should be allocated");
        entry.last_used_tick = tick;

        if entry.width == target_w && entry.height == target_h {
            return Ok((
                tiny_skia::PixmapRef::from_bytes(
                    bytemuck::cast_slice(&entry.pixels),
                    entry.width,
                    entry.height,
                )
                .expect("Build pixmap from image bytes"),
                entry.is_opaque,
            ));
        }

        let needs_rebuild = entry
            .scaled
            .as_ref()
            .is_none_or(|s| s.width != target_w || s.height != target_h || s.quality != quality);
        if needs_rebuild {
            let Some(mut dst) = tiny_skia::Pixmap::new(target_w, target_h) else {
                return Err(raster::Error::Empty);
            };
            let src = tiny_skia::PixmapRef::from_bytes(
                bytemuck::cast_slice(&entry.pixels),
                entry.width,
                entry.height,
            )
            .expect("Build source pixmap");
            let sx = (target_w as f32) / (entry.width as f32);
            let sy = (target_h as f32) / (entry.height as f32);
            dst.draw_pixmap(
                0,
                0,
                src,
                &tiny_skia::PixmapPaint {
                    quality,
                    opacity: 1.0,
                    blend_mode: tiny_skia::BlendMode::Source,
                },
                tiny_skia::Transform::from_scale(sx, sy),
                None,
            );
            let scaled_pixels: Vec<u32> = bytemuck::cast_vec(dst.take());
            entry.scaled = Some(ScaledVariant {
                width: target_w,
                height: target_h,
                quality,
                pixels: scaled_pixels,
            });
        }

        let scaled = entry.scaled.as_ref().expect("scaled variant built");
        Ok((
            tiny_skia::PixmapRef::from_bytes(
                bytemuck::cast_slice(&scaled.pixels),
                scaled.width,
                scaled.height,
            )
            .expect("Build scaled pixmap"),
            entry.is_opaque,
        ))
    }

    pub fn allocate_with_opacity(
        &mut self,
        handle: &raster::Handle,
    ) -> Result<(tiny_skia::PixmapRef<'_>, bool), raster::Error> {
        self.ensure_loaded(handle)?;
        let id = handle.id();
        let tick = self.frame_tick;
        let entry = self
            .entries
            .get_mut(&id)
            .and_then(Option::as_mut)
            .expect("Image should be allocated");
        entry.last_used_tick = tick;

        Ok((
            tiny_skia::PixmapRef::from_bytes(
                bytemuck::cast_slice(&entry.pixels),
                entry.width,
                entry.height,
            )
            .expect("Build pixmap from image bytes"),
            entry.is_opaque,
        ))
    }

    fn ensure_loaded(&mut self, handle: &raster::Handle) -> Result<(), raster::Error> {
        let id = handle.id();
        if let hash_map::Entry::Vacant(entry) = self.entries.entry(id) {
            let image = match graphics::image::load(handle) {
                Ok(image) => image,
                Err(error) => {
                    let _ = entry.insert(None);
                    return Err(error);
                }
            };

            if image.width() == 0 || image.height() == 0 {
                return Err(raster::Error::Empty);
            }

            let mut buffer =
                vec![0u32; image.width() as usize * image.height() as usize];
            let mut is_opaque = true;

            for (i, pixel) in image.pixels().enumerate() {
                let [r, g, b, a] = pixel.0;
                if a != 255 {
                    is_opaque = false;
                }

                buffer[i] = bytemuck::cast(
                    tiny_skia::ColorU8::from_rgba(b, g, r, a).premultiply(),
                );
            }

            let _ = entry.insert(Some(Entry {
                width: image.width(),
                height: image.height(),
                pixels: buffer,
                is_opaque,
                last_used_tick: self.frame_tick,
                scaled: None,
            }));
        }
        if self.entries.get(&id).is_some_and(Option::is_none) {
            return Err(raster::Error::Empty);
        }
        Ok(())
    }

    fn trim(&mut self) {
        self.frame_tick = self.frame_tick.wrapping_add(1);
        let now = self.frame_tick;
        self.entries.retain(|_, maybe| {
            maybe.as_ref().is_some_and(|e| {
                now.wrapping_sub(e.last_used_tick) <= RASTER_CACHE_TTL_FRAMES
            })
        });
        if self.entries.len() > RASTER_CACHE_MAX_ENTRIES {
            let mut ages: Vec<(raster::Id, u64)> = self
                .entries
                .iter()
                .filter_map(|(&id, e)| e.as_ref().map(|v| (id, v.last_used_tick)))
                .collect();
            ages.sort_unstable_by_key(|&(_, tick)| tick);
            let remove_count = ages.len().saturating_sub(RASTER_CACHE_MAX_ENTRIES);
            for (id, _) in ages.into_iter().take(remove_count) {
                let _ = self.entries.remove(&id);
            }
        }
    }
}

#[derive(Debug)]
struct ScaledVariant {
    width: u32,
    height: u32,
    quality: tiny_skia::FilterQuality,
    pixels: Vec<u32>,
}

#[derive(Debug)]
struct Entry {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    is_opaque: bool,
    last_used_tick: u64,
    scaled: Option<ScaledVariant>,
}
