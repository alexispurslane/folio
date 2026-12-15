use folio_core::{BlockData, BlockType, DocPos, DocumentBuffer, EditorSession};
use folio_typo::{
    FontLibrary, GlyphAtlas, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::{
    DOCUMENT_SHADER_WGSL, DocumentFrameParams, FocusDimmingMode, FrameRenderResources, PaperTheme,
    UiBlockCache, build_document_frame,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;
use std::time::Instant;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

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
    session.cursor = DocPos::new(1250, 12);

    let fonts = shared_fonts();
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
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Paragraph,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: true,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let t0 = Instant::now();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    assert!(
        frame.visible_blocks.len() < 30,
        "only viewport blocks should render: {:?}",
        frame.visible_blocks
    );
    assert!(
        frame.glyph_count > 100,
        "expected rasterized visible glyphs"
    );
    assert!(
        frame.rect_count >= 2,
        "expected paper background + caret quads"
    );
    assert!(frame.caret_viewport_rect.height > 10.0);
    // Focus dimming must dim at least one non-active paragraph while active paragraph uses full ink.
    let palette = PaperTheme::PaperLight.palette();
    assert!(
        frame
            .quads
            .iter()
            .any(|q| q.kind == 1 && q.fg_color == palette.ink)
    );
    assert!(
        frame
            .quads
            .iter()
            .any(|q| q.kind == 1 && q.fg_color == palette.dimmed_ink)
    );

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

    let fonts = shared_fonts();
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
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::LcdSubpixel,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: Some("é".into()),
        show_caret: true,
        drop_indicator: Some(folio_ui::render_list::DropIndicator {
            y: 120.0,
            invalid: false,
        }),
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| Some("(Bringhurst 2004)".into()),
    );

    // Expect LCD subpixel glyphs (`kind == 2`), visible block rects, visible inline citation rects
    // (for Wikipedia-style hover cards), and solid rects (`kind == 0`).
    assert!(
        !frame.block_rects.is_empty(),
        "expected visible block rects for hover controls"
    );
    assert_eq!(frame.block_rects[0].block_type, BlockType::Heading1);
    assert_eq!(
        frame.citation_rects.len(),
        1,
        "expected 1 inline citation hit rect for Wikipedia hover card"
    );
    assert_eq!(frame.citation_rects[0].keys, vec!["bringhurst2004"]);
    assert!(frame.citation_rects[0].width > 30.0 && frame.citation_rects[0].height > 14.0);
    assert!(
        frame.quads.iter().any(|q| q.kind == 2),
        "expected LCD subpixel glyph quads"
    );
    assert!(
        frame.rect_count >= 7,
        "expected paper + math rule + table borders + drop indicator + caret + IME underline, got {}",
        frame.rect_count
    );
    assert!(
        DOCUMENT_SHADER_WGSL.contains("srgb_to_linear") && DOCUMENT_SHADER_WGSL.contains("fs_main")
    );
    assert!(
        (frame.block_rects[0].y - folio_ui::DOCUMENT_TOP_PADDING_PX).abs() < 0.5,
        "block 0 at scroll_y=0 must sit at DOCUMENT_TOP_PADDING_PX ({}), got {}",
        folio_ui::DOCUMENT_TOP_PADDING_PX,
        frame.block_rects[0].y
    );
    atlas.check_invariants();
}

#[test]
fn selection_highlight_expands_continuously_through_spaces_and_across_blocks() {
    let mut doc = DocumentBuffer::from_markdown("alpha   beta\n\ngamma delta");
    let mut session = EditorSession::new();
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);

    let params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 600.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let palette = PaperTheme::PaperLight.palette();

    let cache = UiBlockCache::new();
    // Selecting ONLY the internal spaces between "alpha" and "beta" must emit a visible selection quad.
    session.mark = Some(DocPos::new(0, 5));
    session.cursor = DocPos::new(0, 8);
    let frame_spaces = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let space_sel_w: f32 = frame_spaces
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.selection)
        .map(|q| q.pos_size[2])
        .sum();
    assert!(
        space_sel_w > 5.0,
        "selecting internal spaces must emit positive-width selection highlight, got {space_sel_w}"
    );

    // Extending selection across blocks must emit highlights on BOTH blocks.
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(1, 5);
    let frame_multi = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let sel_quads: Vec<_> = frame_multi
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.selection)
        .collect();
    assert!(
        sel_quads.len() >= 2,
        "cross-block selection must emit highlight quads in both blocks, got {}",
        sel_quads.len()
    );
}

