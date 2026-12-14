//! Naga-baked per-color 256-entry glyph lookup ramps for `cpu_doc`.
//!
//! Each unique `(fg_color, bg_color, kind, target_is_srgb)` tuple seen in `kind == 1`
//! (grayscale coverage) or `kind == 2` (LCD subpixel RGB coverage) glyph quads is baked
//! by invoking the exact Naga-compiled `vs_main` and `fs_main` entry points from
//! `document.wgsl` across all 256 possible 8-bit coverage values. This preserves
//! `document.wgsl` as the single source of truth while collapsing per-pixel glyph
//! shading to a single L1 table lookup.

use super::wgsl_rt::{AtlasTex, ShaderCtx, Uniforms, Vec2f, Vec4f, VertexIn, fs_main, vs_main};
use super::{DirtyStripJob, StripPixelRect, to_u8};
use crate::render_list::GpuQuad;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Maximum cached `(fg, bg, kind)` glyph ramps before evicting keys unused in the current frame.
const MAX_CACHED_RAMPS: usize = 128;

/// Height of the static 256x3 RGBA8 probe atlas used to bake glyph ramps through `fs_main`:
/// - row 0 (`[i, i, i, 255]`): diagonal probe for `kind == 1` and `kind == 2` discard/alive mask
/// - row 1 (`[i, i, 255, 255]`): non-discarding R/G probe for translucent `kind == 2` channels
/// - row 2 (`[255, 255, i, 255]`): non-discarding B probe for translucent `kind == 2` channels
const PROBE_ATLAS_HEIGHT: u32 = 3;
const ROW_DIAG_V: f32 = 0.5 / PROBE_ATLAS_HEIGHT as f32;
const ROW_RG_PROBE_V: f32 = 1.5 / PROBE_ATLAS_HEIGHT as f32;
const ROW_B_PROBE_V: f32 = 2.5 / PROBE_ATLAS_HEIGHT as f32;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct GlyphRampKey {
    fg: [u32; 4],
    bg: [u32; 4],
    kind: u32,
    target_is_srgb: u32,
}

impl GlyphRampKey {
    #[inline(always)]
    pub(super) fn from_quad(q: &GpuQuad, target_is_srgb: u32) -> Self {
        Self {
            fg: q.fg_color.map(f32::to_bits),
            bg: q.bg_color.map(f32::to_bits),
            kind: q.kind,
            target_is_srgb,
        }
    }
}

/// Pre-swizzled BGRA (`0xFF_RR_GG_BB`) lookup table baked directly through `vs_main` + `fs_main`.
#[derive(Clone)]
pub(super) enum BakedGlyphRamp {
    /// For `kind == 1`: `0u32` marks discarded pixels; non-zero holds opaque BGRA8 `u32`.
    Grayscale([u32; 256]),
    /// For `kind == 2`: independent per-channel output bytes plus discard threshold mask.
    Subpixel {
        r: [u8; 256],
        g: [u8; 256],
        b: [u8; 256],
        alive: [bool; 256],
    },
}

pub(super) type SharedRampMap = Arc<HashMap<GlyphRampKey, BakedGlyphRamp>>;

/// Cross-frame cache of Naga-baked glyph color ramps shared lock-free with strip workers.
pub(super) struct GlyphRampCache {
    ramps: SharedRampMap,
}

impl Default for GlyphRampCache {
    fn default() -> Self {
        Self {
            ramps: Arc::new(HashMap::new()),
        }
    }
}

