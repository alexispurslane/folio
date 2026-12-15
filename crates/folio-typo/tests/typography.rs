use folio_core::{DocumentBuffer, parse_block, project_block};
use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, HeightConvergenceWorker, KpItem,
    ParagraphLayoutEngine, TypographyConfig, break_lines_greedy, break_lines_knuth_plass,
    hyphenate_word_en_us, optical_protrusion_factors,
};
use std::fs;
use std::time::{Duration, Instant};

#[test]
fn loads_bundled_ia_writer_inter_and_stix_two_math_fonts() {
    let lib = FontLibrary::load_default();
    assert!(
        !lib.faces.is_empty(),
        "expected bundled fonts from FOLIO_FONT_DIR"
    );
    assert!(
        lib.family_name(ArticleFont::IaWriterQuattro)
            .to_lowercase()
            .contains("quattro"),
        "got {}",
        lib.family_name(ArticleFont::IaWriterQuattro)
    );
    assert!(
        lib.family_name(ArticleFont::IaWriterDuospace)
            .to_lowercase()
            .contains("duo"),
        "got {}",
        lib.family_name(ArticleFont::IaWriterDuospace)
    );
    assert!(
        lib.family_name(ArticleFont::IaWriterMono)
            .to_lowercase()
            .contains("mono"),
        "got {}",
        lib.family_name(ArticleFont::IaWriterMono)
    );
    assert!(
        lib.ui_family.to_lowercase().contains("inter"),
        "got {}",
        lib.ui_family
    );
    assert!(
        lib.math_font_data.is_some(),
        "expected STIX Two Math font bytes"
    );
}

#[test]
fn loads_bundled_serif_and_slab_fonts_without_colliding_with_ia_writer_duo() {
    let lib = FontLibrary::load_default();
    let etoile = lib.family_name(ArticleFont::IosevkaEtoile).to_lowercase();
    assert!(
        etoile.contains("iosevka etoile") && !etoile.contains("oblique"),
        "expected Iosevka Etoile upright family, got {etoile:?}"
    );
    let comfy = lib.family_name(ArticleFont::IosevkaComfyDuo).to_lowercase();
    assert!(
        comfy.contains("iosevka comfy") && comfy.contains("duo"),
        "expected Iosevka Comfy Wide Motion Duo family, got {comfy:?}"
    );
    let courier = lib.family_name(ArticleFont::CourierPrime).to_lowercase();
    assert!(
        courier.contains("courier prime"),
        "expected Courier Prime family, got {courier:?}"
    );
    let ia_duo = lib
        .family_name(ArticleFont::IaWriterDuospace)
        .to_lowercase();
    assert!(
        ia_duo.contains("ia writer") && ia_duo.contains("duo"),
        "iA Writer Duospace must not collide with Iosevka Comfy Duo, got {ia_duo:?}"
    );

    let mut engine = ParagraphLayoutEngine::new(lib);
    let raw = "Regular **bold** and *italic* literary prose.";
    let parsed = parse_block(raw);
    let proj = project_block(raw, &parsed, None, |_| None);
    for font in [
        ArticleFont::IosevkaEtoile,
        ArticleFont::IosevkaComfyDuo,
        ArticleFont::CourierPrime,
    ] {
        let cfg = TypographyConfig {
            article_font: font,
            ..TypographyConfig::default()
        };
        let shaped = engine.layout_projection(&proj, &cfg);
        assert!(
            !shaped.lines.is_empty() && shaped.lines[0].glyphs.len() >= 10,
            "expected shaped glyphs for {font:?}"
        );
    }
}

#[test]
fn liang_hyphenation_splits_long_english_words_at_valid_syllable_boundaries() {
    let breaks = hyphenate_word_en_us("typography");
    assert!(
        !breaks.is_empty(),
        "expected hyphenation points in typography"
    );
    // Verify each break falls on a valid UTF-8 boundary inside the word.
    for &b in &breaks {
        assert!(b > 0 && b < "typography".len());
        assert!("typography".is_char_boundary(b));
    }

    // Short words do not get hyphenated.
    assert!(hyphenate_word_en_us("book").is_empty());
}

#[test]
fn knuth_plass_beats_greedy_on_uneven_prose_and_inserts_discretionary_hyphens() {
    // Classic tight-measure prose where greedy packs line 1 tightly and leaves a huge gap on line 2,
    // whereas Knuth-Plass balances spacing globally across lines.
    let words = [
        ("In", 18.0),
        ("the", 24.0),
        ("olden", 42.0),
        ("days", 36.0),
        ("extraordinarily", 120.0),
        ("fine", 28.0),
        ("books", 44.0),
        ("were", 36.0),
        ("set", 24.0),
        ("by", 20.0),
        ("hand.", 44.0),
    ];

    let mut items: Vec<KpItem<&str>> = Vec::new();
    for (i, &(w, width)) in words.iter().enumerate() {
        if i > 0 {
            items.push(KpItem::Glue {
                width: 6.0,
                stretch: 3.0,
                shrink: 2.0,
            });
        }
        if w == "extraordinarily" {
            // Allow hyphenation extra-ordi-narily
            items.push(KpItem::Box {
                width: 40.0,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: "extra",
            });
            items.push(KpItem::Penalty {
                width: 6.0,
                penalty: 50.0,
                flagged: true,
                right_protrusion: 3.9,
            });
            items.push(KpItem::Box {
                width: 34.0,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: "ordi",
            });
            items.push(KpItem::Penalty {
                width: 6.0,
                penalty: 50.0,
                flagged: true,
                right_protrusion: 3.9,
            });
            items.push(KpItem::Box {
                width: 46.0,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: "narily",
            });
        } else {
            items.push(KpItem::Box {
                width,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: w,
            });
        }
    }

    let line_width = 186.0;
    let kp = break_lines_knuth_plass(&items, line_width, AlignmentMode::Justified);
    let greedy = break_lines_greedy(&items, line_width);

    assert!(!kp.is_empty());
    let kp_demerits: f32 = kp.iter().map(|l| l.demerits).sum();
    let greedy_demerits: f32 = greedy.iter().map(|l| l.demerits).sum();
    assert!(
        kp_demerits <= greedy_demerits,
        "Knuth-Plass demerits ({kp_demerits}) should not exceed greedy ({greedy_demerits})"
    );
    // Verify at least one hyphenation opportunity was used cleanly on this tight measure.
    assert!(kp.iter().any(|l| l.ends_with_hyphen));
}

