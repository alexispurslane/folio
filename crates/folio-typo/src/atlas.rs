//! Pure-Rust Skrifa + Zeno 1/4-pixel subpixel glyph atlas with stem darkening and
//! optional horizontal RGB LCD subpixel filtering for 1x displays.
//!
//! # Invariants (`GlyphAtlas::check_invariants`)
//!
//! - `pixels.len() == (width as usize) * (height as usize) * 4`.
//! - Every cached `AtlasGlyph`'s UV rect lies within `0..width` and `0..height`.

use etagere::{AtlasAllocator, size2};
use image::imageops::FilterType;
use skrifa::bitmap::{BitmapData, BitmapStrikes, Origin as BitmapOrigin};
use skrifa::instance::{LocationRef, NormalizedCoord, Size as SkrifaSize};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use zeno::{Command, Fill, Format, Mask, Origin, Style, Transform, Vector};

/// Padding pixels around each packed glyph to prevent bilinear texture bleed.
const ATLAS_PAD: i32 = 1;

/// Glyph rasterization mode for the GPU atlas.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum RasterMode {
    /// 8-bit grayscale coverage packed into RGB=coverage, A=255 (ideal for HiDPI 2x+ screens).
    #[default]
    Grayscale,
    /// Horizontal 3x RGB LCD subpixel coverage packed into R/G/B channels (sharp on 1x displays).
    LcdSubpixel,
}

/// Converts a `fontique::Blob` identifier into a non-zero `GlyphKey::font_id` so font blobs
/// never collide with vector icons (which reserve `font_id == 0`).
pub fn blob_font_id(blob: &fontique::Blob<u8>) -> u64 {
    blob.id().saturating_add(1)
}

/// Cache key uniquely identifying a rasterized glyph at a 1/4-pixel subpixel X offset
/// and variable-font axis location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    /// Unique non-zero font blob identifier (`0` is reserved for vector icons).
    pub font_id: u64,
    pub font_index: u32,
    pub glyph_id: u32,
    /// Font size quantized to quarter-pixels (`(size * 4.0).round() as u32`).
    pub size_quarter_px: u32,
    /// Horizontal fractional pixel phase `0..=3` (`0.00`, `0.25`, `0.50`, `0.75` px).
    pub subpixel_x_bin: u8,
    pub mode: RasterMode,
    /// Hash of normalized variable-font axis coordinates (`0` for static/default location).
    pub coords_hash: u64,
}

/// Font, glyph, size, and variable-axis parameters identifying a glyph to key.
#[derive(Debug, Clone, Copy)]
pub struct GlyphRequest<'a> {
    /// Non-zero stable font identifier (use [`blob_font_id`] for `fontique::Blob`).
    pub font_id: u64,
    pub font_data: &'a [u8],
    pub font_index: u32,
    pub glyph_id: u32,
    pub font_size: f32,
    pub normalized_coords: &'a [i16],
}

impl GlyphKey {
    /// Builds a `GlyphKey` for `req` at horizontal pixel position `x_px` and returns
    /// `(key, snapped_integer_x)`.
    pub fn from_position(req: GlyphRequest<'_>, x_px: f32, mode: RasterMode) -> (Self, f32) {
        debug_assert_ne!(
            req.font_id, 0,
            "GlyphRequest::font_id must be non-zero (0 is reserved for vector icons)"
        );
        let floor_x = x_px.floor();
        let frac = (x_px - floor_x).clamp(0.0, 0.9999);
        let bin = ((frac * 4.0).floor() as u8).min(3);
        let coords_hash = hash_coords(req.normalized_coords);
        let key = Self {
            font_id: req.font_id,
            font_index: req.font_index,
            glyph_id: req.glyph_id,
            size_quarter_px: (req.font_size * 4.0).round().max(4.0) as u32,
            subpixel_x_bin: bin,
            mode,
            coords_hash,
        };
        (key, floor_x)
    }

    pub fn font_size_px(self) -> f32 {
        self.size_quarter_px as f32 * 0.25
    }

    pub fn subpixel_x_offset(self) -> f32 {
        f32::from(self.subpixel_x_bin.min(3)) * 0.25
    }
}

