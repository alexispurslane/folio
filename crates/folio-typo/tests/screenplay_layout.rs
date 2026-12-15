use folio_core::{
    BlockData, DocIndexSubscriber, DocumentBuffer, DocumentIndexHub, ScriptElementKind,
    SharedDocument,
};
use folio_typo::{
    AlignmentMode, ArticleFont, FontLibrary, HeightConvergenceWorker, ParagraphLayoutEngine,
    SCREENPLAY_LINE_HEIGHT_MULT, SCREENPLAY_LINES_PER_PAGE, SharedBlockCache, TypographyConfig,
    detect_dual_dialogue_pair, dual_dialogue_block_tree_height, dual_dialogue_column_typography,
    dual_dialogue_pair_at, effective_block_typography, format_eighths_of_page, script_block_height,
    script_block_typography, script_display_text, screenplay_page_body_height_px,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_idle(worker: &HeightConvergenceWorker) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !worker.has_pending_work(),
        "height convergence worker did not settle"
    );
}

#[test]
fn script_block_typography_sets_courier_prime_and_exact_indent_ratios() {
    let frame = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        font_size_px: 16.0,
        line_height_mult: 1.65,
        measure_px: 600.0,
        alignment: AlignmentMode::Justified,
        enable_ligatures: true,
        enable_hyphenation: true,
        enable_hanging_punctuation: true,
        ..TypographyConfig::default()
    };
    let line_h = frame.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT;

    let cases = [
        (
            ScriptElementKind::SceneHeading,
            0.00_f32,
            0.00_f32,
            false,
            true,
            true,
            2.0 * line_h,
            0.0,
        ),
        (
            ScriptElementKind::Action,
            0.00,
            0.00,
            false,
            false,
            false,
            1.0 * line_h,
            0.0,
        ),
        (
            ScriptElementKind::Shot,
            0.00,
            0.00,
            false,
            true,
            false,
            1.0 * line_h,
            0.0,
        ),
        (
            ScriptElementKind::Character,
            0.367,
            0.00,
            false,
            true,
            false,
            1.0 * line_h,
            0.0,
        ),
        (
            ScriptElementKind::Parenthetical,
            0.267,
            0.317,
            false,
            false,
            false,
            0.0,
            0.0,
        ),
        (
            ScriptElementKind::Dialogue,
            0.167,
            0.250,
            false,
            false,
            false,
            0.0,
            0.0,
        ),
        (
            ScriptElementKind::Transition,
            0.00,
            0.00,
            true,
            true,
            false,
            1.0 * line_h,
            0.0,
        ),
    ];

    for (kind, left_f, right_f, right_align, upper, bold, top_s, bot_s) in cases {
        let (typo, metrics) = script_block_typography(&frame, kind);
        assert_eq!(typo.article_font, ArticleFont::CourierPrime);
        assert_eq!(typo.alignment, AlignmentMode::RaggedRight);
        assert!(!typo.enable_hyphenation);
        assert!(!typo.enable_ligatures);
        assert!(!typo.enable_hanging_punctuation);
        assert!((typo.line_height_mult - 1.2).abs() < 1e-5);
        assert!((typo.font_size_px - 16.0).abs() < 1e-5);

        let expected_measure = (frame.measure_px * (1.0 - left_f - right_f)).max(120.0);
        assert!(
            (typo.measure_px - expected_measure).abs() < 1e-3,
            "kind={kind:?} measure={} expected={expected_measure}",
            typo.measure_px
        );
        assert!((metrics.left_frac - left_f).abs() < 1e-5);
        assert!((metrics.right_frac - right_f).abs() < 1e-5);
        assert!((metrics.left_indent_px - frame.measure_px * left_f).abs() < 1e-3);
        assert!((metrics.right_indent_px - frame.measure_px * right_f).abs() < 1e-3);
        assert_eq!(metrics.right_align, right_align);
        assert_eq!(metrics.uppercase_display, upper);
        assert_eq!(metrics.bold_default, bold);
        assert!((metrics.top_spacing_px - top_s).abs() < 1e-3);
        assert!((metrics.bottom_spacing_px - bot_s).abs() < 1e-3);

        let eff = effective_block_typography(&BlockData::script(kind, "Sample"), &frame)
            .expect("script blocks must resolve effective typography");
        assert_eq!(eff, typo);
    }

    // Narrow measure must clamp effective shaping width to at least 120 px.
    let narrow = TypographyConfig {
        measure_px: 180.0,
        ..frame
    };
    let (paren_typo, _) = script_block_typography(&narrow, ScriptElementKind::Parenthetical);
    assert!(
        (paren_typo.measure_px - 120.0).abs() < 1e-3,
        "expected 120.0 clamp, got {}",
        paren_typo.measure_px
    );
}