impl GlyphRampCache {
    /// Ensures every `kind == 1 | 2` quad referenced by `dirty_jobs` has a baked ramp and
    /// returns an immutable `Arc` snapshot for serial or parallel strip rasterization.
    pub(super) fn prepare_for_jobs(
        &mut self,
        uniforms: Uniforms,
        quads: &[GpuQuad],
        dirty_jobs: &[DirtyStripJob],
    ) -> SharedRampMap {
        let mut missing: Vec<(GlyphRampKey, &GpuQuad)> = Vec::new();
        for job in dirty_jobs {
            for &qi in &job.bucket {
                let q = &quads[qi];
                if q.kind != 1 && q.kind != 2 {
                    continue;
                }
                let key = GlyphRampKey::from_quad(q, uniforms.target_is_srgb);
                if !self.ramps.contains_key(&key)
                    && !missing.iter().any(|(existing, _)| *existing == key)
                {
                    missing.push((key, q));
                }
            }
        }
        if missing.is_empty() {
            return Arc::clone(&self.ramps);
        }

        let mut next = if self.ramps.len() + missing.len() > MAX_CACHED_RAMPS {
            self.retain_live_ramps(uniforms.target_is_srgb, quads, dirty_jobs, missing.len())
        } else {
            (*self.ramps).clone()
        };
        for (key, sample_quad) in missing {
            next.insert(key, bake_ramp_from_shader(uniforms, sample_quad));
        }
        let shared = Arc::new(next);
        self.ramps = Arc::clone(&shared);
        shared
    }

    fn retain_live_ramps(
        &self,
        target_is_srgb: u32,
        quads: &[GpuQuad],
        dirty_jobs: &[DirtyStripJob],
        missing_count: usize,
    ) -> HashMap<GlyphRampKey, BakedGlyphRamp> {
        let mut retained = HashMap::with_capacity(missing_count);
        for job in dirty_jobs {
            for &qi in &job.bucket {
                let q = &quads[qi];
                if q.kind != 1 && q.kind != 2 {
                    continue;
                }
                let key = GlyphRampKey::from_quad(q, target_is_srgb);
                if !retained.contains_key(&key)
                    && let Some(ramp) = self.ramps.get(&key)
                {
                    retained.insert(key, ramp.clone());
                }
            }
        }
        retained
    }
}

/// Static 256x3 RGBA8 probe atlas driving `fs_main` for both grayscale and translucent LCD ramps.
fn probe_ramp_atlas() -> &'static [u8] {
    static ATLAS: OnceLock<Box<[u8]>> = OnceLock::new();
    ATLAS.get_or_init(|| {
        let row_bytes = 256 * 4;
        let mut bytes = vec![0u8; row_bytes * PROBE_ATLAS_HEIGHT as usize];
        for i in 0..256usize {
            let v = i as u8;
            let col = i * 4;
            // Row 0: [i, i, i, 255]
            bytes[col..col + 4].copy_from_slice(&[v, v, v, 255]);
            // Row 1: [i, i, 255, 255] (orthogonal B=255 prevents discard when baking R/G)
            let r1 = row_bytes + col;
            bytes[r1..r1 + 4].copy_from_slice(&[v, v, 255, 255]);
            // Row 2: [255, 255, i, 255] (orthogonal R=G=255 prevents discard when baking B)
            let r2 = row_bytes * 2 + col;
            bytes[r2..r2 + 4].copy_from_slice(&[255, 255, v, 255]);
        }
        bytes.into_boxed_slice()
    })
}