#[test]
fn caret_hidden_when_active_block_scrolls_off_screen() {
    let mut md = String::new();
    for i in 0..40 {
        md.push_str(&format!(
            "Paragraph {i} with enough words to fill a line cleanly.\n\n"
        ));
    }
    let mut doc = DocumentBuffer::from_markdown(&md);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 4);

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let palette = PaperTheme::PaperLight.palette();

    // Scroll far past block 0 so block 0 is completely off-screen above the viewport.
    let params = DocumentFrameParams {
        viewport_width: 1000.0,
        viewport_height: 600.0,
        scroll_y: doc.block_y_offset(20),
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    assert!(
        !frame.visible_blocks.contains(&0),
        "block 0 should be scrolled off-screen"
    );
    let caret_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.caret)
        .count();
    assert_eq!(
        caret_quads, 0,
        "off-screen active block must emit ZERO caret quads"
    );
}

#[test]
fn editing_paragraph_keeps_lower_blocks_stable_without_vertical_bounce() {
    let mut doc = DocumentBuffer::from_markdown(
        "First paragraph with enough words to stay on two lines when laid out at the standard measure of six hundred eighty pixels.\n\nSecond paragraph below.",
    );
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 10);

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let params = DocumentFrameParams {
        viewport_width: 1000.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.5,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    // Frame 1 converges initial heights.
    let f1 = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let y1_before = f1.block_rects[1].y;

    // Insert one character (does NOT add a line): block 1 must NOT move by even 0.5px on the next frame!
    session.insert_text(&mut doc, "x");
    let f2 = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let y1_after_char = f2.block_rects[1].y;
    assert!(
        (y1_after_char - y1_before).abs() < 0.5,
        "typing one character must not bounce block below: before={y1_before}, after={y1_after_char}"
    );

    // Insert enough text to wrap to an additional line: block 1 must move on the VERY SAME frame
    // (`f3`) and stay at the EXACT same Y on `f4` (no 1-frame lag/bounce).
    session.insert_text(
        &mut doc,
        " adding enough extra prose right here so that the paragraph wraps onto at least one more visual line cleanly",
    );
    let f3 = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let f4 = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    assert!(
        f3.block_rects[1].y > y1_before + 15.0,
        "block 1 should shift down immediately on wrap"
    );
    assert!(
        (f3.block_rects[1].y - f4.block_rects[1].y).abs() < 0.5,
        "block 1 must already be at its exact final Y on frame 3 without 1-frame bounce: f3={}, f4={}",
        f3.block_rects[1].y,
        f4.block_rects[1].y
    );
}

#[test]
fn selected_blocks_render_whole_block_highlights_and_hide_caret() {
    let mut doc = DocumentBuffer::from_markdown("One\n\nTwo\n\nThree");
    let session = EditorSession::new();
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let palette = PaperTheme::PaperLight.palette();

    let params = DocumentFrameParams {
        viewport_width: 1000.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::from([0, 2]),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let sel_quads: Vec<_> = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.selection && q.pos_size[2] > 500.0)
        .collect();
    assert_eq!(
        sel_quads.len(),
        2,
        "expected full-width highlight quads for blocks 0 and 2"
    );
    let caret_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.caret)
        .count();
    assert_eq!(
        caret_quads, 0,
        "whole-block selection must hide the inline text caret"
    );
}