#[test]
fn script_display_text_preserves_markdown_urls_and_citation_keys() {
    assert!(matches!(
        script_display_text(ScriptElementKind::Action, "Mara walks in."),
        Cow::Borrowed("Mara walks in.")
    ));
    assert!(matches!(
        script_display_text(ScriptElementKind::Dialogue, "Keep lowercase."),
        Cow::Borrowed("Keep lowercase.")
    ));
    assert!(matches!(
        script_display_text(ScriptElementKind::Parenthetical, "(quietly)"),
        Cow::Borrowed("(quietly)")
    ));
    assert!(matches!(
        script_display_text(ScriptElementKind::SceneHeading, "INT. ALREADY UPPER - DAY"),
        Cow::Borrowed("INT. ALREADY UPPER - DAY")
    ));

    assert_eq!(
        script_display_text(
            ScriptElementKind::SceneHeading,
            "int. **coffee shop** - *night* _rain_ ~~old~~"
        ),
        "INT. **COFFEE SHOP** - *NIGHT* _RAIN_ ~~OLD~~"
    );
    assert_eq!(
        script_display_text(
            ScriptElementKind::SceneHeading,
            "int. [archive room](https://Example.com/CasePath) [@smith2020, p. 14]"
        ),
        "INT. [ARCHIVE ROOM](https://Example.com/CasePath) [@smith2020, p. 14]"
    );
    assert_eq!(
        script_display_text(ScriptElementKind::Character, "mara (v.o.) [@noteKey]"),
        "MARA (V.O.) [@noteKey]"
    );
    assert_eq!(
        script_display_text(ScriptElementKind::Transition, "cut to: https://Example.org/Clip"),
        "CUT TO: https://Example.org/Clip"
    );
    assert_eq!(
        script_display_text(ScriptElementKind::Shot, "close on <u>the envelope</u>"),
        "CLOSE ON <u>THE ENVELOPE</u>"
    );
    // Trailing plain text after last inline span + adjacent inline spans with zero gap.
    assert_eq!(
        script_display_text(
            ScriptElementKind::SceneHeading,
            "int. **cafe**[@k] - day"
        ),
        "INT. **CAFE**[@k] - DAY"
    );
}

#[test]
fn dual_dialogue_detection_pairs_valid_turns_and_rejects_unpaired_dual() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ROOM - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(urgent)"),
        BlockData::script(ScriptElementKind::Dialogue, "Don't open it."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Too late."),
        BlockData::script(ScriptElementKind::Action, "The lid pops open."),
        // Unpaired dual character immediately after Action.
        BlockData::script_dual_character("GHOST"),
        BlockData::script(ScriptElementKind::Dialogue, "Unpaired line."),
        // Three-way chain: first two pair, third must fall back to single column.
        BlockData::script(ScriptElementKind::Character, "ALICE"),
        BlockData::script(ScriptElementKind::Dialogue, "Left."),
        BlockData::script_dual_character("BOB"),
        BlockData::script(ScriptElementKind::Dialogue, "Right."),
        BlockData::script_dual_character("CAROL"),
        BlockData::script(ScriptElementKind::Dialogue, "Third falls back."),
    ]);
    let snap = doc.snapshot();
    let blocks: Vec<Arc<folio_core::Block>> = (0..snap.block_count())
        .map(|i| Arc::new(snap.block(i).clone()))
        .collect();

    assert_eq!(detect_dual_dialogue_pair(&blocks, 0), None);
    assert_eq!(dual_dialogue_pair_at(&snap, 0), None);

    for idx in 1..6 {
        let pair_slice = detect_dual_dialogue_pair(&blocks, idx).expect("expected pair");
        let pair_snap = dual_dialogue_pair_at(&snap, idx).expect("expected snapshot pair");
        assert_eq!(pair_slice, pair_snap);
        assert_eq!(pair_snap.left_range, 1..4);
        assert_eq!(pair_snap.right_range, 4..6);
    }

    assert_eq!(dual_dialogue_pair_at(&snap, 6), None);
    assert_eq!(dual_dialogue_pair_at(&snap, 7), None);
    assert_eq!(dual_dialogue_pair_at(&snap, 8), None);

    for idx in 9..13 {
        let pair = dual_dialogue_pair_at(&snap, idx).expect("expected ALICE/BOB pair");
        assert_eq!(pair.left_range, 9..11);
        assert_eq!(pair.right_range, 11..13);
    }
    assert_eq!(dual_dialogue_pair_at(&snap, 13), None);
    assert_eq!(dual_dialogue_pair_at(&snap, 14), None);

    // Unpaired dual character at index 0.
    let doc_start = DocumentBuffer::from_blocks(vec![
        BlockData::script_dual_character("ORPHAN"),
        BlockData::script(ScriptElementKind::Dialogue, "Start of doc."),
    ]);
    let snap_start = doc_start.snapshot();
    assert_eq!(dual_dialogue_pair_at(&snap_start, 0), None);
    assert_eq!(dual_dialogue_pair_at(&snap_start, 1), None);
}

