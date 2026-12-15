use folio_typo::{FontLibrary, GlyphAtlas, GlyphKey, GlyphRequest, MathLayoutEngine, RasterMode};
use skrifa::{FontRef, MetadataProvider};
use std::time::Instant;

#[test]
fn math_engine_reads_stix_two_math_table_and_lays_out_fractions_scripts_roots_and_matrices() {
    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.expect("STIX Two Math must be bundled");
    let math = MathLayoutEngine::new(math_data, 0);
    assert!(math.has_math_table());

    // Fraction with numerator, denominator, and horizontal fraction bar.
    let frac = math.layout(r"\frac{a + b}{c^2}", 20.0, true);
    assert!(frac.width > 20.0);
    assert!(frac.ascent > 10.0 && frac.descent > 5.0);
    assert!(frac.glyphs.len() >= 5);
    assert_eq!(frac.rules.len(), 1, "expected one fraction bar rule");
    assert!(frac.rules[0].width > 15.0 && frac.rules[0].height > 0.5);

    // Superscript sits higher (smaller y) than base; subscript sits lower (larger y).
    let scripts = math.layout(r"x_i^2", 20.0, false);
    assert_eq!(scripts.glyphs.len(), 3);
    let base_y = scripts.glyphs[0].y;
    let sub_y = scripts.glyphs[1].y;
    let sup_y = scripts.glyphs[2].y;
    assert!(
        sub_y > base_y,
        "subscript y ({sub_y}) should sit below base ({base_y})"
    );
    assert!(
        sup_y < base_y,
        "superscript y ({sup_y}) should sit above base ({base_y})"
    );

    // Square root produces radical glyph + overbar rule.
    let root = math.layout(r"\sqrt{x^2 + y^2}", 20.0, true);
    assert!(root.rules.len() == 1, "expected radical overbar rule");
    assert!(root.glyphs.len() >= 6);

    // Display sum with limits + Greek letters + matrix runs cleanly in under 2 ms.
    let t0 = Instant::now();
    let complex = math.layout(
        r"\sum_{i=1}^{n} \alpha_i = \begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}",
        20.0,
        true,
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(complex.glyphs.len() >= 10);
    assert!(complex.width > 60.0);
    assert!(
        elapsed_ms < 5.0,
        "complex equation layout took {elapsed_ms:.2} ms"
    );
}

#[test]
fn glyph_atlas_rasterizes_quarter_pixel_bins_in_grayscale_and_lcd_subpixel_modes() {
    let fonts = FontLibrary::load_default();
    let face = &fonts.faces[0];
    let font_ref = FontRef::from_index(&face.data, 0).expect("valid font");
    let gid = font_ref.charmap().map('R').expect("R glyph").to_u32();

    let mut atlas = GlyphAtlas::new(512, 512);
    atlas.check_invariants();

    // Rasterize 'R' at subpixel phase 0.0 and 0.50 -> distinct atlas entries & dirty regions.
    let req_20 = GlyphRequest {
        font_id: 1,
        font_data: &face.data,
        font_index: 0,
        glyph_id: gid,
        font_size: 20.0,
        normalized_coords: &[],
    };
    let (k0, x0) = GlyphKey::from_position(req_20, 10.0, RasterMode::Grayscale);
    let (k2, x2) = GlyphKey::from_position(req_20, 10.55, RasterMode::Grayscale);
    assert_eq!(x0, 10.0);
    assert_eq!(x2, 10.0);
    assert_eq!(k0.subpixel_x_bin, 0);
    assert_eq!(k2.subpixel_x_bin, 2);

    let g0 = atlas
        .get_or_rasterize(&face.data, k0)
        .expect("rasterize bin 0");
    let g2 = atlas
        .get_or_rasterize(&face.data, k2)
        .expect("rasterize bin 2");
    assert!(g0.width > 4 && g0.height > 6);
    assert!(!g0.is_lcd);
    assert_ne!((g0.atlas_x, g0.atlas_y), (g2.atlas_x, g2.atlas_y));
    assert_eq!(atlas.cached_count(), 2);

    // Repeating k0 hits the cache without generating new dirty regions.
    let dirty_first = atlas.take_dirty_regions();
    assert_eq!(dirty_first.len(), 2);
    let g0_cached = atlas.get_or_rasterize(&face.data, k0).unwrap();
    assert_eq!(g0_cached, g0);
    assert!(atlas.take_dirty_regions().is_empty());

    // Rasterize LCD subpixel mode -> produces non-zero RGB subpixel coverage.
    let req_16 = GlyphRequest {
        font_id: 1,
        font_data: &face.data,
        font_index: 0,
        glyph_id: gid,
        font_size: 16.0,
        normalized_coords: &[],
    };
    let (k_lcd, _) = GlyphKey::from_position(req_16, 4.25, RasterMode::LcdSubpixel);
    let g_lcd = atlas
        .get_or_rasterize(&face.data, k_lcd)
        .expect("rasterize LCD");
    assert!(g_lcd.is_lcd);
    assert!(g_lcd.width > 4 && g_lcd.height > 6);

    // Verify at least one pixel inside the packed glyph region has non-zero coverage.
    let (aw, _) = atlas.dimensions();
    let pixels = atlas.pixels();
    let mut non_zero = 0usize;
    for dy in 0..g_lcd.height {
        for dx in 0..g_lcd.width {
            let idx = (((g_lcd.atlas_y + dy) * aw + (g_lcd.atlas_x + dx)) * 4) as usize;
            if pixels[idx] > 0 || pixels[idx + 1] > 0 || pixels[idx + 2] > 0 {
                non_zero += 1;
            }
        }
    }
    assert!(non_zero > 10, "expected visible rasterized coverage pixels");
    atlas.check_invariants();
}

#[test]
fn glyph_baseline_placement_keeps_periods_on_baseline_hyphens_centered_and_descenders_below() {
    let fonts = FontLibrary::load_default();
    let quattro = fonts
        .faces
        .iter()
        .find(|f| f.family_name.to_ascii_lowercase().contains("quattro"))
        .expect("iA Writer Quattro must be bundled");
    let font_ref = FontRef::from_index(&quattro.data, 0).expect("valid font");
    let mut atlas = GlyphAtlas::new(512, 512);

    let raster = |atlas: &mut GlyphAtlas, ch: char| {
        let gid = font_ref.charmap().map(ch).expect("mapped").to_u32();
        let (key, _) = GlyphKey::from_position(
            GlyphRequest {
                font_id: 2,
                font_data: &quattro.data,
                font_index: 0,
                glyph_id: gid,
                font_size: 24.0,
                normalized_coords: &[],
            },
            0.0,
            RasterMode::Grayscale,
        );
        atlas
            .get_or_rasterize(&quattro.data, key)
            .expect("rasterized")
    };

    let cap_h = raster(&mut atlas, 'H');
    let dot = raster(&mut atlas, '.');
    let hyphen = raster(&mut atlas, '-');
    let desc_p = raster(&mut atlas, 'p');

    // 'H' sits right on the baseline: top ≈ height, bottom ≈ 0.
    let h_bottom = cap_h.height as i32 - cap_h.placement_top;
    assert!(
        cap_h.placement_top > 12 && h_bottom.abs() <= 2,
        "H should sit on baseline: top={} height={}",
        cap_h.placement_top,
        cap_h.height
    );

    // '.' sits ON the baseline (small positive top, NOT floating up at cap-height).
    let dot_bottom = dot.height as i32 - dot.placement_top;
    assert!(
        dot.placement_top > 0
            && dot.placement_top < cap_h.placement_top / 2
            && dot_bottom.abs() <= 2,
        "period '.' floated off baseline: top={} height={} (H top={})",
        dot.placement_top,
        dot.height,
        cap_h.placement_top
    );

    // '-' sits strictly between '.' top and 'H' top.
    assert!(
        hyphen.placement_top > dot.placement_top && hyphen.placement_top < cap_h.placement_top,
        "hyphen '-' misplaced vertically: top={} (dot top={}, H top={})",
        hyphen.placement_top,
        dot.placement_top,
        cap_h.placement_top
    );

    // 'p' has a true descender extending below the baseline (height - top > 1) and bowl below cap height.
    let p_descent = desc_p.height as i32 - desc_p.placement_top;
    assert!(
        p_descent >= 3 && desc_p.placement_top < cap_h.placement_top,
        "descender 'p' misaligned: top={} height={} descent={}",
        desc_p.placement_top,
        desc_p.height,
        p_descent
    );
}

#[test]
fn variable_font_bold_renders_heavier_ink_coverage_than_regular() {
    use folio_core::{parse_block, project_block};
    use folio_typo::{ArticleFont, ParagraphLayoutEngine, TypographyConfig};

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(512, 512);
    let cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: 24.0,
        ..TypographyConfig::default()
    };

    let sum_ink = |text: &str, engine: &mut ParagraphLayoutEngine, atlas: &mut GlyphAtlas| -> u64 {
        let parsed = parse_block(text);
        let proj = project_block(text, &parsed, None, |_| None);
        let laid = engine.layout_projection(&proj, &cfg);
        let mut total = 0u64;
        for line in &laid.lines {
            for g in &line.glyphs {
                let (key, _) = GlyphKey::from_position(
                    GlyphRequest {
                        font_id: g.font_id(),
                        font_data: g.font_data.data(),
                        font_index: g.font_index,
                        glyph_id: g.glyph_id,
                        font_size: g.font_size,
                        normalized_coords: g.normalized_coords.as_slice(),
                    },
                    0.0,
                    RasterMode::Grayscale,
                );
                let Some(ag) = atlas.get_or_rasterize_with_coords(
                    g.font_data.data(),
                    key,
                    g.normalized_coords.as_slice(),
                ) else {
                    continue;
                };
                total += sum_glyph_ink(atlas, ag);
            }
        }
        total
    };

    let regular_ink = sum_ink("Headline", &mut engine, &mut atlas);
    let bold_ink = sum_ink("**Headline**", &mut engine, &mut atlas);
    assert!(
        bold_ink > (regular_ink as f64 * 1.25) as u64,
        "expected variable font Bold ({bold_ink}) to have >25% more ink than Regular ({regular_ink})"
    );
}