/// Metrics and atlas UV coordinates of one cached rasterized glyph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtlasGlyph {
    pub atlas_x: u32,
    pub atlas_y: u32,
    pub width: u32,
    pub height: u32,
    /// Horizontal offset from glyph origin to bitmap left edge (pixels).
    pub placement_left: i32,
    /// Vertical offset from glyph baseline to bitmap top edge (positive upward, pixels).
    pub placement_top: i32,
    pub is_lcd: bool,
    /// True when atlas pixels hold full RGBA color emoji data rather than monochrome coverage.
    pub is_color: bool,
}

/// Buffer and placement metrics handed to `GlyphAtlas::pack_rendered_mask`.
struct RenderedMaskSpec<'a> {
    raw_mask: &'a [u8],
    width: u32,
    height: u32,
    placement_left: i32,
    placement_top: i32,
    darken_stems: bool,
}

struct ColorBitmapSpec<'a> {
    rgba: &'a [u8],
    width: u32,
    height: u32,
    placement_left: i32,
    placement_top: i32,
}

/// Rectangular region of the CPU atlas pixel buffer that needs uploading to the GPU texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasDirtyRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Dynamic 2D RGBA8 glyph atlas backed by `etagere::AtlasAllocator` and `skrifa` + `zeno`.
pub struct GlyphAtlas {
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
    allocator: AtlasAllocator,
    cache: HashMap<GlyphKey, AtlasGlyph>,
    dirty: Vec<AtlasDirtyRegion>,
    stem_darkening: f32,
    epoch: u64,
}