#[test]
fn optical_margin_alignment_hangs_opening_quotes_left_and_punctuation_right() {
    let (l_quote, _) = optical_protrusion_factors('“');
    let (_, r_period) = optical_protrusion_factors('.');
    let (_, r_hyphen) = optical_protrusion_factors('-');
    let (l_a, r_a) = optical_protrusion_factors('A');

    assert!(l_quote > 0.0);
    assert!(r_period > 0.0);
    assert!(r_hyphen > 0.0);
    assert_eq!((l_a, r_a), (0.0, 0.0));
}

#[test]
fn harfrust_shapes_opentype_ligatures_when_enabled_and_separates_when_disabled() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());

    // STIX Two Text has classic 'fi' / 'fl' / 'ffi' OpenType ligatures (liga).
    let with_lig = TypographyConfig {
        article_font: ArticleFont::StixTwoText,
        enable_ligatures: true,
        ..TypographyConfig::default()
    };
    let without_lig = TypographyConfig {
        article_font: ArticleFont::StixTwoText,
        enable_ligatures: false,
        ..TypographyConfig::default()
    };

    let shaped_on = engine.layout_plain("fine flower difficult waffle office", &with_lig);
    let shaped_off = engine.layout_plain("fine flower difficult waffle office", &without_lig);

    let gids_on: Vec<u32> = shaped_on
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter().map(|g| g.glyph_id))
        .collect();
    let gids_off: Vec<u32> = shaped_off
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter().map(|g| g.glyph_id))
        .collect();
    // STIX Two Text substitutes contextual ligature/alternate glyphs (calt/liga) for fi/fl/ffi/ffl
    // when OpenType ligatures are enabled vs raw f/i/l glyph IDs when disabled.
    assert_ne!(
        gids_on, gids_off,
        "expected OpenType ligatures/contextual alternates to alter shaped glyph IDs"
    );
    assert_eq!(gids_on.len(), gids_off.len());
    // Specifically verify the 'fi' pair at the start of "fine" changed glyph IDs.
    assert_ne!(&gids_on[0..2], &gids_off[0..2]);
}

#[test]
fn paragraph_caret_rect_and_point_hit_test_round_trip_across_wrapped_lines() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        measure_px: 260.0,
        ..TypographyConfig::default()
    };

    let raw = "Good **typography** invites the reader to stay inside the essay for hours without visual fatigue.";
    let parsed = parse_block(raw);
    let proj = project_block(raw, &parsed, None, |_| None);
    let para = engine.layout_projection(&proj, &cfg);

    assert!(para.lines.len() >= 2, "expected multi-line wrap at 260px");
    assert!(para.total_height > 40.0);

    // Check caret position at a mid-paragraph word ("reader") and hit-test back.
    let target = proj.display_text.find("reader").unwrap();
    let caret = para.caret_rect_for_display_byte(target);
    assert!(caret.height > 10.0);
    let hit = para.display_byte_at_point(caret.x + 1.0, caret.y + caret.height * 0.5);
    assert!(
        hit.abs_diff(target) <= 2,
        "hit-test {hit} drifted too far from target {target}"
    );
}

#[test]
fn background_height_convergence_measures_blocks_asynchronously() {
    let mut doc = DocumentBuffer::from_markdown(
        "Paragraph one.\n\nParagraph two with more prose to wrap.\n\nParagraph three.",
    );
    let snap = doc.snapshot();
    let worker = HeightConvergenceWorker::spawn();
    worker.submit(snap, TypographyConfig::default());

    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.len() < 3 && Instant::now() < deadline {
        if let Some(m) = worker.recv_timeout(Duration::from_millis(500)) {
            received.push(m);
        }
    }

    assert_eq!(received.len(), 3, "expected all 3 blocks measured");
    for m in received {
        assert!(m.height_px > 10.0);
        assert!(doc.apply_measured_height(m.block_idx, m.generation, m.height_px));
    }
    doc.check_invariants();
}

#[test]
fn viewport_shaping_of_200000_word_document_meets_latency_budgets() {
    let sentence = "Typography shapes how a reader moves through a long essay without noticing the craft behind the page. ";
    let mut para = String::with_capacity(600);
    for _ in 0..5 {
        para.push_str(sentence);
    }
    para.push_str("\n\n");

    let mut huge = String::with_capacity(para.len() * 2500);
    for _ in 0..2500 {
        huge.push_str(&para);
    }

    let doc = DocumentBuffer::from_markdown(&huge);
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    // Warm up one call so font tables and hyphenation dict are loaded (steady-state interactive cost).
    let _ = engine.layout_plain("warmup", &cfg);

    // Shape 12 visible paragraphs (~1 full viewport).
    let visible = doc.visible_blocks(doc.total_height() * 0.5, 900.0);
    let t_vis = Instant::now();
    for idx in visible.clone() {
        let proj = folio_core::project_block_data(&doc.block(idx).data, None, |_| None);
        let laid = engine.layout_projection(&proj, &cfg);
        assert!(laid.total_height > 0.0);
    }
    let vis_ms = t_vis.elapsed().as_secs_f64() * 1000.0;

    // Shape 1 edited paragraph (single keystroke cost).
    let t_key = Instant::now();
    let proj = folio_core::project_block_data(&doc.block(1250).data, Some(15), |_| None);
    let _ = engine.layout_projection(&proj, &cfg);
    let key_ms = t_key.elapsed().as_secs_f64() * 1000.0;

    let key_budget = if cfg!(debug_assertions) { 8.0 } else { 2.0 };
    let vis_budget = if cfg!(debug_assertions) { 60.0 } else { 16.0 };
    assert!(
        key_ms < key_budget,
        "1-paragraph keystroke shape took {key_ms:.2} ms (budget < {key_budget:.1} ms)"
    );
    assert!(
        vis_ms < vis_budget,
        "viewport ({} blocks) shape took {vis_ms:.2} ms (budget < {vis_budget:.1} ms)",
        visible.len()
    );
}

