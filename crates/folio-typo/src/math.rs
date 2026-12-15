//! Pure-Rust LaTeX math parser and OpenType `MATH` table layout engine using STIX Two Math.

use skrifa::instance::{LocationRef, Size as SkrifaSize};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Positioned glyph inside a laid-out mathematical formula (coordinates relative to formula
/// origin, with `y = 0` at the formula baseline and positive Y downward).
#[derive(Debug, Clone, PartialEq)]
pub struct MathGlyph {
    /// Non-zero stable font identifier for [`crate::GlyphRequest::font_id`].
    pub font_id: u64,
    pub font_data: Arc<Vec<u8>>,
    pub font_index: u32,
    pub font_size: f32,
    pub glyph_id: u32,
    pub x: f32,
    pub y: f32,
}

/// Horizontal or vertical rule (fraction bar, radical overbar) inside a formula.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathRule {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Complete positioned output of laying out a LaTeX math expression.
#[derive(Debug, Clone)]
pub struct MathLayout {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub glyphs: Vec<MathGlyph>,
    pub rules: Vec<MathRule>,
}

impl MathLayout {
    pub fn total_height(&self) -> f32 {
        self.ascent + self.descent
    }

    fn shift(&mut self, dx: f32, dy: f32) {
        for g in &mut self.glyphs {
            g.x += dx;
            g.y += dy;
        }
        for r in &mut self.rules {
            r.x += dx;
            r.y += dy;
        }
    }
}

/// Scaled OpenType `MATH` table constants for one font size.
#[derive(Debug, Clone, Copy)]
struct ScaledMathConstants {
    axis_height: f32,
    fraction_rule_thickness: f32,
    fraction_num_shift_up: f32,
    fraction_den_shift_down: f32,
    fraction_num_gap_min: f32,
    fraction_den_gap_min: f32,
    superscript_shift_up: f32,
    subscript_shift_down: f32,
    space_after_script: f32,
    radical_rule_thickness: f32,
    radical_vertical_gap: f32,
    radical_extra_ascender: f32,
    script_scale: f32,
}

impl ScaledMathConstants {
    fn read_from_font(font: &FontRef<'_>, font_size: f32, display_style: bool) -> Self {
        let upem = font
            .head()
            .map(|h| f32::from(h.units_per_em()))
            .unwrap_or(1000.0)
            .max(1.0);
        let scale = font_size / upem;

        if let Ok(math) = font.math()
            && let Ok(c) = math.math_constants()
        {
            let s = |v: i16| f32::from(v) * scale;
            let script_pct = f32::from(c.script_percent_scale_down()).clamp(50.0, 90.0) / 100.0;
            return Self {
                axis_height: s(c.axis_height().value().to_i16()),
                fraction_rule_thickness: s(c.fraction_rule_thickness().value().to_i16()).max(1.0),
                fraction_num_shift_up: if display_style {
                    s(c.fraction_numerator_display_style_shift_up()
                        .value()
                        .to_i16())
                } else {
                    s(c.fraction_numerator_shift_up().value().to_i16())
                },
                fraction_den_shift_down: if display_style {
                    s(c.fraction_denominator_display_style_shift_down()
                        .value()
                        .to_i16())
                } else {
                    s(c.fraction_denominator_shift_down().value().to_i16())
                },
                fraction_num_gap_min: if display_style {
                    s(c.fraction_num_display_style_gap_min().value().to_i16())
                } else {
                    s(c.fraction_numerator_gap_min().value().to_i16())
                },
                fraction_den_gap_min: if display_style {
                    s(c.fraction_denom_display_style_gap_min().value().to_i16())
                } else {
                    s(c.fraction_denominator_gap_min().value().to_i16())
                },
                superscript_shift_up: s(c.superscript_shift_up().value().to_i16())
                    .max(font_size * 0.35),
                subscript_shift_down: s(c.subscript_shift_down().value().to_i16())
                    .max(font_size * 0.20),
                space_after_script: s(c.space_after_script().value().to_i16()).max(1.0),
                radical_rule_thickness: s(c.radical_rule_thickness().value().to_i16()).max(1.0),
                radical_vertical_gap: if display_style {
                    s(c.radical_display_style_vertical_gap().value().to_i16())
                } else {
                    s(c.radical_vertical_gap().value().to_i16())
                },
                radical_extra_ascender: s(c.radical_extra_ascender().value().to_i16()).max(1.0),
                script_scale: script_pct,
            };
        }

        // Sensible TeX fallback constants if a font lacks an OpenType MATH table.
        Self {
            axis_height: font_size * 0.25,
            fraction_rule_thickness: (font_size * 0.05).max(1.0),
            fraction_num_shift_up: font_size * 0.65,
            fraction_den_shift_down: font_size * 0.65,
            fraction_num_gap_min: font_size * 0.15,
            fraction_den_gap_min: font_size * 0.15,
            superscript_shift_up: font_size * 0.42,
            subscript_shift_down: font_size * 0.25,
            space_after_script: font_size * 0.06,
            radical_rule_thickness: (font_size * 0.05).max(1.0),
            radical_vertical_gap: font_size * 0.12,
            radical_extra_ascender: font_size * 0.08,
            script_scale: 0.70,
        }
    }
}

const MATH_CACHE_MAX_ENTRIES: usize = 512;

trait MathKeyRef {
    fn key_parts(&self) -> (&str, u32, bool);
}

impl PartialEq for dyn MathKeyRef + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key_parts() == other.key_parts()
    }
}

impl Eq for dyn MathKeyRef + '_ {}