#[test]
fn dual_dialogue_run_bounds_orphan_start_and_solo_eof() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ROOM - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Left."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Right."),
        BlockData::script(ScriptElementKind::Action, "After."),
    ]);
    let pair = dual_dialogue_pair_at(&doc.snapshot(), 1).expect("expected pair");
    assert_eq!(pair.full_range(), 1..5);
    for idx in 1..5 {
        assert!(pair.contains(idx));
        assert_eq!(pair.is_left(idx), idx < 3);
        assert_eq!(pair.is_right(idx), idx >= 3);
    }
    assert!(!pair.contains(0));
    assert!(!pair.contains(5));
    assert!(!pair.is_right(0));
    assert!(!pair.is_right(5));

    let orphan_start = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Orphan line.",
    )]);
    assert_eq!(dual_dialogue_pair_at(&orphan_start.snapshot(), 0), None);

    let solo_end = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "SOLO"),
        BlockData::script(ScriptElementKind::Dialogue, "Last line."),
    ]);
    assert_eq!(dual_dialogue_pair_at(&solo_end.snapshot(), 0), None);
}

#[test]
fn dual_dialogue_column_typography_computes_clamped_gap_and_scaled_insets() {
    let frame = TypographyConfig {
        measure_px: 600.0,
        font_size_px: 15.0,
        ..TypographyConfig::default()
    };
    let expected_gap = (600.0_f32 * 0.04).clamp(14.0, 28.0); // 24.0
    let expected_col = ((600.0 - expected_gap) * 0.5).max(120.0); // 288.0

    let (char_typo, char_m) =
        dual_dialogue_column_typography(&frame, ScriptElementKind::Character);
    let expected_line_h = frame.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT;
    assert_eq!(char_typo.article_font, ArticleFont::CourierPrime);
    assert!((char_m.column_gap_px - expected_gap).abs() < 1e-3);
    assert!((char_m.column_width_px - expected_col).abs() < 1e-3);
    assert!((char_m.right_column_offset_px - (expected_col + expected_gap)).abs() < 1e-3);
    assert!((char_m.inner_left_px - expected_col * 0.22).abs() < 1e-3);
    assert!((char_typo.measure_px - expected_col * 0.78).abs() < 1e-3);
    assert!((char_m.top_spacing_px - expected_line_h).abs() < 1e-3);
    assert!((char_m.bottom_spacing_px - 0.0).abs() < 1e-3);
    assert!(char_m.uppercase_display);

    let (_, scene_m) = dual_dialogue_column_typography(&frame, ScriptElementKind::SceneHeading);
    assert!((scene_m.top_spacing_px - 2.0 * expected_line_h).abs() < 1e-3);
    assert!((scene_m.bottom_spacing_px - 0.0).abs() < 1e-3);

    let (paren_typo, paren_m) =
        dual_dialogue_column_typography(&frame, ScriptElementKind::Parenthetical);
    assert!((paren_m.inner_left_px - expected_col * 0.12).abs() < 1e-3);
    assert!((paren_typo.measure_px - expected_col * 0.76).abs() < 1e-3);
    assert!(!paren_m.uppercase_display);

    let (dial_typo, dial_m) =
        dual_dialogue_column_typography(&frame, ScriptElementKind::Dialogue);
    assert!((dial_m.inner_left_px - 0.0).abs() < 1e-3);
    assert!((dial_typo.measure_px - expected_col).abs() < 1e-3);

    // Gap clamps to 14.0 on narrow panes and 28.0 on wide panes.
    let (_, narrow_m) = dual_dialogue_column_typography(
        &TypographyConfig {
            measure_px: 300.0,
            ..frame.clone()
        },
        ScriptElementKind::Dialogue,
    );
    assert!((narrow_m.column_gap_px - 14.0).abs() < 1e-3);

    let (_, wide_m) = dual_dialogue_column_typography(
        &TypographyConfig {
            measure_px: 900.0,
            ..frame
        },
        ScriptElementKind::Dialogue,
    );
    assert!((wide_m.column_gap_px - 28.0).abs() < 1e-3);
}