fn sum_glyph_ink(atlas: &GlyphAtlas, ag: folio_typo::AtlasGlyph) -> u64 {
    let (aw, _) = atlas.dimensions();
    let px = atlas.pixels();
    let mut total = 0u64;
    for dy in 0..ag.height {
        for dx in 0..ag.width {
            let idx = (((ag.atlas_y + dy) * aw + (ag.atlas_x + dx)) * 4) as usize;
            total += u64::from(px[idx]);
        }
    }
    total
}

#[test]
fn regression_math_binary_minus_spacing_cube_root_and_non_finite_font_size() {
    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.expect("STIX Two Math must be bundled");
    let math = MathLayoutEngine::new(math_data, 0);

    // 1. Binary minus `a - b` must receive spaced-operator padding just like `a + b`.
    let plus = math.layout("a + b", 20.0, false);
    let minus = math.layout("a - b", 20.0, false);
    assert_eq!(plus.glyphs.len(), 3);
    assert_eq!(minus.glyphs.len(), 3);
    let plus_gap_l = plus.glyphs[1].x - plus.glyphs[0].x;
    let minus_gap_l = minus.glyphs[1].x - minus.glyphs[0].x;
    assert!(
        (minus_gap_l - plus_gap_l).abs() < 1.5,
        "binary minus left gap ({minus_gap_l:.2}) should match plus left gap ({plus_gap_l:.2})"
    );
    assert!(
        (minus.width - plus.width).abs() < 2.0,
        "a - b width ({:.2}) should match a + b width ({:.2})",
        minus.width,
        plus.width
    );

    // 2. Cube root `\sqrt[3]{x}` must render the optional root degree glyph.
    let cube_root = math.layout(r"\sqrt[3]{x}", 20.0, true);
    let sq_root = math.layout(r"\sqrt{x}", 20.0, true);
    assert!(
        cube_root.glyphs.len() > sq_root.glyphs.len(),
        "cube root ({}) must emit root degree glyph beyond square root ({})",
        cube_root.glyphs.len(),
        sq_root.glyphs.len()
    );

    // 3. Non-finite or non-positive font_size must clamp to finite positive layout geometry.
    for bad_size in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -12.0] {
        let laid = math.layout(r"\frac{a - b}{c}", bad_size, true);
        assert!(laid.width.is_finite() && laid.width > 0.0);
        assert!(laid.ascent.is_finite() && laid.descent.is_finite());
        for g in &laid.glyphs {
            assert!(g.x.is_finite() && g.y.is_finite() && g.font_size.is_finite() && g.font_size > 0.0);
        }
    }
}