#[test]
fn image_block_emits_aspect_preserved_rect_even_when_focused() {
    let mut doc = DocumentBuffer::from_markdown("# Photos");
    doc.insert_block(
        1,
        BlockData::Image {
            alt: "Diagram".into(),
            path: "/tmp/example.png".into(),
            raw_edit: None,
        },
        DocPos::ZERO,
    );
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(1, 0); // Focus directly on the Image block.

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let mut dims = HashMap::new();
    dims.insert("/tmp/example.png".to_owned(), (1600, 800)); // 2:1 aspect ratio

    let params = DocumentFrameParams {
        viewport_width: 1100.0,
        viewport_height: 800.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: dims,
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    assert_eq!(
        frame.image_rects.len(),
        1,
        "focused Image block must still render visually"
    );
    let ir = &frame.image_rects[0];
    assert_eq!(ir.block_idx, 1);
    assert_eq!(ir.path, "/tmp/example.png");
    let aspect = ir.width / ir.height;
    assert!(
        (aspect - 2.0).abs() < 0.05,
        "expected 2:1 aspect ratio, got {aspect}"
    );
    assert!(ir.width <= params.typo.measure_px + 1.0);
    // Focused Image block must draw its wide accent frame, NOT a narrow blinking text caret.
    let palette = PaperTheme::PaperLight.palette();
    let caret_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == palette.caret && q.pos_size[2] <= 4.0)
        .count();
    assert_eq!(caret_quads, 0);
}

#[test]
fn bibliography_entry_renders_with_hanging_indent_and_no_blinking_caret() {
    let mut doc = DocumentBuffer::from_markdown("## Works Cited");
    doc.insert_block(
        1,
        BlockData::bibliography_entry(
            "bringhurst2004",
            "Bringhurst, Robert. *The Elements of Typographic Style*. Hartley & Marks, 2004. https://example.org/elements-of-typographic-style",
        ),
        DocPos::ZERO,
    );
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(1, 0); // Focus directly on the BibliographyEntry block.

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);

    let typo = TypographyConfig {
        measure_px: 460.0,
        ..TypographyConfig::default()
    };
    let params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo,
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let bib_rect = frame
        .block_rects
        .iter()
        .find(|br| br.block_type == BlockType::BibliographyEntry)
        .expect("expected visible BibliographyEntry rect");

    // Collect glyph quads inside the bibliography entry and group by visual row (y).
    let bib_glyphs: Vec<_> = frame
        .quads
        .iter()
        .filter(|q| {
            q.kind == 1
                && q.pos_size[1] >= bib_rect.y - 4.0
                && q.pos_size[1] <= bib_rect.y + bib_rect.height
        })
        .collect();
    let min_y = bib_glyphs
        .iter()
        .map(|q| q.pos_size[1])
        .fold(f32::INFINITY, f32::min);
    let first_line_min_x = bib_glyphs
        .iter()
        .filter(|q| (q.pos_size[1] - min_y).abs() < 12.0)
        .map(|q| q.pos_size[0])
        .fold(f32::INFINITY, f32::min);
    let cont_line_min_x = bib_glyphs
        .iter()
        .filter(|q| q.pos_size[1] > min_y + 14.0)
        .map(|q| q.pos_size[0])
        .fold(f32::INFINITY, f32::min);
    assert!(
        cont_line_min_x.is_finite() && cont_line_min_x >= first_line_min_x + 22.0,
        "continuation lines must be hanging-indented: first_x={first_line_min_x}, cont_x={cont_line_min_x}"
    );

    // Focused BibliographyEntry must draw its left accent bar outside the text column
    // (x < bib_rect.x), NOT an inline text caret inside the text column (x >= bib_rect.x).
    // Bare URLs inside bibliography entries render with 1 px accent underlines (height < 4 px)
    // and emit clickable `link_rects`.
    let palette = PaperTheme::PaperLight.palette();
    let inline_caret_quads = frame
        .quads
        .iter()
        .filter(|q| {
            q.kind == 0
                && q.fg_color == palette.caret
                && q.pos_size[0] >= bib_rect.x - 1.0
                && q.pos_size[3] >= 10.0
        })
        .count();
    assert_eq!(
        inline_caret_quads, 0,
        "BibliographyEntry must not draw an inline blinking caret"
    );
    assert!(
        frame
            .link_rects
            .iter()
            .any(|l| l.target == "https://example.org/elements-of-typographic-style"),
        "bare URL in BibliographyEntry must emit a clickable link rect"
    );
    let accent_bars = frame
        .quads
        .iter()
        .filter(|q| {
            q.kind == 0
                && q.fg_color == palette.accent
                && q.pos_size[0] < bib_rect.x - 2.0
                && q.pos_size[2] <= 3.0
        })
        .count();
    assert_eq!(
        accent_bars, 1,
        "focused BibliographyEntry should show its subtle left accent bar"
    );
}