#[test]
fn caret_and_selection_spans_advance_smoothly_across_internal_and_trailing_spaces() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    let para = engine.layout_plain("Hello world   ", &cfg);
    assert_eq!(para.lines.len(), 1);
    let before_space = para.caret_rect_for_display_byte(5); // after "Hello"
    let after_space = para.caret_rect_for_display_byte(6); // before "world"
    assert!(
        after_space.x > before_space.x + 2.0,
        "caret must move strictly forward across space: before={} after={}",
        before_space.x,
        after_space.x
    );

    // Trailing spaces also advance the caret smoothly.
    let end_word = para.caret_rect_for_display_byte(11); // after "world"
    let after_1_sp = para.caret_rect_for_display_byte(12);
    let after_3_sp = para.caret_rect_for_display_byte(14);
    assert!(after_1_sp.x > end_word.x + 1.0);
    assert!(after_3_sp.x > after_1_sp.x + 2.0);

    // Caret spans include the internal space range `5..6` so selection highlights through spaces.
    assert!(
        para.lines[0]
            .caret_spans
            .iter()
            .any(|s| s.display_byte_range == (5..6) && s.x_end > s.x_start),
        "internal space 5..6 must have a positive-width CaretSpan"
    );
}

#[test]
fn explicit_newlines_and_empty_lines_produce_distinct_visual_lines() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    let para = engine.layout_plain("line1\n\nline3\n", &cfg);
    assert_eq!(para.lines.len(), 4);
    assert!(para.lines[1].y_top > para.lines[0].y_top);
    assert!(para.lines[2].y_top > para.lines[1].y_top);
    assert!(para.lines[3].y_top > para.lines[2].y_top);

    // Caret at byte 6 (start of empty line 2) sits on line 1, not line 0.
    let r0 = para.caret_rect_for_display_byte(5);
    let r1 = para.caret_rect_for_display_byte(6);
    let r2 = para.caret_rect_for_display_byte(7);
    let r3 = para.caret_rect_for_display_byte(13);
    assert!(r1.y > r0.y);
    assert!(r2.y > r1.y);
    assert!(r3.y > r2.y);
}

#[test]
fn wrapped_line_layout_and_hit_testing_stay_identical_across_hidpi_scales() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let text = "Folio is a native block-based Markdown writer for long-form essays and academic manuscripts. Place the cursor on line two, line three, or line four and verify exact hit-testing.";

    let cfg_1x = TypographyConfig {
        display_scale: 1.0,
        measure_px: 420.0,
        ..TypographyConfig::default()
    };
    let cfg_15x = TypographyConfig {
        display_scale: 1.5,
        ..cfg_1x.clone()
    };
    let cfg_2x = TypographyConfig {
        display_scale: 2.0,
        ..cfg_1x.clone()
    };

    let p1 = engine.layout_plain(text, &cfg_1x);
    let p15 = engine.layout_plain(text, &cfg_15x);
    let p2 = engine.layout_plain(text, &cfg_2x);

    assert!(p1.lines.len() >= 3, "expected 3+ wrapped lines");
    assert_eq!(p1.lines.len(), p15.lines.len());
    assert_eq!(p1.lines.len(), p2.lines.len());
    assert!((p1.total_height - p2.total_height).abs() < 0.01);

    // Hit-testing every wrapped line (line 1, 2, 3...) must round-trip cleanly at 1x, 1.5x, and 2x.
    for line in &p2.lines {
        let mid_byte = (line.display_byte_range.start + line.display_byte_range.end) / 2;
        let caret = p2.caret_rect_for_display_byte(mid_byte);
        let hit = p2.display_byte_at_point(caret.x + 1.0, line.y_top + line.line_height * 0.5);
        assert!(
            hit.abs_diff(mid_byte) <= 2,
            "HiDPI hit-test on wrapped line drifted: got {hit}, expected ~{mid_byte}"
        );
    }
}

#[test]
fn hanging_indent_shifts_continuation_lines_without_overflowing_measure() {
    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let entry = "Bringhurst, Robert. The Elements of Typographic Style: Version 4.0, Twentieth Anniversary Edition. Hartley & Marks Publishers, 2012. https://example.org/elements-of-typographic-style";
    let cfg = TypographyConfig {
        measure_px: 460.0,
        hanging_indent_px: 28.0,
        ..TypographyConfig::default()
    };
    let laid = engine.layout_plain(entry, &cfg);
    assert!(
        laid.lines.len() >= 3,
        "expected bibliography entry to wrap across at least 3 lines, got {}",
        laid.lines.len()
    );
    let line0_x = laid.lines[0].glyphs.first().expect("line 0 glyph").x;
    let line1_x = laid.lines[1].glyphs.first().expect("line 1 glyph").x;
    assert!(
        line0_x < 6.0,
        "line 0 should start flush left, got x={line0_x}"
    );
    assert!(
        (line1_x - 28.0).abs() < 4.0,
        "continuation line 1 should start at hanging indent ~28px, got x={line1_x}"
    );
    for (idx, line) in laid.lines.iter().enumerate() {
        let max_right = line
            .glyphs
            .iter()
            .map(|g| g.x + g.advance)
            .fold(0.0_f32, f32::max);
        assert!(
            max_right <= cfg.measure_px + 12.0,
            "line {idx} overflowed measure {}: max_right={max_right}",
            cfg.measure_px
        );
    }
}

