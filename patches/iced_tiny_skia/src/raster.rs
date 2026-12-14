use crate::core::image as raster;
use crate::core::{Rectangle, Size};
use crate::graphics;

use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::hash_map;

const RASTER_CACHE_TTL_FRAMES: u64 = 256;
const RASTER_CACHE_MAX_ENTRIES: usize = 64;
const RASTER_CACHE_MAX_SCALED_VARIANTS: usize = 4;
const RASTER_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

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
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || !bounds.width.is_finite()
            || !bounds.height.is_finite()
        {
            return;
        }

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

        let existing_idx = entry.scaled.iter().position(|s| {
            s.width == target_w && s.height == target_h && s.quality == quality
        });

        let variant_idx = if let Some(idx) = existing_idx {
            entry.scaled[idx].last_used_tick = tick;
            idx
        } else {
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
            let scaled_pixels: Vec<u32> = dst
                .data()
                .chunks_exact(4)
                .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                .collect();

            if entry.scaled.len() >= RASTER_CACHE_MAX_SCALED_VARIANTS
                && let Some((oldest_idx, _)) = entry
                    .scaled
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, v)| tick.wrapping_sub(v.last_used_tick))
            {
                let _ = entry.scaled.swap_remove(oldest_idx);
            }

            entry.scaled.push(ScaledVariant {
                width: target_w,
                height: target_h,
                quality,
                pixels: scaled_pixels,
                last_used_tick: tick,
            });
            entry.scaled.len() - 1
        };

        let scaled = &entry.scaled[variant_idx];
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
                scaled: Vec::new(),
            }));
        }
        if self.entries.get(&id).is_some_and(Option::is_none) {
            return Err(raster::Error::Empty);
        }
        Ok(())
    }

    fn total_bytes(&self) -> usize {
        self.entries
            .values()
            .filter_map(Option::as_ref)
            .map(Entry::byte_size)
            .sum()
    }

    fn trim(&mut self) {
        self.frame_tick = self.frame_tick.wrapping_add(1);
        let now = self.frame_tick;
        self.entries.retain(|_, maybe| {
            let Some(entry) = maybe.as_mut() else {
                return false;
            };
            if now.wrapping_sub(entry.last_used_tick) > RASTER_CACHE_TTL_FRAMES {
                return false;
            }
            entry.scaled.retain(|variant| {
                now.wrapping_sub(variant.last_used_tick) <= RASTER_CACHE_TTL_FRAMES
            });
            true
        });

        let mut total_bytes = self.total_bytes();
        if self.entries.len() > RASTER_CACHE_MAX_ENTRIES
            || total_bytes > RASTER_CACHE_MAX_BYTES
        {
            let mut entries_by_age: Vec<(raster::Id, u64, usize)> = self
                .entries
                .iter()
                .filter_map(|(&id, e)| {
                    e.as_ref().map(|v| {
                        (id, now.wrapping_sub(v.last_used_tick), v.byte_size())
                    })
                })
                .collect();
            // Oldest (largest age) first.
            entries_by_age.sort_unstable_by(|a, b| b.1.cmp(&a.1));
            for (id, _, bytes) in entries_by_age {
                if self.entries.len() <= RASTER_CACHE_MAX_ENTRIES
                    && total_bytes <= RASTER_CACHE_MAX_BYTES
                {
                    break;
                }
                if self.entries.remove(&id).is_some() {
                    total_bytes = total_bytes.saturating_sub(bytes);
                }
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
    last_used_tick: u64,
}

#[derive(Debug)]
struct Entry {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    is_opaque: bool,
    last_used_tick: u64,
    scaled: Vec<ScaledVariant>,
}

impl Entry {
    fn byte_size(&self) -> usize {
        let base_bytes = self.pixels.len() * std::mem::size_of::<u32>();
        let scaled_bytes: usize = self
            .scaled
            .iter()
            .map(|v| v.pixels.len() * std::mem::size_of::<u32>())
            .sum();
        base_bytes + scaled_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cache, Pipeline, RASTER_CACHE_MAX_BYTES, RASTER_CACHE_MAX_ENTRIES,
        RASTER_CACHE_MAX_SCALED_VARIANTS,
    };
    use crate::core::image as raster;
    use crate::core::{Point, Rectangle, Size};

    impl Cache {
        fn scaled_variant_count(&self, id: raster::Id) -> usize {
            self.entries
                .get(&id)
                .and_then(Option::as_ref)
                .map_or(0, |e| e.scaled.len())
        }
    }

    fn solid_rgba_handle(width: u32, height: u32, rgba: [u8; 4]) -> raster::Handle {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width as usize * height as usize) {
            pixels.extend_from_slice(&rgba);
        }
        raster::Handle::from_rgba(width, height, pixels)
    }

    #[test]
    fn split_pane_caches_multiple_scaled_sizes_without_thrashing() {
        let mut cache = Cache::default();
        let handle = solid_rgba_handle(16, 16, [255, 0, 0, 255]);

        let ptr_a1 = {
            let (pix, _) = cache
                .allocate_scaled(&handle, 32, 32, tiny_skia::FilterQuality::Bilinear)
                .expect("scale size A");
            pix.data().as_ptr()
        };
        let ptr_b1 = {
            let (pix, _) = cache
                .allocate_scaled(&handle, 48, 48, tiny_skia::FilterQuality::Bilinear)
                .expect("scale size B");
            pix.data().as_ptr()
        };

        assert_eq!(
            cache.scaled_variant_count(handle.id()),
            2,
            "both split-pane scaled variants should stay cached"
        );

        let ptr_a2 = {
            let (pix, _) = cache
                .allocate_scaled(&handle, 32, 32, tiny_skia::FilterQuality::Bilinear)
                .expect("reuse size A");
            pix.data().as_ptr()
        };
        let ptr_b2 = {
            let (pix, _) = cache
                .allocate_scaled(&handle, 48, 48, tiny_skia::FilterQuality::Bilinear)
                .expect("reuse size B");
            pix.data().as_ptr()
        };

        assert_eq!(ptr_a1, ptr_a2, "size A variant should be reused without rebuilding");
        assert_eq!(ptr_b1, ptr_b2, "size B variant should be reused without rebuilding");

        // Adding more sizes beyond RASTER_CACHE_MAX_SCALED_VARIANTS evicts the oldest variant.
        cache.frame_tick = 10;
        let _ = cache
            .allocate_scaled(&handle, 64, 64, tiny_skia::FilterQuality::Bilinear)
            .expect("scale size C");
        cache.frame_tick = 11;
        let _ = cache
            .allocate_scaled(&handle, 80, 80, tiny_skia::FilterQuality::Bilinear)
            .expect("scale size D");
        cache.frame_tick = 12;
        let _ = cache
            .allocate_scaled(&handle, 96, 96, tiny_skia::FilterQuality::Bilinear)
            .expect("scale size E");
        assert_eq!(
            cache.scaled_variant_count(handle.id()),
            RASTER_CACHE_MAX_SCALED_VARIANTS
        );
    }

    #[test]
    fn video_frames_are_evicted_under_byte_budget() {
        let mut cache = Cache::default();
        // 20 unique 1024x1024 RGBA frames = 80 MiB total, well under RASTER_CACHE_MAX_ENTRIES (64),
        // but above the 64 MiB byte budget.
        let frame_count = 20_u8;
        assert!((frame_count as usize) < RASTER_CACHE_MAX_ENTRIES);
        let mut handles = Vec::new();

        for i in 0..frame_count {
            let handle = solid_rgba_handle(1024, 1024, [i, 100, 150, 255]);
            let _ = cache.allocate(&handle).expect("allocate frame");
            handles.push(handle);
            cache.trim();
        }

        let total_bytes = cache.total_bytes();
        assert!(
            total_bytes <= RASTER_CACHE_MAX_BYTES,
            "cached video frames ({total_bytes} bytes) exceeded {RASTER_CACHE_MAX_BYTES}-byte budget"
        );
        // Oldest frame must have been evicted while the newest frame stays cached.
        assert!(!cache.entries.contains_key(&handles[0].id()));
        assert!(cache.entries.contains_key(&handles[handles.len() - 1].id()));
    }

    #[test]
    fn tiny_one_by_one_image_scales_without_alignment_panic() {
        let mut cache = Cache::default();
        let handle = solid_rgba_handle(1, 1, [40, 80, 120, 255]);

        let (scaled, is_opaque) = cache
            .allocate_scaled(&handle, 3, 3, tiny_skia::FilterQuality::Bilinear)
            .expect("scale 1x1 to 3x3");
        assert!(is_opaque);
        assert_eq!(scaled.width(), 3);
        assert_eq!(scaled.height(), 3);

        let (same, _) = cache
            .allocate_scaled(&handle, 1, 1, tiny_skia::FilterQuality::Nearest)
            .expect("reuse 1x1 base");
        assert_eq!(same.width(), 1);
        assert_eq!(same.height(), 1);
    }

    #[test]
    fn zero_width_or_height_draw_returns_early_without_stray_pixel() {
        let mut pipeline = Pipeline::new();
        let handle = solid_rgba_handle(4, 4, [255, 0, 0, 255]);
        let mut pixmap = tiny_skia::Pixmap::new(16, 16).expect("create pixmap");
        let clip = Rectangle::new(Point::ORIGIN, Size::new(16.0, 16.0));

        pipeline.draw(
            &handle,
            raster::FilterMethod::Linear,
            Rectangle::new(Point::new(2.0, 2.0), Size::new(0.0, 8.0)),
            1.0,
            &mut pixmap.as_mut(),
            tiny_skia::Transform::identity(),
            clip,
            None,
        );
        pipeline.draw(
            &handle,
            raster::FilterMethod::Linear,
            Rectangle::new(Point::new(2.0, 2.0), Size::new(8.0, 0.0)),
            1.0,
            &mut pixmap.as_mut(),
            tiny_skia::Transform::identity(),
            clip,
            None,
        );

        assert!(
            pixmap.data().iter().all(|&b| b == 0),
            "zero-size image draw painted stray pixels"
        );
    }
}
