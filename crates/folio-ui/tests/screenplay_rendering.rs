use folio_core::{
    BlockData, BlockFlags, BlockType, CalloutKind, DocPos, DocumentBuffer, EditorSession,
    ScriptElementKind,
};
use folio_spell::{
    PersonalDictionary, SharedSpellCache, SpellDictionary, SpellJob, SpellWorker,
};
use folio_typo::{
    FontLibrary, GlyphAtlas, HeightConvergenceWorker, ParagraphLayoutEngine, RasterMode,
    TypographyConfig, clamped_frame_typography, dual_dialogue_block_tree_height,
    dual_dialogue_column_typography, dual_dialogue_pair_at, script_block_height,
    script_block_typography, screenplay_page_body_height_px,
};
use folio_ui::app::{FolioBootConfig, Message, SettingsTab};
use folio_ui::{
    AppSettings, DocumentFrameParams, DocumentSignal, FocusDimmingMode, FocusFilter, FolioApp,
    FrameRenderResources, PaletteCommandId, PaletteMessage, PaneSurface, PaperTheme,
    SpellFrameParams, UiBlockCache, block_matches_focus_filter, build_document_frame,
};
use iced::Size;
use iced_test::{Simulator, selector};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::from_entries([
            ("mara", 1),
            ("walks", 1),
            ("into", 1),
            ("the", 1),
            ("room", 1),
            ("hello", 1),
            ("world", 1),
            ("quietly", 1),
            ("dr", 1),
        ]))
    }))
}

fn base_frame_params(
    viewport_width: f32,
    viewport_height: f32,
    scroll_y: f64,
    show_page_breaks: bool,
    focus_filter: FocusFilter,
) -> DocumentFrameParams {
    DocumentFrameParams {
        viewport_width,
        viewport_height,
        scroll_y,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter,
        typewriter_scroll: false,
        show_page_breaks,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    }
}

fn boot_app_with_blocks(dir: &TempDir, blocks: Vec<BlockData>) -> FolioApp {
    let doc = DocumentBuffer::from_blocks(blocks);
    let md = doc.to_markdown();
    let path = dir.path().join("script.md");
    std::fs::write(&path, md).expect("write script.md");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    // Ensure buffer has exact heights settled after boot.
    let _ = doc.block_count();
    app
}

fn colors_close(a: [f32; 4], b: [f32; 4]) -> bool {
    (a[0] - b[0]).abs() < 0.02
        && (a[1] - b[1]).abs() < 0.02
        && (a[2] - b[2]).abs() < 0.02
        && (a[3] - b[3]).abs() < 0.02
}

