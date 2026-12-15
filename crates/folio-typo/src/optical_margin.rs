//! Automatic optical margin alignment derived directly from OpenType glyph metrics
//! and outline bounding boxes.
//!
//! Two geometric properties determine whether and how far a punctuation glyph hangs:
//! 1. **Font-level column-grid detection**: any font with `post.is_fixed_pitch != 0`
//!    or `adv('i') / adv('n') >= GRID_NARROW_LETTER_RATIO` is a monospace or duospace
//!    typewriter grid font and receives zero margin protrusion.
//! 2. **Character-level ink anchoring and inner-gap taper**: on non-grid fonts,
//!    protrusion aligns the glyph's drawn ink edge to the normal letter (`n`) optical
//!    edge and tapers the hang toward zero as excess inner sidebearing grows.

use crate::atlas::ZenoPen;
use crate::knuth_plass::optical_protrusion_factors;
use crate::layout::VarCoords;
use skrifa::instance::{LocationRef, NormalizedCoord, Size as SkrifaSize};
use skrifa::outline::DrawSettings;
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use zeno::Style as ZenoStyle;

/// Fonts whose narrow letter `'i'` has at least this fraction of `'n'`'s advance width
/// enforce a fixed typewriter column grid (monospace and duospace fonts).
pub const GRID_NARROW_LETTER_RATIO: f32 = 0.85;

/// Excess inner sidebearing (in `em`) at which optical hanging tapers smoothly to zero,
/// leaving wide-padded punctuation flush with the optical margin instead of floating out.
pub const INNER_GAP_TAPER_LIMIT_EM: f32 = 0.12;

/// Characters inspected for optical margin protrusion.
const OPTICAL_MARGIN_CHARS: &[char] = &[
    '“', '‘', '"', '\'', '«', '(', '[', '.', ',', '-', '\u{2010}', '”', '’', '»', ';', ':', '!',
    '?', ')', ']',
];

/// Outline-derived horizontal margin metrics for one punctuation glyph (in `em` units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphMarginMetrics {
    /// Empty sidebearing on the margin-facing side (`lsb` on left margin, `rsb` on right).
    pub outer_sb: f32,
    /// Empty sidebearing on the word-facing side (`rsb` on left margin, `lsb` on right).
    pub inner_sb: f32,
    /// Horizontal width of the glyph's drawn ink (`x_max - x_min`).
    pub ink: f32,
}

/// Normal body-letter sidebearing reference (measured from `'n'`, in `em` units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarginReference {
    /// Normal letter sidebearing on the margin-facing side (`lsb('n')` left, `rsb('n')` right).
    pub outer_sb: f32,
    /// Normal letter sidebearing on the word-facing side (`rsb('n')` left, `lsb('n')` right).
    pub inner_sb: f32,
}

/// Font face slice, stable blob identifier, and variable-axis location used to query or cache an
/// optical profile.
#[derive(Debug, Clone, Copy)]
pub struct OpticalFaceRef<'a> {
    pub font_id: u64,
    pub data: &'a [u8],
    pub index: u32,
    pub coords: VarCoords,
}

/// Computes optical protrusion in `em` units from glyph outline bounds and normal-letter
/// sidebearings.
///
/// The returned shift aligns the punctuation ink edge to the normal-letter optical edge
/// (`glyph.outer_sb - reference.outer_sb`) and protrudes `base_factor * taper * glyph.ink`
/// beyond that edge, where `taper` drops linearly to `0.0` once excess inner sidebearing
/// reaches `INNER_GAP_TAPER_LIMIT_EM`.
pub fn compute_margin_protrusion_em(
    glyph: GlyphMarginMetrics,
    reference: MarginReference,
    base_factor: f32,
) -> f32 {
    if base_factor <= 0.0 || glyph.ink <= 0.0 {
        return 0.0;
    }
    let outer_offset = glyph.outer_sb - reference.outer_sb;
    let inner_excess = (glyph.inner_sb - reference.inner_sb).max(0.0);
    let taper = (1.0 - inner_excess / INNER_GAP_TAPER_LIMIT_EM).clamp(0.0, 1.0);
    (outer_offset + base_factor * taper * glyph.ink).max(0.0)
}

/// Cached optical margin profile for one loaded font face and variable-axis coordinate set.
#[derive(Debug, Clone, PartialEq)]
pub struct FontOpticalProfile {
    pub is_grid_font: bool,
    pub narrow_letter_ratio: f32,
    pub letter_lsb_em: f32,
    pub letter_rsb_em: f32,
    left_protrusion_em: HashMap<char, f32>,
    right_protrusion_em: HashMap<char, f32>,
}

