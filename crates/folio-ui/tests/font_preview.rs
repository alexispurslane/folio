use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, HeadingAlignment, ParagraphLayoutEngine,
    TypographyConfig,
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
    assert!(img_quattro.logical_height >= 128);
    assert_eq!(img_quattro.height, img_quattro.logical_height * 2);
    assert_eq!(
        img_quattro.rgba.len(),
        (img_quattro.width as usize) * (img_quattro.height as usize) * 4
    );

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
        ..base_typo.clone()
    };
    let key_ragged =
        FontPreviewKey::from_state(&ragged_typo, PaperTheme::PaperLight, 500, 128, 2.0);
    assert_ne!(key_quattro, key_ragged);

    // Switching heading alignment to Centered must change both cache key and rendered pixels.
    let centered_heading_typo = TypographyConfig {
        heading_alignment: HeadingAlignment::Centered,
        ..base_typo
    };
    let key_centered_h = FontPreviewKey::from_state(
        &centered_heading_typo,
        PaperTheme::PaperLight,
        500,
        128,
        2.0,
    );
    assert_ne!(key_quattro, key_centered_h);
    let img_centered_h = render_font_preview_rgba(
        &mut layout,
        &centered_heading_typo,
        PaperTheme::PaperLight,
        viewport,
    );
    assert_ne!(img_quattro.rgba, img_centered_h.rgba);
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

fn ink_vertical_span_px(rendered: &folio_ui::RenderedFontPreview, theme: PaperTheme) -> u32 {
    let bg = theme.palette().paper;
    let bg_r = (bg[0] * 255.0).round() as u8;
    let bg_g = (bg[1] * 255.0).round() as u8;
    let bg_b = (bg[2] * 255.0).round() as u8;
    let stride = (rendered.width as usize) * 4;
    let mut first_row = None;
    let mut last_row = None;
    for y in 0..rendered.height as usize {
        let row = &rendered.rgba[y * stride..(y + 1) * stride];
        let has_ink = row.as_chunks::<4>().0.iter().any(|px| {
            px[0].abs_diff(bg_r) > 8 || px[1].abs_diff(bg_g) > 8 || px[2].abs_diff(bg_b) > 8
        });
        if has_ink {
            if first_row.is_none() {
                first_row = Some(y as u32);
            }
            last_row = Some(y as u32);
        }
    }
    match (first_row, last_row) {
        (Some(top), Some(bot)) => bot - top + 1,
        _ => 0,
    }
}

#[test]
fn font_preview_renders_body_at_true_unscaled_size_through_maximum_pt() {
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let viewport = FontPreviewViewport {
        width_logical: 505,
        height_logical: 136,
        scale_factor: 2.0,
    };

    let render_at = |layout: &mut ParagraphLayoutEngine, size_px: f32| {
        let typo = TypographyConfig {
            article_font: ArticleFont::IaWriterQuattro,
            font_size_px: size_px,
            line_height_mult: 1.50,
            ..TypographyConfig::default()
        };
        render_font_preview_rgba(layout, &typo, PaperTheme::PaperLight, viewport)
    };

    let img_14 = render_at(&mut layout, 14.0);
    let img_18 = render_at(&mut layout, 18.0);
    let img_22 = render_at(&mut layout, 22.0);
    let img_28 = render_at(&mut layout, 28.0);

    // Stepping up to maximum size must keep changing the rendered specimen (no 16.2 px clamp).
    assert!(
        img_22.rgba != img_28.rgba,
        "28 pt must render larger than 22 pt"
    );

    let span_14 = ink_vertical_span_px(&img_14, PaperTheme::PaperLight);
    let span_18 = ink_vertical_span_px(&img_18, PaperTheme::PaperLight);
    let span_22 = ink_vertical_span_px(&img_22, PaperTheme::PaperLight);
    let span_28 = ink_vertical_span_px(&img_28, PaperTheme::PaperLight);
    assert!(
        span_14 < span_18 && span_18 < span_22 && span_22 < span_28,
        "vertical ink span must grow monotonically from 14 pt through 28 pt: {span_14}, {span_18}, {span_22}, {span_28}"
    );
}