#[test]
fn screenplay_page_body_height_and_eighths_formatting() {
    assert!((SCREENPLAY_LINES_PER_PAGE - 55.0).abs() < 1e-5);
    let cfg = TypographyConfig {
        font_size_px: 16.0,
        ..TypographyConfig::default()
    };
    let page_h = screenplay_page_body_height_px(&cfg);
    assert!((page_h - 16.0 * 1.2 * 55.0).abs() < 1e-3);

    assert_eq!(format_eighths_of_page(0.0, 1000.0), "0/8 pg");
    assert_eq!(format_eighths_of_page(-10.0, 1000.0), "0/8 pg");
    assert_eq!(format_eighths_of_page(100.0, 0.0), "0/8 pg");
    assert_eq!(format_eighths_of_page(f64::NAN, 1000.0), "0/8 pg");
    assert_eq!(format_eighths_of_page(100.0, f64::NAN), "0/8 pg");
    assert_eq!(format_eighths_of_page(100.0, f64::INFINITY), "0/8 pg");
    assert_eq!(format_eighths_of_page(5.0, 1000.0), "1/8 pg");
    assert_eq!(format_eighths_of_page(375.0, 1000.0), "3/8 pg");
    assert_eq!(format_eighths_of_page(1000.0, 1000.0), "1 pg");
    assert_eq!(format_eighths_of_page(1250.0, 1000.0), "1 2/8 pg");
    assert_eq!(format_eighths_of_page(2000.0, 1000.0), "2 pg");

    // Direct independent oracle for script_block_height across element kinds and paragraph gap subtraction.
    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let (sh_typo, _) = script_block_typography(&cfg, ScriptElementKind::SceneHeading);
    let proj = folio_core::project_block_data(
        &BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY\nEXTRA"),
        None,
        |_| None,
    );
    let mut laid = engine.layout_projection(&proj, &sh_typo);
    laid.total_height = 50.0;
    laid.paragraph_gap_px = 10.0;
    let line_h = 16.0_f32 * 1.2; // 19.2
    // SceneHeading: top=2*line_h + content=(50-10)=40 + bottom=0 = 40 + 38.4 = 78.4
    // (following Action supplies its 1-line top spacing, yielding 1 blank line matching PDF)
    assert!(
        (script_block_height(ScriptElementKind::SceneHeading, &laid, 16.0) - (40.0 + 2.0 * line_h))
            .abs()
            < 1e-3
    );
    // Action: top=1*line_h + content=40 + bottom=0 = 59.2
    assert!(
        (script_block_height(ScriptElementKind::Action, &laid, 16.0) - (40.0 + line_h)).abs()
            < 1e-3
    );
    // Dialogue: top=0 + content=40 + bottom=0 = 40.0
    assert!((script_block_height(ScriptElementKind::Dialogue, &laid, 16.0) - 40.0).abs() < 1e-3);
    // Empty/tiny laid content clamps content height to line_h.
    laid.total_height = 5.0;
    laid.paragraph_gap_px = 0.0;
    assert!(
        (script_block_height(ScriptElementKind::Dialogue, &laid, 16.0) - line_h).abs() < 1e-3
    );
}

fn measure_dual_col(
    engine: &mut ParagraphLayoutEngine,
    snap: &folio_core::DocumentSnapshot,
    frame_typo: &TypographyConfig,
    idx: usize,
) -> f32 {
    let blk = snap.block(idx);
    let kind = blk.data.script_kind().unwrap();
    let (typo, _) = dual_dialogue_column_typography(frame_typo, kind);
    let proj = folio_core::project_block_data(&blk.data, None, |_| None);
    let laid = engine.layout_projection(&proj, &typo);
    script_block_height(kind, &laid, typo.font_size_px)
}

