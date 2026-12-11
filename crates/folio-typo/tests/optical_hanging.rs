use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, FontOpticalProfile, GRID_NARROW_LETTER_RATIO,
    GlyphMarginMetrics, INNER_GAP_TAPER_LIMIT_EM, MarginReference, ParagraphLayoutEngine,
    TypographyConfig, compute_margin_protrusion_em,
};

fn justified_config(font: ArticleFont, measure_px: f32, hanging: bool) -> TypographyConfig {
    TypographyConfig {
        article_font: font,
        font_size_px: 18.0,
        line_height_mult: 1.65,
        measure_px,
        alignment: AlignmentMode::Justified,
        enable_ligatures: true,
        enable_hyphenation: true,
        enable_hanging_punctuation: hanging,
        hanging_indent_px: 0.0,
        display_scale: 1.0,
        ..TypographyConfig::default()
    }
}

#[test]
fn monospace_and_duospace_fonts_suppress_all_hanging_punctuation_and_hyphen_protrusion() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let prose = "“Typography shapes every line cleanly.” Another sentence with extraordinarily long punctuation-terminated words, clauses, and periods. Final sentence.";

    for font in [ArticleFont::IaWriterMono, ArticleFont::IaWriterDuospace] {
        let cfg = justified_config(font, 260.0, true);
        let para = engine.layout_plain(prose, &cfg);
        assert!(
            para.lines.len() >= 3,
            "{font:?} should wrap across multiple lines"
        );
        for (idx, line) in para.lines.iter().enumerate() {
            assert_eq!(
                line.left_hang_px, 0.0,
                "{font:?} line {idx} must not shift left out of the column grid"
            );
            assert_eq!(
                line.right_hang_px, 0.0,
                "{font:?} line {idx} must not protrude right out of the column grid"
            );
        }
    }
}

#[test]
fn stix_two_text_hangs_opening_quotes_and_trailing_periods_only_when_enabled() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());

    let quote_cfg = justified_config(ArticleFont::StixTwoText, 360.0, true);
    let quoted = engine.layout_plain("“Opening quotation begins the line cleanly.”", &quote_cfg);
    assert!(
        quoted.lines[0].left_hang_px > 1.0 && quoted.lines[0].left_hang_px < 6.0,
        "STIX Two Text opening quote should hang optically in 1..6 px, got {}",
        quoted.lines[0].left_hang_px
    );

    let period_prose = "Clear typography aligns the right edge carefully. Another sentence keeps going so the first line wraps right after the period.";
    let period_cfg = justified_config(ArticleFont::StixTwoText, 385.0, true);
    let with_period = engine.layout_plain(period_prose, &period_cfg);
    let period_line = with_period
        .lines
        .iter()
        .find(|line| {
            period_prose
                .get(line.display_byte_range.clone())
                .is_some_and(|s| s.trim_end().ends_with('.'))
        })
        .expect("expected a wrapped line ending with a period");
    assert!(
        period_line.right_hang_px > 1.0 && period_line.right_hang_px < 4.0,
        "STIX Two Text trailing period should protrude optically in 1..4 px, got {}",
        period_line.right_hang_px
    );

    // Turning hanging punctuation off must disable ALL protrusion, including discretionary hyphens.
    let hyphen_prose =
        "“Extraordinary internationalization” demands consistent characterization throughout.";
    let disabled_cfg = justified_config(ArticleFont::StixTwoText, 210.0, false);
    let disabled = engine.layout_plain(hyphen_prose, &disabled_cfg);
    assert!(
        disabled.lines.iter().any(|l| l.ends_with_hyphen),
        "expected at least one hyphenated break to verify discretionary hyphen suppression"
    );
    for (idx, line) in disabled.lines.iter().enumerate() {
        assert_eq!(
            line.left_hang_px, 0.0,
            "line {idx} must not hang left when disabled"
        );
        assert_eq!(
            line.right_hang_px, 0.0,
            "line {idx} must not hang right (including discretionary hyphens) when disabled"
        );
    }
}

#[test]
fn quattro_hangs_tight_opening_quotes_but_keeps_wide_padded_periods_flush_at_margin() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());

    let quote_cfg = justified_config(ArticleFont::IaWriterQuattro, 360.0, true);
    let quoted = engine.layout_plain("“Opening quotation begins the line cleanly.”", &quote_cfg);
    assert!(
        quoted.lines[0].left_hang_px > 2.0 && quoted.lines[0].left_hang_px < 6.0,
        "Quattro opening quote has tight inner sidebearing and should hang in 2..6 px, got {}",
        quoted.lines[0].left_hang_px
    );

    // Choose a measure where a line ends cleanly on a period in iA Writer Quattro.
    let prose = "Short words fill the measure right up to a period. Then more prose follows on the next line cleanly.";
    let mut found_period_hang = None;
    for measure in (280..480).step_by(5) {
        let cfg = justified_config(ArticleFont::IaWriterQuattro, measure as f32, true);
        let para = engine.layout_plain(prose, &cfg);
        if let Some(line) = para
            .lines
            .iter()
            .take(para.lines.len().saturating_sub(1))
            .find(|l| {
                prose
                    .get(l.display_byte_range.clone())
                    .is_some_and(|s| s.trim_end().ends_with('.'))
            })
        {
            found_period_hang = Some(line.right_hang_px);
            break;
        }
    }
    let period_hang = found_period_hang.expect("expected a non-final Quattro line ending with '.'");
    // In iA Writer Quattro, '.' sits centered in a 0.600 em cell (lsb ~0.234 em, rsb ~0.236 em).
    // Absorbing excess outer rsb aligns the dot flush with the optical margin (~2.5-3.0 px at 18 pt)
    // instead of the old advance-based 7.56 px hang that pushed the dot completely past the edge.
    assert!(
        period_hang < 4.0,
        "Quattro wide-cell period must stay flush (~2.6 px), not stick out like old 7.56 px; got {period_hang}"
    );
    assert!(
        period_hang > 1.0,
        "Quattro wide-cell period should still absorb its excess outer right sidebearing; got {period_hang}"
    );
}