fn bake_ramp_from_shader(uniforms: Uniforms, q: &GpuQuad) -> BakedGlyphRamp {
    let ctx = ShaderCtx {
        u: uniforms,
        atlas_tex: AtlasTex {
            pixels: probe_ramp_atlas(),
            width: 256,
            height: PROBE_ATLAS_HEIGHT,
        },
    };
    let mut frag = vs_main(
        &ctx,
        VertexIn {
            vid: 0,
            pos_size: Vec4f::from_array(q.pos_size),
            uv_rect: Vec4f::from_array(q.uv_rect),
            fg_color: Vec4f::from_array(q.fg_color),
            bg_color: Vec4f::from_array(q.bg_color),
            kind: q.kind,
        },
    );
    frag.uv.y = ROW_DIAG_V;

    if q.kind == 1 {
        let mut lut = [0u32; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            frag.uv.x = (i as f32 + 0.5) / 256.0;
            if let Some(src) = fs_main(&ctx, frag) {
                *slot = u32::from_le_bytes([to_u8(src.z), to_u8(src.y), to_u8(src.x), 255]);
            }
        }
        BakedGlyphRamp::Grayscale(lut)
    } else {
        let mut r = [0u8; 256];
        let mut g = [0u8; 256];
        let mut b = [0u8; 256];
        let mut alive = [false; 256];
        for i in 0..256usize {
            frag.uv.x = (i as f32 + 0.5) / 256.0;
            if let Some(src) = fs_main(&ctx, frag) {
                r[i] = to_u8(src.x);
                g[i] = to_u8(src.y);
                b[i] = to_u8(src.z);
                alive[i] = true;
            }
        }
        // Any sub-threshold coverage byte `i` (`!alive[i]`) can still render when an orthogonal
        // RGB channel in the same texel is alive. Probe rows 1 and 2 set an orthogonal channel to
        // 255 so `fs_main` evaluates the exact linear-light blend without discarding.
        if alive[255] {
            for i in 0..256usize {
                if alive[i] {
                    continue;
                }
                frag.uv.x = (i as f32 + 0.5) / 256.0;
                frag.uv.y = ROW_RG_PROBE_V;
                if let Some(src) = fs_main(&ctx, frag) {
                    r[i] = to_u8(src.x);
                    g[i] = to_u8(src.y);
                }
                frag.uv.y = ROW_B_PROBE_V;
                if let Some(src) = fs_main(&ctx, frag) {
                    b[i] = to_u8(src.z);
                }
            }
        }
        BakedGlyphRamp::Subpixel { r, g, b, alive }
    }
}

#[derive(Clone, Copy)]
pub(super) struct GlyphUvStep {
    pub(super) uv0: Vec2f,
    pub(super) uv1: Vec2f,
    pub(super) qx0: f32,
    pub(super) qy0: f32,
    pub(super) ix0: i32,
    pub(super) iy0: i32,
    pub(super) inv_w: f32,
    pub(super) inv_h: f32,
}