#[test]
fn ui_font_bytes_selects_upright_inter_face_and_ui_font_faces_includes_both_styles() {
    use skrifa::MetadataProvider as _;

    let lib = FontLibrary::load_default();
    let primary = lib
        .ui_font_bytes()
        .expect("bundled Inter UI font must load from FOLIO_FONT_DIR");
    let primary_ref = skrifa::FontRef::new(&primary).expect("parse primary UI font");
    assert!(
        matches!(primary_ref.attributes().style, skrifa::attribute::Style::Normal),
        "ui_font_bytes() must select upright InterVariable.ttf, not italic (got {:?})",
        primary_ref.attributes().style
    );

    let all = lib.ui_font_faces();
    assert!(
        all.len() >= 2,
        "ui_font_faces() should return both upright and italic bundled Inter faces, got {}",
        all.len()
    );
    let styles: Vec<skrifa::attribute::Style> = all
        .iter()
        .map(|bytes| {
            skrifa::FontRef::new(bytes)
                .expect("parse UI face")
                .attributes()
                .style
        })
        .collect();
    assert!(
        matches!(styles[0], skrifa::attribute::Style::Normal),
        "first UI font face must be upright Style::Normal, got {styles:?}"
    );
    assert!(
        styles
            .iter()
            .any(|s| !matches!(s, skrifa::attribute::Style::Normal)),
        "ui_font_faces() should also include the italic UI face, got {styles:?}"
    );
}

#[test]
fn bundled_fonts_load_via_mmap_without_copying_large_ttc_into_heap() {
    let lib = FontLibrary::load_default();
    assert!(!lib.faces.is_empty(), "expected bundled fonts to load");
    #[cfg(target_os = "linux")]
    if lib.faces.iter().any(|f| {
        fs::canonicalize(&f.path)
            .is_ok_and(|p| folio_typo::fonts::is_readonly_nix_store_path(&p))
    }) {
        let mmap_count = lib.faces.iter().filter(|f| f.data.is_mmap()).count();
        assert!(
            mmap_count >= 4,
            "immutable read-only /nix/store bundled fonts must load via memory mapping rather than copying 95 MB into heap Vec<u8> (got {mmap_count} mmapped faces out of {})",
            lib.faces.len()
        );
    }
    // Verify UI and PDF byte accessors still return valid parsed font data.
    assert!(!lib.ui_font_faces().is_empty());
    assert!(!lib.code_font_faces().is_empty());
    assert!(!lib.courier_prime_pdf_fonts().is_empty());
}

#[test]
fn regression_mutable_font_file_loads_owned_and_survives_external_truncation() {
    let lib = FontLibrary::load_default();
    let sample = lib
        .faces
        .iter()
        .find(|f| f.path.is_file())
        .expect("expected at least one bundled font file");

    let tmp = tempfile::TempDir::new().expect("tempdir");
    let mutable_copy = tmp.path().join("mutable_font.ttf");
    fs::write(&mutable_copy, sample.data.as_ref()).expect("write mutable font copy");

    let loaded = folio_typo::FontBytes::from_path(&mutable_copy).expect("load mutable font");
    assert!(
        !loaded.is_mmap(),
        "mutable font files outside read-only /nix/store must never be memory-mapped"
    );

    // Even a chmod-readonly file on a mutable filesystem must not be memory-mapped.
    let ro_mutable_copy = tmp.path().join("readonly_on_mutable_fs.ttf");
    fs::copy(&sample.path, &ro_mutable_copy).expect("copy readonly sample font into tempdir");
    let ro_loaded = folio_typo::FontBytes::from_path(&ro_mutable_copy).expect("load ro copy");
    assert!(
        !ro_loaded.is_mmap(),
        "read-only mode bits on a writable mount must not allow unsafe mmap"
    );

    // Truncating and deleting the backing file after load must never SIGBUS or corrupt bytes.
    fs::write(&mutable_copy, b"").expect("truncate backing file");
    fs::remove_file(&mutable_copy).expect("remove backing file");
    assert_eq!(loaded.len(), sample.data.len());
    assert_eq!(loaded.as_ref(), sample.data.as_ref());
    assert!(skrifa::raw::FileRef::new(&loaded).is_ok());
}

#[test]
fn regression_cjk_spaceless_prose_and_overlong_tokens_wrap_within_measure_and_respect_kinsoku() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let typo = TypographyConfig {
        measure_px: 240.0,
        font_size_px: 18.0,
        enable_hyphenation: false,
        ..TypographyConfig::default()
    };

    // 1. Spaceless CJK paragraph with Kinsoku opening/closing punctuation.
    let cjk = "「これは日本語の長い段落です。空白がなくても行幅に合わせて自然に折り返される必要があります。」さらに続けて文章を書きます。漢字と仮名が混ざっても問題ありません。";
    let laid_cjk = engine.layout_plain(cjk, &typo);
    assert!(
        laid_cjk.lines.len() >= 3,
        "spaceless CJK paragraph must wrap across multiple lines, got {} line(s) (width={:?})",
        laid_cjk.lines.len(),
        laid_cjk.lines.first().map(|l| l.width)
    );
    for (idx, line) in laid_cjk.lines.iter().enumerate() {
        assert!(
            line.width <= typo.measure_px + 48.0,
            "CJK line {idx} overflowed measure {} with width {}",
            typo.measure_px,
            line.width
        );
        let slice = &cjk[line.display_byte_range.clone()];
        if idx > 0 {
            let first_ch = slice.chars().next();
            assert!(
                !matches!(first_ch, Some('。' | '、' | '」')),
                "CJK line {idx} must not start with closing Kinsoku char {first_ch:?}: {slice:?}"
            );
        }
        if idx + 1 < laid_cjk.lines.len() {
            let last_ch = slice.chars().last();
            assert!(
                !matches!(last_ch, Some('「')),
                "CJK line {idx} must not end with opening Kinsoku char {last_ch:?}: {slice:?}"
            );
        }
    }

    // 2. Unbreakable overlong Latin token (e.g., SHA hash / identifier) must emergency-wrap.
    let hash_token = "0123456789abcdef".repeat(6);
    let laid_token = engine.layout_plain(&hash_token, &typo);
    assert!(
        laid_token.lines.len() >= 3,
        "overlong unbreakable token must wrap via emergency grapheme breaks, got {} line(s)",
        laid_token.lines.len()
    );
    for (idx, line) in laid_token.lines.iter().enumerate() {
        assert!(
            line.width <= typo.measure_px + 32.0,
            "token line {idx} overflowed measure {} with width {}",
            typo.measure_px,
            line.width
        );
    }
}