#[test]
fn mixed_prose_and_screenplay_render_with_courier_metrics_right_aligned_transition_and_worker_parity()
{
    let prose_text = "Normal prose paragraph stays in the user's configured article font.";
    let mut pure_prose = DocumentBuffer::from_blocks(vec![BlockData::text(prose_text)]);
    let mut mixed = DocumentBuffer::from_blocks(vec![
        BlockData::text(prose_text),
        BlockData::script(
            ScriptElementKind::SceneHeading,
            "int. coffee shop - day [ref](https://example.com/a) [@smith]",
        ),
        BlockData::script(ScriptElementKind::Action, "Steam curls above the espresso machine."),
        BlockData::script(ScriptElementKind::Character, "mara (v.o.)"),
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        BlockData::script(ScriptElementKind::Dialogue, "We are out of time."),
        BlockData::script(ScriptElementKind::Transition, "cut to:"),
        BlockData::script(ScriptElementKind::Shot, "close on the watch"),
    ]);

    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache_a = UiBlockCache::new();
    let cache_b = UiBlockCache::new();
    let params = base_frame_params(1000.0, 1400.0, 0.0, false, FocusFilter::None);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(6, 0); // Caret at start of Transition block

    let pure_frame = build_document_frame(
        &mut pure_prose,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache_a,
        },
        &params,
        |_| Some("(Smith, 2020)".to_owned()),
    );
    let mixed_frame = build_document_frame(
        &mut mixed,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache_b,
        },
        &params,
        |_| Some("(Smith, 2020)".to_owned()),
    );

    // 1. Prose block height and rect are completely unchanged next to screenplay blocks.
    assert_eq!(mixed_frame.block_rects.len(), 8);
    assert!(
        (mixed_frame.block_rects[0].height - pure_frame.block_rects[0].height).abs() < 0.01,
        "prose block height must not change when screenplay blocks exist"
    );

    // 2. Screenplay blocks carry exact Courier Prime indents and top spacing.
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let (_, sh_metrics) = script_block_typography(&frame_typo, ScriptElementKind::SceneHeading);
    let (_, char_metrics) = script_block_typography(&frame_typo, ScriptElementKind::Character);
    let (_, par_metrics) = script_block_typography(&frame_typo, ScriptElementKind::Parenthetical);
    let (_, dlg_metrics) = script_block_typography(&frame_typo, ScriptElementKind::Dialogue);
    assert!(
        (mixed_frame.block_rects[1].content_top_pad_y - sh_metrics.top_spacing_px).abs() < 0.01,
        "SceneHeading must apply 2-line top spacing"
    );
    assert!(
        (mixed_frame.block_rects[3].content_indent_x - char_metrics.left_indent_px).abs() < 0.01,
        "Character must indent by left_indent_px"
    );
    assert!(
        (mixed_frame.block_rects[4].content_indent_x - par_metrics.left_indent_px).abs() < 0.01,
        "Parenthetical must indent by left_indent_px"
    );
    assert!(
        (mixed_frame.block_rects[5].content_indent_x - dlg_metrics.left_indent_px).abs() < 0.01,
        "Dialogue must indent by left_indent_px"
    );

    // 3. Inline link URL and citation rect preserved inside uppercase SceneHeading.
    assert_eq!(mixed_frame.link_rects.len(), 1);
    assert_eq!(mixed_frame.link_rects[0].target, "https://example.com/a");
    assert_eq!(mixed_frame.citation_rects.len(), 1);
    assert_eq!(mixed_frame.citation_rects[0].keys, vec!["smith"]);

    // 4. Transition caret sits right-aligned near the right margin, not at margin_x.
    let trans_rect = mixed_frame.block_rects[6];
    let right_edge = trans_rect.x + trans_rect.width;
    assert!(
        mixed_frame.caret_viewport_rect.x > trans_rect.x + trans_rect.width * 0.5,
        "Transition caret at byte 0 must be right-aligned (caret_x={}, block=[{}, {}])",
        mixed_frame.caret_viewport_rect.x,
        trans_rect.x,
        right_edge
    );

    // 5. Exact height parity with HeightConvergenceWorker across every block.
    let worker = HeightConvergenceWorker::spawn();
    let fresh_doc = mixed.clone();
    worker.submit_job(folio_typo::ConvergenceJob {
        doc_id: 1,
        snapshot: fresh_doc.snapshot(),
        config: frame_typo,
        citation_labels: Arc::new(HashMap::from([(
            "smith".to_owned(),
            "(Smith, 2020)".to_owned(),
        )])),
        labels_epoch: 1,
        scope: folio_typo::ConvergenceScope::AllBlocks,
        viewport_center: 0,
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut worker_heights: HashMap<usize, f32> = HashMap::new();
    while worker_heights.len() < fresh_doc.block_count() && Instant::now() < deadline {
        for m in worker.drain_ready() {
            worker_heights.insert(m.block_idx, m.height_px);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(worker_heights.len(), fresh_doc.block_count());
    for br in &mixed_frame.block_rects {
        let wh = worker_heights[&br.block_idx];
        assert!(
            (br.height - wh).abs() < 0.05,
            "block {} height mismatch: render={} vs worker={}",
            br.block_idx,
            br.height,
            wh
        );
    }
}

fn dual_dialogue_fixture_blocks() -> Vec<BlockData> {
    vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(laughing)"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "You always interrupt right in the middle of my sentence.",
        ),
        BlockData::script_dual_character("JONAH"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "Only when you are about to say something brilliantly wrong and take three lines to finish it.",
        ),
        BlockData::script(ScriptElementKind::Action, "Both freeze as the door opens."),
        // Unpaired dual character after Action must fall back cleanly to single-column rendering.
        BlockData::script_dual_character("SOLO"),
        BlockData::script(ScriptElementKind::Dialogue, "Standing alone."),
    ]
}

#[test]
fn dual_dialogue_renders_side_by_side_with_tree_height_parity_and_unpaired_fallback() {
    let blocks = dual_dialogue_fixture_blocks();
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let params = base_frame_params(1000.0, 1200.0, 0.0, false, FocusFilter::None);
    let session = EditorSession::new();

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

    let r_mara = frame.block_rects.iter().find(|r| r.block_idx == 1).unwrap();
    let r_mara_dlg = frame.block_rects.iter().find(|r| r.block_idx == 3).unwrap();
    let r_jonah = frame.block_rects.iter().find(|r| r.block_idx == 4).unwrap();
    let r_jonah_dlg = frame.block_rects.iter().find(|r| r.block_idx == 5).unwrap();
    let r_after = frame.block_rects.iter().find(|r| r.block_idx == 6).unwrap();
    let r_solo = frame.block_rects.iter().find(|r| r.block_idx == 7).unwrap();

    // Left and right turns share the same top Y and sit side by side without overlapping in X.
    assert!((r_mara.y - r_jonah.y).abs() < 0.01);
    assert!(r_mara.x + r_mara.width < r_jonah.x);

    // Block after Dual Dialogue starts at pair_top + max(left_total, right_total).
    let left_total = (r_mara_dlg.y + r_mara_dlg.height) - r_mara.y;
    let right_total = (r_jonah_dlg.y + r_jonah_dlg.height) - r_jonah.y;
    let expected_after_y = r_mara.y + left_total.max(right_total);
    assert!((r_after.y - expected_after_y).abs() < 0.1);

    // BlockSumTree height attribution matches `dual_dialogue_block_tree_height`.
    let snap = doc.snapshot();
    let pair = dual_dialogue_pair_at(&snap, 1).expect("pair at 1");
    let frame_typo = clamped_frame_typography(&params.typo, params.viewport_width);
    let measure_col = |layout: &mut ParagraphLayoutEngine, i: usize| -> f32 {
        let k = doc.block(i).data.script_kind().unwrap();
        let (t, _) = dual_dialogue_column_typography(&frame_typo, k);
        let p = folio_core::project_block_data(&doc.block(i).data, None, |_| None);
        let l = layout.layout_projection(&p, &t);
        script_block_height(k, &l, t.font_size_px)
    };
    let left_h: Vec<f32> = pair
        .left_range
        .clone()
        .map(|i| measure_col(&mut layout, i))
        .collect();
    let right_h: Vec<f32> = pair
        .right_range
        .clone()
        .map(|i| measure_col(&mut layout, i))
        .collect();
    for idx in pair.full_range() {
        let exp = dual_dialogue_block_tree_height(&pair, idx, &left_h, &right_h);
        assert!((doc.block(idx).height() - exp).abs() < 0.05);
    }

    // Unpaired dual character `SOLO` renders at full single-column measure.
    assert!((r_solo.width - frame_typo.measure_px).abs() < 0.5);
}

#[test]
fn dual_dialogue_backs_up_partial_top_scroll_and_hits_left_vs_right_column_accurately() {
    let blocks = dual_dialogue_fixture_blocks();
    let mut tall_doc = DocumentBuffer::from_blocks(blocks.clone());
    for i in 0..20 {
        let end = tall_doc.block_count();
        tall_doc.insert_block(
            end,
            BlockData::script(ScriptElementKind::Action, format!("Trailing beat {i}.")),
            DocPos::new(0, 0),
        );
    }
    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let session = EditorSession::new();
    let full_params = base_frame_params(1000.0, 1200.0, 0.0, false, FocusFilter::None);
    let _ = build_document_frame(
        &mut tall_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &full_params,
        |_| None,
    );

    let mid_pair_scroll =
        tall_doc.block_y_offset(2) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX) + 5.0;
    let scrolled_params = base_frame_params(1000.0, 220.0, mid_pair_scroll, false, FocusFilter::None);
    let scrolled = build_document_frame(
        &mut tall_doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &scrolled_params,
        |_| None,
    );
    assert_eq!(scrolled.visible_blocks.start, 1);
    assert!(scrolled.block_rects.iter().any(|r| r.block_idx == 4));

    // 2D hit-testing via FolioApp LeftPressed hits left vs right column accurately.
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let rendered = app
        .render_pane_frame(pane_id, 1000.0, 1200.0)
        .expect("rendered frame");
    let left_dlg = rendered
        .block_rects
        .iter()
        .find(|r| r.block_idx == 3)
        .copied()
        .unwrap();
    let right_dlg = rendered
        .block_rects
        .iter()
        .find(|r| r.block_idx == 5)
        .copied()
        .unwrap();
    app.set_visible_blocks_for_tests(rendered.block_rects, 1000.0, 1200.0);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: right_dlg.x + 15.0,
        local_y: right_dlg.y + 10.0,
        viewport_width: 1000.0,
    }));
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 5);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: left_dlg.x + 15.0,
        local_y: left_dlg.y + 10.0,
        viewport_width: 1000.0,
    }));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 3);
}