/// Rasterizes a `kind == 1 | 2` glyph quad directly into a BGRA8 `u32` strip buffer using
/// a Naga-baked `BakedGlyphRamp`, matching pixel-by-pixel `fs_main` bit-for-bit.
pub(super) fn rasterize_glyph_bgra_with_ramp(
    atlas: AtlasTex<'_>,
    ramp: &BakedGlyphRamp,
    rect: StripPixelRect,
    uv: GlyphUvStep,
    out_u32: &mut [u32],
) {
    if atlas.width == 0 || atlas.height == 0 {
        return;
    }
    let atlas_w = atlas.width as usize;
    let atlas_h = atlas.height as usize;
    let max_tx = (atlas.width - 1) as i32;
    let max_ty = (atlas.height - 1) as i32;
    let du_dx = (uv.uv1.x - uv.uv0.x) * uv.inv_w;
    let dv_dy = (uv.uv1.y - uv.uv0.y) * uv.inv_h;
    let tx_start = (uv.uv0.x + ((uv.ix0 as f32 + 0.5) - uv.qx0) * du_dx) * (atlas.width as f32);
    let dtx_dx = du_dx * (atlas.width as f32);
    let ty_start = (uv.uv0.y + ((uv.iy0 as f32 + 0.5) - uv.qy0) * dv_dy) * (atlas.height as f32);
    let dty_dy = dv_dy * (atlas.height as f32);
    let span_w = rect.lx1 - rect.lx0;
    let span_h = rect.ly1 - rect.ly0;

    // Fast 1:1 unscaled physical glyph path (true for all native 1x/2x glyph quads):
    // when `dtx_dx == 1.0` and pixel centers stay away from texel boundaries, `tx` simply
    // advances by +1 per pixel with zero per-pixel float arithmetic.
    let tx0_i = tx_start.floor() as i32;
    let tx_frac = tx_start - (tx0_i as f32);
    let is_one_to_one_x = (dtx_dx - 1.0).abs() < 1e-5
        && (0.05..=0.95).contains(&tx_frac)
        && tx0_i >= 0
        && (tx0_i as usize) + span_w <= atlas_w;

    let ty0_i = ty_start.floor() as i32;
    let ty_frac = ty_start - (ty0_i as f32);
    let is_one_to_one_y = (dty_dy - 1.0).abs() < 1e-5
        && (0.05..=0.95).contains(&ty_frac)
        && ty0_i >= 0
        && (ty0_i as usize) + span_h <= atlas_h;

    if is_one_to_one_x && is_one_to_one_y {
        let tx0_u = tx0_i as usize;
        let ty0_u = ty0_i as usize;
        for (row_idx, ly) in (rect.ly0..rect.ly1).enumerate() {
            let src_start = ((ty0_u + row_idx) * atlas_w + tx0_u) * 4;
            let src_slice = &atlas.pixels[src_start..src_start + span_w * 4];
            let dst_row = &mut out_u32[ly * rect.strip_w + rect.lx0..ly * rect.strip_w + rect.lx1];
            blit_row_one_to_one(ramp, src_slice, dst_row);
        }
        return;
    }

    for (row_idx, ly) in (rect.ly0..rect.ly1).enumerate() {
        let py = uv.iy0 + row_idx as i32;
        let uv_y = uv.uv0.y + ((py as f32 + 0.5) - uv.qy0) * dv_dy;
        let ty = ((uv_y * (atlas.height as f32)).floor() as i32).clamp(0, max_ty) as usize;
        let atlas_row_off = ty * atlas_w * 4;
        let dst_row = &mut out_u32[ly * rect.strip_w + rect.lx0..ly * rect.strip_w + rect.lx1];

        if is_one_to_one_x {
            let src_start = atlas_row_off + (tx0_i as usize) * 4;
            let src_slice = &atlas.pixels[src_start..src_start + span_w * 4];
            blit_row_one_to_one(ramp, src_slice, dst_row);
        } else {
            blit_row_scaled(
                ramp,
                &atlas.pixels[atlas_row_off..atlas_row_off + atlas_w * 4],
                ScaledRowStep {
                    max_tx,
                    tx_start,
                    dtx_dx,
                },
                dst_row,
            );
        }
    }
}

#[derive(Clone, Copy)]
struct ScaledRowStep {
    max_tx: i32,
    tx_start: f32,
    dtx_dx: f32,
}

#[inline(always)]
fn blit_row_one_to_one(ramp: &BakedGlyphRamp, src_rgba: &[u8], dst_row: &mut [u32]) {
    let (texels, _) = src_rgba.as_chunks::<4>();
    match ramp {
        BakedGlyphRamp::Grayscale(lut) => {
            let zero_dead = lut[0] == 0;
            for (dst_px, texel) in dst_row.iter_mut().zip(texels.iter()) {
                let c = texel[0];
                if zero_dead && c == 0 {
                    continue;
                }
                let px = lut[c as usize];
                if px != 0 {
                    *dst_px = px;
                }
            }
        }
        BakedGlyphRamp::Subpixel { r, g, b, alive } => {
            let zero_dead = !alive[0];
            for (dst_px, texel) in dst_row.iter_mut().zip(texels.iter()) {
                let (t0, t1, t2) = (texel[0], texel[1], texel[2]);
                if zero_dead && (t0 | t1 | t2) == 0 {
                    continue;
                }
                let (cr, cg, cb) = (t0 as usize, t1 as usize, t2 as usize);
                if alive[cr] || alive[cg] || alive[cb] {
                    *dst_px = u32::from_le_bytes([b[cb], g[cg], r[cr], 255]);
                }
            }
        }
    }
}

