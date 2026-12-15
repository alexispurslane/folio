use folio_core::{DocPos, DocumentBuffer, EditorSession, resolve_citation_label};
use folio_typo::{
    BlockCacheKey, BlockCacheStage, ConvergenceJob, ConvergenceScope, FontLibrary, GlyphAtlas,
    HeightConvergenceWorker, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, TypographyConfig,
    clamped_frame_typography, effective_block_typography,
};
use folio_ui::{
    DocumentFrameParams, FocusDimmingMode, FrameRenderResources, PaperTheme, UiBlockCache,
    build_document_frame,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn base_params(scroll_y: f64, labels_epoch: u64) -> DocumentFrameParams {
    DocumentFrameParams {
        viewport_width: 1120.0,
        viewport_height: 760.0,
        scroll_y,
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
        labels_epoch,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    }
}

#[test]
fn renderer_promotes_worker_shaped_blocks_to_full_and_matches_uncached_scroll_quads() {
    let md = "# Heading\n\nParagraph with [@smith2020] and inline math $x^2 + y^2$.\n\n> Quoted prose with **bold** and `code`.\n\n- Bullet item with [link](https://example.com) and ~~strike~~.\n\nSecond paragraph below to test smooth scrolling.";
    let mut doc = DocumentBuffer::from_markdown(md);
    let mut session = EditorSession::new();
    // Place cursor on block 0 so blocks 1..=4 are inactive and eligible for 3-state caching.
    session.cursor = DocPos::new(0, 0);

    let fonts = FontLibrary::load_default();
    let math_data = fonts.math_font_data.clone();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let math = math_data.map(|d| MathLayoutEngine::new(d, 0));
    let mut atlas = GlyphAtlas::new(2048, 2048);

    let mut labels = HashMap::new();
    labels.insert("smith2020".to_string(), "(Smith 2020)".to_string());
    let labels = Arc::new(labels);

    let cache = Arc::new(UiBlockCache::new());
    let worker = HeightConvergenceWorker::spawn_with_cache(Arc::clone(&cache));
    let frame_typo = clamped_frame_typography(&TypographyConfig::default(), 1120.0);

    worker.submit_job(ConvergenceJob {
        doc_id: 1,
        snapshot: doc.snapshot(),
        config: frame_typo.clone(),
        citation_labels: Arc::clone(&labels),
        labels_epoch: 1,
        scope: ConvergenceScope::OnlyUnmeasured,
        viewport_center: 0,
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = 0usize;
    while received < doc.block_count() && Instant::now() < deadline {
        if let Some(m) = worker.recv_timeout(Duration::from_millis(500)) {
            let _ = doc.apply_measured_height(m.block_idx, m.generation, m.height_px);
            received += 1;
        }
    }
    assert_eq!(received, doc.block_count());

    // Block 1 (cited paragraph) must already be Shaped in UiBlockCache before any UI render!
    let b1 = doc.block(1);
    let b1_typo = effective_block_typography(&b1.data, &frame_typo).unwrap();
    let b1_key = BlockCacheKey::new(b1.generation, 1, &b1_typo);
    assert_eq!(cache.stage(b1_key, None), BlockCacheStage::Shaped);
    let (_, worker_layout_arc) = cache.lookup_shaped(b1_key).unwrap();

    // First frame promotes visible inactive blocks Shaped -> Full while reusing worker's Arc<PositionedParagraph>.
    let params1 = base_params(0.0, 1);
    let _frame1 = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params1,
        |items| resolve_citation_label(items, &labels),
    );
    assert_eq!(cache.stage(b1_key, None), BlockCacheStage::Full);
    let (_, after_ui_layout_arc) = cache.lookup_shaped(b1_key).unwrap();
    assert!(
        Arc::ptr_eq(&worker_layout_arc, &after_ui_layout_arc),
        "UI render must reuse worker's Shaped PositionedParagraph instead of re-shaping"
    );

    // Smooth scroll to y = 43.5: compare Full-cached frame against a brand-new uncached render.
    let params_scrolled = base_params(43.5, 1);
    let cached_scroll = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params_scrolled,
        |items| resolve_citation_label(items, &labels),
    );

    let fresh_cache = UiBlockCache::new();
    let mut fresh_doc = doc.clone();
    let mut fresh_atlas = GlyphAtlas::new(2048, 2048);
    let mut fresh_layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let uncached_scroll = build_document_frame(
        &mut fresh_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut fresh_layout,
            math_engine: math.as_ref(),
            atlas: &mut fresh_atlas,
            block_cache: &fresh_cache,
        },
        &params_scrolled,
        |items| resolve_citation_label(items, &labels),
    );

    assert_eq!(cached_scroll.glyph_count, uncached_scroll.glyph_count);
    assert_eq!(cached_scroll.rect_count, uncached_scroll.rect_count);
    assert_eq!(cached_scroll.quads.len(), uncached_scroll.quads.len());
    assert_eq!(cached_scroll.citation_rects, uncached_scroll.citation_rects);
    assert_eq!(cached_scroll.link_rects, uncached_scroll.link_rects);
    for (a, b) in cached_scroll.quads.iter().zip(uncached_scroll.quads.iter()) {
        assert_eq!(a.kind, b.kind);
        assert_eq!(a.fg_color, b.fg_color);
        assert_eq!(a.bg_color, b.bg_color);
        assert!(
            (a.pos_size[0] - b.pos_size[0]).abs() <= 0.51,
            "x mismatch: cached={} vs uncached={}",
            a.pos_size[0],
            b.pos_size[0]
        );
        assert!(
            (a.pos_size[1] - b.pos_size[1]).abs() <= 1.01,
            "y mismatch: cached={} vs uncached={}",
            a.pos_size[1],
            b.pos_size[1]
        );
        assert_eq!(a.pos_size[2], b.pos_size[2]);
        assert_eq!(a.pos_size[3], b.pos_size[3]);
    }
    cache.check_invariants();
}