#[test]
fn recessed_pane_surface_uses_paper_recessed_fill_and_glyph_bg_without_cache_leakage() {
    let mut doc = DocumentBuffer::from_markdown("Primary prose.\n\nReference paragraph.");
    let session = EditorSession::new();
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let cache = UiBlockCache::new();

    for theme in PaperTheme::all() {
        let p = theme.palette();
        assert_ne!(
            p.paper, p.paper_recessed,
            "theme {theme:?} must have distinct paper and paper_recessed colors"
        );
        let mk_params = |surface| DocumentFrameParams {
            viewport_width: 640.0,
            viewport_height: 480.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme,
            surface,
            typo: TypographyConfig::default(),
            raster_mode: RasterMode::LcdSubpixel,
            focus_dimming: FocusDimmingMode::Off,
            focus_filter: folio_ui::FocusFilter::None,
            typewriter_scroll: false,
            show_page_breaks: false,
            ime_preedit: None,
            show_caret: false,
            drop_indicator: None,
            dragging_block: None,
            selected_blocks: BTreeSet::new(),
            image_dimensions: HashMap::new(),
            labels_epoch: 0,
            spell: folio_ui::SpellFrameParams::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
        };

        let paper_frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &mk_params(folio_ui::PaneSurface::Paper),
            |_| None,
        );
        let recessed_frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &mk_params(folio_ui::PaneSurface::Recessed),
            |_| None,
        );

        assert_eq!(paper_frame.quads[0].fg_color, p.paper);
        assert_eq!(recessed_frame.quads[0].fg_color, p.paper_recessed);
        let recessed_glyphs: Vec<_> = recessed_frame
            .quads
            .iter()
            .filter(|q| q.kind == 1 || q.kind == 2)
            .collect();
        assert!(!recessed_glyphs.is_empty());
        assert!(
            recessed_glyphs
                .iter()
                .all(|q| q.bg_color == p.paper_recessed),
            "all glyph quads on a recessed pane must blend against paper_recessed (theme={theme:?})"
        );
    }
}

#[test]
fn gfm_callouts_render_tinted_surfaces_vector_icons_and_doc_map_silhouettes() {
    use folio_core::{BlockData, CalloutKind, DocumentBuffer, EditorSession};
    use folio_ui::{DocumentMapBlockKind, build_document_map};

    let fonts = FontLibrary::load_default();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(512, 512);
    let cache = UiBlockCache::default();

    let blocks: Vec<BlockData> = CalloutKind::ALL
        .into_iter()
        .map(|k| BlockData::callout(k, format!("Body text for {}.", k.label())))
        .collect();
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let session = EditorSession::new();

    for theme in PaperTheme::all() {
        let params = DocumentFrameParams {
            viewport_width: 900.0,
            viewport_height: 800.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme,
            surface: folio_ui::PaneSurface::Paper,
            typo: TypographyConfig::default(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            show_caret: false,
            typewriter_scroll: false,
            focus_filter: folio_ui::FocusFilter::None,
            show_page_breaks: false,
            selected_blocks: Default::default(),
            dragging_block: None,
            drop_indicator: None,
            ime_preedit: None,
            image_dimensions: Default::default(),
            labels_epoch: 0,
            spell: Default::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
        };
        let frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &params,
            |_| None,
        );
        assert_eq!(frame.block_rects.len(), 5);
        for (i, kind) in CalloutKind::ALL.into_iter().enumerate() {
            assert_eq!(frame.block_rects[i].block_type, kind.block_type());
            let colors = theme.palette().callout_colors(kind);
            assert!(
                frame.quads.iter().any(|q| q.kind == 0 && q.fg_color == colors.surface_tint),
                "{theme:?} {kind:?} must emit its tinted surface quad"
            );
            assert!(
                frame.quads.iter().any(|q| q.kind == 1 && q.fg_color == colors.accent),
                "{theme:?} {kind:?} must emit its vector icon and header label in accent color"
            );
        }
    }

    let map = build_document_map(&doc, &[], &Default::default());
    assert_eq!(map.blocks.len(), 5);
    for (i, kind) in CalloutKind::ALL.into_iter().enumerate() {
        assert_eq!(map.blocks[i].kind, DocumentMapBlockKind::Callout { kind });
        assert!(!map.blocks[i].words.is_empty());
    }
}

