//! Minimal WGSL CPU runtime supporting the Naga-generated `document_shader_cpu.rs`.

use std::ops::{Add, Div, Mul, Sub};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec2f {
    pub x: f32,
    pub y: f32,
}

impl Vec2f {
    #[inline(always)]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3f {
    #[inline(always)]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline(always)]
    pub const fn splat(v: f32) -> Self {
        Self { x: v, y: v, z: v }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec4f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vec4f {
    #[inline(always)]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline(always)]
    pub const fn from_array(a: [f32; 4]) -> Self {
        Self {
            x: a[0],
            y: a[1],
            z: a[2],
            w: a[3],
        }
    }
}

impl Add for Vec2f {
    type Output = Self;
    #[inline(always)]
    fn add(self, r: Self) -> Self {
        Self::new(self.x + r.x, self.y + r.y)
    }
}

impl Sub for Vec2f {
    type Output = Self;
    #[inline(always)]
    fn sub(self, r: Self) -> Self {
        Self::new(self.x - r.x, self.y - r.y)
    }
}

impl Mul for Vec2f {
    type Output = Self;
    #[inline(always)]
    fn mul(self, r: Self) -> Self {
        Self::new(self.x * r.x, self.y * r.y)
    }
}

impl Mul<f32> for Vec2f {
    type Output = Self;
    #[inline(always)]
    fn mul(self, r: f32) -> Self {
        Self::new(self.x * r, self.y * r)
    }
}

impl Add for Vec3f {
    type Output = Self;
    #[inline(always)]
    fn add(self, r: Self) -> Self {
        Self::new(self.x + r.x, self.y + r.y, self.z + r.z)
    }
}

impl Sub for Vec3f {
    type Output = Self;
    #[inline(always)]
    fn sub(self, r: Self) -> Self {
        Self::new(self.x - r.x, self.y - r.y, self.z - r.z)
    }
}

impl Mul for Vec3f {
    type Output = Self;
    #[inline(always)]
    fn mul(self, r: Self) -> Self {
        Self::new(self.x * r.x, self.y * r.y, self.z * r.z)
    }
}

impl Mul<f32> for Vec3f {
    type Output = Self;
    #[inline(always)]
    fn mul(self, r: f32) -> Self {
        Self::new(self.x * r, self.y * r, self.z * r)
    }
}

impl Div for Vec3f {
    type Output = Self;
    #[inline(always)]
    fn div(self, r: Self) -> Self {
        Self::new(self.x / r.x, self.y / r.y, self.z / r.z)
    }
}

/// CPU-side view into `folio_typo::GlyphAtlas`'s RGBA8 pixel buffer matching `wgpu::FilterMode::Nearest`.
#[derive(Clone, Copy)]
pub struct AtlasTex<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
}

impl<'a> AtlasTex<'a> {
    #[inline(always)]
    pub fn sample_nearest(&self, uv: Vec2f) -> Vec4f {
        const INV_255: f32 = 1.0 / 255.0;
        let max_x = self.width.saturating_sub(1) as i32;
        let max_y = self.height.saturating_sub(1) as i32;
        let tx = ((uv.x * self.width as f32).floor() as i32).clamp(0, max_x) as usize;
        let ty = ((uv.y * self.height as f32).floor() as i32).clamp(0, max_y) as usize;
        let idx = (ty * self.width as usize + tx) * 4;
        Vec4f::new(
            f32::from(self.pixels[idx]) * INV_255,
            f32::from(self.pixels[idx + 1]) * INV_255,
            f32::from(self.pixels[idx + 2]) * INV_255,
            f32::from(self.pixels[idx + 3]) * INV_255,
        )
    }
}

const POW_LUT_LEN: usize = 4096;

struct PowLuts {
    stem_076: Box<[f32]>,
    inv_gamma_24: Box<[f32]>,
    gamma_24: Box<[f32]>,
}

fn pow_luts() -> &'static PowLuts {
    static LUTS: OnceLock<PowLuts> = OnceLock::new();
    LUTS.get_or_init(|| {
        let mut stem_076 = vec![0.0_f32; POW_LUT_LEN + 2].into_boxed_slice();
        let mut inv_gamma_24 = vec![0.0_f32; POW_LUT_LEN + 2].into_boxed_slice();
        let mut gamma_24 = vec![0.0_f32; POW_LUT_LEN + 2].into_boxed_slice();
        let inv_n = 1.0 / POW_LUT_LEN as f32;
        for i in 0..=POW_LUT_LEN {
            let x = i as f32 * inv_n;
            stem_076[i] = x.powf(0.76);
            inv_gamma_24[i] = x.powf(1.0 / 2.4);
            gamma_24[i] = x.powf(2.4);
        }
        stem_076[POW_LUT_LEN + 1] = stem_076[POW_LUT_LEN];
        inv_gamma_24[POW_LUT_LEN + 1] = inv_gamma_24[POW_LUT_LEN];
        gamma_24[POW_LUT_LEN + 1] = gamma_24[POW_LUT_LEN];
        PowLuts {
            stem_076,
            inv_gamma_24,
            gamma_24,
        }
    })
}