#[test]
fn font_preview_renders_true_unclamped_leading_through_maximum_multiplier() {
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let viewport = FontPreviewViewport {
        width_logical: 505,
        height_logical: 136,
        scale_factor: 2.0,
    };

    let render_at = |layout: &mut ParagraphLayoutEngine, leading: f32| {
        let typo = TypographyConfig {
            article_font: ArticleFont::IaWriterMono,
            font_size_px: 18.0,
            line_height_mult: leading,
            ..TypographyConfig::default()
        };
        render_font_preview_rgba(layout, &typo, PaperTheme::PaperLight, viewport)
    };

    let img_140 = render_at(&mut layout, 1.40);
    let img_185 = render_at(&mut layout, 1.85);
    let img_240 = render_at(&mut layout, 2.40);

    // Leading above 1.78x must remain unclamped and visibly increase vertical span.
    assert!(
        img_185.rgba != img_240.rgba,
        "2.40x leading must differ from 1.85x"
    );
    let span_140 = ink_vertical_span_px(&img_140, PaperTheme::PaperLight);
    let span_185 = ink_vertical_span_px(&img_185, PaperTheme::PaperLight);
    let span_240 = ink_vertical_span_px(&img_240, PaperTheme::PaperLight);
    assert!(
        span_140 < span_185 && span_185 < span_240,
        "vertical ink span must grow monotonically with leading: {span_140}, {span_185}, {span_240}"
    );
}

#[test]
fn font_preview_lut_matches_exact_srgb_and_lru_cache_hits_and_evicts_cleanly() {
    use folio_ui::font_preview::{FontPreviewCache, linear_to_srgb_u8, srgb_u8_to_linear};

    // 1. LUT accuracy across all 256 8-bit sRGB levels and linear round-trip.
    for v in 0u8..=255 {
        let c = f32::from(v) / 255.0;
        let exact_lin = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        let lut_lin = srgb_u8_to_linear(v);
        assert!(
            (lut_lin - exact_lin).abs() < 1e-6,
            "srgb_u8_to_linear({v}) diverged: lut={lut_lin}, exact={exact_lin}"
        );
        let round_trip = linear_to_srgb_u8(lut_lin);
        assert!(
            round_trip.abs_diff(v) <= 1,
            "linear_to_srgb_u8 round-trip for {v} diverged: got {round_trip}"
        );
    }

    // 2. Bounded 16-entry LRU cache hits on revisit and evicts the least-recently-used entry.
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut cache = FontPreviewCache::new();
    let viewport = FontPreviewViewport {
        width_logical: 505,
        height_logical: 136,
        scale_factor: 1.0,
    };

    let mut keys = Vec::new();
    for i in 0..16u32 {
        let typo = TypographyConfig {
            article_font: ArticleFont::IaWriterQuattro,
            font_size_px: 12.0 + (i as f32),
            ..TypographyConfig::default()
        };
        let (key, _handle, _h, hit) =
            cache.get_or_render(&mut layout, &typo, PaperTheme::PaperLight, viewport);
        assert!(!hit, "initial insert #{i} must be a cache miss");
        keys.push(key);
    }
    assert_eq!(cache.len(), 16, "cache must retain all 16 distinct specimens");

    // Re-access key[0] to promote it to MRU so key[1] becomes the LRU victim.
    let typo0 = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: 12.0,
        ..TypographyConfig::default()
    };
    let (_, _, _, hit0) =
        cache.get_or_render(&mut layout, &typo0, PaperTheme::PaperLight, viewport);
    assert!(hit0, "revisiting key[0] must hit LRU cache without re-rendering");

    // Insert a 17th specimen: cache stays capped at 16, key[0] survives, key[1] is evicted.
    let typo16 = TypographyConfig {
        article_font: ArticleFont::StixTwoText,
        font_size_px: 18.0,
        ..TypographyConfig::default()
    };
    let (_, _, _, hit16) =
        cache.get_or_render(&mut layout, &typo16, PaperTheme::DarkInk, viewport);
    assert!(!hit16, "17th distinct specimen must be a cache miss");
    assert_eq!(cache.len(), 16, "LRU cache must remain capped at 16 entries");
    assert!(cache.get(&keys[0]).is_some(), "recently accessed key[0] must survive eviction");
    assert!(cache.get(&keys[1]).is_none(), "least-recently-used key[1] must be evicted");
}