#[test]
fn omitted_blocks_render_dimmed_and_do_not_advance_soft_page_breaks() {
    let mut blocks = Vec::new();
    for i in 0..80 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Action beat {i} advancing across the warehouse floor."),
        ));
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let session = EditorSession::new();
    let params = base_frame_params(1000.0, 4000.0, 0.0, true, FocusFilter::None);

    // Pass 1: settle measured heights and capture page breaks with no omitted blocks.
    let _ = build_document_frame(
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
    let frame_all = build_document_frame(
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
    let page_h = f64::from(screenplay_page_body_height_px(&frame_typo));
    let expected_pages = ((doc.total_height() / page_h).floor() as usize).max(1);
    assert!(
        frame_all.page_breaks.len() >= 2,
        "expected >= 2 soft page breaks across 80 screenplay action blocks, got {:?}",
        frame_all.page_breaks
    );
    assert_eq!(frame_all.page_breaks[0].0, 2, "first page break must be Page 2");
    assert_eq!(frame_all.page_breaks[1].0, 3, "second page break must be Page 3");
    assert_eq!(frame_all.page_breaks.len(), expected_pages);

    // Now flag the first 40 blocks as Omitted:
    // 1. Omitted blocks must NOT advance the page counter, so fewer page breaks appear!
    // 2. Omitted block glyphs must render in `palette.dimmed_ink`.
    for i in 0..40 {
        let cur = session.cursor;
        doc.set_block_flag(i, BlockFlags::OMITTED, cur);
    }
    let frame_omitted = build_document_frame(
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
        frame_omitted.page_breaks.len() < frame_all.page_breaks.len(),
        "omitting 40 blocks must reduce soft page breaks ({} vs {})",
        frame_omitted.page_breaks.len(),
        frame_all.page_breaks.len()
    );
    // And Page 2 must now sit strictly below block 39 (the last omitted block)!
    let blk39 = frame_omitted
        .block_rects
        .iter()
        .find(|r| r.block_idx == 39)
        .unwrap();
    assert!(
        frame_omitted.page_breaks[0].1 >= blk39.y + blk39.height - 1.0,
        "Page 2 hairline ({}) must not fire inside omitted blocks (block 39 bottom = {})",
        frame_omitted.page_breaks[0].1,
        blk39.y + blk39.height
    );

    let palette = PaperTheme::PaperLight.palette();
    let blk1 = frame_omitted
        .block_rects
        .iter()
        .find(|r| r.block_idx == 1)
        .unwrap();
    let blk1_glyphs: Vec<_> = frame_omitted
        .quads
        .iter()
        .filter(|q| {
            (q.kind == 1 || q.kind == 2)
                && q.pos_size[1] >= blk1.y
                && q.pos_size[1] < blk1.y + blk1.height
        })
        .collect();
    assert!(!blk1_glyphs.is_empty(), "omitted block 1 must emit glyphs");
    assert!(
        blk1_glyphs
            .iter()
            .all(|q| colors_close(q.fg_color, palette.dimmed_ink)),
        "omitted block glyphs must render in dimmed_ink"
    );
}

fn speaker_focus_fixture_blocks() -> Vec<BlockData> {
    vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Action, "Monitors flicker."),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "First line from Mara."),
        BlockData::script(ScriptElementKind::Character, "JONAH"),
        BlockData::script(ScriptElementKind::Dialogue, "Jonah interrupts."),
        BlockData::script(ScriptElementKind::Character, "MARA (CONT'D)"),
        BlockData::script(ScriptElementKind::Dialogue, "Second line from Mara."),
    ]
}

fn click_simulator_id(app: &mut FolioApp, id: &'static str) {
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(ui.find(selector::id(id)).is_ok(), "missing widget id {id}");
    let _ = ui.click(selector::id(id));
    let msgs: Vec<Message> = ui.into_messages().collect();
    for m in msgs {
        let _ = app.update(m);
    }
}

#[test]
fn speaker_focus_pass_dims_non_matching_blocks() {
    let mut doc = DocumentBuffer::from_blocks(speaker_focus_fixture_blocks());
    let snap = doc.snapshot();
    let filter = FocusFilter::Entity {
        canonical_name: "MARA".to_owned(),
    };

    for (idx, expected) in [
        (0, false),
        (1, false),
        (2, true),
        (3, true),
        (4, true),
        (5, false),
        (6, false),
        (7, true),
        (8, true),
    ] {
        assert_eq!(block_matches_focus_filter(&snap, idx, &filter), expected);
    }

    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let session = EditorSession::new();
    let params = base_frame_params(1000.0, 1200.0, 0.0, false, filter);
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
    let palette = PaperTheme::PaperLight.palette();
    let mara_dlg = frame.block_rects.iter().find(|r| r.block_idx == 4).unwrap();
    let jonah_dlg = frame.block_rects.iter().find(|r| r.block_idx == 6).unwrap();

    let glyphs_in = |r: &folio_ui::VisibleBlockRect| {
        frame
            .quads
            .iter()
            .filter(|q| {
                (q.kind == 1 || q.kind == 2)
                    && q.pos_size[1] >= r.y
                    && q.pos_size[1] < r.y + r.height
            })
            .collect::<Vec<_>>()
    };
    let mara_glyphs = glyphs_in(mara_dlg);
    let jonah_glyphs = glyphs_in(jonah_dlg);
    assert!(!mara_glyphs.is_empty() && !jonah_glyphs.is_empty());
    assert!(mara_glyphs.iter().all(|q| colors_close(q.fg_color, palette.ink)));
    assert!(
        jonah_glyphs
            .iter()
            .all(|q| colors_close(q.fg_color, palette.dimmed_ink))
    );
}

#[test]
fn speaker_focus_stepper_bar_and_palette_commands_navigate_and_clear() {
    let filter = FocusFilter::Entity {
        canonical_name: "MARA".to_owned(),
    };
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, speaker_focus_fixture_blocks());
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(4, 0);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::FocusEntityAtCaret,
    )));
    assert_eq!(app.tab_models[&tab_id].focus_filter, filter);

    {
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(ui.find(selector::id("focus-filter-bar")).is_ok());
    }
    click_simulator_id(&mut app, "focus-filter-next");
    assert!(matches!(app.tab_models[&tab_id].session.cursor.block, 7 | 8));

    click_simulator_id(&mut app, "focus-filter-prev");
    assert!(matches!(app.tab_models[&tab_id].session.cursor.block, 2..=4));

    click_simulator_id(&mut app, "focus-filter-clear");
    assert_eq!(app.tab_models[&tab_id].focus_filter, FocusFilter::None);

    let _ = app.update(Message::SetFocusFilter(filter));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ClearFocusFilter,
    )));
    assert_eq!(app.tab_models[&tab_id].focus_filter, FocusFilter::None);
}