#[test]
fn height_convergence_worker_measures_screenplay_and_dual_dialogue_parity() {
    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, ()>> = Arc::new(SharedBlockCache::new());
    let fonts = FontLibrary::load_default();
    let frame_typo = TypographyConfig {
        measure_px: 640.0,
        font_size_px: 16.0,
        ..TypographyConfig::default()
    };
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        fonts.clone(),
        hub.writeback_sender(),
        frame_typo.clone(),
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. OBSERVATORY - NIGHT"),
        BlockData::script(
            ScriptElementKind::Action,
            "Rain batters the dome while telescopes slew silently into position.",
        ),
        // Dual pair 1: right side is much taller than left side.
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Stop."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "I cannot stop this sequence now because the shutter motor has already passed the mechanical lockout point and will shear the gears if we cut power.",
        ),
        // Dual pair 2: left side is taller than right side.
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "Listen carefully to every word I say right now because we have ten seconds before the relay trips and locks the hatch.",
        ),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Understood."),
        // Unpaired dual character after Action falls back to single column.
        BlockData::script(ScriptElementKind::Action, "Silence."),
        BlockData::script_dual_character("SPEAKER"),
    ]);

    let shared = SharedDocument::new(1, doc, Arc::clone(&hub));
    hub.activate_document(1, shared.snapshot(), 0..12);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }

    let snap = shared.snapshot();
    assert_eq!(snap.summary().unmeasured_count, 0);

    let mut engine = ParagraphLayoutEngine::new(fonts);
    for idx in [0, 1, 10, 11] {
        let blk = snap.block(idx);
        let kind = blk.data.script_kind().unwrap();
        let (typo, _) = script_block_typography(&frame_typo, kind);
        let proj = folio_core::project_block_data(&blk.data, None, |_| None);
        let laid = engine.layout_projection(&proj, &typo);
        let expected = script_block_height(kind, &laid, typo.font_size_px);
        let actual = snap.block(idx).height();
        assert!(
            (actual - expected).abs() < 0.05,
            "block {idx}: actual={actual} expected={expected}"
        );
    }

    let pair1 = dual_dialogue_pair_at(&snap, 2).unwrap();
    let left1 = [
        measure_dual_col(&mut engine, &snap, &frame_typo, 2),
        measure_dual_col(&mut engine, &snap, &frame_typo, 3),
    ];
    let right1 = [
        measure_dual_col(&mut engine, &snap, &frame_typo, 4),
        measure_dual_col(&mut engine, &snap, &frame_typo, 5),
    ];
    let expected_span1 = left1.iter().sum::<f32>().max(right1.iter().sum::<f32>());
    let actual_span1 = (snap.block_y_offset(6) - snap.block_y_offset(2)) as f32;
    assert!((actual_span1 - expected_span1).abs() < 0.1);
    assert!((snap.block(4).height() - 0.0).abs() < 1e-4);
    assert!(
        (snap.block(5).height() - dual_dialogue_block_tree_height(&pair1, 5, &left1, &right1))
            .abs()
            < 0.05
    );

    let left2 = [
        measure_dual_col(&mut engine, &snap, &frame_typo, 6),
        measure_dual_col(&mut engine, &snap, &frame_typo, 7),
    ];
    let right2 = [
        measure_dual_col(&mut engine, &snap, &frame_typo, 8),
        measure_dual_col(&mut engine, &snap, &frame_typo, 9),
    ];
    let expected_span2 = left2.iter().sum::<f32>().max(right2.iter().sum::<f32>());
    let actual_span2 = (snap.block_y_offset(10) - snap.block_y_offset(6)) as f32;
    assert!((actual_span2 - expected_span2).abs() < 0.1);
    assert!((snap.block(8).height() - 0.0).abs() < 1e-4);
    assert!((snap.block(9).height() - 0.0).abs() < 1e-4);

    // Editing the left turn of pair 1 reconciles the right tail's overflow height incrementally.
    shared.edit(folio_core::EditOrigin::User, |d| {
        d.insert_text(
            folio_core::DocPos::new(3, 0),
            "Wait a second! Look at the telemetry readout across all four optical benches before touching the main power switch because the mirror actuator is still calibrated to zenith! ",
        );
    });
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    let snap_after = shared.snapshot();
    assert_eq!(snap_after.summary().unmeasured_count, 0);
    let left1_after = [
        measure_dual_col(&mut engine, &snap_after, &frame_typo, 2),
        measure_dual_col(&mut engine, &snap_after, &frame_typo, 3),
    ];
    let expected_span1_after = left1_after
        .iter()
        .sum::<f32>()
        .max(right1.iter().sum::<f32>());
    let actual_span1_after =
        (snap_after.block_y_offset(6) - snap_after.block_y_offset(2)) as f32;
    assert!((actual_span1_after - expected_span1_after).abs() < 0.1);
}

