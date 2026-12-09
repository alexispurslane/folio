//! Pure-Rust Skrifa + Zeno 1/4-pixel subpixel glyph atlas with stem darkening and
//! optional horizontal RGB LCD subpixel filtering for 1x displays.
//!
//! # Invariants (`GlyphAtlas::check_invariants`)
//!
//! - `pixels.len() == (width as usize) * (height as usize) * 4`.
//! - Every cached `AtlasGlyph`'s UV rect lies within `0..width` and `0..height`.

use etagere::{AtlasAllocator, size2};
use skrifa::instance::{LocationRef, NormalizedCoord, Size as SkrifaSize};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use zeno::{Command, Format, Mask, Origin, Transform, Vector};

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

/// Cache key uniquely identifying a rasterized glyph at a 1/4-pixel subpixel X offset
/// and variable-font axis location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_ptr: usize,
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

impl GlyphKey {
    /// Builds a `GlyphKey` for a static/default location and returns `(key, snapped_integer_x)`.
    pub fn from_position(
        font_data: &[u8],
        font_index: u32,
        glyph_id: u32,
        font_size: f32,
        x_px: f32,
        mode: RasterMode,
    ) -> (Self, f32) {
        Self::from_position_with_coords(font_data, font_index, glyph_id, font_size, x_px, mode, &[])
    }

    /// Builds a `GlyphKey` including variable-font `normalized_coords` and returns `(key, snapped_integer_x)`.
    pub fn from_position_with_coords(
        font_data: &[u8],
        font_index: u32,
        glyph_id: u32,
        font_size: f32,
        x_px: f32,
        mode: RasterMode,
        normalized_coords: &[i16],
    ) -> (Self, f32) {
        let floor_x = x_px.floor();
        let frac = (x_px - floor_x).clamp(0.0, 0.9999);
        let bin = ((frac * 4.0).floor() as u8).min(3);
        let coords_hash = hash_coords(normalized_coords);
        let key = Self {
            font_ptr: font_data.as_ptr() as usize,
            font_index,
            glyph_id,
            size_quarter_px: (font_size * 4.0).round().max(4.0) as u32,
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
    pixels: Vec<u8>,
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
            pixels: vec![0u8; (w as usize) * (h as usize) * 4],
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

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    /// Monotonic epoch incremented on every `clear()`, allowing cached GPU quad buffers to detect
    /// invalidated atlas UV coordinates in O(1).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Sets stem darkening factor in `[0.0, 1.0]` (default `0.18`).
    pub fn set_stem_darkening(&mut self, amount: f32) {
        self.stem_darkening = amount.clamp(0.0, 1.0);
    }

    /// Clears the atlas cache when full (e.g., after many font size changes).
    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.allocator.clear();
        self.cache.clear();
        self.dirty.clear();
        self.epoch = self.epoch.wrapping_add(1);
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
        let outlines = font.outline_glyphs();
        let glyph = outlines.get(GlyphId::new(key.glyph_id))?;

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
            };
            self.cache.insert(key, empty);
            return Some(empty);
        }

        let alloc_w = placement.width as i32 + ATLAS_PAD * 2;
        let alloc_h = placement.height as i32 + ATLAS_PAD * 2;
        let alloc = self
            .allocator
            .allocate(size2(alloc_w, alloc_h))
            .or_else(|| {
                // Atlas full: evict and re-allocate cleanly.
                self.clear();
                self.allocator.allocate(size2(alloc_w, alloc_h))
            })?;

        let dst_x = (alloc.rectangle.min.x + ATLAS_PAD) as u32;
        let dst_y = (alloc.rectangle.min.y + ATLAS_PAD) as u32;
        let gw = placement.width;
        let gh = placement.height;
        let darken = self.stem_darkening;

        for row in 0..gh {
            for col in 0..gw {
                let dst_idx = (((dst_y + row) * self.width + (dst_x + col)) * 4) as usize;
                match key.mode {
                    RasterMode::Grayscale => {
                        let cov = raw_mask[(row * gw + col) as usize];
                        let boosted = apply_stem_darkening(cov, darken);
                        self.pixels[dst_idx] = boosted;
                        self.pixels[dst_idx + 1] = boosted;
                        self.pixels[dst_idx + 2] = boosted;
                        self.pixels[dst_idx + 3] = boosted;
                    }
                    RasterMode::LcdSubpixel => {
                        let src_idx = ((row * gw + col) * 4) as usize;
                        let r = apply_stem_darkening(raw_mask[src_idx], darken);
                        let g = apply_stem_darkening(raw_mask[src_idx + 1], darken);
                        let b = apply_stem_darkening(raw_mask[src_idx + 2], darken);
                        self.pixels[dst_idx] = r;
                        self.pixels[dst_idx + 1] = g;
                        self.pixels[dst_idx + 2] = b;
                        self.pixels[dst_idx + 3] = r.max(g).max(b);
                    }
                }
            }
        }

        // zeno 0.3.3 has an upstream bug in `Mask::origin(Origin::BottomLeft)` when auto-sizing:
        // it adds `self.height` (0) instead of `placement.height`, so `placement.top` equals
        // `bounds.min.y` (the glyph bottom). Adding `placement.height` restores the true
        // baseline-to-top distance `bounds.max.y`.
        let true_placement_top = placement.top + placement.height as i32;

        let entry = AtlasGlyph {
            atlas_x: dst_x,
            atlas_y: dst_y,
            width: gw,
            height: gh,
            placement_left: placement.left,
            placement_top: true_placement_top,
            is_lcd: key.mode == RasterMode::LcdSubpixel,
        };
        self.cache.insert(key, entry);
        self.dirty.push(AtlasDirtyRegion {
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
struct ZenoPen {
    commands: Vec<Command>,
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