#[test]
fn script_lints_emit_warning_colored_wavy_underlines_and_right_click_quick_fix_applies() {
    let blocks = vec![
        // Block 0: prose misspelling ("zzztypo") -> red spell_error underline
        BlockData::text("hello zzztypo world"),
        // Block 1: screenplay consecutive spaces ("  ") -> amber warning underline with quick_fix " "
        BlockData::script(ScriptElementKind::Action, "Mara  walks into the room."),
    ];
    let mut doc = DocumentBuffer::from_blocks(blocks.clone());
    let spell_cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(shared_spell_dict(), Arc::clone(&spell_cache));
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

    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(2048, 2048);
    let cache = UiBlockCache::new();
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0); // Caret away from both issues

    let mut params = base_frame_params(1000.0, 900.0, 0.0, false, FocusFilter::None);
    params.spell = SpellFrameParams {
        cache: Some(Arc::clone(&spell_cache)),
        dict_epoch: 1,
        enabled: true,
        focused_issue: None,
        active_ghost: None,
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

    let palette = PaperTheme::PaperLight.palette();
    let warning_color = palette.callout_colors(CalloutKind::Warning).accent;
    let wavy: Vec<_> = frame.quads.iter().filter(|q| q.kind == 3).collect();
    assert!(
        wavy.iter().any(|q| colors_close(q.fg_color, palette.spell_error)),
        "spelling error must emit red spell_error wavy underline"
    );
    assert!(
        wavy.iter().any(|q| colors_close(q.fg_color, warning_color)),
        "script lint must emit warning-accent wavy underline (got {:?})",
        wavy.iter().map(|q| q.fg_color).collect::<Vec<_>>()
    );

    // Right-click on the double-space lint inside FolioApp surfaces quick-fix without "Add to dictionary"
    // and applying it collapses the double space to a single space.
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let deadline2 = Instant::now() + Duration::from_secs(2);
    while app.services.spell_worker.has_pending_work() && Instant::now() < deadline2 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
        pane_id: pane_id.0,
        window_x: 200.0,
        window_y: 200.0,
        has_selection: false,
        click_pos: DocPos::new(1, 5), // inside "  " at bytes 4..6 of "Mara  walks..."
    }));

    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(
            ui.find("Add \"  \" to dictionary").is_err(),
            "script lints must never offer 'Add to dictionary'"
        );
        let clicked = ui
            .click("Fix spacing")
            .or_else(|_| ui.click("Single space"));
        assert!(
            clicked.is_ok(),
            "right-click context menu must expose quick-fix action for script lint"
        );
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    }

    let text_after = app.tab_models[&tab_id]
        .doc
        .read(|d| d.block_text(1).into_owned());
    assert_eq!(
        text_after, "Mara walks into the room.",
        "quick-fix must collapse consecutive spaces cleanly"
    );
}

#[test]
fn show_page_breaks_round_trips_flat_json_and_toggles_via_settings_writing_ui() {
    let dir = TempDir::new().expect("tempdir");
    let settings_path = dir.path().join("settings.json");

    let mut settings = AppSettings::default();
    assert!(!settings.canvas_guides.show_page_breaks);
    settings.canvas_guides.show_page_breaks = true;
    settings.save_to_path(&settings_path).expect("save settings");

    let raw_json = std::fs::read_to_string(&settings_path).expect("read settings json");
    let parsed: serde_json::Value = serde_json::from_str(&raw_json).expect("valid json");
    assert_eq!(
        parsed.get("show_page_breaks"),
        Some(&serde_json::Value::Bool(true)),
        "show_page_breaks must serialize flat at top level of settings.json"
    );

    let reloaded = AppSettings::load_from_path(&settings_path);
    assert!(reloaded.canvas_guides.show_page_breaks);

    // Toggle via Settings > Writing checkbox and Command Palette inside FolioApp.
    let mut app = boot_app_with_blocks(
        &dir,
        vec![BlockData::script(ScriptElementKind::Action, "Fade in.")],
    );
    let _ = app.update(Message::SetShowPageBreaks(false));
    assert!(!app.settings.canvas_guides.show_page_breaks);

    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Writing));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(
            ui.find(selector::id("settings-show-page-breaks")).is_ok(),
            "Settings > Writing must render settings-show-page-breaks checkbox"
        );
        let _ = ui.click("Show soft page breaks");
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert!(
        app.settings.canvas_guides.show_page_breaks,
        "clicking Show soft page breaks checkbox must enable show_page_breaks"
    );

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::TogglePageBreaks,
    )));
    assert!(
        !app.settings.canvas_guides.show_page_breaks,
        "TogglePageBreaks command palette action must toggle show_page_breaks back off"
    );
    assert_eq!(BlockType::SceneHeading.display_name(), "Scene Heading");
}

#[test]
fn flag_focus_filter_non_dialogue_speaker_toast_and_transition_hit_test_work() {
    let blocks = vec![
        BlockData::script(ScriptElementKind::Action, "Opening beat."),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::Action, "Second beat."),
    ];
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;

    // 1. FocusEntityAtCaret on Action leaves focus_filter None and sets a quiet toast.
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(0, 0);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(app.tab_models[&tab_id].focus_filter, FocusFilter::None);

    // 2. FocusFilter::Flags isolates Todo-flagged blocks and steps to them.
    app.tab_models[&tab_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            d.set_block_flag(2, BlockFlags::TODO, DocPos::new(0, 0));
        });
    let snap = app.tab_models[&tab_id].doc.snapshot();
    let flag_filter = FocusFilter::Flags(BlockFlags::TODO);
    assert!(!block_matches_focus_filter(&snap, 0, &flag_filter));
    assert!(!block_matches_focus_filter(&snap, 1, &flag_filter));
    assert!(block_matches_focus_filter(&snap, 2, &flag_filter));

    let _ = app.update(Message::SetFocusFilter(flag_filter));
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 2);

    // 3. Right-aligned Transition hit-testing: clicking at the right edge places caret at end (`7`),
    // while clicking far left places caret at `0`.
    let _ = app.update(Message::ClearFocusFilter);
    let rendered = app
        .render_pane_frame(pane_id, 1000.0, 800.0)
        .expect("rendered");
    let trans_rect = rendered
        .block_rects
        .iter()
        .find(|r| r.block_idx == 1)
        .copied()
        .unwrap();
    app.set_visible_blocks_for_tests(rendered.block_rects, 1000.0, 800.0);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: trans_rect.x + trans_rect.width - 1.0,
        local_y: trans_rect.y + trans_rect.content_top_pad_y + 8.0,
        viewport_width: 1000.0,
    }));
    assert_eq!(app.tab_models[&tab_id].session.cursor, DocPos::new(1, 7));

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: trans_rect.x + 10.0,
        local_y: trans_rect.y + trans_rect.content_top_pad_y + 8.0,
        viewport_width: 1000.0,
    }));
    assert_eq!(app.tab_models[&tab_id].session.cursor, DocPos::new(1, 0));
}

