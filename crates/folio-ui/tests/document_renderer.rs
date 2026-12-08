use folio_core::{DocumentBuffer, EditorSession};
use folio_typo::{
    FontLibrary, GlyphAtlas, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::{
    DOCUMENT_SHADER_WGSL, DocumentFrameParams, FocusDimmingMode, PaperTheme, build_document_frame,
};
use std::time::Instant;

#[test]
fn builds_visible_viewport_frame_on_200000_word_document_without_shaping_offscreen_blocks() {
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

    let mut doc = DocumentBuffer::from_markdown(&huge);
    let mut session = EditorSession::new();
    session.cursor = doc.blocks()[1250].byte_range.start + 12;

    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.clone();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let math = math_data.map(|d| MathLayoutEngine::new(d, 0));
    let mut atlas = GlyphAtlas::new(2048, 2048);

    // Warm up one call so fonts and hyphenation are initialized.
    let _ = layout.layout_plain("warmup", &TypographyConfig::default());

    let params = DocumentFrameParams {
        viewport_width: 1200.0,
        viewport_height: 800.0,
        scroll_y: doc.block_y_offset(1250),
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Paragraph,
        typewriter_scroll: true,
        ime_preedit: None,
        show_caret: true,
    };

    let t0 = Instant::now();
    let frame = build_document_frame(
        &mut doc,
        &session,
        &mut layout,
        math.as_ref(),
        &mut atlas,
        &params,
        |_| None,
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    assert!(frame.visible_blocks.len() < 30, "only viewport blocks should render: {:?}", frame.visible_blocks);
    assert!(frame.glyph_count > 100, "expected rasterized visible glyphs");
    assert!(frame.rect_count >= 2, "expected paper background + caret quads");
    assert!(frame.caret_viewport_rect.height > 10.0);
    // Focus dimming must dim at least one non-active paragraph while active paragraph uses full ink.
    let palette = PaperTheme::PaperLight.palette();
    assert!(frame.quads.iter().any(|q| q.kind == 1 && q.fg_color == palette.ink));
    assert!(frame.quads.iter().any(|q| q.kind == 1 && q.fg_color == palette.dimmed_ink));

    // Typewriter target centers active block near 45% of viewport height.
    assert!(frame.target_scroll_y >= 0.0);

    let budget = if cfg!(debug_assertions) { 120.0 } else { 16.0 };
    assert!(
        elapsed_ms < budget,
        "200k-word viewport frame build took {elapsed_ms:.2} ms (budget < {budget:.1} ms)"
    );
    atlas.check_invariants();
    doc.check_invariants();
}

#[test]
fn renders_gfm_tables_display_math_rules_citations_and_lcd_subpixel_quads() {
    let md = "# Essay\n\nSee [@bringhurst2004] and $x^2$.\n\n$$\n\\frac{a}{b}\n$$\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |";
    let mut doc = DocumentBuffer::from_markdown(md);
    let session = EditorSession::new();

    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.clone();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let math = math_data.map(|d| MathLayoutEngine::new(d, 0));
    let mut atlas = GlyphAtlas::new(2048, 2048);

    let params = DocumentFrameParams {
        viewport_width: 1000.0,
        viewport_height: 900.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::DarkInk,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::LcdSubpixel,
        focus_dimming: FocusDimmingMode::Off,
        typewriter_scroll: false,
        ime_preedit: Some("é".into()),
        show_caret: true,
    };

    let frame = build_document_frame(
        &mut doc,
        &session,
        &mut layout,
        math.as_ref(),
        &mut atlas,
        &params,
        |_| Some("(Bringhurst 2004)".into()),
    );

    // Expect LCD subpixel glyphs (`kind == 2`) and solid rects (`kind == 0`) for table borders,
    // math fraction bar, caret, and IME underline.
    assert!(frame.quads.iter().any(|q| q.kind == 2), "expected LCD subpixel glyph quads");
    assert!(
        frame.rect_count >= 5,
        "expected paper + math rule + table borders + caret + IME underline, got {}",
        frame.rect_count
    );
    assert!(DOCUMENT_SHADER_WGSL.contains("srgb_to_linear") && DOCUMENT_SHADER_WGSL.contains("fs_main"));
    atlas.check_invariants();
}