#[test]
fn regression_rtl_arabic_and_hebrew_paragraphs_wrap_in_logical_order_with_accurate_caret_hit_testing()
{
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let typo = TypographyConfig {
        measure_px: 220.0,
        font_size_px: 18.0,
        ..TypographyConfig::default()
    };

    let samples = [
        (
            "Arabic",
            "مرحبا بكم في عالم الطباعة الرقمية الحديثة حيث تتدفق الكلمات العربية بوضوح وجمال عبر السطور المتعددة",
        ),
        (
            "Hebrew",
            "שלום לכולם בעולם הטיפוגרפיה הדיגיטלית המודרנית שבו המילים העבריות זורמות בצורה ברורה ויפה לאורך השורות",
        ),
    ];

    for (label, text) in samples {
        let laid = engine.layout_plain(text, &typo);
        assert!(
            laid.lines.len() >= 2,
            "{label}: paragraph must wrap across multiple lines at measure {}, got {}",
            typo.measure_px,
            laid.lines.len()
        );
        // Line 0 must begin at logical byte 0 (first words at top, NOT reversed!).
        assert_eq!(
            laid.lines[0].display_byte_range.start, 0,
            "{label}: first visual line must start at byte 0, got {:?}",
            laid.lines[0].display_byte_range
        );
        assert_eq!(
            laid.lines.last().unwrap().display_byte_range.end,
            text.len(),
            "{label}: last visual line must end at text.len() ({})",
            text.len()
        );
        for pair in laid.lines.windows(2) {
            assert!(
                pair[0].display_byte_range.start < pair[0].display_byte_range.end,
                "{label}: line byte range must be non-empty: {:?}",
                pair[0].display_byte_range
            );
            assert!(
                pair[0].display_byte_range.end <= pair[1].display_byte_range.start,
                "{label}: lines must advance in strictly logical byte order: {:?} vs {:?}",
                pair[0].display_byte_range,
                pair[1].display_byte_range
            );
        }

        // Caret on line 0 must move right-to-left as logical byte increases, and point hit-testing
        // must map back onto line 0's logical byte range.
        let line0 = &laid.lines[0];
        let start_caret = laid.caret_rect_for_display_byte(line0.display_byte_range.start);
        let mid_byte = text
            .char_indices()
            .map(|(i, _)| i)
            .find(|&i| i > line0.display_byte_range.start && i < line0.display_byte_range.end)
            .expect("mid char boundary on line 0");
        let mid_caret = laid.caret_rect_for_display_byte(mid_byte);
        assert!(
            start_caret.x > mid_caret.x + 1.0,
            "{label}: RTL caret must advance right-to-left on line 0 (byte 0 x={}, byte {mid_byte} x={})",
            start_caret.x,
            mid_caret.x
        );

        let hit_mid = laid.display_byte_at_point(mid_caret.x, mid_caret.y + line0.line_height * 0.5);
        assert!(
            hit_mid >= line0.display_byte_range.start && hit_mid <= line0.display_byte_range.end,
            "{label}: hit-testing line 0 caret point must land inside line 0 byte range {:?}, got {hit_mid}",
            line0.display_byte_range
        );
    }

    // Mixed BiDi paragraph must also produce non-collapsed byte ranges and valid carets.
    let mixed = "Hello مرحبا world";
    let laid_mixed = engine.layout_plain(mixed, &typo);
    assert_eq!(laid_mixed.lines[0].display_byte_range.start, 0);
    assert_eq!(
        laid_mixed.lines.last().unwrap().display_byte_range.end,
        mixed.len()
    );
}

#[test]
fn regression_hanging_indent_does_not_prune_valid_line_zero_solution() {
    use folio_typo::knuth_plass::break_lines_knuth_plass_with_indent;

    // Line 0 width = 200 px, continuation lines (hanging_indent = 60 px) = 140 px.
    // Under RaggedRight, `best[1]` (word 0 alone on line 0) is reachable (`Some`).
    // At `b_idx = 3` (end of all 3 words), `a_idx = 1` evaluates words 1+2 = 75 + 6 + 75 = 156 px
    // (> 140 + shrink 2 = 142 -> overfull with 2 boxes), which must NOT break out before trying
    // `a_idx = 0` where words 0+1+2 = 30 + 6 + 75 + 6 + 75 = 192 px fit cleanly inside 200 px!
    let items = vec![
        KpItem::Box {
            width: 30.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "a",
        },
        KpItem::Glue {
            width: 6.0,
            stretch: 3.0,
            shrink: 2.0,
        },
        KpItem::Box {
            width: 75.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "bbbb",
        },
        KpItem::Glue {
            width: 6.0,
            stretch: 3.0,
            shrink: 2.0,
        },
        KpItem::Box {
            width: 75.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "cccc",
        },
    ];

    let lines =
        break_lines_knuth_plass_with_indent(&items, 200.0, 60.0, AlignmentMode::RaggedRight);
    assert_eq!(
        lines.len(),
        1,
        "all 3 boxes (192 px) fit inside line-0 measure (200 px) even though boxes 1..=2 overflow the indented continuation measure (140 px); got {lines:?}"
    );
    assert_eq!(lines[0].item_range, 0..items.len());
}