#[test]
fn spelling_drawer_shows_script_lint_badge_and_quick_fix_without_dictionary_buttons() {
    let blocks = vec![
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, "DR MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "World."),
    ];
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.services.spell_worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }

    let _ = app.update(Message::SelectLeftDrawer(folio_ui::LeftDrawer::Spelling));
    {
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            ui.find("Speaker casing drift").is_ok(),
            "Spelling drawer must display ScriptLintKind::SpeakerCasingDrift label"
        );
        assert!(
            ui.find("Add").is_err(),
            "Spelling drawer must not show 'Add' to dictionary for a script lint"
        );
        let _ = ui.click(selector::id("spelling-fix-focused"));
        let msgs: Vec<Message> = ui.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    }
    let fixed_cue = app.tab_models[&tab_id]
        .doc
        .read(|d| d.block_text(2).into_owned());
    assert_eq!(
        fixed_cue, "DR. MARA",
        "AutoCorrectFocusedIssue must apply ScriptLint quick_fix"
    );
}

#[test]
fn focus_filter_three_turns_labels_wrapping_scroll_empty_mask_and_cache_fallback() {
    let mut blocks = vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HALL - DAY"), // 0
        BlockData::script(ScriptElementKind::Character, "MARA"),               // 1 (turn 0: 1..5, 2 dialogue lines)
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),       // 2
        BlockData::script(ScriptElementKind::Dialogue, "First line."),         // 3
        BlockData::script(ScriptElementKind::Dialogue, "First line cont."),    // 4
        BlockData::script(ScriptElementKind::Action, "Mid beat one."),         // 5
        BlockData::script(ScriptElementKind::Character, "MARA"),               // 6 (turn 1: 6..8)
        BlockData::script(ScriptElementKind::Dialogue, "Second line."),        // 7
        BlockData::script(ScriptElementKind::Action, "Mid beat two."),         // 8
        BlockData::script(ScriptElementKind::Character, "MARA"),               // 9 (turn 2: 9..11)
        BlockData::script(ScriptElementKind::Dialogue, "Third line."),         // 10
        BlockData::script(ScriptElementKind::Action, "Tail beat."),            // 11
        BlockData::script(ScriptElementKind::Character, "SILENT"),             // 12 (0 dialogue lines)
        BlockData::script(ScriptElementKind::Action, "Quiet."),                // 13
        BlockData::script(ScriptElementKind::Character, "SOLO"),               // 14 (1 dialogue line)
        BlockData::script(ScriptElementKind::Dialogue, "Only one."),           // 15
    ];
    for i in 0..40 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Padding beat {i} before mid target."),
        ));
    }
    blocks.push(BlockData::script(ScriptElementKind::Character, "DEEP")); // 56 (middle of doc, unclamped scroll!)
    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Mid down.")); // 57
    for i in 0..40 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Padding beat {i} after mid target."),
        ));
    }
    blocks.push(BlockData::script(ScriptElementKind::Character, "BOTTOM")); // 98 (clamps to max_scroll!)
    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Very bottom.")); // 99

    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    app.tab_models.get_mut(&tab_id).unwrap().last_viewport_height = 600.0;

    // 1. Empty Flags mask normalizes to FocusFilter::None.
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Flags(BlockFlags::EMPTY)));
    assert_eq!(app.tab_models[&tab_id].focus_filter, FocusFilter::None);

    // 2. Three MARA turns (4 dialogue lines total, so line_count != turns!):
    // stepper bar shows "MARA (4 lines)" + "1 / 3", Prev goes 0->2->1 (distinguishing -1 from +1!).
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(1, 0);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "MARA".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("MARA (4 lines)").is_ok());
        assert!(ui.find("1 / 3").is_ok());
    }
    click_simulator_id(&mut app, "focus-filter-prev");
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 10, "prev from turn 0 must wrap to turn 2");
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("3 / 3").is_ok());
    }
    click_simulator_id(&mut app, "focus-filter-prev");
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 7, "prev from turn 2 must go to turn 1");
    click_simulator_id(&mut app, "focus-filter-next");
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 10, "next from turn 1 goes to turn 2");

    // 3. Stepping when cursor is OUTSIDE any MARA turn (at block 0, block 5, block 11).
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(0, 0);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 3);
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(0, 0);
    let _ = app.update(Message::StepFocusFilter(-1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 10);
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(5, 0);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 7);
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(5, 0);
    let _ = app.update(Message::StepFocusFilter(-1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 3);
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(11, 0);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 3);

    // 4. Singular "1 line" (SOLO) and 0-dialogue speaker (SILENT -> count falls back to 1 turn).
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "SOLO".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("SOLO (1 line)").is_ok());
    }
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "SILENT".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("SILENT (1 line)").is_ok());
    }

    // 5. Stepping to mid-document DEEP scrolls viewport strictly inside (0, max_scroll),
    // verifying exact (block_y_offset - vh * 0.28) without saturating at max_scroll.
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "DEEP".into(),
    }));
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(0, 0);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 57);
    let (expected_scroll, max_scroll, actual_scroll) = {
        let tab = &app.tab_models[&tab_id];
        let vh = 600.0_f64;
        let (exp, max_s) = tab.doc.read(|d| {
            let max_s = (d.total_height() - vh + 200.0).max(0.0);
            ((d.block_y_offset(57) - vh * 0.28).clamp(0.0, max_s), max_s)
        });
        (exp, max_s, tab.scroll_y)
    };
    assert!(expected_scroll > 100.0 && expected_scroll < max_scroll - 100.0);
    assert!(
        (actual_scroll - expected_scroll).abs() < 1.0,
        "actual_scroll={actual_scroll} expected={expected_scroll}"
    );

    // 6. Stepping to very bottom clamps scroll_y to exact max_scroll = total_height - vh + 200.
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "BOTTOM".into(),
    }));
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(0, 0);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 99);
    assert!(
        (app.tab_models[&tab_id].scroll_y - max_scroll).abs() < 1.0,
        "bottom scroll={} expected max_scroll={max_scroll}",
        app.tab_models[&tab_id].scroll_y
    );
}

