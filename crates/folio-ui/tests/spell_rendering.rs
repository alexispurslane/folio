use folio_core::{DocPos, DocumentBuffer, EditorSession};
use folio_spell::{
    ActiveWordGhost, GhostKind, SharedSpellCache, SpellDictionary, SpellJob, SpellWorker,
};
use folio_typo::{FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig};
use folio_ui::{
    DocumentFrameParams, FocusDimmingMode, FrameRenderResources, PaperTheme, SpellFrameParams,
    UiBlockCache, build_document_frame,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn run_spell_worker(doc: &DocumentBuffer) -> Arc<SharedSpellCache> {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("philosophy", 1),
        ("and", 1),
        ("of", 1),
        ("the", 1),
        ("world", 1),
        ("phenomenology", 2),
        ("hylomorphism", 3),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(dict, Arc::clone(&cache));
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..doc.block_count(),
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    cache
}

fn frame_params(spell: SpellFrameParams) -> DocumentFrameParams {
    DocumentFrameParams {
        viewport_width: 960.0,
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
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell,
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    }
}

#[test]
fn emits_wgsl_wavy_quads_for_misspelled_words_and_suppresses_word_under_caret() {
    let mut doc = DocumentBuffer::from_markdown(
        "The philosohy of the world.\n\nSecond block with hylomoprhism error.",
    );
    let spell_cache = run_spell_worker(&doc);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();

    // Place caret on "philosohy" (bytes 4..13) in block 0 -> block 0 suppresses its squiggle
    // while typing, whereas inactive block 1 still emits its wavy underline (kind == 3).
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 8);

    let params = frame_params(SpellFrameParams {
        cache: Some(Arc::clone(&spell_cache)),
        dict_epoch: 1,
        enabled: true,
        focused_issue: None,
        active_ghost: None,
    });
    let frame_typing = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &params,
        |_| None,
    );
    let wavy_while_typing: Vec<_> = frame_typing.quads.iter().filter(|q| q.kind == 3).collect();
    let block1_y = frame_typing
        .block_rects
        .iter()
        .find(|b| b.block_idx == 1)
        .expect("block 1 visible")
        .y;
    // Block 1 has "Second", "block", "with", "hylomoprhism", "error" (all unknown in tiny dict -> >= 1 wavy quad).
    let block0_wavy_count = wavy_while_typing
        .iter()
        .filter(|q| q.pos_size[1] < block1_y)
        .count();
    assert_eq!(
        block0_wavy_count, 0,
        "word under active caret must suppress squiggle"
    );
    assert!(
        !wavy_while_typing.is_empty(),
        "inactive misspelled block must emit kind=3 wavy quads"
    );

    // Move caret away from "philosohy" -> block 0 now emits its wavy underline quad!
    session.cursor = DocPos::new(0, 0);
    let frame_after = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &params,
        |_| None,
    );
    let block0_wavy_after = frame_after
        .quads
        .iter()
        .filter(|q| q.kind == 3 && q.pos_size[1] < block1_y)
        .count();
    assert_eq!(
        block0_wavy_after, 1,
        "leaving misspelled word must reveal wavy underline"
    );
}

#[test]
fn emits_focused_spell_highlight_and_inline_word_ghost_glyphs_to_right_of_caret() {
    let mut doc = DocumentBuffer::from_markdown("The phenomenol");
    let spell_cache = run_spell_worker(&doc);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 14);

    let baseline_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams::default()),
        |_| None,
    );

    let ghost_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams {
            cache: Some(spell_cache),
            dict_epoch: 1,
            enabled: true,
            focused_issue: Some((0, 4..14)),
            active_ghost: Some(ActiveWordGhost {
                block: 0,
                word_raw_range: 4..14,
                typed: "phenomenol".into(),
                replacement: "phenomenology".into(),
                kind: GhostKind::Completion,
            }),
        }),
        |_| None,
    );

    assert!(
        ghost_frame.glyph_count > baseline_frame.glyph_count,
        "inline ghost 'ogy' must emit extra glyph quads"
    );
    assert!(
        ghost_frame.quads.iter().any(|q| q.kind == 3),
        "explicitly focused spelling issue must keep wavy underline visible"
    );
    let focus_color = PaperTheme::PaperLight.palette().spell_focus_bg;
    assert!(
        ghost_frame
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == focus_color),
        "focused spelling issue must emit spell_focus_bg highlight quad"
    );
}