#[test]
fn full_cache_refreshes_quads_when_theme_scale_dimming_or_atlas_epoch_changes() {
    let md = "Active first block.\n\nInactive second block with some prose.";
    let mut doc = DocumentBuffer::from_markdown(md);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);

    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();

    let mut params = base_params(0.0, 0);
    let f_light = build_document_frame(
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

    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let b1 = doc.block(1);
    let b1_key = BlockCacheKey::new(
        b1.generation,
        0,
        &effective_block_typography(&b1.data, &frame_typo).unwrap(),
    );
    let (_, shaped_before) = cache.lookup_shaped(b1_key).unwrap();

    // Switch theme to DarkInk: Full quads must refresh colors while reusing Shaped layout!
    params.theme = PaperTheme::DarkInk;
    let f_dark = build_document_frame(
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
    let (_, shaped_after_theme) = cache.lookup_shaped(b1_key).unwrap();
    assert!(Arc::ptr_eq(&shaped_before, &shaped_after_theme));
    let dark_ink = PaperTheme::DarkInk.palette().ink;
    let light_ink = PaperTheme::PaperLight.palette().ink;
    assert!(
        f_light
            .quads
            .iter()
            .any(|q| q.kind == 1 && q.fg_color == light_ink)
    );
    assert!(
        f_dark
            .quads
            .iter()
            .any(|q| q.kind == 1 && q.fg_color == dark_ink)
    );
    assert!(
        !f_dark
            .quads
            .iter()
            .any(|q| q.kind == 1 && q.fg_color == light_ink)
    );

    // Clear GlyphAtlas (bumping atlas.epoch()): next render must re-rasterize glyphs and update Full!
    atlas.clear();
    assert_eq!(atlas.cached_count(), 0);
    let _f_after_clear = build_document_frame(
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
        atlas.cached_count() > 0,
        "clearing GlyphAtlas must invalidate Full UVs and re-populate the atlas"
    );

    // Odd viewport width shifts centered margin_x by 0.5 px (new subpixel X phase): must refresh cleanly.
    params.viewport_width = 1121.0;
    let f_half_px = build_document_frame(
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
    assert!(f_half_px.glyph_count > 0);
    cache.check_invariants();
}

#[test]
fn selection_and_search_overlays_render_live_without_corrupting_static_full_cache() {
    let md = "First active block.\n\nSecond block with searchable target word.";
    let mut doc = DocumentBuffer::from_markdown(md);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);

    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let params = base_params(0.0, 0);

    // Populate static Full cache on block 1.
    let f_plain = build_document_frame(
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
    let palette = PaperTheme::PaperLight.palette();
    assert!(
        !f_plain
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == palette.selection)
    );

    // Select a span inside block 1: selection quads must render!
    session.mark = Some(DocPos::new(1, 0));
    session.cursor = DocPos::new(1, 12);
    let f_sel = build_document_frame(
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
        f_sel
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == palette.selection)
    );

    // Clear selection and move cursor back to block 0: block 1 must render clean without selection!
    session.mark = None;
    session.cursor = DocPos::new(0, 0);
    let f_restored = build_document_frame(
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
        !f_restored
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == palette.selection)
    );
    assert_eq!(f_restored.quads.len(), f_plain.quads.len());
    cache.check_invariants();
}