#[test]
fn regression_knuth_plass_sanitizes_nan_and_inf_inputs_without_poisoning_dp() {
    use folio_typo::knuth_plass::break_lines_knuth_plass_with_indent;

    let normal_items = vec![
        KpItem::Box {
            width: 50.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "hello",
        },
        KpItem::Glue {
            width: 6.0,
            stretch: 3.0,
            shrink: 2.0,
        },
        KpItem::Box {
            width: 50.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "world",
        },
    ];

    for alignment in [
        AlignmentMode::Justified,
        AlignmentMode::RaggedRight,
        AlignmentMode::Centered,
    ] {
        for &(lw, hang) in &[
            (f32::INFINITY, 0.0),
            (f32::NAN, 0.0),
            (200.0, f32::NAN),
            (200.0, f32::INFINITY),
        ] {
            let lines = break_lines_knuth_plass_with_indent(&normal_items, lw, hang, alignment);
            assert!(
                !lines.is_empty(),
                "must produce lines for lw={lw}, hang={hang}, {alignment:?}"
            );
            for line in &lines {
                assert!(
                    line.demerits.is_finite() && line.adjustment_ratio.is_finite(),
                    "non-finite output for lw={lw}, hang={hang}, {alignment:?}: {line:?}"
                );
            }
        }
    }

    // Non-finite item dimensions must never poison the DP with NaN demerits or ratios.
    let poisoned_items = vec![
        KpItem::Box {
            width: f32::NAN,
            left_protrusion: f32::NAN,
            right_protrusion: f32::INFINITY,
            payload: "bad",
        },
        KpItem::Glue {
            width: f32::INFINITY,
            stretch: f32::NAN,
            shrink: f32::NEG_INFINITY,
        },
        KpItem::Penalty {
            width: f32::NAN,
            penalty: f32::NAN,
            flagged: true,
            right_protrusion: f32::NAN,
        },
        KpItem::Box {
            width: 60.0,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: "ok",
        },
    ];

    for alignment in [
        AlignmentMode::Justified,
        AlignmentMode::RaggedRight,
        AlignmentMode::Centered,
    ] {
        let lines = break_lines_knuth_plass_with_indent(&poisoned_items, 180.0, 0.0, alignment);
        assert!(!lines.is_empty());
        for line in &lines {
            assert!(
                line.demerits.is_finite()
                    && line.adjustment_ratio.is_finite()
                    && line.left_hang_px.is_finite()
                    && line.right_hang_px.is_finite(),
                "non-finite output on poisoned items ({alignment:?}): {line:?}"
            );
        }
    }
}

#[test]
fn regression_multi_space_line_wrap_preserves_all_caret_spans_and_byte_ranges() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let text = "Typography     continuity";
    let space_start = "Typography".len();
    let second_word_start = text.find("continuity").unwrap();

    // Choose a measure that forces a wrap between "Typography" and "continuity".
    let cfg = TypographyConfig {
        measure_px: 140.0,
        font_size_px: 18.0,
        alignment: AlignmentMode::RaggedRight,
        enable_hyphenation: false,
        ..TypographyConfig::default()
    };
    let laid = engine.layout_plain(text, &cfg);
    assert_eq!(
        laid.lines.len(),
        2,
        "expected 2 wrapped lines at measure 140, got {}",
        laid.lines.len()
    );
    assert_eq!(
        laid.lines[0].display_byte_range.end, second_word_start,
        "line 0 must cover all 5 wrap spaces up to byte {second_word_start}, got {:?}",
        laid.lines[0].display_byte_range
    );
    assert_eq!(laid.lines[1].display_byte_range.start, second_word_start);

    // Every single space byte in space_start..second_word_start must have its own CaretSpan on line 0
    // with strictly increasing caret X positions.
    let mut prev_x = f32::NEG_INFINITY;
    for byte in space_start..second_word_start {
        assert!(
            laid.lines[0]
                .caret_spans
                .iter()
                .any(|s| s.display_byte_range == (byte..byte + 1)),
            "missing CaretSpan for wrap space byte {byte}..{} on line 0: {:?}",
            byte + 1,
            laid.lines[0].caret_spans
        );
        let rect = laid.caret_rect_for_display_byte(byte);
        assert!(
            rect.x > prev_x,
            "caret x at wrap space byte {byte} ({}) must strictly advance past previous ({prev_x})",
            rect.x
        );
        prev_x = rect.x;
    }
}