#[inline(always)]
fn sample_unit_lut(table: &[f32], x: f32) -> f32 {
    let scaled = x.clamp(0.0, 1.0) * POW_LUT_LEN as f32;
    let idx = (scaled as usize).min(POW_LUT_LEN);
    let frac = scaled - idx as f32;
    let lo = table[idx];
    let hi = table[idx + 1];
    lo + (hi - lo) * frac
}

#[inline(always)]
fn scalar_pow(x: f32, y: f32) -> f32 {
    if (0.0..=1.0).contains(&x) {
        if (y - 0.76).abs() < 1e-6 {
            return sample_unit_lut(&pow_luts().stem_076, x);
        }
        if (y - (1.0 / 2.4)).abs() < 1e-5 {
            return sample_unit_lut(&pow_luts().inv_gamma_24, x);
        }
        if (y - 2.4).abs() < 1e-5 {
            return sample_unit_lut(&pow_luts().gamma_24, x);
        }
    }
    x.powf(y)
}

pub trait WgslPow {
    fn wgsl_pow(self, exp: Self) -> Self;
}

impl WgslPow for f32 {
    #[inline(always)]
    fn wgsl_pow(self, exp: Self) -> Self {
        scalar_pow(self, exp)
    }
}

impl WgslPow for Vec3f {
    #[inline(always)]
    fn wgsl_pow(self, exp: Self) -> Self {
        if self.x == self.y && self.y == self.z && exp.x == exp.y && exp.y == exp.z {
            return Vec3f::splat(scalar_pow(self.x, exp.x));
        }
        Vec3f::new(
            scalar_pow(self.x, exp.x),
            scalar_pow(self.y, exp.y),
            scalar_pow(self.z, exp.z),
        )
    }
}

pub trait WgslClamp {
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self;
}

impl WgslClamp for f32 {
    #[inline(always)]
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self {
        self.clamp(lo, hi)
    }
}

impl WgslClamp for Vec3f {
    #[inline(always)]
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self {
        Vec3f::new(
            self.x.clamp(lo.x, hi.x),
            self.y.clamp(lo.y, hi.y),
            self.z.clamp(lo.z, hi.z),
        )
    }
}

pub trait WgslMix<T> {
    fn wgsl_mix(self, b: Self, t: T) -> Self;
}

impl WgslMix<Vec2f> for Vec2f {
    #[inline(always)]
    fn wgsl_mix(self, b: Self, t: Vec2f) -> Self {
        Vec2f::new(
            self.x + (b.x - self.x) * t.x,
            self.y + (b.y - self.y) * t.y,
        )
    }
}

impl WgslMix<Vec3f> for Vec3f {
    #[inline(always)]
    fn wgsl_mix(self, b: Self, t: Vec3f) -> Self {
        Vec3f::new(
            self.x + (b.x - self.x) * t.x,
            self.y + (b.y - self.y) * t.y,
            self.z + (b.z - self.z) * t.z,
        )
    }
}

#[inline(always)]
pub fn wgsl_select<T>(false_val: T, true_val: T, cond: bool) -> T {
    if cond { true_val } else { false_val }
}

#[inline(always)]
pub fn wgsl_pow<T: WgslPow>(x: T, y: T) -> T {
    x.wgsl_pow(y)
}

#[inline(always)]
pub fn wgsl_clamp<T: WgslClamp>(x: T, lo: T, hi: T) -> T {
    x.wgsl_clamp(lo, hi)
}