fn blit_row_scaled(
    ramp: &BakedGlyphRamp,
    atlas_row: &[u8],
    step: ScaledRowStep,
    dst_row: &mut [u32],
) {
    let mut tx_f = step.tx_start;
    match ramp {
        BakedGlyphRamp::Grayscale(lut) => {
            for dst_px in dst_row.iter_mut() {
                let tx = (tx_f.floor() as i32).clamp(0, step.max_tx) as usize;
                let px = lut[atlas_row[tx * 4] as usize];
                if px != 0 {
                    *dst_px = px;
                }
                tx_f += step.dtx_dx;
            }
        }
        BakedGlyphRamp::Subpixel { r, g, b, alive } => {
            for dst_px in dst_row.iter_mut() {
                let tx = (tx_f.floor() as i32).clamp(0, step.max_tx) as usize;
                let off = tx * 4;
                let (cr, cg, cb) = (
                    atlas_row[off] as usize,
                    atlas_row[off + 1] as usize,
                    atlas_row[off + 2] as usize,
                );
                if alive[cr] || alive[cg] || alive[cb] {
                    *dst_px = u32::from_le_bytes([b[cb], g[cg], r[cr], 255]);
                }
                tx_f += step.dtx_dx;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu_doc::{
        StripRasterInputs, StripSpec, color_to_bgra_u32, rasterize_strip, rasterize_strip_bgra,
    };
    use iced::Color;

    #[test]
    fn naga_baked_glyph_ramps_match_pixel_by_pixel_fs_main_bit_for_bit() {
        let mut atlas_pixels = vec![0u8; 16 * 16 * 4];
        // Top-left 8x8 block: grayscale coverage values covering 0..252.
        for y in 0..8usize {
            for x in 0..8usize {
                let v = ((y * 8 + x) * 4).min(255) as u8;
                let off = (y * 16 + x) * 4;
                atlas_pixels[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        // Top-right 8x8 block: asymmetric RGB LCD subpixel coverage including zero channels.
        for y in 0..8usize {
            for x in 0..8usize {
                let off = (y * 16 + (8 + x)) * 4;
                atlas_pixels[off..off + 4].copy_from_slice(&[
                    (x * 36).min(255) as u8,
                    (y * 36).min(255) as u8,
                    ((x + y) * 18).min(255) as u8,
                    255,
                ]);
            }
        }

        let paper = [0.98, 0.97, 0.95, 1.0];
        let quads = vec![
            GpuQuad {
                pos_size: [0.0, 0.0, 64.0, 64.0],
                uv_rect: [0.0; 4],
                fg_color: paper,
                bg_color: [0.0; 4],
                kind: 0,
                _pad: [0; 3],
            },
            // kind 1: dark ink on light paper (1:1 physical)
            GpuQuad {
                pos_size: [8.0, 8.0, 8.0, 8.0],
                uv_rect: [0.0, 0.0, 0.5, 0.5],
                fg_color: [0.10, 0.11, 0.13, 1.0],
                bg_color: paper,
                kind: 1,
                _pad: [0; 3],
            },
            // kind 1: translucent ink (scaled 2x)
            GpuQuad {
                pos_size: [20.0, 8.0, 16.0, 16.0],
                uv_rect: [0.0, 0.0, 0.5, 0.5],
                fg_color: [0.22, 0.35, 0.72, 0.65],
                bg_color: paper,
                kind: 1,
                _pad: [0; 3],
            },
            // kind 2: LCD subpixel RGB glyph (1:1 physical)
            GpuQuad {
                pos_size: [42.0, 8.0, 8.0, 8.0],
                uv_rect: [0.5, 0.0, 1.0, 0.5],
                fg_color: [0.12, 0.10, 0.09, 1.0],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
            // kind 1: light ink on dark bg (no stem darkening branch)
            GpuQuad {
                pos_size: [8.0, 36.0, 16.0, 16.0],
                uv_rect: [0.0; 4],
                fg_color: [0.09, 0.10, 0.12, 1.0],
                bg_color: [0.0; 4],
                kind: 0,
                _pad: [0; 3],
            },
            GpuQuad {
                pos_size: [12.0, 40.0, 8.0, 8.0],
                uv_rect: [0.0, 0.0, 0.5, 0.5],
                fg_color: [0.92, 0.91, 0.89, 1.0],
                bg_color: [0.09, 0.10, 0.12, 1.0],
                kind: 1,
                _pad: [0; 3],
            },
        ];

        let uniforms = Uniforms {
            viewport_px: Vec2f::new(64.0, 64.0),
            target_is_srgb: 0,
            _pad: 0,
        };
        let ctx = ShaderCtx {
            u: uniforms,
            atlas_tex: AtlasTex {
                pixels: &atlas_pixels,
                width: 16,
                height: 16,
            },
        };
        let spec = StripSpec {
            doc_strip_idx: 0,
            x0: 0,
            y0: 0,
            width: 64,
            height: 64,
            atlas_epoch: 0,
            scale_bits: 1.0_f32.to_bits(),
        };
        let bucket: Vec<usize> = (1..quads.len()).collect();

        // Ground truth: pixel-by-pixel Naga `vs_main` + `fs_main`.
        let expected_rgba = rasterize_strip(&ctx, spec, Some(0), &quads, &bucket);

        // Ramp-accelerated BGRA path.
        let mut ramp_cache = GlyphRampCache::default();
        let job = DirtyStripJob {
            slot: 0,
            spec,
            bucket: bucket.clone(),
        };
        let ramps = ramp_cache.prepare_for_jobs(uniforms, &quads, &[job]);
        let bg_u32 = color_to_bgra_u32(Color::from_rgba(paper[0], paper[1], paper[2], paper[3]));
        let actual_bgra = rasterize_strip_bgra(
            StripRasterInputs {
                ctx: &ctx,
                bg_u32: Some(bg_u32),
                quads: &quads,
                ramps: &ramps,
            },
            spec,
            &bucket,
        );

        for idx in 0..(64 * 64) {
            let [b, g, r, a] = actual_bgra[idx].to_le_bytes();
            let exp = [
                expected_rgba[idx * 4],
                expected_rgba[idx * 4 + 1],
                expected_rgba[idx * 4 + 2],
                expected_rgba[idx * 4 + 3],
            ];
            assert_eq!(
                [r, g, b, a],
                exp,
                "ramp mismatch at px ({}, {}): actual={:?} expected={:?}",
                idx % 64,
                idx / 64,
                [r, g, b, a],
                exp
            );
        }
    }

    fn assert_ramp_matches_strip(
        atlas_pixels: &[u8],
        atlas_dims: (u32, u32),
        quads: &[GpuQuad],
        paper: [f32; 4],
        target_is_srgb: u32,
    ) {
        let uniforms = Uniforms {
            viewport_px: Vec2f::new(64.0, 64.0),
            target_is_srgb,
            _pad: 0,
        };
        let ctx = ShaderCtx {
            u: uniforms,
            atlas_tex: AtlasTex {
                pixels: atlas_pixels,
                width: atlas_dims.0,
                height: atlas_dims.1,
            },
        };
        let spec = StripSpec {
            doc_strip_idx: 0,
            x0: 0,
            y0: 0,
            width: 64,
            height: 64,
            atlas_epoch: 0,
            scale_bits: 1.0_f32.to_bits(),
        };
        let bucket: Vec<usize> = (1..quads.len()).collect();
        let expected_rgba = rasterize_strip(&ctx, spec, Some(0), quads, &bucket);

        let mut ramp_cache = GlyphRampCache::default();
        let job = DirtyStripJob {
            slot: 0,
            spec,
            bucket: bucket.clone(),
        };
        let ramps = ramp_cache.prepare_for_jobs(uniforms, quads, &[job]);
        // For target_is_srgb == 1, background quad[0] is shaded through vs_main/fs_main so
        // read its exact pixel from expected_rgba at (0, 0) instead of raw sRGB `paper`.
        let bg_u32 = if target_is_srgb == 0 {
            color_to_bgra_u32(Color::from_rgba(paper[0], paper[1], paper[2], paper[3]))
        } else {
            u32::from_le_bytes([
                expected_rgba[2],
                expected_rgba[1],
                expected_rgba[0],
                expected_rgba[3],
            ])
        };
        let actual_bgra = rasterize_strip_bgra(
            StripRasterInputs {
                ctx: &ctx,
                bg_u32: Some(bg_u32),
                quads,
                ramps: &ramps,
            },
            spec,
            &bucket,
        );

        for idx in 0..(64 * 64) {
            let [b, g, r, a] = actual_bgra[idx].to_le_bytes();
            let exp = [
                expected_rgba[idx * 4],
                expected_rgba[idx * 4 + 1],
                expected_rgba[idx * 4 + 2],
                expected_rgba[idx * 4 + 3],
            ];
            assert_eq!(
                [r, g, b, a],
                exp,
                "ramp mismatch (target_is_srgb={target_is_srgb}) at px ({}, {}): actual={:?} expected={:?}",
                idx % 64,
                idx / 64,
                [r, g, b, a],
                exp
            );
        }
    }

    #[test]
    fn translucent_and_scaled_lcd_subpixel_ramps_match_fs_main_bit_for_bit() {
        // 8x8 atlas with asymmetric RGB coverage including sub-threshold live channels like [200, 1, 0].
        let mut atlas_pixels = vec![0u8; 8 * 8 * 4];
        let samples: [[u8; 4]; 8] = [
            [200, 1, 0, 255],
            [1, 200, 0, 255],
            [0, 1, 200, 255],
            [255, 2, 1, 255],
            [1, 1, 1, 255],
            [0, 0, 0, 255],
            [128, 3, 2, 255],
            [2, 0, 180, 255],
        ];
        for y in 0..8usize {
            for x in 0..8usize {
                let off = (y * 8 + x) * 4;
                atlas_pixels[off..off + 4].copy_from_slice(&samples[(x + y) % samples.len()]);
            }
        }

        let paper = [0.98, 0.97, 0.95, 1.0];
        let quads = vec![
            GpuQuad {
                pos_size: [0.0, 0.0, 64.0, 64.0],
                uv_rect: [0.0; 4],
                fg_color: paper,
                bg_color: [0.0; 4],
                kind: 0,
                _pad: [0; 3],
            },
            // Translucent kind == 2 (fg_color.a = 0.4 < 0.51), 1:1 physical blit
            GpuQuad {
                pos_size: [4.0, 4.0, 8.0, 8.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.08, 0.09, 0.11, 0.4],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
            // Translucent kind == 2 (fg_color.a = 0.4), scaled 2x -> exercises blit_row_scaled Subpixel
            GpuQuad {
                pos_size: [20.0, 4.0, 16.0, 16.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.08, 0.09, 0.11, 0.4],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
            // Very low alpha kind == 2 (fg_color.a = 0.05) where channels 1..=10 discard alone
            GpuQuad {
                pos_size: [4.0, 28.0, 16.0, 16.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.05, 0.10, 0.15, 0.05],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
            // Zero-alpha kind == 2 (all channels discard)
            GpuQuad {
                pos_size: [28.0, 28.0, 8.0, 8.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.1, 0.1, 0.1, 0.0],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
        ];

        assert_ramp_matches_strip(&atlas_pixels, (8, 8), &quads, paper, 0);
        assert_ramp_matches_strip(&atlas_pixels, (8, 8), &quads, paper, 1);
    }

    #[test]
    fn ramp_cache_srgb_target_matches_fs_main_for_grayscale_and_subpixel() {
        let mut atlas_pixels = vec![0u8; 8 * 8 * 4];
        for y in 0..8usize {
            for x in 0..8usize {
                let v = ((y * 8 + x) * 4).min(255) as u8;
                let off = (y * 8 + x) * 4;
                atlas_pixels[off..off + 4].copy_from_slice(&[v, v / 2, 255 - v, 255]);
            }
        }
        let paper = [0.96, 0.94, 0.90, 1.0];
        let quads = vec![
            GpuQuad {
                pos_size: [0.0, 0.0, 64.0, 64.0],
                uv_rect: [0.0; 4],
                fg_color: paper,
                bg_color: [0.0; 4],
                kind: 0,
                _pad: [0; 3],
            },
            GpuQuad {
                pos_size: [8.0, 8.0, 8.0, 8.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.12, 0.14, 0.18, 1.0],
                bg_color: paper,
                kind: 1,
                _pad: [0; 3],
            },
            GpuQuad {
                pos_size: [24.0, 8.0, 16.0, 16.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fg_color: [0.15, 0.25, 0.55, 0.35],
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
        ];
        assert_ramp_matches_strip(&atlas_pixels, (8, 8), &quads, paper, 1);
    }

    #[test]
    fn ramp_cache_overflow_retains_all_live_keys_referenced_by_dirty_jobs() {
        let uniforms = Uniforms {
            viewport_px: Vec2f::new(64.0, 64.0),
            target_is_srgb: 0,
            _pad: 0,
        };
        let spec = StripSpec {
            doc_strip_idx: 0,
            x0: 0,
            y0: 0,
            width: 64,
            height: 64,
            atlas_epoch: 0,
            scale_bits: 1.0_f32.to_bits(),
        };
        let make_glyph = |idx: usize| GpuQuad {
            pos_size: [0.0, 0.0, 8.0, 8.0],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            fg_color: [(idx as f32) / 255.0, 0.1, 0.2, 1.0],
            bg_color: [0.98, 0.97, 0.95, 1.0],
            kind: 1,
            _pad: [0; 3],
        };

        // Fill cache to exact capacity MAX_CACHED_RAMPS.
        let mut cache = GlyphRampCache::default();
        let initial_quads: Vec<GpuQuad> = (0..MAX_CACHED_RAMPS).map(make_glyph).collect();
        let initial_job = DirtyStripJob {
            slot: 0,
            spec,
            bucket: (0..initial_quads.len()).collect(),
        };
        let r0 = cache.prepare_for_jobs(uniforms, &initial_quads, &[initial_job]);
        assert_eq!(r0.len(), MAX_CACHED_RAMPS);

        // Next frame references 2 already-cached live keys (0 and 1) PLUS 1 brand-new key
        // that triggers overflow (> MAX_CACHED_RAMPS). All 3 must be present in the returned map,
        // while stale keys not referenced by this frame's dirty_jobs are evicted.
        let live_a = make_glyph(0);
        let live_b = make_glyph(1);
        let brand_new = make_glyph(MAX_CACHED_RAMPS + 5);
        let frame_quads = vec![live_a, live_b, brand_new];
        let frame_job = DirtyStripJob {
            slot: 0,
            spec,
            bucket: vec![0, 1, 2],
        };
        let r1 = cache.prepare_for_jobs(uniforms, &frame_quads, &[frame_job]);
        assert!(
            r1.contains_key(&GlyphRampKey::from_quad(&live_a, 0)),
            "live cached key 0 must not be evicted during overflow"
        );
        assert!(
            r1.contains_key(&GlyphRampKey::from_quad(&live_b, 0)),
            "live cached key 1 must not be evicted during overflow"
        );
        assert!(
            r1.contains_key(&GlyphRampKey::from_quad(&brand_new, 0)),
            "new key must be baked during overflow"
        );
        assert_eq!(r1.len(), 3, "stale keys outside dirty_jobs should be evicted");
    }
}