#[test]
fn autocorrect_ghost_reveals_wavy_underline_and_highlight_while_completion_suppresses_them() {
    let mut doc = DocumentBuffer::from_markdown("Teh philosohy");
    let spell_cache = run_spell_worker(&doc);
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 13);

    let autocorrect_ghost = ActiveWordGhost {
        block: 0,
        word_raw_range: 4..13,
        typed: "philosohy".into(),
        replacement: "philosophy".into(),
        kind: GhostKind::Autocorrect,
    };

    // Even when the background spell cache has not reported this span yet, an active autocorrect
    // ghost (`→ philosophy`) must underline and subtly highlight the misspelled word.
    let frame_no_cache = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams {
            cache: None,
            dict_epoch: 1,
            enabled: true,
            focused_issue: None,
            active_ghost: Some(autocorrect_ghost.clone()),
        }),
        |_| None,
    );
    let focus_color = PaperTheme::PaperLight.palette().spell_focus_bg;
    assert_eq!(
        frame_no_cache.quads.iter().filter(|q| q.kind == 3).count(),
        1,
        "autocorrect ghost must emit a wavy underline under the misspelled word even without cache"
    );
    assert!(
        frame_no_cache
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == focus_color),
        "autocorrect ghost must highlight the misspelled word to distinguish it from completion"
    );

    // When the background spell cache ALSO contains both the earlier misspelling ("Teh") and the
    // active autocorrect word ("philosohy"), emit exactly two wavy underlines (never double-drawing
    // or dropping the active autocorrect span).
    let frame_with_cache = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams {
            cache: Some(Arc::clone(&spell_cache)),
            dict_epoch: 1,
            enabled: true,
            focused_issue: None,
            active_ghost: Some(autocorrect_ghost),
        }),
        |_| None,
    );
    assert_eq!(
        frame_with_cache
            .quads
            .iter()
            .filter(|q| q.kind == 3)
            .count(),
        2,
        "autocorrect ghost + two cached spell spans must emit exactly two wavy underlines"
    );

    // Plain suffix completion under the active caret keeps the word clean (no wavy underline or error tint).
    let mut comp_doc = DocumentBuffer::from_markdown("The phenomenol");
    let comp_cache = run_spell_worker(&comp_doc);
    session.cursor = DocPos::new(0, 14);
    let completion_frame = build_document_frame(
        &mut comp_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams {
            cache: Some(comp_cache),
            dict_epoch: 1,
            enabled: true,
            focused_issue: None,
            active_ghost: Some(ActiveWordGhost {
                block: 0,
                word_raw_range: 4..14,
                typed: "phenomenol".into(),
                replacement: "phenomenology".into(),
                kind: GhostKind::Completion,
            }),
        }),
        |_| None,
    );
    assert_eq!(
        completion_frame
            .quads
            .iter()
            .filter(|q| q.kind == 3)
            .count(),
        0,
        "completion ghost must keep the typed prefix free of red wavy underlines"
    );
    assert!(
        !completion_frame
            .quads
            .iter()
            .any(|q| q.kind == 0 && q.fg_color == focus_color),
        "completion ghost must not apply spell_focus_bg error highlight"
    );
}

#[test]
fn spelling_document_map_lays_out_word_pills_and_hit_tests_red_error_pills_and_blocks() {
    use folio_ui::{
        DocumentMapHit, MatchAnchor, build_document_map, compute_document_map_layout,
        focused_document_map_y, hit_test_document_map,
    };

    let doc = DocumentBuffer::from_markdown(
        "# Philosophy\n\nThe philosohy of the world and hylomoprhism.\n\nThe phenomenology of the world.",
    );
    let cache = run_spell_worker(&doc);
    let issues = cache.doc_issues();
    assert_eq!(issues.len(), 2, "expected philosohy and hylomoprhism");

    let anchors: Vec<MatchAnchor> = issues
        .iter()
        .map(|i| MatchAnchor {
            block_idx: i.block,
            raw_range: i.raw_range.clone(),
        })
        .collect();
    let data = build_document_map(&doc, &anchors, &HashMap::new());
    let collapsed = BTreeSet::new();
    let layout = compute_document_map_layout(&data, &collapsed, 320.0);
    assert_eq!(layout.items.len(), 3);
    assert!(layout.total_height > 40.0);

    let err_pills: Vec<_> = layout
        .pills
        .iter()
        .filter(|p| p.match_idx.is_some())
        .collect();
    assert_eq!(err_pills.len(), 2);
    assert_eq!(err_pills[0].match_idx, Some(0));
    assert_eq!(err_pills[1].match_idx, Some(1));

    // Clicking center of the second red pill resolves directly to Match(1).
    let p1 = err_pills[1];
    assert_eq!(
        hit_test_document_map(&layout, p1.x + p1.width * 0.5, p1.y + p1.height * 0.5, true),
        Some(DocumentMapHit::Match(1))
    );

    // Clicking a clean word pill in block 2 resolves to Block(2).
    let blk2 = &layout.items[2];
    let clean_pill = layout.pills[blk2.pill_start];
    assert!(clean_pill.match_idx.is_none());
    assert_eq!(
        hit_test_document_map(
            &layout,
            clean_pill.x + clean_pill.width * 0.5,
            clean_pill.y + clean_pill.height * 0.5,
            true
        ),
        Some(DocumentMapHit::Block(2))
    );

    assert_eq!(
        focused_document_map_y(&data, &collapsed, 1, 320.0),
        Some(p1.y)
    );
    assert_eq!(focused_document_map_y(&data, &collapsed, 99, 320.0), None);

    // Out-of-bounds clicks return None safely.
    assert_eq!(
        hit_test_document_map(&layout, 10.0, layout.total_height + 200.0, true),
        None
    );
}

