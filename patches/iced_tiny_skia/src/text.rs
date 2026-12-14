use crate::core::alignment;
use crate::core::text::{Alignment, Shaping};
use crate::core::{Color, Font, Pixels, Point, Rectangle, Transformation};
use crate::graphics::text::cache::{self, Cache};
use crate::graphics::text::editor;
use crate::graphics::text::font_system;
use crate::graphics::text::paragraph;

use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map;
use std::fmt;

pub struct Pipeline {
    glyph_cache: GlyphCache,
    swash: cosmic_text::SwashCache,
    cache: RefCell<Cache>,
}

impl fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipeline")
            .field("glyph_cache", &self.glyph_cache)
            .finish_non_exhaustive()
    }
}

impl Pipeline {
    pub fn new() -> Self {
        Pipeline {
            glyph_cache: GlyphCache::new(),
            swash: cosmic_text::SwashCache::new(),
            cache: RefCell::new(Cache::new()),
        }
    }

    // TODO: Shared engine
    #[allow(dead_code)]
    pub fn load_font(&mut self, bytes: Cow<'static, [u8]>) {
        font_system()
            .write()
            .expect("Write font system")
            .load_font(bytes);

        self.cache = RefCell::new(Cache::new());
    }

    pub fn draw_paragraph(
        &mut self,
        paragraph: &paragraph::Weak,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let Some(paragraph) = paragraph.upgrade() else {
            return;
        };

        draw_clipped(
            None,
            &mut self.glyph_cache,
            &mut self.swash,
            paragraph.buffer(),
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_editor(
        &mut self,
        editor: &editor::Weak,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let Some(editor) = editor.upgrade() else {
            return;
        };

        draw_clipped(
            None,
            &mut self.glyph_cache,
            &mut self.swash,
            editor.buffer(),
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_cached(
        &mut self,
        content: &str,
        bounds: Rectangle,
        color: Color,
        size: Pixels,
        line_height: Pixels,
        font: Font,
        align_x: Alignment,
        align_y: alignment::Vertical,
        shaping: Shaping,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        let line_height = f32::from(line_height);

        let mut font_system = font_system().write().expect("Write font system");
        let font_system = font_system.raw();

        let key = cache::Key {
            bounds: bounds.size(),
            content,
            font,
            size: size.into(),
            line_height,
            shaping,
            align_x,
        };

        let (_, entry) = self.cache.get_mut().allocate(font_system, key);

        let width = entry.min_bounds.width;
        let height = entry.min_bounds.height;

        let x = match align_x {
            Alignment::Default | Alignment::Left | Alignment::Justified => {
                bounds.x
            }
            Alignment::Center => bounds.x - width / 2.0,
            Alignment::Right => bounds.x - width,
        };

        let y = match align_y {
            alignment::Vertical::Top => bounds.y,
            alignment::Vertical::Center => bounds.y - height / 2.0,
            alignment::Vertical::Bottom => bounds.y - height,
        };

        draw_clipped(
            Some(font_system),
            &mut self.glyph_cache,
            &mut self.swash,
            &entry.buffer,
            Point::new(x, y),
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn draw_raw(
        &mut self,
        buffer: &cosmic_text::Buffer,
        position: Point,
        color: Color,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_bounds: Rectangle,
        transformation: Transformation,
    ) {
        draw_clipped(
            None,
            &mut self.glyph_cache,
            &mut self.swash,
            buffer,
            position,
            color,
            pixels,
            clip_bounds,
            transformation,
        );
    }

    pub fn trim_cache(&mut self) {
        self.cache.get_mut().trim();
        self.glyph_cache.trim();
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_clipped(
    mut held_fs: Option<&mut cosmic_text::FontSystem>,
    glyph_cache: &mut GlyphCache,
    swash: &mut cosmic_text::SwashCache,
    buffer: &cosmic_text::Buffer,
    position: Point,
    color: Color,
    pixels: &mut tiny_skia::PixmapMut<'_>,
    clip_bounds: Rectangle,
    transformation: Transformation,
) {
    let position = position * transformation;
    let scale = transformation.scale_factor();
    let dst_w = pixels.width() as i32;
    let dst_h = pixels.height() as i32;
    let cx0 = (clip_bounds.x.floor().max(0.0) as i32).min(dst_w);
    let cy0 = (clip_bounds.y.floor().max(0.0) as i32).min(dst_h);
    let cx1 = ((clip_bounds.x + clip_bounds.width).ceil().max(0.0) as i32).min(dst_w);
    let cy1 = ((clip_bounds.y + clip_bounds.height).ceil().max(0.0) as i32).min(dst_h);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }

    let dst_stride = dst_w as usize;
    let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
    let mut lazy_guard = None;

    for run in buffer.layout_runs() {
        let line_top = (position.y + run.line_top * scale).floor() as i32;
        let line_h = (run.line_height * scale).ceil() as i32;
        // Skip scrolled-offscreen lines before touching the glyph cache or swash rasterizer.
        if is_line_culled(line_top, line_h, scale, cy0, cy1) {
            continue;
        }
        let line_y_i = (run.line_y * scale).round() as i32;

        for glyph in run.glyphs {
            let physical_glyph = glyph.physical((position.x, position.y), scale);
            let gx_approx = physical_glyph.x;
            let gw_approx = (glyph.w * scale).ceil() as i32;
            if is_glyph_culled(gx_approx, gw_approx, line_h, scale, cx0, cx1) {
                continue;
            }

            let glyph_color = glyph.color_opt.map(from_color).unwrap_or(color);
            let [r, g, b, _] = glyph_color.into_rgba8();
            let key = (physical_glyph.cache_key, [r, g, b]);

            let entry = if let Some(cached) = glyph_cache.get_cached(&key) {
                Some(cached)
            } else {
                let fs: &mut cosmic_text::FontSystem = if let Some(fs) = held_fs.as_deref_mut() {
                    fs
                } else {
                    lazy_guard
                        .get_or_insert_with(|| font_system().write().expect("Write font system"))
                        .raw()
                };
                glyph_cache.insert_from_swash(key, fs, swash)
            };

            let Some((src_u32, placement)) = entry else {
                continue;
            };

            let gx = physical_glyph.x + placement.left;
            let gy = physical_glyph.y - placement.top + line_y_i;
            let gw = placement.width as i32;
            let gh = placement.height as i32;
            let dx0 = gx.max(cx0);
            let dy0 = gy.max(cy0);
            let dx1 = gx.saturating_add(gw).min(cx1);
            let dy1 = gy.saturating_add(gh).min(cy1);
            if dx0 >= dx1 || dy0 >= dy1 {
                continue;
            }

            let opacity = color.a
                * glyph
                    .color_opt
                    .map(|c| c.a() as f32 / 255.0)
                    .unwrap_or(1.0);
            let op_u8 = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
            if op_u8 == 0 {
                continue;
            }

            let sx0 = (dx0 - gx) as usize;
            let sy0 = (dy0 - gy) as usize;
            let copy_w = (dx1 - dx0) as usize;
            let copy_h = (dy1 - dy0) as usize;
            let dx0_u = dx0 as usize;
            let dy0_u = dy0 as usize;
            let src_stride = placement.width as usize;

            if op_u8 >= 255 {
                for row in 0..copy_h {
                    let s_off = (sy0 + row) * src_stride + sx0;
                    let d_off = (dy0_u + row) * dst_stride + dx0_u;
                    let src_row = &src_u32[s_off..s_off + copy_w];
                    let dst_row = &mut dst_u32[d_off..d_off + copy_w];
                    for (d, &s_px) in dst_row.iter_mut().zip(src_row.iter()) {
                        let sa = s_px >> 24;
                        if sa == 0 {
                            continue;
                        }
                        if sa == 255 {
                            *d = s_px;
                            continue;
                        }
                        let inv = 255 - sa;
                        let dst_v = *d;
                        let drb = dst_v & 0x00FF_00FF;
                        let dag = (dst_v >> 8) & 0x00FF_00FF;
                        let mut rb = drb * inv + 0x0080_0080;
                        rb = (rb + ((rb >> 8) & 0x00FF_00FF)) >> 8;
                        let mut ag = dag * inv + 0x0080_0080;
                        ag = (ag + ((ag >> 8) & 0x00FF_00FF)) >> 8;
                        let srb = s_px & 0x00FF_00FF;
                        let sag = (s_px >> 8) & 0x00FF_00FF;
                        *d = ((srb + rb) & 0x00FF_00FF) | (((sag + ag) & 0x00FF_00FF) << 8);
                    }
                }
            } else {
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
        }
    }
}

fn from_color(color: cosmic_text::Color) -> Color {
    let [r, g, b, a] = color.as_rgba();

    Color::from_rgba8(r, g, b, a as f32 / 255.0)
}

#[derive(Debug, Clone, Default)]
struct GlyphCache {
    entries: FxHashMap<
        (cosmic_text::CacheKey, [u8; 3]),
        (Vec<u32>, cosmic_text::Placement, u32),
    >,
    frame_tick: u32,
    trim_count: usize,
}

impl GlyphCache {
    const TRIM_INTERVAL: usize = 300;
    const CAPACITY_LIMIT: usize = 16 * 1024;
    const EVICT_TARGET: usize = Self::CAPACITY_LIMIT * 3 / 4;

    fn new() -> Self {
        GlyphCache::default()
    }

    #[inline]
    fn get_cached(
        &mut self,
        key: &(cosmic_text::CacheKey, [u8; 3]),
    ) -> Option<(&[u32], cosmic_text::Placement)> {
        let tick = self.frame_tick;
        let entry = self.entries.get_mut(key)?;
        entry.2 = tick;
        Some((entry.0.as_slice(), entry.1))
    }

    fn insert_from_swash(
        &mut self,
        key: (cosmic_text::CacheKey, [u8; 3]),
        font_system: &mut cosmic_text::FontSystem,
        swash: &mut cosmic_text::SwashCache,
    ) -> Option<(&[u32], cosmic_text::Placement)> {
        let (cache_key, [r, g, b]) = key;
        let tick = self.frame_tick;
        if let hash_map::Entry::Vacant(entry) = self.entries.entry(key) {
            // TODO: Outline support
            let image = swash.get_image_uncached(font_system, cache_key)?;

            let glyph_size = image.placement.width as usize
                * image.placement.height as usize;

            if glyph_size == 0 {
                return None;
            }

            let mut buffer = vec![0u32; glyph_size];

            match image.content {
                cosmic_text::SwashContent::Mask => {
                    for (dst, &alpha) in buffer.iter_mut().zip(image.data.iter()) {
                        if alpha != 0 {
                            *dst = bytemuck::cast(
                                tiny_skia::ColorU8::from_rgba(b, g, r, alpha)
                                    .premultiply(),
                            );
                        }
                    }
                }
                cosmic_text::SwashContent::Color => {
                    for (dst, chunk) in buffer.iter_mut().zip(image.data.chunks_exact(4)) {
                        if chunk[3] != 0 {
                            *dst = bytemuck::cast(
                                tiny_skia::ColorU8::from_rgba(
                                    chunk[2], chunk[1], chunk[0], chunk[3],
                                )
                                .premultiply(),
                            );
                        }
                    }
                }
                cosmic_text::SwashContent::SubpixelMask => {
                    // TODO
                }
            }

            let _ = entry.insert((buffer, image.placement, tick));
        }

        self.entries
            .get(&key)
            .map(|(buffer, placement, _)| (buffer.as_slice(), *placement))
    }

    pub fn trim(&mut self) {
        self.frame_tick = self.frame_tick.wrapping_add(1);
        if self.trim_count > Self::TRIM_INTERVAL
            || self.entries.len() >= Self::CAPACITY_LIMIT
        {
            let now = self.frame_tick;
            let ttl = Self::TRIM_INTERVAL as u32;
            self.entries
                .retain(|_, (_, _, last_used)| now.wrapping_sub(*last_used) <= ttl);

            if self.entries.len() >= Self::CAPACITY_LIMIT {
                let remove_count = self.entries.len().saturating_sub(Self::EVICT_TARGET);
                let mut entries_by_age: Vec<((cosmic_text::CacheKey, [u8; 3]), u32)> = self
                    .entries
                    .iter()
                    .map(|(&key, &(_, _, last_used))| (key, now.wrapping_sub(last_used)))
                    .collect();
                if remove_count > 0 && remove_count < entries_by_age.len() {
                    let _ = entries_by_age
                        .select_nth_unstable_by(remove_count, |a, b| b.1.cmp(&a.1));
                }
                for (key, _) in entries_by_age.into_iter().take(remove_count) {
                    let _ = self.entries.remove(&key);
                }
            }

            self.entries.shrink_to(Self::CAPACITY_LIMIT);
            self.trim_count = 0;
        } else {
            self.trim_count += 1;
        }
    }
}

#[inline]
fn is_line_culled(line_top: i32, line_h: i32, scale: f32, cy0: i32, cy1: i32) -> bool {
    let v_margin = line_h.max((16.0 * scale.max(1.0)).ceil() as i32);
    line_top.saturating_add(line_h).saturating_add(v_margin) < cy0
        || line_top.saturating_sub(v_margin) > cy1
}

#[inline]
fn is_glyph_culled(
    gx_approx: i32,
    gw_approx: i32,
    line_h: i32,
    scale: f32,
    cx0: i32,
    cx1: i32,
) -> bool {
    let h_margin = gw_approx.max(line_h).max((32.0 * scale.max(1.0)).ceil() as i32);
    gx_approx.saturating_add(gw_approx).saturating_add(h_margin) < cx0
        || gx_approx.saturating_sub(h_margin) > cx1
}

#[cfg(test)]
mod tests {
    use super::{GlyphCache, is_glyph_culled, is_line_culled};

    fn synthetic_key(id: u32) -> (cosmic_text::CacheKey, [u8; 3]) {
        let mut cache_key = cosmic_text::CacheKey {
            font_id: cosmic_text::fontdb::ID::dummy(),
            glyph_id: (id & 0xFFFF) as u16,
            font_size_bits: (16.0_f32).to_bits(),
            x_bin: cosmic_text::SubpixelBin::Zero,
            y_bin: cosmic_text::SubpixelBin::Zero,
            font_weight: cosmic_text::Weight::NORMAL,
            flags: cosmic_text::CacheKeyFlags::empty(),
        };
        if id > 0xFFFF {
            cache_key.font_size_bits = ((16 + (id >> 16)) as f32).to_bits();
        }
        (cache_key, [0, 0, 0])
    }

    #[test]
    fn glyph_cache_trim_evicts_oldest_hot_entries_above_capacity_limit() {
        let mut cache = GlyphCache::new();
        let placement = cosmic_text::Placement {
            left: 0,
            top: 0,
            width: 1,
            height: 1,
        };
        let total = GlyphCache::CAPACITY_LIMIT + 1024;
        for i in 0..total {
            // Advance tick gradually so all entries stay hot (< TRIM_INTERVAL = 300 frames).
            let tick = (i / 200) as u32;
            cache.frame_tick = tick;
            let _ = cache.entries.insert(synthetic_key(i as u32), (vec![0u32], placement, tick));
        }
        let newest_tick = cache.frame_tick;
        assert!(newest_tick < GlyphCache::TRIM_INTERVAL as u32);
        assert_eq!(cache.entries.len(), total);

        cache.trim();

        let target = GlyphCache::CAPACITY_LIMIT * 3 / 4;
        assert!(
            cache.entries.len() <= target,
            "expected hot cache to evict down to <= {target}, got {}",
            cache.entries.len()
        );
        // Oldest entries (tick 0) must be evicted; newest entries must survive.
        assert!(!cache.entries.contains_key(&synthetic_key(0)));
        assert!(cache.entries.contains_key(&synthetic_key((total - 1) as u32)));
    }

    #[test]
    fn line_culling_scales_margin_for_hidpi_and_large_headings() {
        // At 3x scale with a 96px heading line sitting 40px above the clip edge,
        // descenders can overhang into [cy0, cy1] and must not be culled prematurely.
        assert!(
            !is_line_culled(100, 96, 3.0, 236, 500),
            "large heading descender overhang at 3x scale was culled"
        );
        // Far offscreen lines must still be culled.
        assert!(is_line_culled(-500, 48, 2.0, 0, 800));
    }

    #[test]
    fn glyph_culling_scales_margin_for_hidpi_and_wide_italics() {
        // At 3x scale with a 72px line height, a wide italic glyph starting 60px
        // right of cx1 (or ending 60px left of cx0) can overhang into the clip rect.
        assert!(
            !is_glyph_culled(260, 40, 72, 3.0, 0, 200),
            "wide italic negative bearing at 3x scale was culled"
        );
        assert!(
            !is_glyph_culled(100, 40, 72, 3.0, 200, 400),
            "wide italic right overhang at 3x scale was culled"
        );
        // Far offscreen glyphs must still be culled.
        assert!(is_glyph_culled(2000, 24, 48, 2.0, 0, 800));
    }
}