#[test]
fn compute_margin_protrusion_handles_zero_guards_taper_bounds_and_non_negative_clamp() {
    let ref_sb = MarginReference {
        outer_sb: 0.05,
        inner_sb: 0.05,
    };
    let padded_glyph = GlyphMarginMetrics {
        outer_sb: 0.20,
        inner_sb: 0.05,
        ink: 0.20,
    };

    // Zero base factor must return 0.0 even when ink and outer sidebearing are positive.
    assert_eq!(compute_margin_protrusion_em(padded_glyph, ref_sb, 0.0), 0.0);

    // Zero ink width must return 0.0 even when base factor and outer sidebearing are positive.
    let zero_ink = GlyphMarginMetrics {
        outer_sb: 0.20,
        inner_sb: 0.05,
        ink: 0.0,
    };
    assert_eq!(compute_margin_protrusion_em(zero_ink, ref_sb, 0.70), 0.0);

    // Tight inner sidebearing (inner_excess == 0) gets full outer alignment + full base_factor * ink.
    let full = compute_margin_protrusion_em(padded_glyph, ref_sb, 0.70);
    assert!((full - (0.15 + 0.14)).abs() < 1e-5, "got {full}");

    // Halfway inner gap excess tapers the ink hang to 50%.
    let half_gap = GlyphMarginMetrics {
        outer_sb: 0.20,
        inner_sb: ref_sb.inner_sb + INNER_GAP_TAPER_LIMIT_EM * 0.5,
        ink: 0.20,
    };
    let half = compute_margin_protrusion_em(half_gap, ref_sb, 0.70);
    assert!((half - (0.15 + 0.07)).abs() < 1e-5, "got {half}");

    // Inner gap excess at or above INNER_GAP_TAPER_LIMIT_EM tapers ink hang to zero, leaving ink flush.
    let wide_gap = GlyphMarginMetrics {
        outer_sb: 0.20,
        inner_sb: ref_sb.inner_sb + INNER_GAP_TAPER_LIMIT_EM,
        ink: 0.20,
    };
    let flush = compute_margin_protrusion_em(wide_gap, ref_sb, 0.70);
    assert!((flush - 0.15).abs() < 1e-5, "got {flush}");

    // Smaller outer sidebearing than normal letter must never produce negative protrusion.
    let tight_outer = GlyphMarginMetrics {
        outer_sb: 0.0,
        inner_sb: ref_sb.inner_sb + INNER_GAP_TAPER_LIMIT_EM * 2.0,
        ink: 0.20,
    };
    assert_eq!(compute_margin_protrusion_em(tight_outer, ref_sb, 0.70), 0.0);
}

#[test]
fn font_optical_profile_classifies_all_four_bundled_fonts_automatically_and_rejects_corrupt_bytes()
{
    assert!(FontOpticalProfile::from_font_bytes(b"not a font", 0, &[]).is_none());

    let fonts = FontLibrary::load_default();
    let profile_for = |preset: ArticleFont| {
        let fam = fonts.family_name(preset);
        let face = fonts
            .faces
            .iter()
            .find(|f| {
                f.family_name == fam
                    && !f
                        .path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("italic")
            })
            .or_else(|| fonts.faces.iter().find(|f| f.family_name == fam))
            .unwrap_or_else(|| panic!("missing loaded face for {preset:?} ({fam})"));
        FontOpticalProfile::from_font_bytes(&face.data, 0, &[])
            .unwrap_or_else(|| panic!("expected valid optical profile for {preset:?}"))
    };

    let mono = profile_for(ArticleFont::IaWriterMono);
    assert!(mono.is_grid_font);
    assert!(mono.narrow_letter_ratio >= GRID_NARROW_LETTER_RATIO);
    assert_eq!(mono.left_protrusion_em('“'), 0.0);
    assert_eq!(mono.right_protrusion_em('.'), 0.0);

    let duo = profile_for(ArticleFont::IaWriterDuospace);
    assert!(duo.is_grid_font);
    assert!(duo.narrow_letter_ratio >= GRID_NARROW_LETTER_RATIO);
    assert_eq!(duo.left_protrusion_em('“'), 0.0);
    assert_eq!(duo.right_protrusion_em('.'), 0.0);

    let quattro = profile_for(ArticleFont::IaWriterQuattro);
    assert!(!quattro.is_grid_font);
    assert!(quattro.narrow_letter_ratio < GRID_NARROW_LETTER_RATIO);
    assert!(quattro.left_protrusion_em('“') > 0.20);
    assert!(quattro.right_protrusion_em('”') > 0.20);
    assert!(quattro.right_protrusion_em('.') < 0.20);
    assert_eq!(quattro.left_protrusion_em('A'), 0.0);
    assert_eq!(quattro.right_protrusion_em('A'), 0.0);

    let stix = profile_for(ArticleFont::StixTwoText);
    assert!(!stix.is_grid_font);
    assert!(stix.narrow_letter_ratio < GRID_NARROW_LETTER_RATIO);
    assert!(stix.left_protrusion_em('“') > 0.15);
    assert!(stix.right_protrusion_em('.') > 0.08 && stix.right_protrusion_em('.') < 0.20);
    assert!(stix.right_protrusion_em('-') > 0.10);
}