#[test]
fn focus_filter_flag_labels_pluralization_stepping_and_uncached_speaker_scan() {
    let blocks = vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Line one."),
        BlockData::script(ScriptElementKind::Dialogue, "Line two."),
        BlockData::script(ScriptElementKind::Action, "Action A."),
        BlockData::script(ScriptElementKind::Action, "Action B."),
        BlockData::script(ScriptElementKind::Character, "SILENT"),
        BlockData::script(ScriptElementKind::Action, "End."),
    ];
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    app.tab_models[&tab_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            d.set_block_flag(0, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(4, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(5, BlockFlags::CRITIQUE, DocPos::ZERO);
            d.set_block_flag(6, BlockFlags::SYNOPSIS, DocPos::ZERO);
            d.set_block_flag(7, BlockFlags::OMITTED, DocPos::ZERO);
            d.set_block_flag(2, BlockFlags::ALT, DocPos::ZERO);
        });

    // Check every flag filter label + singular/plural + stepper counts ("1/2", "2/2", "0/0").
    let flag_cases = [
        (BlockFlags::TODO, "Todo (2 blocks)", "2 / 2"),
        (BlockFlags::CRITIQUE, "Critique (1 block)", "1 / 1"),
        (BlockFlags::SYNOPSIS, "Synopsis (1 block)", "1 / 1"),
        (BlockFlags::OMITTED, "Omitted (1 block)", "1 / 1"),
        (BlockFlags::ALT, "Alt (1 block)", "1 / 1"),
        (BlockFlags::TODO.with(BlockFlags::CRITIQUE), "Flagged (3 blocks)", "2 / 3"),
    ];
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(4, 0);
    for (mask, expected_label, expected_pos) in flag_cases {
        let _ = app.update(Message::SetFocusFilter(FocusFilter::Flags(mask)));
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find(expected_label).is_ok(), "missing label {expected_label}");
        assert!(ui.find(expected_pos).is_ok(), "missing pos {expected_pos} for {expected_label}");
    }

    // Zero matching blocks shows "0 / 0".
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "NOBODY".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("NOBODY (0 mentions)").is_ok());
        assert!(ui.find("0 / 0").is_ok());
    }

    // Exercise uncached fallback path when script_cache doc_id mismatches: replace tab.doc with an
    // unsubscribed SharedDocument holding 1 line for MARA while script_cache still holds 2 lines.
    let hub_isolated = folio_core::DocumentIndexHub::new();
    let one_line_mara = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Only one."),
        BlockData::script(ScriptElementKind::Character, "SILENT"),
        BlockData::script(ScriptElementKind::Action, "End."),
    ]);
    app.tab_models.get_mut(&tab_id).unwrap().doc_id = 999_999;
    app.tab_models.get_mut(&tab_id).unwrap().doc =
        folio_core::SharedDocument::new(999_999, one_line_mara.clone(), Arc::clone(&hub_isolated));
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(1, 0);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "MARA".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("MARA (1 line)").is_ok());
        assert!(ui.find("1 / 1").is_ok());
    }
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "SILENT".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("SILENT (1 line)").is_ok());
    }

    // Exercise cold-cache fallback in cached_entity_bar_counts when entity_cache has not indexed
    // the tab's document yet (after F-23, initial pure-prose boot publishes revision == 1).
    let dir_prose = TempDir::new().expect("tempdir");
    let mut prose_app = boot_app_with_blocks(&dir_prose, vec![BlockData::text("Pure prose.")]);
    prose_app.flush_background_workers_sync();
    assert_eq!(prose_app.services.entity_cache.revision(), 1);
    let p_pane = prose_app.workspace.focused_pane;
    let p_tab = prose_app.workspace.active_tab_of(p_pane).unwrap().tab_id;
    let unindexed_doc_id = prose_app.tab_models[&p_tab].doc_id + 100;
    {
        let tab = prose_app.tab_models.get_mut(&p_tab).unwrap();
        tab.doc_id = unindexed_doc_id;
        tab.doc = folio_core::SharedDocument::new(unindexed_doc_id, one_line_mara, hub_isolated);
    }
    let _ = prose_app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "MARA".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), prose_app.view());
        assert!(
            ui.find("MARA (1 line)").is_ok(),
            "unindexed doc_id must bypass entity_cache and fall back to scanning tab.doc"
        );
    }
}

#[test]
fn focus_filter_large_document_uses_cached_script_index_and_caps_flag_scan_window() {
    // 10,000 blocks (> VIEW_SCAN_WINDOW_BLOCKS = 8,192):
    // MARA appears at block 0..2 AND block 9,950..9,952 (beyond the 8,192 window from block 0).
    let mut blocks = Vec::with_capacity(10_000);
    blocks.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Early line."));
    for _ in 2..9_950 {
        blocks.push(BlockData::script(ScriptElementKind::Action, "x"));
    }
    blocks.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Late line."));
    while blocks.len() < 10_000 {
        blocks.push(BlockData::script(ScriptElementKind::Action, "y"));
    }

    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;

    // 1. Cached Speaker bar counts MUST see BOTH turns across all 10,000 blocks ("MARA (2 lines)", "1 / 2")!
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(1, 0);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "MARA".into(),
    }));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(ui.find("MARA (2 lines)").is_ok());
        assert!(ui.find("1 / 2").is_ok());
    }

    // 2. Flag filter on 10,000 blocks scans all blocks into the cached FocusFilterCache
    // (no truncation across 10,000 blocks, and zero per-frame rescans in view()).
    app.tab_models[&tab_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            d.set_block_flag(100, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(1_000, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(9_500, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(9_600, BlockFlags::TODO, DocPos::ZERO);
        });
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(5_000, 0);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Flags(BlockFlags::TODO)));
    {
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(
            ui.find("Todo (4 blocks)").is_ok(),
            "cached flag focus filter on 10,000 blocks must surface all 4 flagged blocks"
        );
    }
}