impl FontOpticalProfile {
    /// Derives the optical margin profile directly from OpenType font bytes via `skrifa`.
    pub fn from_font_bytes(
        data: &[u8],
        font_index: u32,
        normalized_coords: &[i16],
    ) -> Option<Self> {
        let font = FontRef::from_index(data, font_index).ok()?;
        let upem = f32::from(font.head().ok()?.units_per_em());
        if upem <= 0.0 {
            return None;
        }

        let coords: Vec<NormalizedCoord> = normalized_coords
            .iter()
            .map(|&bits| NormalizedCoord::from_bits(bits))
            .collect();
        let location = LocationRef::new(&coords);
        let is_fixed_pitch = font.post().is_ok_and(|post| post.is_fixed_pitch() != 0);

        let adv_i = char_advance_units(&font, location, 'i')?;
        let adv_n = char_advance_units(&font, location, 'n')?;
        if adv_n <= 0.0 {
            return None;
        }
        let narrow_letter_ratio = adv_i / adv_n;
        let is_grid_font = is_fixed_pitch || narrow_letter_ratio >= GRID_NARROW_LETTER_RATIO;

        if is_grid_font {
            return Some(Self {
                is_grid_font: true,
                narrow_letter_ratio,
                letter_lsb_em: 0.0,
                letter_rsb_em: 0.0,
                left_protrusion_em: HashMap::new(),
                right_protrusion_em: HashMap::new(),
            });
        }

        let (n_min_x, n_max_x) = char_x_bounds_units(&font, location, 'n')?;
        let letter_lsb_em = n_min_x / upem;
        let letter_rsb_em = (adv_n - n_max_x) / upem;

        let mut left_protrusion_em = HashMap::new();
        let mut right_protrusion_em = HashMap::new();

        for &ch in OPTICAL_MARGIN_CHARS {
            let (base_left, base_right) = optical_protrusion_factors(ch);
            let Some((lsb_em, ink_em, rsb_em)) = measure_char_em(&font, location, upem, ch) else {
                continue;
            };
            left_protrusion_em.insert(
                ch,
                compute_margin_protrusion_em(
                    GlyphMarginMetrics {
                        outer_sb: lsb_em,
                        inner_sb: rsb_em,
                        ink: ink_em,
                    },
                    MarginReference {
                        outer_sb: letter_lsb_em,
                        inner_sb: letter_rsb_em,
                    },
                    base_left,
                ),
            );
            right_protrusion_em.insert(
                ch,
                compute_margin_protrusion_em(
                    GlyphMarginMetrics {
                        outer_sb: rsb_em,
                        inner_sb: lsb_em,
                        ink: ink_em,
                    },
                    MarginReference {
                        outer_sb: letter_rsb_em,
                        inner_sb: letter_lsb_em,
                    },
                    base_right,
                ),
            );
        }

        Some(Self {
            is_grid_font: false,
            narrow_letter_ratio,
            letter_lsb_em,
            letter_rsb_em,
            left_protrusion_em,
            right_protrusion_em,
        })
    }

    pub fn left_protrusion_em(&self, ch: char) -> f32 {
        if self.is_grid_font {
            return 0.0;
        }
        self.left_protrusion_em.get(&ch).copied().unwrap_or(0.0)
    }

    pub fn right_protrusion_em(&self, ch: char) -> f32 {
        if self.is_grid_font {
            return 0.0;
        }
        self.right_protrusion_em.get(&ch).copied().unwrap_or(0.0)
    }

    pub fn left_protrusion_px(&self, ch: char, font_size_px: f32) -> f32 {
        self.left_protrusion_em(ch) * font_size_px
    }

    pub fn right_protrusion_px(&self, ch: char, font_size_px: f32) -> f32 {
        self.right_protrusion_em(ch) * font_size_px
    }
}

/// Per-engine cache of `FontOpticalProfile` keyed by stable font blob ID, face index, and
/// normalized variable-font coordinates.
#[derive(Debug, Default)]
pub struct OpticalMarginCache {
    profiles: HashMap<(u64, u32, VarCoords), Option<FontOpticalProfile>>,
}

impl OpticalMarginCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn profile(&mut self, face: OpticalFaceRef<'_>) -> Option<&FontOpticalProfile> {
        let key = (face.font_id, face.index, face.coords);
        self.profiles
            .entry(key)
            .or_insert_with(|| {
                FontOpticalProfile::from_font_bytes(face.data, face.index, face.coords.as_slice())
            })
            .as_ref()
    }

    pub fn left_protrusion_px(
        &mut self,
        face: OpticalFaceRef<'_>,
        ch: char,
        font_size_px: f32,
    ) -> f32 {
        self.profile(face)
            .map_or(0.0, |p| p.left_protrusion_px(ch, font_size_px))
    }

    pub fn right_protrusion_px(
        &mut self,
        face: OpticalFaceRef<'_>,
        ch: char,
        font_size_px: f32,
    ) -> f32 {
        self.profile(face)
            .map_or(0.0, |p| p.right_protrusion_px(ch, font_size_px))
    }
}

fn char_advance_units(font: &FontRef<'_>, location: LocationRef<'_>, ch: char) -> Option<f32> {
    let gid = font.charmap().map(ch)?;
    let metrics = font.glyph_metrics(SkrifaSize::unscaled(), location);
    metrics.advance_width(gid)
}

fn char_x_bounds_units(
    font: &FontRef<'_>,
    location: LocationRef<'_>,
    ch: char,
) -> Option<(f32, f32)> {
    let gid = font.charmap().map(ch)?;
    glyph_x_bounds_units(font, location, gid)
}

fn glyph_x_bounds_units(
    font: &FontRef<'_>,
    location: LocationRef<'_>,
    gid: GlyphId,
) -> Option<(f32, f32)> {
    let outline = font.outline_glyphs().get(gid)?;
    let mut pen = ZenoPen::default();
    let settings = DrawSettings::unhinted(SkrifaSize::unscaled(), location);
    outline.draw(settings, &mut pen).ok()?;
    if pen.commands.is_empty() {
        return None;
    }
    let bounds = zeno::bounds(&pen.commands, ZenoStyle::default(), None);
    Some((bounds.min.x, bounds.max.x))
}

fn measure_char_em(
    font: &FontRef<'_>,
    location: LocationRef<'_>,
    upem: f32,
    ch: char,
) -> Option<(f32, f32, f32)> {
    let gid = font.charmap().map(ch)?;
    let metrics = font.glyph_metrics(SkrifaSize::unscaled(), location);
    let adv = metrics.advance_width(gid)?;
    let (x_min, x_max) = glyph_x_bounds_units(font, location, gid)?;
    let lsb_em = x_min / upem;
    let ink_em = (x_max - x_min).max(0.0) / upem;
    let rsb_em = (adv - x_max) / upem;
    Some((lsb_em, ink_em, rsb_em))
}