#[test]
fn flagged_blocks_render_subtle_left_margin_accent_bar_and_doc_map_flag_bar() {
    use folio_core::{BlockData, BlockFlags, BlockType, DocPos, DocumentBuffer, EditorSession};
    use folio_ui::{build_document_map, compute_document_map_layout};

    let fonts = FontLibrary::load_default();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(512, 512);
    let cache = UiBlockCache::default();

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Draft the harbor arrival scene before chapter four."),
        BlockData::Table {
            headers: vec!["Chapter".into(), "Status".into()],
            rows: vec![vec!["4".into(), "Draft".into()]],
            raw_edit: None,
        },
        BlockData::text("Unflagged control paragraph."),
    ]);
    doc.set_block_flag(0, BlockFlags::TODO, DocPos::default());
    doc.set_block_flag(1, BlockFlags::CRITIQUE, DocPos::default());
    let session = EditorSession::new();

    for theme in PaperTheme::all() {
        let params = DocumentFrameParams {
            viewport_width: 900.0,
            viewport_height: 800.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme,
            surface: folio_ui::PaneSurface::Paper,
            typo: TypographyConfig::default(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            show_caret: false,
            typewriter_scroll: false,
            focus_filter: folio_ui::FocusFilter::None,
            show_page_breaks: false,
            selected_blocks: Default::default(),
            dragging_block: None,
            drop_indicator: None,
            ime_preedit: None,
            image_dimensions: Default::default(),
            labels_epoch: 0,
            spell: Default::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
        };
        let frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &params,
            |_| None,
        );
        assert_eq!(frame.block_rects.len(), 3);
        assert_eq!(frame.block_rects[0].block_type, BlockType::Text);
        assert_eq!(frame.block_rects[1].block_type, BlockType::Table);
        assert_eq!(frame.block_rects[2].block_type, BlockType::Text);

        let todo_accent = theme.palette().primary_flag_accent(BlockFlags::TODO);
        let critique_accent = theme.palette().primary_flag_accent(BlockFlags::CRITIQUE);
        assert!(
            frame
                .quads
                .iter()
                .any(|q| q.kind == 0 && (q.pos_size[2] - 3.0).abs() < 0.01 && q.fg_color == todo_accent),
            "{theme:?} Todo-flagged prose block must emit a 3 px left-margin accent bar"
        );
        assert!(
            frame
                .quads
                .iter()
                .any(|q| q.kind == 0 && (q.pos_size[2] - 3.0).abs() < 0.01 && q.fg_color == critique_accent),
            "{theme:?} Critique-flagged table block must emit a 3 px left-margin accent bar"
        );
    }

    let map = build_document_map(&doc, &[], &Default::default());
    assert_eq!(map.blocks.len(), 3);
    assert_eq!(map.blocks[0].flags, BlockFlags::TODO);
    assert_eq!(map.blocks[1].flags, BlockFlags::CRITIQUE);
    assert_eq!(map.blocks[2].flags, BlockFlags::EMPTY);
    let laid = compute_document_map_layout(&map, &Default::default(), 220.0);
    assert_eq!(laid.items[0].flags, BlockFlags::TODO);
    assert_eq!(laid.items[1].flags, BlockFlags::CRITIQUE);
    assert_eq!(laid.items[2].flags, BlockFlags::EMPTY);
}