#[test]
fn regression_discretionary_hyphen_uses_variable_weight_and_breakpoint_style() {
    use folio_core::{DisplayProjection, RunStyle, StyledRun};
    use skrifa::MetadataProvider as _;
    use skrifa::instance::{LocationRef, NormalizedCoord, Size as SkrifaSize};

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);

    // 1. Mid-word style change: prefix is regular 18pt, suffix is heading level 1 (1.75x size) bold.
    // The hyphen break inside the large bold suffix must measure its penalty and glyph from the
    // break-point atom (idx - 1), NOT word_atoms[0] (regular 18pt).
    let text = "preinternationalization continues smoothly across the page.";
    let prefix_len = "pre".len();
    let word_len = "preinternationalization".len();
    let mut heading_style = RunStyle::default();
    heading_style.heading_level = 1;
    let proj = DisplayProjection::from_styled_runs(
        text.to_owned(),
        vec![
            StyledRun {
                display_range: 0..prefix_len,
                style: RunStyle::default(),
                object: None,
            },
            StyledRun {
                display_range: prefix_len..word_len,
                style: heading_style,
                object: None,
            },
            StyledRun {
                display_range: word_len..text.len(),
                style: RunStyle::default(),
                object: None,
            },
        ],
    );
    let cfg = TypographyConfig {
        article_font: ArticleFont::StixTwoText,
        font_size_px: 18.0,
        measure_px: 260.0,
        alignment: AlignmentMode::Justified,
        enable_hyphenation: true,
        ..TypographyConfig::default()
    };
    let laid = engine.layout_projection(&proj, &cfg);
    let hyphen_line = laid
        .lines
        .iter()
        .find(|l| l.ends_with_hyphen)
        .expect("expected a hyphenated break inside the large bold suffix");
    let hyphen_glyph = hyphen_line
        .glyphs
        .last()
        .expect("hyphenated line must end with discretionary hyphen glyph");
    assert!(
        hyphen_glyph.font_size > cfg.font_size_px * 1.5,
        "discretionary hyphen must inherit break-point atom font_size ({}), not word_atoms[0] ({})",
        hyphen_glyph.font_size,
        cfg.font_size_px
    );

    // 2. Variable-font coordinates: Inter Variable's hyphen width increases significantly at Bold
    // weight (700) vs default weight (400). Use a custom FontLibrary preset or verify directly via
    // a FontLibrary whose preset points at bundled InterVariable.
    let mut inter_fonts = FontLibrary::load_default();
    let inter_family = inter_fonts.ui_family.clone();
    inter_fonts
        .family_by_preset
        .insert(ArticleFont::IaWriterQuattro, inter_family);
    let mut inter_engine = ParagraphLayoutEngine::new(inter_fonts);
    let raw_bold = "**Internationalization** and **characterization** require precise hyphen metrics.";
    let parsed_bold = parse_block(raw_bold);
    let proj_bold = project_block(raw_bold, &parsed_bold, None, |_| None);
    let bold_cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: 24.0,
        measure_px: 190.0,
        alignment: AlignmentMode::Justified,
        enable_hyphenation: true,
        ..TypographyConfig::default()
    };
    let laid_bold = inter_engine.layout_projection(&proj_bold, &bold_cfg);
    let bold_hyphen_line = laid_bold
        .lines
        .iter()
        .find(|l| l.ends_with_hyphen)
        .expect("expected hyphenated line in bold Inter Variable prose");
    let bold_hyphen = bold_hyphen_line
        .glyphs
        .last()
        .expect("hyphenated line must end with discretionary hyphen glyph");
    assert!(
        !bold_hyphen.normalized_coords.as_slice().is_empty(),
        "expected non-default variable-font coordinates on bold Inter Variable"
    );

    let font = skrifa::FontRef::from_index(bold_hyphen.font_data.as_ref(), bold_hyphen.font_index)
        .expect("valid font");
    let gid = skrifa::GlyphId::new(bold_hyphen.glyph_id);
    let coords: Vec<NormalizedCoord> = bold_hyphen
        .normalized_coords
        .as_slice()
        .iter()
        .copied()
        .map(NormalizedCoord::from_bits)
        .collect();
    let expected_adv = font
        .glyph_metrics(
            SkrifaSize::new(bold_hyphen.font_size),
            LocationRef::new(&coords),
        )
        .advance_width(gid)
        .expect("hyphen advance at variable location");
    let default_adv = font
        .glyph_metrics(
            SkrifaSize::new(bold_hyphen.font_size),
            LocationRef::default(),
        )
        .advance_width(gid)
        .expect("hyphen advance at default location");

    assert!(
        (expected_adv - default_adv).abs() > 0.05,
        "test precondition: bold Inter Variable location ({expected_adv}) must differ from default ({default_adv})"
    );
    assert!(
        (bold_hyphen.advance - expected_adv).abs() < 1e-3,
        "discretionary hyphen advance ({}) must match variable-font location advance ({expected_adv}), not default ({default_adv})",
        bold_hyphen.advance
    );
}

#[test]
fn regression_para_cache_distinguishes_inline_objects_with_identical_display_text() {
    use folio_core::{DisplayProjection, InlineObject, RunStyle, StyledRun};
    use std::sync::Arc;

    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    let proj_short = DisplayProjection::from_styled_runs(
        "\u{FFFC}".to_owned(),
        vec![StyledRun {
            display_range: 0.."\u{FFFC}".len(),
            style: RunStyle::default(),
            object: Some(InlineObject::Math {
                tex: "x".to_owned(),
            }),
        }],
    );
    let proj_long = DisplayProjection::from_styled_runs(
        "\u{FFFC}".to_owned(),
        vec![StyledRun {
            display_range: 0.."\u{FFFC}".len(),
            style: RunStyle::default(),
            object: Some(InlineObject::Math {
                tex: r"\frac{\alpha + \beta + \gamma}{\delta + \epsilon}".to_owned(),
            }),
        }],
    );

    let first_short = engine.layout_projection_cached(&proj_short, &cfg);
    let first_long = engine.layout_projection_cached(&proj_long, &cfg);
    let second_short = engine.layout_projection_cached(&proj_short, &cfg);

    let w_short = first_short.lines[0].inline_boxes[0].rect.width;
    let w_long = first_long.lines[0].inline_boxes[0].rect.width;
    assert!(
        w_long > w_short + 10.0,
        "longer inline math ({w_long}) must be wider than short inline math ({w_short})"
    );
    assert!(
        Arc::ptr_eq(&first_short, &second_short),
        "different InlineObject payloads must hash to distinct para_cache keys instead of colliding and evicting each other"
    );
}

