use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, ParagraphLayoutEngine, TypographyConfig,
};
use folio_ui::{FontPreviewKey, FontPreviewViewport, PaperTheme, render_font_preview_rgba};

#[test]
fn font_preview_renders_distinct_non_blank_specimens_across_fonts_themes_and_alignment() {
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());

    let base_typo = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: 18.0,
        line_height_mult: 1.65,
        measure_px: 680.0,
        alignment: AlignmentMode::Justified,
        ..TypographyConfig::default()
    };

    let viewport = FontPreviewViewport {
        width_logical: 500,
        height_logical: 128,
        scale_factor: 2.0,
    };
    let key_quattro = FontPreviewKey::from_state(&base_typo, PaperTheme::PaperLight, 500, 128, 2.0);
    let img_quattro =
        render_font_preview_rgba(&mut layout, &base_typo, PaperTheme::PaperLight, viewport);
    assert_eq!(img_quattro.width, 1000);
    assert_eq!(img_quattro.height, 256);
    assert_eq!(img_quattro.rgba.len(), 1000 * 256 * 4);

    // Must actually draw ink pixels on top of the paper background.
    let bg = PaperTheme::PaperLight.palette().paper;
    let bg_r = (bg[0] * 255.0).round() as u8;
    let bg_g = (bg[1] * 255.0).round() as u8;
    let bg_b = (bg[2] * 255.0).round() as u8;
    let non_bg_pixels = img_quattro
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| {
            px[0].abs_diff(bg_r) > 6 || px[1].abs_diff(bg_g) > 6 || px[2].abs_diff(bg_b) > 6
        })
        .count();
    assert!(
        non_bg_pixels > 500,
        "font preview must render visible glyph ink (only {non_bg_pixels} non-bg pixels)"
    );

    // Switching to STIX Two Text must produce a distinct key and distinct pixels.
    let stix_typo = TypographyConfig {
        article_font: ArticleFont::StixTwoText,
        ..base_typo.clone()
    };
    let key_stix = FontPreviewKey::from_state(&stix_typo, PaperTheme::PaperLight, 500, 128, 2.0);
    assert_ne!(key_quattro, key_stix);
    let img_stix =
        render_font_preview_rgba(&mut layout, &stix_typo, PaperTheme::PaperLight, viewport);
    assert_ne!(img_quattro.rgba, img_stix.rgba);

    // Switching theme to DarkInk must change background and ink colors.
    let key_dark = FontPreviewKey::from_state(&base_typo, PaperTheme::DarkInk, 500, 128, 2.0);
    assert_ne!(key_quattro, key_dark);
    let img_dark = render_font_preview_rgba(&mut layout, &base_typo, PaperTheme::DarkInk, viewport);
    assert_ne!(img_quattro.rgba, img_dark.rgba);
    // Top-left corner pixel matches DarkInk paper color.
    let dark_bg = PaperTheme::DarkInk.palette().paper;
    assert!(img_dark.rgba[0].abs_diff((dark_bg[0] * 255.0).round() as u8) <= 2);

    // Switching alignment must change the cache key and line layout.
    let ragged_typo = TypographyConfig {
        alignment: AlignmentMode::RaggedRight,
        ..base_typo
    };
    let key_ragged =
        FontPreviewKey::from_state(&ragged_typo, PaperTheme::PaperLight, 500, 128, 2.0);
    assert_ne!(key_quattro, key_ragged);
}

#[test]
fn font_preview_keeps_bottom_margin_unclipped_across_all_bundled_fonts_and_leading() {
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());

    for font in ArticleFont::all() {
        for (size_px, leading) in [
            (14.0, 1.40),
            (18.0, 1.65),
            (18.0, 1.75),
            (22.0, 1.85),
            (28.0, 2.40),
        ] {
            let typo = TypographyConfig {
                article_font: font,
                font_size_px: size_px,
                line_height_mult: leading,
                ..TypographyConfig::default()
            };
            let rendered = render_font_preview_rgba(
                &mut layout,
                &typo,
                PaperTheme::DarkInk,
                FontPreviewViewport {
                    width_logical: 506,
                    height_logical: 142,
                    scale_factor: 2.0,
                },
            );
            let bg = PaperTheme::DarkInk.palette().paper;
            let bg_r = (bg[0] * 255.0).round() as u8;
            let bg_g = (bg[1] * 255.0).round() as u8;
            let bg_b = (bg[2] * 255.0).round() as u8;

            // Check the final 8 physical pixel rows (4 logical px) contain zero clipped ink.
            let stride = (rendered.width as usize) * 4;
            let bottom_start = (rendered.height as usize - 8) * stride;
            let clipped_ink = rendered.rgba[bottom_start..]
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| {
                    px[0].abs_diff(bg_r) > 8 || px[1].abs_diff(bg_g) > 8 || px[2].abs_diff(bg_b) > 8
                })
                .count();
            assert_eq!(
                clipped_ink, 0,
                "font preview clipped bottom line for {font:?} at {size_px}pt / {leading}x"
            );
        }
    }
}
