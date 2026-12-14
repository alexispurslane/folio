//! Minimal WGSL CPU runtime supporting the Naga-generated `document_shader_cpu.rs`.

use std::ops::{Add, Div, Mul, Sub};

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
        if self.width == 0 || self.height == 0 {
            return Vec4f::default();
        }
        let needed = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        if self.pixels.len() < needed {
            return Vec4f::default();
        }
        const INV_255: f32 = 1.0 / 255.0;
        let max_x = (self.width - 1) as i32;
        let max_y = (self.height - 1) as i32;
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

#[inline(always)]
fn scalar_pow(x: f32, y: f32) -> f32 {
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
        Vec3f::new(
            scalar_pow(self.x, exp.x),
            scalar_pow(self.y, exp.y),
            scalar_pow(self.z, exp.z),
        )
    }
}

#[inline(always)]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    // Matches WGSL `clamp(x, lo, hi) == min(max(x, lo), hi)` without panicking on `lo > hi` or NaN.
    let above_lo = f32::max(x, lo);
    f32::min(above_lo, hi)
}

pub trait WgslClamp {
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self;
}

impl WgslClamp for f32 {
    #[inline(always)]
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self {
        clamp_f32(self, lo, hi)
    }
}

impl WgslClamp for Vec3f {
    #[inline(always)]
    fn wgsl_clamp(self, lo: Self, hi: Self) -> Self {
        Vec3f::new(
            clamp_f32(self.x, lo.x, hi.x),
            clamp_f32(self.y, lo.y, hi.y),
            clamp_f32(self.z, lo.z, hi.z),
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
    let t = clamp_f32((x - edge0) / (edge1 - edge0), 0.0, 1.0);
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
    fn scalar_pow_and_vec3_pow_match_exact_powf() {
        for step in 0..=1_000 {
            let x = step as f32 / 1_000.0;
            for exp in [0.76_f32, 1.0 / 2.4, 2.4, 3.0, -0.5, 0.0] {
                let got = scalar_pow(x, exp);
                let want = x.powf(exp);
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "scalar_pow mismatch at x={x}, exp={exp}: got={got}, want={want}"
                );
            }
            assert_eq!(
                Vec3f::splat(x).wgsl_pow(Vec3f::splat(0.76)),
                Vec3f::splat(x.powf(0.76))
            );
        }

        // Non-uniform Vec3f inputs and exponents must preserve exact per-channel powf.
        for (v, e) in [
            (Vec3f::new(0.2, 0.5, 0.8), Vec3f::splat(2.4)),
            (Vec3f::new(0.2, 0.2, 0.8), Vec3f::splat(0.76)),
            (Vec3f::new(0.2, 0.8, 0.8), Vec3f::splat(1.0 / 2.4)),
            (Vec3f::splat(0.5), Vec3f::new(1.0, 2.0, 3.0)),
            (Vec3f::splat(0.5), Vec3f::new(2.0, 2.0, 3.0)),
            (Vec3f::splat(0.5), Vec3f::new(1.0, 3.0, 3.0)),
        ] {
            let got = v.wgsl_pow(e);
            assert_eq!(got.x.to_bits(), v.x.powf(e.x).to_bits());
            assert_eq!(got.y.to_bits(), v.y.powf(e.y).to_bits());
            assert_eq!(got.z.to_bits(), v.z.powf(e.z).to_bits());
        }
    }

    #[test]
    fn sample_nearest_returns_zero_for_empty_or_undersized_atlas() {
        let empty = AtlasTex {
            pixels: &[],
            width: 0,
            height: 0,
        };
        assert_eq!(empty.sample_nearest(Vec2f::new(0.5, 0.5)), Vec4f::default());

        let zero_w = AtlasTex {
            pixels: &[255, 128, 64, 255],
            width: 0,
            height: 1,
        };
        assert_eq!(zero_w.sample_nearest(Vec2f::new(0.5, 0.5)), Vec4f::default());

        let zero_h = AtlasTex {
            pixels: &[255, 128, 64, 255],
            width: 1,
            height: 0,
        };
        assert_eq!(zero_h.sample_nearest(Vec2f::new(0.5, 0.5)), Vec4f::default());

        let short = AtlasTex {
            pixels: &[255, 128],
            width: 1,
            height: 1,
        };
        assert_eq!(short.sample_nearest(Vec2f::new(0.5, 0.5)), Vec4f::default());
    }

    #[test]
    fn wgsl_clamp_handles_normal_inverted_and_nan_bounds_without_panicking() {
        assert_eq!(wgsl_clamp(0.5_f32, 0.0, 1.0), 0.5);
        assert_eq!(wgsl_clamp(-0.5_f32, 0.0, 1.0), 0.0);
        assert_eq!(wgsl_clamp(1.5_f32, 0.0, 1.0), 1.0);

        // Inverted bounds (lo > hi): WGSL clamp(x, lo, hi) == min(max(x, lo), hi) == hi.
        assert_eq!(wgsl_clamp(0.5_f32, 1.0, 0.0), 0.0);
        assert_eq!(wgsl_clamp(2.0_f32, 1.0, 0.0), 0.0);

        // NaN inputs or bounds must never panic and must follow IEEE min/max semantics.
        assert_eq!(wgsl_clamp(f32::NAN, 0.0, 1.0), 0.0);
        assert_eq!(wgsl_clamp(0.5_f32, f32::NAN, 1.0), 0.5);
        assert_eq!(wgsl_clamp(0.5_f32, 0.0, f32::NAN), 0.5);

        let v = wgsl_clamp(
            Vec3f::new(0.5, f32::NAN, 2.0),
            Vec3f::new(1.0, 0.25, f32::NAN),
            Vec3f::new(0.0, 0.75, 1.0),
        );
        assert_eq!(v, Vec3f::new(0.0, 0.25, 1.0));
    }
}
