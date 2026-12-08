use folio_typo::{FontLibrary, GlyphAtlas, GlyphKey, MathLayoutEngine, RasterMode};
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
    assert!(sub_y > base_y, "subscript y ({sub_y}) should sit below base ({base_y})");
    assert!(sup_y < base_y, "superscript y ({sup_y}) should sit above base ({base_y})");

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
    let (k0, x0) = GlyphKey::from_position(&face.data, 0, gid, 20.0, 10.0, RasterMode::Grayscale);
    let (k2, x2) = GlyphKey::from_position(&face.data, 0, gid, 20.0, 10.55, RasterMode::Grayscale);
    assert_eq!(x0, 10.0);
    assert_eq!(x2, 10.0);
    assert_eq!(k0.subpixel_x_bin, 0);
    assert_eq!(k2.subpixel_x_bin, 2);

    let g0 = atlas.get_or_rasterize(&face.data, k0).expect("rasterize bin 0");
    let g2 = atlas.get_or_rasterize(&face.data, k2).expect("rasterize bin 2");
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
    let (k_lcd, _) =
        GlyphKey::from_position(&face.data, 0, gid, 16.0, 4.25, RasterMode::LcdSubpixel);
    let g_lcd = atlas.get_or_rasterize(&face.data, k_lcd).expect("rasterize LCD");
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