#[test]
fn shared_block_cache_never_collides_across_separate_open_documents() {
    let mut doc_a = DocumentBuffer::from_markdown("# Alpha\n\nShort alpha body.");
    let mut doc_b = DocumentBuffer::from_markdown(
        "# Beta Document Title\n\nMuch longer beta paragraph with many extra glyphs so cached quads must differ completely.",
    );

    assert_ne!(
        doc_a.block(0).generation,
        doc_b.block(0).generation,
        "distinct DocumentBuffer instances must allocate globally unique block generations"
    );
    assert_ne!(
        doc_a.block(1).generation,
        doc_b.block(1).generation,
        "distinct DocumentBuffer instances must allocate globally unique block generations"
    );

    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let shared_cache = UiBlockCache::new();
    let params = base_params(0.0, 0);

    let frame_a = build_document_frame(
        &mut doc_a,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &shared_cache,
        },
        &params,
        |_| None,
    );
    let frame_b = build_document_frame(
        &mut doc_b,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &shared_cache,
        },
        &params,
        |_| None,
    );

    // Re-rendering doc_a through the same shared cache must match its original glyph count,
    // never serving doc_b's longer body paragraph.
    let frame_a_again = build_document_frame(
        &mut doc_a,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &shared_cache,
        },
        &params,
        |_| None,
    );

    assert_ne!(frame_a.glyph_count, frame_b.glyph_count);
    assert_eq!(frame_a.glyph_count, frame_a_again.glyph_count);
    shared_cache.check_invariants();
}

#[test]
fn regression_mid_frame_atlas_clear_retries_so_all_glyph_quads_match_current_atlas() {
    let mut warmup_doc = DocumentBuffer::from_markdown(
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 abcdefghijklmnopqrstuvwxyz !@#$%^&*()",
    );
    let mut target_doc = DocumentBuffer::from_markdown("Alpha block.\n\nOmega block.");
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    // Small atlas that holds the warmup glyphs plus block 0, then overflows on block 1.
    let mut atlas = GlyphAtlas::new(128, 128);
    let shared_cache = UiBlockCache::new();
    let params = base_params(0.0, 0);

    let _ = build_document_frame(
        &mut warmup_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &shared_cache,
        },
        &params,
        |_| None,
    );
    let epoch_before = atlas.epoch();

    let frame = build_document_frame(
        &mut target_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &shared_cache,
        },
        &params,
        |_| None,
    );

    assert!(
        atlas.epoch() > epoch_before,
        "test setup must trigger a mid-frame GlyphAtlas::clear()"
    );
    assert!(frame.glyph_count > 0);
    let (aw, ah) = atlas.dimensions();
    let pixels = atlas.pixels();
    for quad in frame.quads.iter().filter(|q| q.kind == 1 || q.kind == 2) {
        let u0 = (quad.uv_rect[0] * aw as f32).floor().max(0.0) as u32;
        let v0 = (quad.uv_rect[1] * ah as f32).floor().max(0.0) as u32;
        let u1 = (quad.uv_rect[2] * aw as f32).ceil().min(aw as f32) as u32;
        let v1 = (quad.uv_rect[3] * ah as f32).ceil().min(ah as f32) as u32;
        let mut max_channel = 0u8;
        for y in v0..v1 {
            for x in u0..u1 {
                let off = ((y * aw + x) * 4) as usize;
                max_channel = max_channel
                    .max(pixels[off])
                    .max(pixels[off + 1])
                    .max(pixels[off + 2]);
            }
        }
        assert!(
            max_channel > 0,
            "every glyph quad after a mid-frame atlas clear must reference live non-zero atlas pixels"
        );
    }
}