#[test]
fn autocorrect_ghost_emits_font_independent_arrow_quads_across_all_article_fonts() {
    use folio_typo::ArticleFont;

    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let palette = PaperTheme::PaperLight.palette();

    for font in ArticleFont::all() {
        let mut doc = DocumentBuffer::from_markdown("The philosohy");
        let mut session = EditorSession::new();
        session.cursor = DocPos::new(0, 13);

        let mut params = frame_params(SpellFrameParams {
            cache: None,
            dict_epoch: 1,
            enabled: true,
            focused_issue: None,
            active_ghost: Some(ActiveWordGhost {
                block: 0,
                word_raw_range: 4..13,
                typed: "philosohy".into(),
                replacement: "philosophy".into(),
                kind: GhostKind::Autocorrect,
            }),
        });
        params.typo.article_font = font;

        let frame = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: None,
                atlas: &mut atlas,
                block_cache: &block_cache,
            },
            &params,
            |_| None,
        );

        let arrow_quads: Vec<_> = frame
            .quads
            .iter()
            .filter(|q| q.kind == 0 && q.fg_color == palette.muted_ink)
            .collect();
        assert!(
            !arrow_quads.is_empty(),
            "preset {font:?} must emit font-independent vector arrow quads for autocorrect ghost"
        );
        let arrow_min_x = arrow_quads
            .iter()
            .map(|q| q.pos_size[0])
            .fold(f32::INFINITY, f32::min);
        let arrow_max_x = arrow_quads
            .iter()
            .map(|q| q.pos_size[0] + q.pos_size[2])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            arrow_max_x - arrow_min_x > 4.0,
            "preset {font:?} arrow quads must span a visible non-zero width (got {})",
            arrow_max_x - arrow_min_x
        );

        let repl_glyphs: Vec<_> = frame
            .quads
            .iter()
            .filter(|q| (q.kind == 1 || q.kind == 2) && q.fg_color == palette.muted_ink)
            .collect();
        assert!(
            !repl_glyphs.is_empty(),
            "preset {font:?} must emit replacement glyph quads after the arrow"
        );
        let repl_min_x = repl_glyphs
            .iter()
            .map(|q| q.pos_size[0])
            .fold(f32::INFINITY, f32::min);
        let repl_max_x = repl_glyphs
            .iter()
            .map(|q| q.pos_size[0] + q.pos_size[2])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            arrow_max_x < repl_min_x,
            "preset {font:?} arrow (max_x={arrow_max_x}) must sit strictly to the left of replacement glyphs (min_x={repl_min_x})"
        );

        let pill = frame
            .quads
            .iter()
            .find(|q| {
                q.kind == 0
                    && q.fg_color == palette.paper
                    && q.pos_size[0] <= arrow_min_x
                    && q.pos_size[0] + q.pos_size[2] >= repl_max_x
            });
        assert!(
            pill.is_some(),
            "preset {font:?} paper pill must enclose both arrow and replacement glyphs"
        );
    }

    // Completion ghost must not emit any arrow quads.
    let mut comp_doc = DocumentBuffer::from_markdown("The phenomenol");
    let mut comp_session = EditorSession::new();
    comp_session.cursor = DocPos::new(0, 14);
    let comp_frame = build_document_frame(
        &mut comp_doc,
        &comp_session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &frame_params(SpellFrameParams {
            cache: None,
            dict_epoch: 1,
            enabled: true,
            focused_issue: None,
            active_ghost: Some(ActiveWordGhost {
                block: 0,
                word_raw_range: 4..14,
                typed: "phenomenol".into(),
                replacement: "phenomenology".into(),
                kind: GhostKind::Completion,
            }),
        }),
        |_| None,
    );
    assert!(
        !comp_frame
            .quads
            .iter()
            .any(|q| q.kind == 0 && (q.fg_color == palette.muted_ink || q.fg_color == palette.dimmed_ink)),
        "completion ghost must remain unchanged with zero arrow quads"
    );
}