#[test]
fn qa_fixes_dual_dialogue_margin_anchor_page_break_snap_and_status_pages() {
    let mut blocks = vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "We leave before dawn."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "The harbor patrol already locked the gate.",
        ),
    ];
    for i in 0..45 {
        blocks.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!(
                "Line {i}: Ship oars right now and let the dark current carry us past the pilings."
            ),
        ));
    }

    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    app.tab_models[&tab_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            d.add_block_comment(2, BlockFlags::ALT, "Alt line on left column.", DocPos::ZERO);
        });
    app.flush_background_workers_sync();
    let _ = app.update(Message::SetShowPageBreaks(true));
    let _ = app.update(Message::SetHideStatusBarInFocus(false));

    // 1. Left-column Dual Dialogue Alt comment must anchor at the full document right edge,
    // strictly to the right of the right-column Dual Dialogue block.
    let rendered = app
        .render_pane_frame(pane_id, 1440.0, 900.0)
        .expect("rendered top frame");
    let right_dual = rendered
        .block_rects
        .iter()
        .find(|r| r.block_idx == 4)
        .copied()
        .expect("right dual dialogue rect");
    let anchors = app.tab_models[&tab_id].doc.read(|d| {
        folio_ui::app::collect_visible_comment_anchors(
            d,
            &rendered.block_rects,
            folio_ui::app::MarginViewportSlice {
                scroll_y: 0.0,
                vp_w: 1440.0,
                vp_h: 900.0,
                typo: &app.typo,
            },
        )
    });
    assert_eq!(anchors.len(), 1);
    assert!(
        anchors[0].margin_right_x >= right_dual.x + right_dual.width - 1.0,
        "left-column Dual Dialogue comment anchor ({}) must sit at or past right-column edge ({})",
        anchors[0].margin_right_x,
        right_dual.x + right_dual.width
    );

    // 2. Exact PDF page breaks render across scrolled frames (whole-block anchors sit cleanly in
    //    block gaps; mid-block fractional anchors land inside the split block's content span).
    let expected_map = app.tab_models[&tab_id].doc.read(|d| {
        folio_typo::compute_screenplay_page_breaks(&d.snapshot(), &folio_typo::ScreenplayPdfOptions::default())
    });
    assert!(
        !expected_map.anchors.is_empty(),
        "expected at least one PDF page-break anchor"
    );
    let mut seen_pages = std::collections::BTreeSet::new();
    for scroll_step in 0..8 {
        app.tab_models.get_mut(&tab_id).unwrap().scroll_y = f64::from(scroll_step * 500);
        let frame = app
            .render_pane_frame(pane_id, 1440.0, 900.0)
            .expect("rendered scrolled frame");
        for &(page_num, line_y) in &frame.page_breaks {
            assert!(page_num >= 2);
            seen_pages.insert(page_num);
            let anchor = expected_map
                .anchors
                .iter()
                .find(|a| a.page_num == page_num)
                .expect("rendered page break must correspond to a PDF anchor");
            if anchor.line_fraction <= 0.0 {
                for br in &frame.block_rects {
                    let text_top = br.y + br.content_top_pad_y;
                    let text_bot = br.y + br.height - 2.0;
                    assert!(
                        !(line_y > text_top + 1.0 && line_y < text_bot - 1.0),
                        "Page {page_num} whole-block hairline at y={line_y} sliced mid-block {} (text_top={text_top}, text_bot={text_bot})",
                        br.block_idx
                    );
                }
            }
        }
    }
    assert!(!seen_pages.is_empty(), "expected at least one screenplay page break");

    // 3. Status bar page count matches exact exported PDF body pages (strictly >= 2 pages here).
    app.tab_models.get_mut(&tab_id).unwrap().scroll_y = 0.0;
    app.set_visible_blocks_for_tests(rendered.block_rects, 1440.0, 900.0);
    let expected_pages = expected_map.total_body_pages;
    assert!(expected_pages >= 2);
    let snap = app.inspect_ui_state();
    let words = snap.active_doc_word_count;
    let paragraphs = snap.active_doc_paragraph_count;
    let read_mins = words.div_ceil(230);
    let expected_stats = format!(
        "{}%  ·  {words} words  ·  {paragraphs} paragraphs  ·  {expected_pages} pages  ·  {read_mins} min read  ·  {} typed today",
        snap.active_scroll_percent, snap.words_typed_today
    );
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1440.0, 900.0),
        app.view(),
    );
    assert!(
        ui.find(expected_stats.as_str()).is_ok(),
        "status bar must report screenplay page count in '{expected_stats}'"
    );
}

#[test]
fn multi_page_screenplay_shows_export_accurate_pdf_page_breaks_automatically_and_respects_hide() {
    let mut blocks = vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. ARCHIVE - NIGHT",
    )];
    for i in 0..45 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Action beat {i} advancing across the tiled floor in quiet moonlight."),
        ));
    }
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    app.flush_background_workers_sync();
    // Default settings: prose soft page breaks off, screenplay PDF page breaks on.
    assert!(!app.settings.canvas_guides.show_page_breaks);
    assert!(app.settings.canvas_guides.show_script_page_breaks);

    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let exported = app.tab_models[&tab_id].doc.read(|d| {
        folio_typo::export_screenplay_pdf(d, &folio_typo::ScreenplayPdfOptions::default())
    });
    let expected_body_pages = exported.page_count - usize::from(exported.has_title_page);
    assert!(expected_body_pages >= 2);
    assert_eq!(
        app.active_status_bar_page_count(app.inspect_ui_state().active_doc_word_count),
        expected_body_pages
    );

    let frame = app
        .render_pane_frame(pane_id, 1200.0, 4000.0)
        .expect("rendered tall frame");
    let page_nums: Vec<usize> = frame.page_breaks.iter().map(|(n, _)| *n).collect();
    let expected_nums: Vec<usize> = (2..=expected_body_pages).collect();
    assert_eq!(
        page_nums, expected_nums,
        "multi-page screenplay must automatically render exact PDF page breaks without manual toggle"
    );

    // Explicitly hiding screenplay PDF page breaks clears all canvas hairlines immediately.
    let _ = app.update(Message::SetShowScriptPageBreaks(false));
    let hidden_frame = app
        .render_pane_frame(pane_id, 1200.0, 4000.0)
        .expect("rendered hidden frame");
    assert!(
        hidden_frame.page_breaks.is_empty(),
        "SetShowScriptPageBreaks(false) must hide screenplay page-break guides"
    );
}