#[test]
fn regression_glyph_font_data_uses_zero_copy_blob_and_stable_non_zero_font_id() {
    use folio_typo::{OpticalFaceRef, OpticalMarginCache};

    let lib = FontLibrary::load_default();
    let mut engine_a = ParagraphLayoutEngine::new(lib.clone());
    let mut engine_b = ParagraphLayoutEngine::new(lib);
    let cfg = TypographyConfig::default();

    let para_a = engine_a.layout_plain("Zero-copy blob identity.", &cfg);
    let para_b = engine_b.layout_plain("Zero-copy blob identity.", &cfg);
    let ga = &para_a.lines[0].glyphs[0];
    let gb = &para_b.lines[0].glyphs[0];

    // Both engines share the exact same underlying fontique::Blob (same Blob::id and same pointer,
    // no per-engine `.to_vec()` copy!).
    assert_eq!(ga.font_data.id(), gb.font_data.id());
    assert_eq!(ga.font_data.data().as_ptr(), gb.font_data.data().as_ptr());
    assert_ne!(
        ga.font_id(),
        0,
        "font_id must be non-zero so font glyphs never collide with vector icon font_id == 0"
    );

    // OpticalMarginCache keys by stable font_id rather than raw pointer address.
    let mut opt_cache = OpticalMarginCache::new();
    let prof = opt_cache.profile(OpticalFaceRef {
        font_id: ga.font_id(),
        data: ga.font_data.data(),
        index: ga.font_index,
        coords: ga.normalized_coords,
    });
    assert!(prof.is_some());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..proptest::prelude::ProptestConfig::default()
    })]

    #[test]
    fn pbt_knuth_plass_and_greedy_always_return_finite_valid_ranges(
        widths in proptest::collection::vec(
            proptest::prop_oneof![
                0.0f32..180.0f32,
                proptest::prelude::Just(f32::NAN),
                proptest::prelude::Just(f32::INFINITY),
                proptest::prelude::Just(f32::NEG_INFINITY),
                proptest::prelude::Just(-10.0f32),
            ],
            1..20,
        ),
        line_width in proptest::prop_oneof![
            40.0f32..400.0f32,
            proptest::prelude::Just(f32::NAN),
            proptest::prelude::Just(f32::INFINITY),
            proptest::prelude::Just(-50.0f32),
        ],
        hanging_indent in proptest::prop_oneof![
            0.0f32..120.0f32,
            proptest::prelude::Just(f32::NAN),
            proptest::prelude::Just(f32::INFINITY),
        ],
        align_idx in 0usize..3,
    ) {
        use folio_typo::knuth_plass::break_lines_knuth_plass_with_indent;

        let alignment = match align_idx {
            0 => AlignmentMode::Justified,
            1 => AlignmentMode::RaggedRight,
            _ => AlignmentMode::Centered,
        };
        let mut items = Vec::with_capacity(widths.len() * 2);
        for (idx, w) in widths.into_iter().enumerate() {
            if idx > 0 {
                items.push(KpItem::Glue {
                    width: 6.0,
                    stretch: 3.0,
                    shrink: 2.0,
                });
            }
            items.push(KpItem::Box {
                width: w,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: idx,
            });
        }

        let kp = break_lines_knuth_plass_with_indent(&items, line_width, hanging_indent, alignment);
        let greedy = break_lines_greedy(&items, line_width);
        proptest::prop_assert!(!kp.is_empty());
        proptest::prop_assert!(!greedy.is_empty());
        for line in kp.iter().chain(greedy.iter()) {
            proptest::prop_assert!(line.item_range.start <= line.item_range.end);
            proptest::prop_assert!(line.item_range.end <= items.len());
            proptest::prop_assert!(line.demerits.is_finite());
            proptest::prop_assert!(line.adjustment_ratio.is_finite());
            proptest::prop_assert!(line.left_hang_px.is_finite());
            proptest::prop_assert!(line.right_hang_px.is_finite());
        }
    }

    #[test]
    fn prop_typo19_positioned_line_width_never_double_counts_hanging_indent(
        hanging_indent in 8.0f32..80.0f32,
        measure in 260.0f32..540.0f32,
        align_idx in 0usize..3,
    ) {
        let alignment = match align_idx {
            0 => AlignmentMode::RaggedRight,
            1 => AlignmentMode::Justified,
            _ => AlignmentMode::Centered,
        };
        let fonts = FontLibrary::load_default();
        let mut engine = ParagraphLayoutEngine::new(fonts);
        let text = "Bringhurst, Robert. The Elements of Typographic Style: Twentieth Anniversary Edition, Hartley & Marks Publishers, 2012.";
        let cfg = TypographyConfig {
            measure_px: measure,
            hanging_indent_px: hanging_indent,
            alignment,
            ..TypographyConfig::default()
        };
        let laid = engine.layout_plain(text, &cfg);
        proptest::prop_assert!(laid.lines.len() >= 2);
        for (idx, line) in laid.lines.iter().enumerate() {
            if let Some(last_glyph) = line.glyphs.last() {
                let visual_right = last_glyph.x + last_glyph.advance;
                let computed_right = line.x_origin - line.left_hang_px + line.width;
                proptest::prop_assert!(
                    (computed_right - visual_right).abs() < 3.0,
                    "line {idx} ({alignment:?}, indent={hanging_indent}): x_origin({}) - left_hang({}) + width({}) = {computed_right}, actual visual_right = {visual_right}",
                    line.x_origin,
                    line.left_hang_px,
                    line.width
                );
            }
        }
    }
}

#[test]
fn typo19_hanging_indent_line_width_equals_content_width_uniformly() {
    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let entry = "Bringhurst, Robert. The Elements of Typographic Style: Version 4.0, Twentieth Anniversary Edition. Hartley & Marks Publishers, 2012.";
    for alignment in [
        AlignmentMode::RaggedRight,
        AlignmentMode::Justified,
        AlignmentMode::Centered,
    ] {
        let cfg = TypographyConfig {
            measure_px: 420.0,
            hanging_indent_px: 28.0,
            alignment,
            ..TypographyConfig::default()
        };
        let laid = engine.layout_plain(entry, &cfg);
        assert!(laid.lines.len() >= 2);
        let cont = &laid.lines[1];
        let last_glyph = cont.glyphs.last().expect("continuation glyphs");
        let actual_right = last_glyph.x + last_glyph.advance;
        let reported_right = cont.x_origin - cont.left_hang_px + cont.width;
        assert!(
            (reported_right - actual_right).abs() < 2.0,
            "{alignment:?}: x_origin({}) - left_hang({}) + width({}) = {reported_right} != actual_right {actual_right}",
            cont.x_origin,
            cont.left_hang_px,
            cont.width
        );
    }
}