#[inline(always)]
pub fn wgsl_mix<T: WgslMix<U>, U>(a: T, b: T, t: U) -> T {
    a.wgsl_mix(b, t)
}

#[inline(always)]
pub fn wgsl_max(a: f32, b: f32) -> f32 {
    a.max(b)
}

#[inline(always)]
pub fn wgsl_abs(a: f32) -> f32 {
    a.abs()
}

#[inline(always)]
pub fn wgsl_sin(a: f32) -> f32 {
    a.sin()
}

#[inline(always)]
pub fn wgsl_cos(a: f32) -> f32 {
    a.cos()
}

#[inline(always)]
pub fn wgsl_sqrt(a: f32) -> f32 {
    a.sqrt()
}

#[inline(always)]
pub fn wgsl_smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
pub fn wgsl_dot(a: Vec3f, b: Vec3f) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

include!(concat!(env!("OUT_DIR"), "/document_shader_cpu.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow_luts_match_exact_powf_within_half_ulps_of_8bit_srgb() {
        for step in 0..=10_000 {
            let x = step as f32 / 10_000.0;
            let got_stem = scalar_pow(x, 0.76);
            let want_stem = x.powf(0.76);
            assert!(
                (got_stem - want_stem).abs() < 2e-4,
                "stem_076 mismatch at x={x}: got={got_stem}, want={want_stem}"
            );

            let got_srgb = 1.055 * scalar_pow(x, 1.0 / 2.4) - 0.055;
            let want_srgb = 1.055 * x.powf(1.0 / 2.4) - 0.055;
            if x > 0.003_130_8 {
                let got_u8 = (got_srgb.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                let want_u8 = (want_srgb.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                assert_eq!(
                    got_u8, want_u8,
                    "linear_to_srgb LUT mismatch at x={x}: got={got_u8}, want={want_u8}"
                );
            }
            let got_lin = scalar_pow(x, 2.4);
            let want_lin = x.powf(2.4);
            assert!(
                (got_lin - want_lin).abs() < 1e-4,
                "gamma_24 mismatch at x={x}: got={got_lin}, want={want_lin}"
            );
            assert_eq!(
                Vec3f::splat(x).wgsl_pow(Vec3f::splat(0.76)),
                Vec3f::splat(got_stem)
            );
        }

        // Exact LUT boundary check at the second-to-last knot (2047/2048).
        let knot = (POW_LUT_LEN - 1) as f32 / POW_LUT_LEN as f32;
        assert!((scalar_pow(knot, 0.76) - knot.powf(0.76)).abs() < 1e-6);
        assert!((scalar_pow(knot, 1.0 / 2.4) - knot.powf(1.0 / 2.4)).abs() < 1e-6);
        assert!((scalar_pow(knot, 2.4) - knot.powf(2.4)).abs() < 1e-6);

        // Exponents outside the three LUT constants must use exact `powf`, never a LUT.
        assert!((scalar_pow(0.5, 3.0) - 0.5_f32.powf(3.0)).abs() < 1e-6);
        assert!((scalar_pow(0.5, -2.4) - 0.5_f32.powf(-2.4)).abs() < 1e-5);
        assert!((scalar_pow(0.5, 0.0) - 1.0).abs() < 1e-6);

        // Non-uniform Vec3f inputs and exponents must preserve distinct per-channel outputs.
        for (v, e) in [
            (Vec3f::new(0.2, 0.5, 0.8), Vec3f::splat(2.4)),
            (Vec3f::new(0.2, 0.2, 0.8), Vec3f::splat(2.4)),
            (Vec3f::new(0.2, 0.8, 0.8), Vec3f::splat(2.4)),
            (Vec3f::splat(0.5), Vec3f::new(1.0, 2.0, 3.0)),
            (Vec3f::splat(0.5), Vec3f::new(2.0, 2.0, 3.0)),
            (Vec3f::splat(0.5), Vec3f::new(1.0, 3.0, 3.0)),
        ] {
            let got = v.wgsl_pow(e);
            assert!((got.x - v.x.powf(e.x)).abs() < 1e-4);
            assert!((got.y - v.y.powf(e.y)).abs() < 1e-4);
            assert!((got.z - v.z.powf(e.z)).abs() < 1e-4);
        }
    }
}