impl GlyphAtlas {
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.max(64);
        let h = height.max(64);
        Self {
            width: w,
            height: h,
            pixels: Arc::new(vec![0u8; (w as usize) * (h as usize) * 4]),
            allocator: AtlasAllocator::new(size2(w as i32, h as i32)),
            cache: HashMap::new(),
            dirty: Vec::new(),
            stem_darkening: 0.26,
            epoch: 0,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns an O(1) shared handle to the RGBA8 pixel backing buffer for read-only parallel
    /// CPU strip rasterization without copying atlas bytes.
    pub fn pixels_arc(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.pixels)
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    /// Monotonic epoch incremented on every `clear()`, allowing cached GPU quad buffers to detect
    /// invalidated atlas UV coordinates in O(1).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Sets stem darkening factor in `[0.0, 1.0]` (default `0.26`).
    pub fn set_stem_darkening(&mut self, amount: f32) {
        self.stem_darkening = amount.clamp(0.0, 1.0);
    }

    /// Clears the atlas cache when full (e.g., after many font size changes).
    pub fn clear(&mut self) {
        Arc::make_mut(&mut self.pixels).fill(0);
        self.allocator.clear();
        self.cache.clear();
        self.dirty.clear();
        self.dirty.push(AtlasDirtyRegion {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        });
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn checked_alloc_size(&self, gw: u32, gh: u32) -> Option<(i32, i32)> {
        let pad2 = (ATLAS_PAD as u32) * 2;
        let alloc_w = gw.checked_add(pad2).and_then(|w| i32::try_from(w).ok())?;
        let alloc_h = gh.checked_add(pad2).and_then(|h| i32::try_from(h).ok())?;
        if alloc_w > self.width as i32 || alloc_h > self.height as i32 {
            return None;
        }
        Some((alloc_w, alloc_h))
    }

    fn push_dirty_region(&mut self, region: AtlasDirtyRegion) {
        if let Some(first) = self.dirty.first()
            && first.x == 0
            && first.y == 0
            && first.width == self.width
            && first.height == self.height
        {
            return;
        }
        self.dirty.push(region);
    }

    /// Looks up or rasterizes and packs the glyph for `key` at the default font location.
    pub fn get_or_rasterize(&mut self, font_data: &[u8], key: GlyphKey) -> Option<AtlasGlyph> {
        self.get_or_rasterize_with_coords(font_data, key, &[])
    }

    /// Looks up or rasterizes and packs the glyph for `key` with variable-font `normalized_coords`.
    pub fn get_or_rasterize_with_coords(
        &mut self,
        font_data: &[u8],
        key: GlyphKey,
        normalized_coords: &[i16],
    ) -> Option<AtlasGlyph> {
        if let Some(&cached) = self.cache.get(&key) {
            return Some(cached);
        }

        let font = FontRef::from_index(font_data, key.font_index).ok()?;
        let gid = GlyphId::new(key.glyph_id);
        match self.try_rasterize_bitmap_glyph(&font, key, gid) {
            ColorRasterOutcome::Rendered(entry) => return Some(entry),
            ColorRasterOutcome::Oversized => return None,
            ColorRasterOutcome::NotPresent => {}
        }
        match self.try_rasterize_colr_glyph(&font, key, gid, normalized_coords) {
            ColorRasterOutcome::Rendered(entry) => return Some(entry),
            ColorRasterOutcome::Oversized => return None,
            ColorRasterOutcome::NotPresent => {}
        }

        let outlines = font.outline_glyphs();
        let glyph = outlines.get(gid)?;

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

        let mut pen = ZenoPen::default();
        let settings = DrawSettings::unhinted(SkrifaSize::new(key.font_size_px()), location);
        glyph.draw(settings, &mut pen).ok()?;

        if pen.commands.is_empty() {
            // Blank glyph (e.g., space): cache a zero-sized entry with no atlas allocation.
            let empty = AtlasGlyph {
                atlas_x: 0,
                atlas_y: 0,
                width: 0,
                height: 0,
                placement_left: 0,
                placement_top: 0,
                is_lcd: key.mode == RasterMode::LcdSubpixel,
                is_color: false,
            };
            self.cache.insert(key, empty);
            return Some(empty);
        }

        let format = match key.mode {
            RasterMode::Grayscale => Format::Alpha,
            RasterMode::LcdSubpixel => Format::Subpixel,
        };
        let sub_x = key.subpixel_x_offset();
        let (raw_mask, placement) = Mask::new(&pen.commands)
            .format(format)
            .origin(Origin::BottomLeft)
            .transform(Some(Transform::translation(sub_x, 0.0)))
            .render();

        if placement.width == 0 || placement.height == 0 {
            let empty = AtlasGlyph {
                atlas_x: 0,
                atlas_y: 0,
                width: 0,
                height: 0,
                placement_left: placement.left,
                placement_top: placement.top,
                is_lcd: key.mode == RasterMode::LcdSubpixel,
                is_color: false,
            };
            self.cache.insert(key, empty);
            return Some(empty);
        }

        let entry = self.pack_rendered_mask(
            key,
            RenderedMaskSpec {
                raw_mask: &raw_mask,
                width: placement.width,
                height: placement.height,
                placement_left: placement.left,
                // zeno 0.3.3 has an upstream bug in `Mask::origin(Origin::BottomLeft)` when auto-sizing:
                // it adds `self.height` (0) instead of `placement.height`, so `placement.top` equals
                // `bounds.min.y` (the glyph bottom). Adding `placement.height` restores the true
                // baseline-to-top distance `bounds.max.y`.
                placement_top: placement.top + placement.height as i32,
                darken_stems: true,
            },
        )?;
        Some(entry)
    }

    /// Looks up or rasterizes an arbitrary vector icon (authored in a `24x24` top-left coordinate
    /// box) directly into the shared GPU glyph atlas at physical pixel size `size_px`.
    ///
    /// Pass `stroke_width_24 > 0.0` for rounded stroke rendering (e.g., `2.0` in 24 px units) or
    /// `0.0` for filled paths. The returned `AtlasGlyph::placement_top` is negated so callers
    /// drawing with top-left `(x, y)` can place the quad at `(x + placement_left, y - placement_top)`.
    pub fn get_or_rasterize_vector_icon(
        &mut self,
        icon_id: u32,
        size_px: f32,
        stroke_width_24: f32,
        commands: &[Command],
    ) -> Option<AtlasGlyph> {
        let size_q = (size_px * 4.0).round().max(4.0) as u32;
        let stroke_q = (stroke_width_24 * 16.0).round().max(0.0) as u64;
        let key = GlyphKey {
            font_id: 0,
            font_index: 0,
            glyph_id: icon_id,
            size_quarter_px: size_q,
            subpixel_x_bin: 0,
            mode: RasterMode::Grayscale,
            coords_hash: stroke_q,
        };
        if let Some(&cached) = self.cache.get(&key) {
            return Some(cached);
        }
        if commands.is_empty() {
            return None;
        }
        let scale = (size_q as f32 * 0.25) / 24.0;
        let style = if stroke_width_24 > 0.0 {
            let mut s = zeno::Stroke::new(stroke_width_24 * scale);
            s.cap(zeno::Cap::Round).join(zeno::Join::Round);
            Style::Stroke(s)
        } else {
            Style::Fill(Fill::NonZero)
        };
        let (raw_mask, placement) = Mask::new(commands)
            .format(Format::Alpha)
            .origin(Origin::TopLeft)
            .style(style)
            .transform(Some(Transform::scale(scale, scale)))
            .render();
        if placement.width == 0 || placement.height == 0 {
            return None;
        }
        self.pack_rendered_mask(
            key,
            RenderedMaskSpec {
                raw_mask: &raw_mask,
                width: placement.width,
                height: placement.height,
                placement_left: placement.left,
                placement_top: -placement.top,
                darken_stems: false,
            },
        )
    }

    fn canonical_color_key(key: GlyphKey) -> GlyphKey {
        GlyphKey {
            subpixel_x_bin: 0,
            mode: RasterMode::Grayscale,
            ..key
        }
    }

    fn lookup_cached_color_alias(&mut self, key: GlyphKey) -> Option<AtlasGlyph> {
        let canonical = Self::canonical_color_key(key);
        let &cached = self.cache.get(&canonical)?;
        if !cached.is_color {
            return None;
        }
        if key != canonical {
            self.cache.insert(key, cached);
        }
        Some(cached)
    }

    fn try_rasterize_bitmap_glyph(
        &mut self,
        font: &FontRef<'_>,
        key: GlyphKey,
        gid: GlyphId,
    ) -> ColorRasterOutcome {
        let strikes = BitmapStrikes::new(font);
        if strikes.is_empty() {
            return ColorRasterOutcome::NotPresent;
        }
        if let Some(cached) = self.lookup_cached_color_alias(key) {
            return ColorRasterOutcome::Rendered(cached);
        }
        let target_px = key.font_size_px().max(4.0);
        let Some(bitmap) = strikes.glyph_for_size(SkrifaSize::new(target_px), gid) else {
            return ColorRasterOutcome::NotPresent;
        };
        let Some(rgba) = decode_color_bitmap(&bitmap.data, bitmap.width, bitmap.height) else {
            return ColorRasterOutcome::NotPresent;
        };
        let scale_x = target_px / bitmap.ppem_x.max(1.0);
        let scale_y = target_px / bitmap.ppem_y.max(1.0);
        let dst_w_f = (rgba.width() as f32 * scale_x).round();
        let dst_h_f = (rgba.height() as f32 * scale_y).round();
        if !dst_w_f.is_finite()
            || !dst_h_f.is_finite()
            || dst_w_f > self.width as f32
            || dst_h_f > self.height as f32
        {
            return ColorRasterOutcome::Oversized;
        }
        let dst_w = dst_w_f.max(1.0) as u32;
        let dst_h = dst_h_f.max(1.0) as u32;
        if self.checked_alloc_size(dst_w, dst_h).is_none() {
            return ColorRasterOutcome::Oversized;
        }
        let resized = if rgba.width() == dst_w && rgba.height() == dst_h {
            rgba
        } else {
            image::imageops::resize(&rgba, dst_w, dst_h, FilterType::Lanczos3)
        };

        let units_per_em = font
            .metrics(SkrifaSize::unscaled(), LocationRef::default())
            .units_per_em as f32;
        let font_scale = target_px / units_per_em.max(1.0);
        let placement_left =
            (bitmap.bearing_x * font_scale + bitmap.inner_bearing_x * scale_x).round() as i32;
        let base_y =
            (bitmap.bearing_y * font_scale + bitmap.inner_bearing_y * scale_y).round() as i32;
        let placement_top = match bitmap.placement_origin {
            BitmapOrigin::TopLeft => base_y,
            BitmapOrigin::BottomLeft => base_y + dst_h as i32,
        };
        let canonical = Self::canonical_color_key(key);
        let Some(entry) = self.pack_color_rgba(
            canonical,
            ColorBitmapSpec {
                rgba: resized.as_raw(),
                width: dst_w,
                height: dst_h,
                placement_left,
                placement_top,
            },
        ) else {
            return ColorRasterOutcome::Oversized;
        };
        if key != canonical {
            self.cache.insert(key, entry);
        }
        ColorRasterOutcome::Rendered(entry)
    }

    fn try_rasterize_colr_glyph(
        &mut self,
        font: &FontRef<'_>,
        key: GlyphKey,
        gid: GlyphId,
        normalized_coords: &[i16],
    ) -> ColorRasterOutcome {
        if font.color_glyphs().get(gid).is_none() {
            return ColorRasterOutcome::NotPresent;
        }
        if let Some(cached) = self.lookup_cached_color_alias(key) {
            return ColorRasterOutcome::Rendered(cached);
        }
        let pad2 = (ATLAS_PAD as u32) * 2;
        let max_dims = (
            self.width.saturating_sub(pad2),
            self.height.saturating_sub(pad2),
        );
        let target_px = key.font_size_px().max(4.0);
        let Some(rendered) =
            crate::colr::rasterize_colr_glyph(font, gid, target_px, normalized_coords, max_dims)
        else {
            return ColorRasterOutcome::NotPresent;
        };
        let canonical = Self::canonical_color_key(key);
        let Some(entry) = self.pack_color_rgba(
            canonical,
            ColorBitmapSpec {
                rgba: &rendered.rgba,
                width: rendered.width,
                height: rendered.height,
                placement_left: rendered.placement_left,
                placement_top: rendered.placement_top,
            },
        ) else {
            return ColorRasterOutcome::Oversized;
        };
        if key != canonical {
            self.cache.insert(key, entry);
        }
        ColorRasterOutcome::Rendered(entry)
    }

    fn pack_color_rgba(
        &mut self,
        key: GlyphKey,
        spec: ColorBitmapSpec<'_>,
    ) -> Option<AtlasGlyph> {
        let gw = spec.width;
        let gh = spec.height;
        let (alloc_w, alloc_h) = self.checked_alloc_size(gw, gh)?;
        let alloc = match self.allocator.allocate(size2(alloc_w, alloc_h)) {
            Some(a) => a,
            None => {
                self.clear();
                self.allocator.allocate(size2(alloc_w, alloc_h))?
            }
        };
        let dst_x = (alloc.rectangle.min.x + ATLAS_PAD) as u32;
        let dst_y = (alloc.rectangle.min.y + ATLAS_PAD) as u32;

        let pixels = Arc::make_mut(&mut self.pixels);
        for row in 0..gh {
            let src_start = (row * gw * 4) as usize;
            let dst_start = (((dst_y + row) * self.width + dst_x) * 4) as usize;
            let row_bytes = (gw * 4) as usize;
            pixels[dst_start..dst_start + row_bytes]
                .copy_from_slice(&spec.rgba[src_start..src_start + row_bytes]);
        }

        let entry = AtlasGlyph {
            atlas_x: dst_x,
            atlas_y: dst_y,
            width: gw,
            height: gh,
            placement_left: spec.placement_left,
            placement_top: spec.placement_top,
            is_lcd: false,
            is_color: true,
        };
        self.cache.insert(key, entry);
        let pad = ATLAS_PAD as u32;
        let dx = dst_x.saturating_sub(pad);
        let dy = dst_y.saturating_sub(pad);
        self.push_dirty_region(AtlasDirtyRegion {
            x: dx,
            y: dy,
            width: (gw + pad * 2).min(self.width - dx),
            height: (gh + pad * 2).min(self.height - dy),
        });
        Some(entry)
    }

    fn pack_rendered_mask(&mut self, key: GlyphKey, mask: RenderedMaskSpec<'_>) -> Option<AtlasGlyph> {
        let gw = mask.width;
        let gh = mask.height;
        let (alloc_w, alloc_h) = self.checked_alloc_size(gw, gh)?;
        let alloc = self
            .allocator
            .allocate(size2(alloc_w, alloc_h))
            .or_else(|| {
                self.clear();
                self.allocator.allocate(size2(alloc_w, alloc_h))
            })?;

        let dst_x = (alloc.rectangle.min.x + ATLAS_PAD) as u32;
        let dst_y = (alloc.rectangle.min.y + ATLAS_PAD) as u32;
        let darken = if mask.darken_stems {
            self.stem_darkening
        } else {
            0.0
        };

        let pixels = Arc::make_mut(&mut self.pixels);
        for row in 0..gh {
            for col in 0..gw {
                let dst_idx = (((dst_y + row) * self.width + (dst_x + col)) * 4) as usize;
                match key.mode {
                    RasterMode::Grayscale => {
                        let cov = mask.raw_mask[(row * gw + col) as usize];
                        let boosted = apply_stem_darkening(cov, darken);
                        pixels[dst_idx] = boosted;
                        pixels[dst_idx + 1] = boosted;
                        pixels[dst_idx + 2] = boosted;
                        pixels[dst_idx + 3] = boosted;
                    }
                    RasterMode::LcdSubpixel => {
                        let src_idx = ((row * gw + col) * 4) as usize;
                        let r = apply_stem_darkening(mask.raw_mask[src_idx], darken);
                        let g = apply_stem_darkening(mask.raw_mask[src_idx + 1], darken);
                        let b = apply_stem_darkening(mask.raw_mask[src_idx + 2], darken);
                        pixels[dst_idx] = r;
                        pixels[dst_idx + 1] = g;
                        pixels[dst_idx + 2] = b;
                        pixels[dst_idx + 3] = r.max(g).max(b);
                    }
                }
            }
        }

        let entry = AtlasGlyph {
            atlas_x: dst_x,
            atlas_y: dst_y,
            width: gw,
            height: gh,
            placement_left: mask.placement_left,
            placement_top: mask.placement_top,
            is_lcd: key.mode == RasterMode::LcdSubpixel,
            is_color: false,
        };
        self.cache.insert(key, entry);
        self.push_dirty_region(AtlasDirtyRegion {
            x: dst_x.saturating_sub(1),
            y: dst_y.saturating_sub(1),
            width: (gw + 2).min(self.width - dst_x.saturating_sub(1)),
            height: (gh + 2).min(self.height - dst_y.saturating_sub(1)),
        });

        Some(entry)
    }

    /// Drains pending dirty regions for incremental GPU `queue.write_texture` uploads.
    pub fn take_dirty_regions(&mut self) -> Vec<AtlasDirtyRegion> {
        std::mem::take(&mut self.dirty)
    }

    /// Verifies atlas buffer length and cached rect bounds.
    pub fn check_invariants(&self) {
        assert_eq!(
            self.pixels.len(),
            (self.width as usize) * (self.height as usize) * 4
        );
        for (&key, entry) in &self.cache {
            assert!(
                entry.atlas_x + entry.width <= self.width,
                "glyph {key:?} overflows atlas width"
            );
            assert!(
                entry.atlas_y + entry.height <= self.height,
                "glyph {key:?} overflows atlas height"
            );
        }
    }
}

enum ColorRasterOutcome {
    NotPresent,
    Oversized,
    Rendered(AtlasGlyph),
}

fn decode_color_bitmap(data: &BitmapData<'_>, width: u32, height: u32) -> Option<image::RgbaImage> {
    match data {
        BitmapData::Png(png_bytes) => {
            image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
                .ok()
                .map(|img| img.to_rgba8())
        }
        BitmapData::Bgra(bgra_bytes) => {
            if width == 0 || height == 0 {
                return None;
            }
            let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
            let slice = bgra_bytes.get(..expected)?;
            let mut rgba = Vec::with_capacity(expected);
            for px in slice.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            image::RgbaImage::from_raw(width, height, rgba)
        }
        BitmapData::Mask(_) => None,
    }
}

fn hash_coords(coords: &[i16]) -> u64 {
    if coords.is_empty() || coords.iter().all(|&c| c == 0) {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    coords.hash(&mut h);
    h.finish()
}

/// Applies subtle stem darkening (`pow(c, 1 - darken * 0.55)`) so thin serif hairlines
/// retain print weight after linear-light alpha blending.
fn apply_stem_darkening(coverage: u8, darken: f32) -> u8 {
    if coverage == 0 || coverage == 255 || darken <= 0.0 {
        return coverage;
    }
    let c = f32::from(coverage) / 255.0;
    let exp = (1.0 - darken * 0.55).clamp(0.45, 1.0);
    (c.powf(exp) * 255.0).round().clamp(0.0, 255.0) as u8
}

#[derive(Default)]
pub(crate) struct ZenoPen {
    pub(crate) commands: Vec<Command>,
}

impl OutlinePen for ZenoPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::MoveTo(Vector::new(x, y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::LineTo(Vector::new(x, y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.commands
            .push(Command::QuadTo(Vector::new(cx0, cy0), Vector::new(x, y)));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.push(Command::CurveTo(
            Vector::new(cx0, cy0),
            Vector::new(cx1, cy1),
            Vector::new(x, y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}