#[test]
fn r11_wavy_underline_uses_non_clipping_height_and_continuous_screen_x_phase() {
    use folio_spell::{SharedSpellCache, SpellDictionary, SpellJob, SpellWorker};
    use std::collections::HashSet;

    let mut doc = DocumentBuffer::from_markdown(
        "Active top paragraph.\n\nFirst teh typo and second wrldd typo on the same line.",
    );
    let dict = Arc::new(SpellDictionary::from_entries([
        ("active", 10),
        ("top", 10),
        ("paragraph", 10),
        ("first", 10),
        ("the", 10),
        ("typo", 10),
        ("and", 10),
        ("second", 10),
        ("world", 10),
        ("on", 10),
        ("same", 10),
        ("line", 10),
    ]));
    let spell_cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&spell_cache));
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..2,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while spell_cache.doc_issues().len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(spell_cache.doc_issues().len() >= 2, "must flag both typos");

    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let cache = UiBlockCache::new();

    let mut params = base_params(0.0, 0);
    params.spell.cache = Some(Arc::clone(&spell_cache));
    params.spell.dict_epoch = 1;
    params.spell.enabled = true;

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
    let waves: Vec<_> = frame.quads.iter().filter(|q| q.kind == 3).collect();
    assert!(waves.len() >= 2, "expected at least two wavy underline quads");
    for w in &waves {
        assert!(
            w.pos_size[3] >= 4.5,
            "R-11: wavy underline height must be >= 4.5 px at 1.0x scale, got {}",
            w.pos_size[3]
        );
        let period = w.bg_color[0].max(4.0);
        let expected_u0 = w.pos_size[0].rem_euclid(period);
        assert!(
            (w.uv_rect[0] - expected_u0).abs() < 0.01,
            "R-11: wavy underline u0 must carry continuous screen-X phase {expected_u0}, got {}",
            w.uv_rect[0]
        );
        assert!(
            ((w.uv_rect[2] - w.uv_rect[0]) - w.pos_size[2]).abs() < 0.01,
            "R-11: wavy underline uv width must equal physical quad width"
        );
    }
    assert!(
        waves.iter().any(|w| w.uv_rect[0] > 0.05),
        "R-11: at least one wavy span must have non-zero continuous X phase instead of resetting to 0"
    );

    // Cached Full render on a second frame must preserve the exact same continuous phase.
    let frame_cached = build_document_frame(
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
    let cached_waves: Vec<_> = frame_cached.quads.iter().filter(|q| q.kind == 3).collect();
    assert_eq!(waves.len(), cached_waves.len());
    for (a, b) in waves.iter().zip(cached_waves.iter()) {
        assert_eq!(a.pos_size, b.pos_size);
        assert_eq!(a.uv_rect, b.uv_rect);
    }
}

#[test]
fn r14_inactive_callout_block_uses_full_quad_cache_and_matches_uncached() {
    use folio_core::{BlockData, CalloutKind};

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Active heading paragraph."),
        BlockData::Callout {
            kind: CalloutKind::Tip,
            text: "Inactive callout body with **bold** and `code`.".into(),
        },
    ]);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);

    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let cache = UiBlockCache::new();
    let params = base_params(0.0, 0);
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);

    let first = build_document_frame(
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
    let callout_blk = doc.block(1);
    let callout_typo = effective_block_typography(&callout_blk.data, &frame_typo).unwrap();
    let callout_key = BlockCacheKey::new(callout_blk.generation, 0, &callout_typo);
    assert_eq!(
        cache.stage(callout_key, None),
        BlockCacheStage::Full,
        "R-14: inactive Callout block must promote into Full quad cache"
    );

    let second = build_document_frame(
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
    assert_eq!(first.glyph_count, second.glyph_count);
    assert_eq!(first.quads.len(), second.quads.len());
}