#[test]
fn dual_dialogue_enter_continuation_preserves_height_attribution_parity() {
    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, ()>> = Arc::new(SharedBlockCache::new());
    let fonts = FontLibrary::load_default();
    let frame_typo = TypographyConfig {
        measure_px: 640.0,
        font_size_px: 16.0,
        ..TypographyConfig::default()
    };
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        fonts.clone(),
        hub.writeback_sender(),
        frame_typo.clone(),
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "First left line."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "First right line."),
        BlockData::script(ScriptElementKind::Action, "After the pair."),
    ]);
    let shared = SharedDocument::new(1, doc, Arc::clone(&hub));
    hub.activate_document(1, shared.snapshot(), 0..5);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }

    // Grow left column by pressing Enter at end of left Dialogue and typing a second paragraph.
    shared.edit(folio_core::EditOrigin::User, |d| {
        let out = d.smart_enter(folio_core::DocPos::new(1, "First left line.".len()), None);
        d.insert_text(
            out.new_cursor,
            "Second left paragraph that wraps onto multiple lines inside the left column of the dual dialogue pair.",
        );
    });
    // Grow right column by pressing Enter at end of right Dialogue and typing a second paragraph.
    shared.edit(folio_core::EditOrigin::User, |d| {
        let out = d.smart_enter(folio_core::DocPos::new(4, "First right line.".len()), None);
        d.insert_text(out.new_cursor, "Second right line.");
    });
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }

    let snap = shared.snapshot();
    assert_eq!(snap.summary().unmeasured_count, 0);
    let pair = dual_dialogue_pair_at(&snap, 0).expect("pair must stay intact");
    assert_eq!(pair.left_range, 0..3);
    assert_eq!(pair.right_range, 3..6);

    let mut engine = ParagraphLayoutEngine::new(fonts);
    let left_h: Vec<f32> = pair
        .left_range
        .clone()
        .map(|i| measure_dual_col(&mut engine, &snap, &frame_typo, i))
        .collect();
    let right_h: Vec<f32> = pair
        .right_range
        .clone()
        .map(|i| measure_dual_col(&mut engine, &snap, &frame_typo, i))
        .collect();
    let expected_span = left_h.iter().sum::<f32>().max(right_h.iter().sum::<f32>());
    let actual_span = (snap.block_y_offset(6) - snap.block_y_offset(0)) as f32;
    assert!(
        (actual_span - expected_span).abs() < 0.1,
        "actual_span={actual_span} expected_span={expected_span}"
    );
    for i in pair.full_range() {
        let expected_h = dual_dialogue_block_tree_height(&pair, i, &left_h, &right_h);
        assert!(
            (snap.block(i).height() - expected_h).abs() < 0.05,
            "block {i}: tree_h={} expected={expected_h}",
            snap.block(i).height()
        );
    }
}

#[test]
fn typo18_scene_heading_to_action_vertical_gap_matches_one_blank_line_like_pdf() {
    let frame = TypographyConfig {
        font_size_px: 16.0,
        measure_px: 600.0,
        ..TypographyConfig::default()
    };
    let line_h = frame.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT;
    let (_, sh_metrics) = script_block_typography(&frame, ScriptElementKind::SceneHeading);
    let (_, act_metrics) = script_block_typography(&frame, ScriptElementKind::Action);
    let gap_between = sh_metrics.bottom_spacing_px + act_metrics.top_spacing_px;
    assert!(
        (gap_between - line_h).abs() < 1e-3,
        "SceneHeading -> Action gap must equal 1 blank line ({line_h}px) matching PDF, got {gap_between}px"
    );
}