impl Hash for dyn MathKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key_parts().hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MathCacheKey {
    tex: String,
    font_size_bits: u32,
    display_style: bool,
}

impl MathKeyRef for MathCacheKey {
    fn key_parts(&self) -> (&str, u32, bool) {
        (self.tex.as_str(), self.font_size_bits, self.display_style)
    }
}

impl Hash for MathCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key_parts().hash(state);
    }
}

impl<'a> Borrow<dyn MathKeyRef + 'a> for MathCacheKey {
    fn borrow(&self) -> &(dyn MathKeyRef + 'a) {
        self
    }
}

struct MathCacheKeyLookup<'a> {
    tex: &'a str,
    font_size_bits: u32,
    display_style: bool,
}

impl MathKeyRef for MathCacheKeyLookup<'_> {
    fn key_parts(&self) -> (&str, u32, bool) {
        (self.tex, self.font_size_bits, self.display_style)
    }
}

struct CachedMathLayout {
    last_used: AtomicU64,
    layout: Arc<MathLayout>,
}

#[derive(Default)]
struct MathLayoutCache {
    entries: HashMap<MathCacheKey, CachedMathLayout>,
    clock: AtomicU64,
}

/// Pure-Rust OpenType `MATH` layout engine backed by a MATH-table font (`STIXTwoMath-Regular.otf`).
#[derive(Clone)]
pub struct MathLayoutEngine {
    font_id: u64,
    font_data: Arc<Vec<u8>>,
    font_index: u32,
    cache: Arc<RwLock<MathLayoutCache>>,
}

const MAX_TEX_DEPTH: usize = 64;

struct MathLayoutCtx<'a> {
    font: &'a FontRef<'a>,
    font_size: f32,
    display_style: bool,
    c: ScaledMathConstants,
    depth: usize,
}

impl<'a> MathLayoutCtx<'a> {
    fn root(font: &'a FontRef<'a>, font_size: f32, display_style: bool) -> Self {
        Self {
            font,
            font_size,
            display_style,
            c: ScaledMathConstants::read_from_font(font, font_size, display_style),
            depth: 0,
        }
    }

    fn deeper(&self) -> Self {
        Self {
            font: self.font,
            font_size: self.font_size,
            display_style: self.display_style,
            c: self.c,
            depth: self.depth + 1,
        }
    }

    fn with_style(&self, font_size: f32, display_style: bool) -> Self {
        let c = if self.font_size.to_bits() == font_size.to_bits()
            && self.display_style == display_style
        {
            self.c
        } else {
            ScaledMathConstants::read_from_font(self.font, font_size, display_style)
        };
        Self {
            font: self.font,
            font_size,
            display_style,
            c,
            depth: self.depth + 1,
        }
    }
}

impl MathLayoutEngine {
    pub fn new(font_data: Arc<Vec<u8>>, font_index: u32) -> Self {
        let cloned = Arc::clone(&font_data);
        let arc: Arc<dyn AsRef<[u8]> + Send + Sync> = cloned;
        let blob = fontique::Blob::new(arc);
        let font_id = crate::atlas::blob_font_id(&blob);
        Self {
            font_id,
            font_data,
            font_index,
            cache: Arc::new(RwLock::new(MathLayoutCache::default())),
        }
    }

    /// Reads whether the underlying font carries a valid OpenType `MATH` table.
    pub fn has_math_table(&self) -> bool {
        FontRef::from_index(&self.font_data, self.font_index)
            .ok()
            .and_then(|f| f.math().ok())
            .is_some()
    }