#[test]
fn quote_block_renders_symmetrically_indented_italic_softer_gray_with_no_left_bar() {
    let md = "Standard opening prose spanning the full column measure cleanly.\n\n> Typography exists to honor *content*. Every margin, ligature, and optical overhang should recede behind the voice of the author across long lines.\n\nClosing prose.";
    let mut doc = DocumentBuffer::from_markdown(md);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let cache = UiBlockCache::new();

    for alignment in [
        folio_typo::AlignmentMode::Justified,
        folio_typo::AlignmentMode::RaggedRight,
    ] {
        let params = DocumentFrameParams {
            viewport_width: 1000.0,
            viewport_height: 800.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme: PaperTheme::PaperLight,
            surface: folio_ui::PaneSurface::Paper,
            typo: TypographyConfig {
                measure_px: 640.0,
                alignment,
                article_font: folio_typo::ArticleFont::StixTwoText,
                ..TypographyConfig::default()
            },
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            show_caret: false,
            typewriter_scroll: false,
            focus_filter: folio_ui::FocusFilter::None,
            show_page_breaks: false,
            selected_blocks: Default::default(),
            dragging_block: None,
            drop_indicator: None,
            ime_preedit: None,
            image_dimensions: Default::default(),
            labels_epoch: 0,
            spell: Default::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
            screenplay_page_breaks: None,
            motion: Default::default(),
            transclusion: Default::default(),
        };

        let frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &params,
            |_| None,
        );

        let text_rect = frame.block_rects[0];
        let quote_rect = frame.block_rects[1];
        let palette = PaperTheme::PaperLight.palette();

        // 1. No vertical accent left bar drawn beside the quote block.
        let left_bars = frame
            .quads
            .iter()
            .filter(|q| {
                q.kind == 0
                    && q.fg_color == palette.accent
                    && q.pos_size[1] >= quote_rect.y - 4.0
                    && q.pos_size[1] <= quote_rect.y + quote_rect.height
                    && q.pos_size[2] <= 5.0
                    && q.pos_size[3] >= 12.0
            })
            .count();
        assert_eq!(
            left_bars, 0,
            "quote block must not draw a left accent bar ({alignment:?})"
        );

        // 2. Symmetric left and right indentation within the column measure, with softer quote_ink.
        let quote_glyphs: Vec<_> = frame
            .quads
            .iter()
            .filter(|q| {
                q.kind == 1
                    && q.pos_size[1] >= quote_rect.y - 4.0
                    && q.pos_size[1] <= quote_rect.y + quote_rect.height
            })
            .collect();
        assert!(!quote_glyphs.is_empty(), "quote block must emit glyph quads");
        let min_x = quote_glyphs
            .iter()
            .map(|q| q.pos_size[0])
            .fold(f32::INFINITY, f32::min);
        let max_x = quote_glyphs
            .iter()
            .map(|q| q.pos_size[0] + q.pos_size[2])
            .fold(f32::NEG_INFINITY, f32::max);
        let col_left = text_rect.x;
        let col_right = text_rect.x + 640.0;
        let expected_indent = folio_typo::QUOTE_INDENT_PX;
        assert!(
            (min_x - (col_left + expected_indent)).abs() <= 4.0,
            "quote glyphs must start at col_left + QUOTE_INDENT_PX ({alignment:?}): min_x={min_x}, expected={}",
            col_left + expected_indent
        );
        assert!(
            max_x <= col_right - expected_indent + 4.0,
            "quote glyphs must stay inset by QUOTE_INDENT_PX on the right ({alignment:?}): max_x={max_x}, right_limit={}",
            col_right - expected_indent
        );
        assert!(
            quote_glyphs.iter().all(|q| q.fg_color == palette.quote_ink()),
            "unfocused quote glyphs must render in palette.quote_ink()"
        );

        // 3. Plain quote text shapes in italic while nested *emphasis* toggles upright.
        let quote_cfg = folio_typo::effective_block_typography(
            &doc.block(1).data,
            &folio_typo::clamped_frame_typography(&params.typo, params.viewport_width),
        )
        .expect("quote typography");
        let proj = folio_core::project_block_data(&doc.block(1).data, None, |_| None);
        let laid = layout.layout_projection(&proj, &quote_cfg);
        let text_proj = folio_core::project_block_data(&doc.block(0).data, None, |_| None);
        let text_cfg = folio_typo::effective_block_typography(
            &doc.block(0).data,
            &folio_typo::clamped_frame_typography(&params.typo, params.viewport_width),
        )
        .expect("text typography");
        let text_laid = layout.layout_projection(&text_proj, &text_cfg);
        let normal_font_id = text_laid.lines[0].glyphs[0].font_id();
        let quote_plain_font_id = laid.lines[0].glyphs[0].font_id();
        let content_byte = proj.display_text.find("content").expect("content word");
        let nested_em_font_id = laid.lines[0]
            .glyphs
            .iter()
            .find(|g| g.display_byte_range.start >= content_byte)
            .expect("nested emphasis glyph")
            .font_id();
        assert_ne!(
            quote_plain_font_id, normal_font_id,
            "plain quote text must select the italic face rather than regular upright"
        );
        assert_eq!(
            nested_em_font_id, normal_font_id,
            "nested *emphasis* inside an italic quote block must toggle back to upright roman"
        );
    }
}