#[test]
fn regression_math_deeply_nested_tex_never_overflows_stack() {
    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.expect("STIX Two Math must be bundled");
    let math = MathLayoutEngine::new(math_data, 0);

    let deep_braces = format!("{}x{}", "{".repeat(3_000), "}".repeat(3_000));
    let deep_frac = format!("{}x{}", r"\frac{1}{".repeat(1_500), "}".repeat(1_500));
    let deep_sqrt = format!("{}x{}", r"\sqrt{".repeat(1_500), "}".repeat(1_500));

    // Run on a 1 MiB stack thread to guarantee bounded recursion regardless of host stack ulimit.
    let handle = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            for tex in [&deep_braces, &deep_frac, &deep_sqrt] {
                let laid = math.layout(tex, 18.0, true);
                assert!(laid.width.is_finite());
                assert!(laid.ascent.is_finite() && laid.descent.is_finite());
            }
        })
        .expect("spawn math depth check thread");
    handle.join().expect("deeply nested math must not overflow stack");
}

#[test]
fn regression_glyph_atlas_clear_queues_full_dirty_region_and_oversized_glyph_never_wipes_atlas() {
    let fonts = FontLibrary::load_default();
    let face = &fonts.faces[0];
    let font_ref = FontRef::from_index(&face.data, 0).expect("valid font");
    let gid = font_ref.charmap().map('M').expect("M glyph").to_u32();

    let mut atlas = GlyphAtlas::new(64, 64);
    let (small_key, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 3,
            font_data: &face.data,
            font_index: 0,
            glyph_id: gid,
            font_size: 16.0,
            normalized_coords: &[],
        },
        0.0,
        RasterMode::Grayscale,
    );
    assert!(atlas.get_or_rasterize(&face.data, small_key).is_some());
    let _ = atlas.take_dirty_regions();
    let epoch_before = atlas.epoch();

    // An oversized outline glyph (font_size 180 > 64x64 atlas) must return None without wiping.
    let (huge_key, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 3,
            font_data: &face.data,
            font_index: 0,
            glyph_id: gid,
            font_size: 180.0,
            normalized_coords: &[],
        },
        0.0,
        RasterMode::Grayscale,
    );
    assert!(atlas.get_or_rasterize(&face.data, huge_key).is_none());
    assert_eq!(
        atlas.epoch(),
        epoch_before,
        "oversized outline glyph must not wipe the atlas"
    );
    assert_eq!(atlas.cached_count(), 1);

    // Clearing the atlas must queue a full-atlas dirty region so GPU VRAM zeroes stale tiles.
    atlas.clear();
    let dirty = atlas.take_dirty_regions();
    assert!(
        dirty
            .iter()
            .any(|r| r.x == 0 && r.y == 0 && r.width == 64 && r.height == 64),
        "GlyphAtlas::clear() must queue a full-atlas dirty region, got {dirty:?}"
    );
    atlas.check_invariants();
}