    /// Parses and lays out `tex` at `font_size` in either `display_style` (`$$...$$`) or inline
    /// (`$...$`), returning a shared cached `Arc<MathLayout>` on repeat hits.
    pub fn layout_cached(&self, tex: &str, font_size: f32, display_style: bool) -> Arc<MathLayout> {
        let font_size = if font_size.is_finite() {
            font_size.clamp(1.0, 512.0)
        } else {
            16.0
        };
        let font_size_bits = font_size.to_bits();
        let lookup = MathCacheKeyLookup {
            tex,
            font_size_bits,
            display_style,
        };
        if let Ok(cache) = self.cache.read()
            && let Some(entry) = cache.entries.get(&lookup as &dyn MathKeyRef)
        {
            let tick = cache.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            entry.last_used.store(tick, Ordering::Relaxed);
            return Arc::clone(&entry.layout);
        }
        let built = Arc::new(self.layout_uncached(tex, font_size, display_style));
        let key = MathCacheKey {
            tex: tex.to_owned(),
            font_size_bits,
            display_style,
        };
        if let Ok(mut cache) = self.cache.write() {
            let tick = cache.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if !cache.entries.contains_key(&key) && cache.entries.len() >= MATH_CACHE_MAX_ENTRIES {
                let mut ages: Vec<(MathCacheKey, u64)> = cache
                    .entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.last_used.load(Ordering::Relaxed)))
                    .collect();
                ages.sort_unstable_by_key(|&(_, t)| t);
                let drop_count = ages.len() / 4;
                for (old_k, _) in ages.into_iter().take(drop_count.max(1)) {
                    cache.entries.remove(&old_k);
                }
            }
            cache.entries.insert(
                key,
                CachedMathLayout {
                    last_used: AtomicU64::new(tick),
                    layout: Arc::clone(&built),
                },
            );
        }
        built
    }

    /// Parses and lays out `tex` at `font_size` in either `display_style` (`$$...$$`) or inline (`$...$`).
    pub fn layout(&self, tex: &str, font_size: f32, display_style: bool) -> MathLayout {
        (*self.layout_cached(tex, font_size, display_style)).clone()
    }

    fn layout_uncached(&self, tex: &str, font_size: f32, display_style: bool) -> MathLayout {
        let Ok(font) = FontRef::from_index(&self.font_data, self.font_index) else {
            return MathLayout {
                width: 0.0,
                ascent: font_size * 0.8,
                descent: font_size * 0.2,
                glyphs: Vec::new(),
                rules: Vec::new(),
            };
        };
        let nodes = parse_tex(tex);
        let ctx = MathLayoutCtx::root(&font, font_size, display_style);
        self.layout_seq(&ctx, &nodes)
    }

    fn layout_seq(&self, ctx: &MathLayoutCtx<'_>, nodes: &[MathNode]) -> MathLayout {
        let mut out = MathLayout {
            width: 0.0,
            ascent: ctx.font_size * 0.70,
            descent: ctx.font_size * 0.20,
            glyphs: Vec::new(),
            rules: Vec::new(),
        };
        if ctx.depth >= MAX_TEX_DEPTH {
            return out;
        }

        for (i, node) in nodes.iter().enumerate() {
            let mut part = self.layout_node(ctx, node);
            let pad_left = if i > 0 && is_spaced_operator(node) {
                ctx.font_size * 0.22
            } else {
                0.0
            };
            let pad_right = if is_spaced_operator(node) && i + 1 < nodes.len() {
                ctx.font_size * 0.22
            } else {
                0.0
            };
            part.shift(out.width + pad_left, 0.0);
            out.width += pad_left + part.width + pad_right;
            out.ascent = out.ascent.max(part.ascent);
            out.descent = out.descent.max(part.descent);
            out.glyphs.extend(part.glyphs);
            out.rules.extend(part.rules);
        }

        out
    }

    fn layout_node(&self, ctx: &MathLayoutCtx<'_>, node: &MathNode) -> MathLayout {
        if ctx.depth >= MAX_TEX_DEPTH {
            return MathLayout {
                width: 0.0,
                ascent: ctx.font_size * 0.70,
                descent: ctx.font_size * 0.20,
                glyphs: Vec::new(),
                rules: Vec::new(),
            };
        }
        match node {
            MathNode::Char { ch, italic } => {
                let mapped = if *italic { to_math_italic(*ch) } else { *ch };
                self.layout_single_char(ctx.font, mapped, *ch, ctx.font_size)
            }
            MathNode::Text(s) => {
                let seq: Vec<MathNode> = s
                    .chars()
                    .map(|ch| MathNode::Char { ch, italic: false })
                    .collect();
                self.layout_seq(&ctx.deeper(), &seq)
            }
            MathNode::BigOp(ch) => {
                let size = if ctx.display_style {
                    ctx.font_size * 1.45
                } else {
                    ctx.font_size * 1.15
                };
                self.layout_single_char(ctx.font, *ch, *ch, size)
            }
            MathNode::Group(inner) => self.layout_seq(&ctx.deeper(), inner),
            MathNode::Scripts { base, sub, sup } => {
                self.layout_scripts(ctx, base, sub.as_deref(), sup.as_deref())
            }
            MathNode::Frac { num, den } => self.layout_frac(ctx, num, den),
            MathNode::Sqrt { index, radicand } => {
                self.layout_sqrt(ctx, index.as_deref(), radicand)
            }
            MathNode::Delimited { left, right, inner } => {
                self.layout_delimited(ctx, *left, *right, inner)
            }
            MathNode::Matrix { left, right, rows } => self.layout_matrix(ctx, *left, *right, rows),
        }
    }

    fn layout_scripts(
        &self,
        ctx: &MathLayoutCtx<'_>,
        base: &MathNode,
        sub: Option<&MathNode>,
        sup: Option<&MathNode>,
    ) -> MathLayout {
        let base_box = self.layout_node(&ctx.deeper(), base);
        let is_limits_op = matches!(base, MathNode::BigOp('∑' | '∏'));

        if is_limits_op && ctx.display_style {
            self.layout_display_limits(ctx, base_box, sub, sup)
        } else {
            self.layout_side_scripts(ctx, base_box, sub, sup)
        }
    }

    fn layout_display_limits(
        &self,
        ctx: &MathLayoutCtx<'_>,
        mut base_box: MathLayout,
        sub: Option<&MathNode>,
        sup: Option<&MathNode>,
    ) -> MathLayout {
        let script_size = (ctx.font_size * ctx.c.script_scale).max(8.0);
        let script_ctx = ctx.with_style(script_size, false);
        // Display limits above and below large operators (e.g. \sum_{i=1}^{n}).
        let mut sub_box = sub.map(|n| self.layout_node(&script_ctx, n));
        let mut sup_box = sup.map(|n| self.layout_node(&script_ctx, n));

        let total_w = base_box
            .width
            .max(sub_box.as_ref().map_or(0.0, |b| b.width))
            .max(sup_box.as_ref().map_or(0.0, |b| b.width));

        let base_dx = (total_w - base_box.width) * 0.5;
        base_box.shift(base_dx, 0.0);

        let mut out = MathLayout {
            width: total_w + ctx.c.space_after_script,
            ascent: base_box.ascent,
            descent: base_box.descent,
            glyphs: base_box.glyphs,
            rules: base_box.rules,
        };

        if let Some(ref mut sb) = sub_box {
            let dy = base_box.descent + sb.ascent + ctx.font_size * 0.12;
            let dx = (total_w - sb.width) * 0.5;
            sb.shift(dx, dy);
            out.descent = out.descent.max(dy + sb.descent);
            out.glyphs.append(&mut sb.glyphs);
            out.rules.append(&mut sb.rules);
        }
        if let Some(ref mut sp) = sup_box {
            let dy = -(base_box.ascent + sp.descent + ctx.font_size * 0.12);
            let dx = (total_w - sp.width) * 0.5;
            sp.shift(dx, dy);
            out.ascent = out.ascent.max(-dy + sp.ascent);
            out.glyphs.append(&mut sp.glyphs);
            out.rules.append(&mut sp.rules);
        }
        out
    }

    fn layout_side_scripts(
        &self,
        ctx: &MathLayoutCtx<'_>,
        base_box: MathLayout,
        sub: Option<&MathNode>,
        sup: Option<&MathNode>,
    ) -> MathLayout {
        let script_size = (ctx.font_size * ctx.c.script_scale).max(8.0);
        let script_ctx = ctx.with_style(script_size, false);
        // Standard right-side subscript and superscript positioning.
        let script_x = base_box.width + ctx.font_size * 0.04;
        let mut extra_w = 0.0_f32;
        let mut out = MathLayout {
            width: base_box.width,
            ascent: base_box.ascent,
            descent: base_box.descent,
            glyphs: base_box.glyphs,
            rules: base_box.rules,
        };

        if let Some(sub_node) = sub {
            let mut sb = self.layout_node(&script_ctx, sub_node);
            let dy = ctx.c.subscript_shift_down;
            sb.shift(script_x, dy);
            extra_w = extra_w.max(sb.width);
            out.descent = out.descent.max(dy + sb.descent);
            out.glyphs.extend(sb.glyphs);
            out.rules.extend(sb.rules);
        }
        if let Some(sup_node) = sup {
            let mut sp = self.layout_node(&script_ctx, sup_node);
            let dy = -ctx.c.superscript_shift_up;
            sp.shift(script_x, dy);
            extra_w = extra_w.max(sp.width);
            out.ascent = out.ascent.max(-dy + sp.ascent);
            out.glyphs.extend(sp.glyphs);
            out.rules.extend(sp.rules);
        }

        out.width = script_x + extra_w + ctx.c.space_after_script;
        out
    }

    fn layout_frac(&self, ctx: &MathLayoutCtx<'_>, num: &MathNode, den: &MathNode) -> MathLayout {
        let child_size = if ctx.display_style {
            ctx.font_size * 0.92
        } else {
            ctx.font_size * ctx.c.script_scale
        };
        let child_ctx = ctx.with_style(child_size, false);
        let mut num_box = self.layout_node(&child_ctx, num);
        let mut den_box = self.layout_node(&child_ctx, den);

        let bar_w = num_box.width.max(den_box.width) + ctx.font_size * 0.20;
        let rule_y = -ctx.c.axis_height;
        let num_shift = ctx.c.fraction_num_shift_up.max(
            ctx.c.axis_height
                + ctx.c.fraction_rule_thickness * 0.5
                + ctx.c.fraction_num_gap_min
                + num_box.descent,
        );
        let den_shift = ctx.c.fraction_den_shift_down.max(
            -ctx.c.axis_height
                + ctx.c.fraction_rule_thickness * 0.5
                + ctx.c.fraction_den_gap_min
                + den_box.ascent,
        );

        num_box.shift((bar_w - num_box.width) * 0.5, -num_shift);
        den_box.shift((bar_w - den_box.width) * 0.5, den_shift);

        let mut glyphs = num_box.glyphs;
        glyphs.extend(den_box.glyphs);
        let mut rules = num_box.rules;
        rules.extend(den_box.rules);
        rules.push(MathRule {
            x: 0.0,
            y: rule_y - ctx.c.fraction_rule_thickness * 0.5,
            width: bar_w,
            height: ctx.c.fraction_rule_thickness,
        });

        MathLayout {
            width: bar_w,
            ascent: num_shift + num_box.ascent,
            descent: den_shift + den_box.descent,
            glyphs,
            rules,
        }
    }

    fn layout_sqrt(
        &self,
        ctx: &MathLayoutCtx<'_>,
        index: Option<&MathNode>,
        radicand: &MathNode,
    ) -> MathLayout {
        let mut inner = self.layout_node(&ctx.deeper(), radicand);
        let rad_size = (inner.total_height() * 1.05).max(ctx.font_size * 1.08);
        let mut rad_box = self.layout_single_char(ctx.font, '√', '√', rad_size);
        let body_mid = (inner.descent - inner.ascent) * 0.5;
        let rad_mid = (rad_box.descent - rad_box.ascent) * 0.5;
        let rad_dy = (body_mid - rad_mid).clamp(-rad_size * 0.25, rad_size * 0.35);
        rad_box.shift(0.0, rad_dy);

        let mut left_pad = 0.0_f32;
        let mut glyphs = Vec::new();
        let mut rules = Vec::new();
        let mut extra_ascent = 0.0_f32;
        if let Some(idx_node) = index {
            let deg_size = (ctx.font_size * ctx.c.script_scale * 0.85).max(7.0);
            let deg_ctx = ctx.with_style(deg_size, false);
            let mut deg_box = self.layout_node(&deg_ctx, idx_node);
            let deg_dy = -(rad_box.ascent * 0.55).max(ctx.font_size * 0.45);
            deg_box.shift(0.0, deg_dy);
            left_pad = (deg_box.width - rad_box.width * 0.35).max(0.0);
            extra_ascent = -deg_dy + deg_box.ascent;
            glyphs.extend(deg_box.glyphs);
            rules.extend(deg_box.rules);
        }

        rad_box.shift(left_pad, 0.0);
        let rad_ascent = (rad_box.ascent - rad_dy).max(inner.ascent);
        let rad_descent = (rad_box.descent + rad_dy).max(0.0);
        let bar_y = -(rad_ascent - ctx.c.radical_rule_thickness * 0.5)
            .max(inner.ascent + ctx.c.radical_vertical_gap);
        let rad_right = left_pad + rad_box.width;
        inner.shift(rad_right, 0.0);

        glyphs.extend(rad_box.glyphs);
        glyphs.extend(inner.glyphs);
        rules.extend(inner.rules);
        rules.push(MathRule {
            x: rad_right - ctx.font_size * 0.04,
            y: bar_y,
            width: inner.width + ctx.font_size * 0.14,
            height: ctx.c.radical_rule_thickness,
        });

        MathLayout {
            width: rad_right + inner.width + ctx.font_size * 0.14,
            ascent: ((-bar_y) + ctx.c.radical_extra_ascender).max(extra_ascent),
            descent: inner.descent.max(rad_descent),
            glyphs,
            rules,
        }
    }

    fn layout_delimited(
        &self,
        ctx: &MathLayoutCtx<'_>,
        left: char,
        right: char,
        inner: &[MathNode],
    ) -> MathLayout {
        let mut body = self.layout_seq(&ctx.deeper(), inner);
        let delim_size = (body.total_height() * 0.95).max(ctx.font_size);
        let mut l_box = self.layout_single_char(ctx.font, left, left, delim_size);
        let mut r_box = self.layout_single_char(ctx.font, right, right, delim_size);
        let body_mid = (body.descent - body.ascent) * 0.5;
        let l_dy = body_mid - (l_box.descent - l_box.ascent) * 0.5;
        let r_dy = body_mid - (r_box.descent - r_box.ascent) * 0.5;

        l_box.shift(0.0, l_dy);
        body.shift(l_box.width, 0.0);
        r_box.shift(l_box.width + body.width, r_dy);

        let l_asc = (l_box.ascent - l_dy).max(0.0);
        let l_desc = (l_box.descent + l_dy).max(0.0);
        let r_asc = (r_box.ascent - r_dy).max(0.0);
        let r_desc = (r_box.descent + r_dy).max(0.0);

        let mut glyphs = l_box.glyphs;
        glyphs.extend(body.glyphs);
        glyphs.extend(r_box.glyphs);

        MathLayout {
            width: l_box.width + body.width + r_box.width,
            ascent: body.ascent.max(l_asc).max(r_asc),
            descent: body.descent.max(l_desc).max(r_desc),
            glyphs,
            rules: body.rules,
        }
    }

    fn layout_matrix(
        &self,
        ctx: &MathLayoutCtx<'_>,
        left: Option<char>,
        right: Option<char>,
        rows: &[Vec<Vec<MathNode>>],
    ) -> MathLayout {
        let cell_size = ctx.font_size * 0.92;
        let cell_ctx = ctx.with_style(cell_size, false);
        let row_gap = ctx.font_size * 0.35;
        let col_gap = ctx.font_size * 0.70;

        let mut cell_grid: Vec<Vec<MathLayout>> = Vec::with_capacity(rows.len());
        let mut num_cols = 0usize;
        for row in rows {
            let laid_row: Vec<MathLayout> = row
                .iter()
                .map(|cell| self.layout_seq(&cell_ctx, cell))
                .collect();
            num_cols = num_cols.max(laid_row.len());
            cell_grid.push(laid_row);
        }

        let mut col_widths = vec![0.0_f32; num_cols];
        let mut row_heights = Vec::with_capacity(cell_grid.len());
        for row in &cell_grid {
            let mut rh = cell_size;
            for (ci, cell) in row.iter().enumerate() {
                col_widths[ci] = col_widths[ci].max(cell.width);
                rh = rh.max(cell.total_height());
            }
            row_heights.push(rh);
        }

        let inner_w: f32 =
            col_widths.iter().sum::<f32>() + col_gap * (num_cols.saturating_sub(1) as f32);
        let inner_h: f32 = row_heights.iter().sum::<f32>()
            + row_gap * (row_heights.len().saturating_sub(1) as f32);

        let mut body = MathLayout {
            width: inner_w,
            ascent: inner_h * 0.5 + ctx.c.axis_height,
            descent: (inner_h * 0.5 - ctx.c.axis_height).max(0.0),
            glyphs: Vec::new(),
            rules: Vec::new(),
        };

        let mut y_top = -body.ascent;
        for (ri, row) in cell_grid.into_iter().enumerate() {
            let rh = row_heights[ri];
            let baseline_y = y_top + rh * 0.72;
            let mut x = 0.0_f32;
            for (ci, mut cell) in row.into_iter().enumerate() {
                let dx = x + (col_widths[ci] - cell.width) * 0.5;
                cell.shift(dx, baseline_y);
                body.glyphs.extend(cell.glyphs);
                body.rules.extend(cell.rules);
                x += col_widths[ci] + col_gap;
            }
            y_top += rh + row_gap;
        }

        let delim_size = (inner_h * 0.95).max(ctx.font_size * 1.2);
        let body_mid = (body.descent - body.ascent) * 0.5;
        let mut l_box = left.map(|ch| self.layout_single_char(ctx.font, ch, ch, delim_size));
        let mut r_box = right.map(|ch| self.layout_single_char(ctx.font, ch, ch, delim_size));

        let mut ascent = body.ascent;
        let mut descent = body.descent;
        let lx = l_box
            .as_ref()
            .map_or(0.0, |b| b.width + ctx.font_size * 0.12);
        if let Some(ref mut lb) = l_box {
            let dy = body_mid - (lb.descent - lb.ascent) * 0.5;
            lb.shift(0.0, dy);
            ascent = ascent.max(lb.ascent - dy);
            descent = descent.max(lb.descent + dy);
        }
        body.shift(lx, 0.0);
        if let Some(ref mut rb) = r_box {
            let dy = body_mid - (rb.descent - rb.ascent) * 0.5;
            rb.shift(lx + body.width + ctx.font_size * 0.12, dy);
            ascent = ascent.max(rb.ascent - dy);
            descent = descent.max(rb.descent + dy);
        }

        let mut glyphs = Vec::new();
        if let Some(lb) = l_box {
            glyphs.extend(lb.glyphs);
        }
        glyphs.extend(body.glyphs);
        let rx = r_box
            .as_ref()
            .map_or(0.0, |b| b.width + ctx.font_size * 0.12);
        if let Some(rb) = r_box {
            glyphs.extend(rb.glyphs);
        }

        MathLayout {
            width: lx + body.width + rx,
            ascent,
            descent,
            glyphs,
            rules: body.rules,
        }
    }

    fn layout_single_char(
        &self,
        font: &FontRef<'_>,
        preferred: char,
        fallback: char,
        font_size: f32,
    ) -> MathLayout {
        let cm = font.charmap();
        let gid: GlyphId = cm
            .map(preferred)
            .or_else(|| cm.map(fallback))
            .unwrap_or(GlyphId::NOTDEF);
        let metrics = font.glyph_metrics(SkrifaSize::new(font_size), LocationRef::default());
        let adv = metrics.advance_width(gid).unwrap_or(font_size * 0.55);
        let bounds = metrics.bounds(gid);
        let ascent = bounds
            .map(|b| b.y_max.max(font_size * 0.5))
            .unwrap_or(font_size * 0.72);
        let descent = bounds
            .map(|b| (-b.y_min).max(0.0))
            .unwrap_or(font_size * 0.18);

        MathLayout {
            width: adv,
            ascent,
            descent,
            glyphs: vec![MathGlyph {
                font_id: self.font_id,
                font_data: Arc::clone(&self.font_data),
                font_index: self.font_index,
                font_size,
                glyph_id: gid.to_u32(),
                x: 0.0,
                y: 0.0,
            }],
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum MathNode {
    Char {
        ch: char,
        italic: bool,
    },
    Text(String),
    BigOp(char),
    Group(Vec<MathNode>),
    Scripts {
        base: Box<MathNode>,
        sub: Option<Box<MathNode>>,
        sup: Option<Box<MathNode>>,
    },
    Frac {
        num: Box<MathNode>,
        den: Box<MathNode>,
    },
    Sqrt {
        index: Option<Box<MathNode>>,
        radicand: Box<MathNode>,
    },
    Delimited {
        left: char,
        right: char,
        inner: Vec<MathNode>,
    },
    Matrix {
        left: Option<char>,
        right: Option<char>,
        rows: Vec<Vec<Vec<MathNode>>>,
    },
}

fn is_spaced_operator(node: &MathNode) -> bool {
    matches!(
        node,
        MathNode::Char {
            ch: '+'
                | '-'
                | '−'
                | '='
                | '<'
                | '>'
                | '≤'
                | '≥'
                | '≠'
                | '≈'
                | '≡'
                | '±'
                | '×'
                | '·'
                | '→'
                | '⇒'
                | '∈',
            ..
        }
    )
}

fn to_math_italic(ch: char) -> char {
    match ch {
        'A'..='Z' => char::from_u32(0x1D434 + (ch as u32 - 'A' as u32)).unwrap_or(ch),
        'h' => '\u{210E}',
        'a'..='z' => char::from_u32(0x1D44E + (ch as u32 - 'a' as u32)).unwrap_or(ch),
        _ => ch,
    }
}

/// Recursive-descent LaTeX math parser supporting fractions, roots, scripts, Greek/math
/// commands, stretchy delimiters, and matrix environments.
fn parse_tex(src: &str) -> Vec<MathNode> {
    let mut p = TexParser {
        src,
        pos: 0,
        depth: 0,
    };
    p.parse_until(&[])
}

struct TexParser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> TexParser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn with_deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn parse_until(&mut self, stops: &[&str]) -> Vec<MathNode> {
        let mut nodes = Vec::new();
        loop {
            self.skip_ws();
            if self.pos >= self.src.len() || stops.iter().any(|s| self.rest().starts_with(s)) {
                break;
            }
            let Some(atom) = self.parse_atom() else {
                // Safety progress if an unexpected character appears.
                let Some(ch) = self.rest().chars().next() else {
                    break;
                };
                self.pos += ch.len_utf8();
                continue;
            };
            nodes.push(self.parse_scripts(atom));
        }
        nodes
    }

    /// Attaches any trailing `_` and `^` scripts to `base` in either order.
    fn parse_scripts(&mut self, base: MathNode) -> MathNode {
        if self.depth >= MAX_TEX_DEPTH {
            return base;
        }
        let mut sub: Option<Box<MathNode>> = None;
        let mut sup: Option<Box<MathNode>> = None;
        loop {
            self.skip_ws();
            if self.rest().starts_with('_') && sub.is_none() {
                self.pos += 1;
                sub = self.with_deeper(Self::parse_atom).map(Box::new);
            } else if self.rest().starts_with('^') && sup.is_none() {
                self.pos += 1;
                sup = self.with_deeper(Self::parse_atom).map(Box::new);
            } else {
                break;
            }
        }
        if sub.is_some() || sup.is_some() {
            MathNode::Scripts {
                base: Box::new(base),
                sub,
                sup,
            }
        } else {
            base
        }
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        self.skip_ws();
        let ch = self.rest().chars().next()?;
        match ch {
            '{' => {
                self.pos += 1;
                if self.depth >= MAX_TEX_DEPTH {
                    return Some(MathNode::Char { ch: '{', italic: false });
                }
                let inner = self.with_deeper(|p| p.parse_until(&["}"]));
                if self.rest().starts_with('}') {
                    self.pos += 1;
                }
                Some(MathNode::Group(inner))
            }
            '}' => None,
            '\\' => self.parse_command(),
            '-' => {
                self.pos += 1;
                Some(MathNode::Char {
                    ch: '−',
                    italic: false,
                })
            }
            c if c.is_ascii_alphabetic() => {
                self.pos += c.len_utf8();
                Some(MathNode::Char {
                    ch: c,
                    italic: true,
                })
            }
            c => {
                self.pos += c.len_utf8();
                Some(MathNode::Char {
                    ch: c,
                    italic: false,
                })
            }
        }
    }

    fn read_cmd_name(&mut self) -> &'a str {
        // Assumes `\` is at `self.pos`.
        self.pos += 1;
        let start = self.pos;
        if let Some(first) = self.rest().chars().next() {
            if !first.is_ascii_alphabetic() {
                self.pos += first.len_utf8();
                return &self.src[start..self.pos];
            }
            while let Some(c) = self.rest().chars().next() {
                if c.is_ascii_alphabetic() {
                    self.pos += c.len_utf8();
                } else {
                    break;
                }
            }
        }
        &self.src[start..self.pos]
    }

    fn parse_braced_text(&mut self) -> String {
        self.skip_ws();
        if !self.rest().starts_with('{') {
            return String::new();
        }
        self.pos += 1;
        let start = self.pos;
        let mut depth = 1usize;
        while let Some(c) = self.rest().chars().next() {
            self.pos += c.len_utf8();
            if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    return self.src[start..self.pos - 1].to_owned();
                }
            }
        }
        self.src[start..self.pos].to_owned()
    }

    fn parse_command(&mut self) -> Option<MathNode> {
        let cmd = self.read_cmd_name();
        match cmd {
            "frac" | "dfrac" | "tfrac" => {
                if self.depth >= MAX_TEX_DEPTH {
                    return Some(MathNode::Text(cmd.to_owned()));
                }
                let (num, den) = self.with_deeper(|p| {
                    let n = p.parse_atom().unwrap_or(MathNode::Group(Vec::new()));
                    let d = p.parse_atom().unwrap_or(MathNode::Group(Vec::new()));
                    (n, d)
                });
                Some(MathNode::Frac {
                    num: Box::new(num),
                    den: Box::new(den),
                })
            }
            "sqrt" => {
                if self.depth >= MAX_TEX_DEPTH {
                    return Some(MathNode::Text(cmd.to_owned()));
                }
                self.skip_ws();
                let index = if self.rest().starts_with('[') {
                    self.pos += 1;
                    let nodes = self.with_deeper(|p| p.parse_until(&["]"]));
                    if self.rest().starts_with(']') {
                        self.pos += 1;
                    }
                    (!nodes.is_empty()).then(|| Box::new(MathNode::Group(nodes)))
                } else {
                    None
                };
                let radicand = self
                    .with_deeper(Self::parse_atom)
                    .unwrap_or(MathNode::Group(Vec::new()));
                Some(MathNode::Sqrt {
                    index,
                    radicand: Box::new(radicand),
                })
            }
            "left" => {
                self.skip_ws();
                let left = self.parse_delim_char();
                if self.depth >= MAX_TEX_DEPTH {
                    return Some(MathNode::Char {
                        ch: left,
                        italic: false,
                    });
                }
                let inner = self.with_deeper(|p| p.parse_until(&[r"\right"]));
                if self.rest().starts_with(r"\right") {
                    self.pos += r"\right".len();
                }
                self.skip_ws();
                let right = self.parse_delim_char();
                Some(MathNode::Delimited { left, right, inner })
            }
            "begin" => {
                let env = self.parse_braced_text();
                if self.depth >= MAX_TEX_DEPTH {
                    return Some(MathNode::Text(env));
                }
                self.with_deeper(|p| p.parse_matrix_env(&env))
            }
            "text" | "mathrm" | "mathbf" | "operatorname" => {
                let t = self.parse_braced_text();
                Some(MathNode::Text(t))
            }
            "sin" | "cos" | "tan" | "log" | "ln" | "exp" | "lim" | "max" | "min" | "det" => {
                Some(MathNode::Text(cmd.to_owned()))
            }
            "sum" => Some(MathNode::BigOp('∑')),
            "prod" => Some(MathNode::BigOp('∏')),
            "int" => Some(MathNode::BigOp('∫')),
            "oint" => Some(MathNode::BigOp('∮')),
            "{" => Some(MathNode::Char {
                ch: '{',
                italic: false,
            }),
            "}" => Some(MathNode::Char {
                ch: '}',
                italic: false,
            }),
            "," | ";" | ":" | " " | "quad" => Some(MathNode::Char {
                ch: ' ',
                italic: false,
            }),
            other => {
                if let Some(ch) = lookup_latex_symbol(other) {
                    Some(MathNode::Char { ch, italic: false })
                } else {
                    Some(MathNode::Text(other.to_owned()))
                }
            }
        }
    }

    fn parse_delim_char(&mut self) -> char {
        self.skip_ws();
        if self.rest().starts_with('\\') {
            let c = self.read_cmd_name();
            match c {
                "{" => '{',
                "}" => '}',
                "|" => '‖',
                "langle" => '⟨',
                "rangle" => '⟩',
                _ => '(',
            }
        } else if let Some(ch) = self.rest().chars().next() {
            self.pos += ch.len_utf8();
            if ch == '.' { ' ' } else { ch }
        } else {
            '('
        }
    }

    fn parse_matrix_env(&mut self, env: &str) -> Option<MathNode> {
        let end_tag = format!(r"\end{{{env}}}");
        let (left, right) = match env {
            "pmatrix" => (Some('('), Some(')')),
            "bmatrix" => (Some('['), Some(']')),
            "Bmatrix" => (Some('{'), Some('}')),
            "vmatrix" => (Some('|'), Some('|')),
            _ => (None, None),
        };

        let mut rows: Vec<Vec<Vec<MathNode>>> = Vec::new();
        let mut current_row: Vec<Vec<MathNode>> = Vec::new();
        loop {
            let cell = self.parse_until(&["&", r"\\", end_tag.as_str()]);
            current_row.push(cell);

            self.skip_ws();
            if self.rest().starts_with('&') {
                self.pos += 1;
            } else if self.rest().starts_with(r"\\") {
                self.pos += 2;
                rows.push(std::mem::take(&mut current_row));
            } else {
                if self.rest().starts_with(&end_tag) {
                    self.pos += end_tag.len();
                }
                if !current_row.is_empty() {
                    rows.push(current_row);
                }
                break;
            }
        }
        Some(MathNode::Matrix { left, right, rows })
    }
}