#[test]
fn hybrid_prose_and_screenplay_renders_pdf_guides_only_on_multi_page_contiguous_script_run() {
    let mut blocks = vec![
        BlockData::heading(1, "Screenwriting Craft"),
        BlockData::text("Opening prose paragraph before any screenplay excerpt."),
        // Short 1-page script run (blocks 2..=3): zero page breaks.
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY"),
        BlockData::script(ScriptElementKind::Action, "Short one-line excerpt."),
        BlockData::text("Middle prose commentary separating the two excerpts."),
    ];
    let run2_start = blocks.len();
    for i in 0..38 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Long screenplay excerpt beat {i} that spans cleanly across two PDF pages."),
        ));
    }
    let run2_end = blocks.len();
    blocks.push(BlockData::text("Closing prose conclusion."));

    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    app.flush_background_workers_sync();
    assert!(!app.settings.canvas_guides.show_page_breaks);

    let pane_id = app.workspace.focused_pane;
    let frame = app
        .render_pane_frame(pane_id, 1200.0, 5000.0)
        .expect("rendered hybrid frame");
    assert!(
        !frame.page_breaks.is_empty(),
        "multi-page contiguous screenplay run in hybrid doc must emit PDF page-break guides"
    );
    let run2_first = frame
        .block_rects
        .iter()
        .find(|r| r.block_idx == run2_start)
        .unwrap();
    let run2_last = frame
        .block_rects
        .iter()
        .find(|r| r.block_idx == run2_end - 1)
        .unwrap();
    for &(page_num, line_y) in &frame.page_breaks {
        assert!(page_num >= 2);
        assert!(
            line_y >= run2_first.y - 6.0 && line_y <= run2_last.y + run2_last.height + 6.0,
            "hybrid doc page break {page_num} at y={line_y} fell outside multi-page script run ({}..{})",
            run2_first.y,
            run2_last.y + run2_last.height
        );
    }
}

#[test]
fn regression_focus_filter_bar_and_insert_picker_fit_inside_narrow_split_panes() {
    use folio_core::EditorCommand;
    use folio_ui::app::{
        FOCUS_FILTER_BAR_ID, FOCUS_FILTER_CLEAR_ID, FOCUS_FILTER_NEXT_ID, FOCUS_FILTER_PREV_ID,
    };
    use folio_ui::block_picker::INSERT_PICKER_SEARCH_ID;

    let long_speaker = "PROFESSOR ALISTAIR VANDERBILT";
    let blocks = vec![
        BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. GRAND CENTRAL STATION CONCOURSE - NIGHT",
        ),
        BlockData::script(ScriptElementKind::Character, long_speaker),
        BlockData::script(ScriptElementKind::Dialogue, "First spoken line in the hall."),
        BlockData::script(ScriptElementKind::Action, "He steps toward the platform."),
        BlockData::script(ScriptElementKind::Character, long_speaker),
        BlockData::script(ScriptElementKind::Dialogue, "Second spoken line in the hall."),
    ];
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_app_with_blocks(&dir, blocks);
    app.flush_background_workers_sync();
    let initial_pane = app.workspace.focused_pane;
    // Split side-by-side so we have two narrow split panes.
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: initial_pane.0,
        command: EditorCommand::SplitPaneRight,
    }));
    let pane_id = app.workspace.focused_pane;
    let canvas_id = format!("workspace-pane-canvas-{}", pane_id.0);

    // Test both stacked narrow width (~270 px pane) and compact single-row width (~325 px pane).
    for win_w in [540.0_f32, 650.0_f32] {
        // First render updates tab.last_viewport_width via PaneViewportSized / FrameGeometryReady.
        {
            let _sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(win_w, 720.0),
                app.view(),
            );
        }
        app.drain_worker_events_sync();

        app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
        let _ = app.update(Message::FocusEntityAtCaret);
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(win_w, 720.0),
            app.view(),
        );
        let pane_bounds = sim
            .find(selector::id(canvas_id.clone()))
            .expect("focused split pane canvas")
            .bounds();
        assert!(
            pane_bounds.width >= 230.0 && pane_bounds.width <= 340.0,
            "expected narrow split pane width in 230..=340, got {}",
            pane_bounds.width
        );

        let bar = sim
            .find(selector::id(FOCUS_FILTER_BAR_ID))
            .expect("focus filter bar")
            .bounds();
        assert!(
            bar.x >= pane_bounds.x - 0.5
                && bar.x + bar.width <= pane_bounds.x + pane_bounds.width + 0.5,
            "focus filter bar ({bar:?}) must stay inside narrow split pane ({pane_bounds:?})"
        );
        for ctrl_id in [
            FOCUS_FILTER_PREV_ID,
            FOCUS_FILTER_NEXT_ID,
            FOCUS_FILTER_CLEAR_ID,
        ] {
            let b = sim
                .find(selector::id(ctrl_id))
                .expect("focus filter control")
                .bounds();
            assert!(
                b.width > 12.0
                    && b.height > 12.0
                    && b.x >= pane_bounds.x - 0.5
                    && b.x + b.width <= pane_bounds.x + pane_bounds.width + 0.5
                    && b.y >= pane_bounds.y - 0.5
                    && b.y + b.height <= pane_bounds.y + pane_bounds.height + 0.5,
                "control `{ctrl_id}` ({b:?}) clipped outside narrow split pane ({pane_bounds:?})"
            );
        }

        // Clicking Next and Clear inside the narrow split pane must deliver their messages.
        let _ = sim.click(selector::id(FOCUS_FILTER_NEXT_ID));
        let next_msgs: Vec<_> = sim.into_messages().collect();
        assert!(
            next_msgs
                .iter()
                .any(|m| matches!(m, Message::StepFocusFilter(1))),
            "clicking `{FOCUS_FILTER_NEXT_ID}` in narrow pane (win_w={win_w}) must emit StepFocusFilter(1)"
        );
        let mut sim2 = Simulator::with_size(
            iced::Settings::default(),
            Size::new(win_w, 720.0),
            app.view(),
        );
        let _ = sim2.click(selector::id(FOCUS_FILTER_CLEAR_ID));
        let clear_msgs: Vec<_> = sim2.into_messages().collect();
        assert!(
            clear_msgs
                .iter()
                .any(|m| matches!(m, Message::ClearFocusFilter)),
            "clicking `{FOCUS_FILTER_CLEAR_ID}` in narrow pane (win_w={win_w}) must emit ClearFocusFilter"
        );
        let _ = app.update(Message::ClearFocusFilter);
    }

    // InsertPicker in a 260 px window/pane must adapt its width so search input + card never clip.
    {
        let _sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(540.0, 720.0),
            app.view(),
        );
    }
    app.drain_worker_events_sync();
    let _ = app.update(Message::OpenInsertPicker(pane_id, 0, 180.0, 80.0));
    let mut sim_picker = Simulator::with_size(
        iced::Settings::default(),
        Size::new(260.0, 720.0),
        app.view(),
    );
    let search_bounds = sim_picker
        .find(selector::id(INSERT_PICKER_SEARCH_ID))
        .expect("insert picker search input")
        .bounds();
    assert!(
        search_bounds.x >= 0.0 && search_bounds.x + search_bounds.width <= 260.0,
        "InsertPicker search input ({search_bounds:?}) overflowed 260 px narrow viewport"
    );
}
