//! Level 1 BDD spec proving color bitmap emoji fonts (CBDT/sbix, e.g., Noto Color Emoji or
//! Apple Color Emoji) resolve through `FontLibrary` and rasterize into color `AtlasGlyph` tiles.

use folio_typo::{
    FontLibrary, GlyphAtlas, GlyphKey, GlyphRequest, ParagraphLayoutEngine, RasterMode,
    TypographyConfig,
};

fn host_has_system_emoji_font() -> bool {
    let mut probe = FontLibrary::load_from_dir(None);
    let mut engine = ParagraphLayoutEngine::new(probe.clone());
    let para = engine.layout_plain("\u{1f525}", &TypographyConfig::default());
    let _ = &mut probe;
    para.lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .any(|g| g.glyph_id != 0)
}

#[test]
fn color_emoji_shapes_via_system_fallback_and_rasterizes_as_color_atlas_glyph() {
    if !host_has_system_emoji_font() {
        return;
    }

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let typo = TypographyConfig::default();

    let para = engine.layout_plain("\u{1f525}", &typo);
    let glyphs: Vec<_> = para
        .lines
        .iter()
        .flat_map(|line| line.glyphs.iter())
        .collect();
    assert!(!glyphs.is_empty(), "emoji paragraph must shape at least one glyph");

    let g = glyphs[0];
    assert_ne!(
        g.glyph_id, 0,
        "FontLibrary::load_default() must resolve 🔥 through system emoji fallback instead of .notdef"
    );

    let (key, _) = GlyphKey::from_position(
        GlyphRequest {
            font_data: &g.font_data,
            font_index: g.font_index,
            glyph_id: g.glyph_id,
            font_size: g.font_size * 2.0,
            normalized_coords: g.normalized_coords.as_slice(),
        },
        0.0,
        RasterMode::Grayscale,
    );
    let ag = atlas
        .get_or_rasterize_with_coords(&g.font_data, key, g.normalized_coords.as_slice())
        .expect("shaped emoji glyph must rasterize into GlyphAtlas");
    assert!(
        ag.width > 0 && ag.height > 0,
        "emoji glyph must produce non-empty bitmap bounds"
    );
    assert!(
        ag.is_color,
        "color bitmap emoji font must set AtlasGlyph::is_color = true"
    );

    let (aw, _) = atlas.dimensions();
    let px = atlas.pixels();
    let mut non_zero_alpha = 0usize;
    for row in 0..ag.height {
        for col in 0..ag.width {
            let idx = (((ag.atlas_y + row) * aw + (ag.atlas_x + col)) * 4) as usize;
            if px[idx + 3] > 0 {
                non_zero_alpha += 1;
            }
        }
    }
    assert!(
        non_zero_alpha > 0,
        "color emoji atlas tile must contain visible alpha pixels"
    );
}