fn lookup_latex_symbol(name: &str) -> Option<char> {
    Some(match name {
        "alpha" => 'α',
        "beta" => 'β',
        "gamma" => 'γ',
        "delta" => 'δ',
        "epsilon" | "varepsilon" => 'ε',
        "zeta" => 'ζ',
        "eta" => 'η',
        "theta" | "vartheta" => 'θ',
        "iota" => 'ι',
        "kappa" => 'κ',
        "lambda" => 'λ',
        "mu" => 'μ',
        "nu" => 'ν',
        "xi" => 'ξ',
        "pi" => 'π',
        "rho" => 'ρ',
        "sigma" => 'σ',
        "tau" => 'τ',
        "upsilon" => 'υ',
        "phi" | "varphi" => 'φ',
        "chi" => 'χ',
        "psi" => 'ψ',
        "omega" => 'ω',
        "Gamma" => 'Γ',
        "Delta" => 'Δ',
        "Theta" => 'Θ',
        "Lambda" => 'Λ',
        "Xi" => 'Ξ',
        "Pi" => 'Π',
        "Sigma" => 'Σ',
        "Phi" => 'Φ',
        "Psi" => 'Ψ',
        "Omega" => 'Ω',
        "infty" => '∞',
        "partial" => '∂',
        "nabla" => '∇',
        "pm" => '±',
        "mp" => '∓',
        "times" => '×',
        "cdot" => '·',
        "div" => '÷',
        "leq" | "le" => '≤',
        "geq" | "ge" => '≥',
        "neq" | "ne" => '≠',
        "approx" => '≈',
        "equiv" => '≡',
        "to" | "rightarrow" => '→',
        "leftarrow" => '←',
        "Rightarrow" => '⇒',
        "Leftarrow" => '⇐',
        "leftrightarrow" => '↔',
        "in" => '∈',
        "notin" => '∉',
        "subset" => '⊂',
        "subseteq" => '⊆',
        "cup" => '∪',
        "cap" => '∩',
        "forall" => '∀',
        "exists" => '∃',
        "emptyset" => '∅',
        "ldots" | "dots" => '…',
        "cdots" => '⋯',
        _ => return None,
    })
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn math_layout_cached_reuses_arc_and_distinguishes_inputs() {
        let engine = MathLayoutEngine::new(Arc::new(Vec::new()), 0);
        let a = engine.layout_cached(r"\frac{1}{2}", 18.0, true);
        let b = engine.layout_cached(r"\frac{1}{2}", 18.0, true);
        assert!(Arc::ptr_eq(&a, &b));

        let c = engine.layout_cached(r"\frac{1}{2}", 18.0, false);
        assert!(!Arc::ptr_eq(&a, &c));

        let d = engine.layout_cached(r"\frac{1}{2}", 14.0, true);
        assert!(!Arc::ptr_eq(&a, &d));
    }

    #[test]
    fn math_layout_cached_uses_true_lru_eviction() {
        let engine = MathLayoutEngine::new(Arc::new(Vec::new()), 0);
        let kept = engine.layout_cached("x_0", 16.0, false);
        let evicted = engine.layout_cached("x_1", 16.0, false);
        for i in 2..MATH_CACHE_MAX_ENTRIES {
            let _ = engine.layout_cached(&format!("x_{i}"), 16.0, false);
        }

        // Touch the oldest entry ("x_0") so true LRU marks it more recent than "x_1".
        let kept_hit = engine.layout_cached("x_0", 16.0, false);
        assert!(Arc::ptr_eq(&kept, &kept_hit));

        // Insert one more entry to trigger eviction of the least-recently-used quarter.
        let _ = engine.layout_cached("x_overflow", 16.0, false);

        let after_kept = engine.layout_cached("x_0", 16.0, false);
        assert!(
            Arc::ptr_eq(&kept, &after_kept),
            "recently touched oldest entry must survive LRU eviction"
        );
        let after_evicted = engine.layout_cached("x_1", 16.0, false);
        assert!(
            !Arc::ptr_eq(&evicted, &after_evicted),
            "untouched older entry must be evicted before a touched entry"
        );
    }
}
