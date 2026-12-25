//! Level 1 BDD scenarios and Level 2 stateless property-based specifications for Folio's
//! zero-idle-CPU motion clock (`MotionClock`) and canvas optical motion (`CanvasMotionParams`).

use folio_core::{DocumentBuffer, EditorSession};
use folio_typo::{FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, Rect, TypographyConfig};
use folio_ui::motion::{
    ACTION_CHANGE_FLASH_MS, BlockDragPartingSync, CARET_GLIDE_MACRO_MS, CARET_GLIDE_MS,
    CARET_SNAP_DIST_PX, CursorOpticalSnapshot, FOCUS_LAMP_MS, FOCUS_VEIL_DIM_ALPHA,
    FOCUS_VEIL_DIM_MS, FOCUS_VEIL_WAKE_MS, LANDING_PULSE_MS, MOTION_DELTA_FLASH_MS, MotionClock,
    MotionClockInit, SELECTION_DELTA_FLASH_MS, SIDEBAR_CLOSE_MS, SIDEBAR_OPEN_MS, Tween,
    canonicalize_drag_drop_target, classify_optical_transition, ease_out_expo,
};
use folio_ui::{
    BlockPartingMotion, CanvasMotionParams, CanvasRangeFlash, DocumentFrameParams,
    DragGhostFrameParams, EasingBlockGap, FlashKind, FlashScope, FocusDimmingMode, FocusFilter,
    FrameRenderResources, PaneSurface, PaperTheme, SpellFrameParams, UiBlockCache,
    build_document_frame, flash_yellow_color, resolve_flash_bg,
};
use proptest::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn live_clock(outline_open: bool, right_open: bool) -> MotionClock {
    MotionClock::new(MotionClockInit {
        panels: folio_ui::PanelSettings {
            outline_open,
            right_panel_open: right_open,
        },
        workbench_framed: outline_open || right_open,
        left_tab_idx: 0,
        right_tab_idx: 0,
        reduce_motion: false,
        instant_mode: false,
    })
}

#[test]
fn sidebar_and_sheet_tweens_converge_monotonically_and_reach_zero_idle_activity() {
    // Given a MotionClock starting settled in pure Focus mode (both sidebars closed)
    let mut clock = live_clock(false, false);
    assert!(!clock.has_active());
    assert_eq!(clock.left_sidebar.value(), 0.0);
    assert_eq!(clock.workbench_sheet.value(), 0.0);

    // When entering Workbench mode by opening the left sidebar and sheet frame
    clock.set_left_sidebar(true);
    clock.set_workbench_sheet(true);
    assert!(clock.has_active());

    // Then stepping in 16 ms frames increases values monotonically until exact 1.0 and 0% idle
    let mut prev_left = clock.left_sidebar.value();
    let mut prev_sheet = clock.workbench_sheet.value();
    let mut saw_intermediate = false;
    let mut total_ms = 0.0;
    while total_ms < SIDEBAR_OPEN_MS + 32.0 {
        let _ = clock.advance_dt_ms(16.0);
        total_ms += 16.0;
        let cur_left = clock.left_sidebar.value();
        let cur_sheet = clock.workbench_sheet.value();
        assert!(cur_left >= prev_left, "left_sidebar regressed: {cur_left} < {prev_left}");
        assert!(cur_sheet >= prev_sheet, "workbench_sheet regressed: {cur_sheet} < {prev_sheet}");
        if cur_left > 0.05 && cur_left < 0.95 {
            saw_intermediate = true;
        }
        prev_left = cur_left;
        prev_sheet = cur_sheet;
        clock.check_invariants();
    }

    assert!(saw_intermediate, "opening sidebar must pass through intermediate frames");
    assert_eq!(clock.left_sidebar.value(), 1.0);
    assert_eq!(clock.workbench_sheet.value(), 1.0);
    assert!(
        !clock.has_active(),
        "settled clock must report has_active() == false for 0% idle CPU"
    );
}

#[test]
fn mid_flight_retargeting_preserves_continuity_without_snapping_back() {
    // Given a sidebar mid-way through opening
    let mut clock = live_clock(false, false);
    clock.set_left_sidebar(true);
    let _ = clock.advance_dt_ms(48.0);
    let mid_value = clock.left_sidebar.value();
    assert!(
        mid_value > 0.1 && mid_value < 0.95,
        "expected mid-flight value, got {mid_value}"
    );

    // When the user reverses and closes the sidebar mid-flight
    clock.set_left_sidebar(false);
    assert!(
        (clock.left_sidebar.value() - mid_value).abs() < 1e-5,
        "retargeting mid-flight must start from current value {mid_value}, not jump to {}",
        clock.left_sidebar.value()
    );

    // Then stepping smoothly closes to 0.0 within SIDEBAR_CLOSE_MS and stops ticking
    let mut total_ms = 0.0;
    let mut prev = clock.left_sidebar.value();
    while total_ms < SIDEBAR_CLOSE_MS + 32.0 {
        let _ = clock.advance_dt_ms(16.0);
        total_ms += 16.0;
        let cur = clock.left_sidebar.value();
        assert!(cur <= prev, "closing sidebar regressed upwards: {cur} > {prev}");
        prev = cur;
    }
    assert_eq!(clock.left_sidebar.value(), 0.0);
    assert!(!clock.has_active());
}

#[test]
fn reduce_motion_and_instant_mode_snap_immediately_with_zero_active_frames() {
    // Given a clock with reduce_motion enabled
    let mut clock = live_clock(false, false);
    clock.set_reduce_motion(true);

    // When triggering spatial transitions (sidebar, sheet, tab rule, scroll glide, caret glide)
    clock.set_left_sidebar(true);
    clock.set_right_sidebar(true);
    clock.set_workbench_sheet(true);
    clock.set_left_tab_index(2);
    clock.set_right_tab_index(1);
    let scroll_y = clock.start_scroll_glide(1, 0.0, 480.0);
    clock.begin_caret_glide(
        1,
        Rect {
            x: 100.0,
            y: 40.0,
            width: 2.0,
            height: 24.0,
        },
    );

    // Then all spatial values snap immediately and require zero animation frames
    assert_eq!(clock.left_sidebar.value(), 1.0);
    assert_eq!(clock.right_sidebar.value(), 1.0);
    assert_eq!(clock.workbench_sheet.value(), 1.0);
    assert_eq!(clock.left_tab_rule.value(), 2.0);
    assert_eq!(clock.right_tab_rule.value(), 1.0);
    assert_eq!(scroll_y, 480.0);
    assert!(clock.active_caret_glide().is_none());
    assert!(!clock.has_active());
}

#[test]
fn caret_glide_interpolates_nearby_moves_and_snaps_across_large_jumps() {
    // Given a live clock and a starting caret position
    let mut clock = live_clock(false, false);
    let from = Rect {
        x: 120.0,
        y: 80.0,
        width: 2.0,
        height: 24.0,
    };
    clock.begin_caret_glide(1, from);
    assert!(clock.has_active());

    // When advancing halfway through the 65 ms chase
    let _ = clock.advance_dt_ms(CARET_GLIDE_MS * 0.35);
    let glide = clock.active_caret_glide().expect("caret glide active mid-flight");

    // Then a nearby target (14 px away) interpolates strictly between `from` and `near_target`
    let near_target = Rect {
        x: 134.0,
        y: 80.0,
        width: 2.0,
        height: 24.0,
    };
    let drawn_near = glide.resolve_draw_rect(near_target);
    assert!(
        drawn_near.x > from.x && drawn_near.x < near_target.x,
        "expected interpolated x between {} and {}, got {}",
        from.x,
        near_target.x,
        drawn_near.x
    );

    // And a far jump (> CARET_SNAP_DIST_PX) snaps immediately to `far_target`
    let far_target = Rect {
        x: 120.0,
        y: 80.0 + CARET_SNAP_DIST_PX + 40.0,
        width: 2.0,
        height: 24.0,
    };
    let drawn_far = glide.resolve_draw_rect(far_target);
    assert_eq!(drawn_far, far_target);

    // Stepping past CARET_GLIDE_MS finishes cleanly with zero idle activity
    let _ = clock.advance_dt_ms(CARET_GLIDE_MS);
    assert!(clock.active_caret_glide().is_none());
    assert!(!clock.has_active());
}

#[test]
fn scroll_glide_smoothly_approaches_target_and_cancels_on_manual_interrupt() {
    // Given a live clock initiating a jump scroll from 0 to 1200 px
    let mut clock = live_clock(true, false);
    let initial_y = clock.start_scroll_glide(7, 0.0, 1200.0);
    assert_eq!(initial_y, 0.0);
    assert!(clock.has_active());

    // When stepping partway through SCROLL_GLIDE_MS
    let (tab_id, mid_y) = clock.advance_dt_ms(40.0).expect("scroll update");
    assert_eq!(tab_id, 7);
    assert!(mid_y > 50.0 && mid_y < 1150.0, "expected intermediate scroll, got {mid_y}");

    // When the user manually scrolls or types, canceling the glide stops it immediately
    clock.cancel_scroll_glide(Some(7));
    assert!(clock.active_scroll_glide().is_none());
    assert!(!clock.has_active());

    // Starting a fresh glide and letting it run to completion reaches exact target_y
    let _ = clock.start_scroll_glide(7, 100.0, 900.0);
    let mut last_y = 100.0;
    for _ in 0..16 {
        if let Some((_, y)) = clock.advance_dt_ms(20.0) {
            assert!(y >= last_y);
            last_y = y;
        }
    }
    assert!((last_y - 900.0).abs() < 1e-4, "expected exact target 900.0, got {last_y}");
    assert!(!clock.has_active());
}

#[test]
fn focus_veil_arms_dims_after_timeout_and_wakes_immediately_on_activity() {
    // Given a live clock in pure Focus mode
    let mut clock = live_clock(false, false);
    assert_eq!(clock.focus_veil.value(), 1.0);
    assert!(clock.focus_veil_armed_epoch().is_none());

    // When the user types in Focus mode, the one-shot veil deadline arms with zero frame ticks
    clock.arm_focus_veil();
    let epoch1 = clock.focus_veil_armed_epoch().expect("veil armed");
    assert!(!clock.has_active(), "arming Focus Veil must not subscribe frame ticks");

    // Re-arming on another keystroke bumps the epoch so the previous deadline cancels cleanly
    clock.arm_focus_veil();
    let epoch2 = clock.focus_veil_armed_epoch().expect("veil re-armed");
    assert!(epoch2 > epoch1);

    // When the one-shot idle deadline fires while eligible, the veil dims to FOCUS_VEIL_DIM_ALPHA
    clock.on_focus_veil_timeout(true);
    assert!(clock.focus_veil_armed_epoch().is_none());
    assert!(clock.has_active());
    assert!(clock.focus_veil_needs_pointer_wake());
    let mut elapsed = 0.0;
    while elapsed < FOCUS_VEIL_DIM_MS + 32.0 {
        let _ = clock.advance_dt_ms(20.0);
        elapsed += 20.0;
    }
    assert!((clock.focus_veil.value() - FOCUS_VEIL_DIM_ALPHA).abs() < 1e-4);
    assert!(!clock.has_active());

    // When pointer motion or a shortcut wakes chrome, the veil smoothly returns to 1.0
    clock.disarm_and_wake_focus_veil();
    assert!(clock.has_active());
    let mut wake_ms = 0.0;
    while wake_ms < FOCUS_VEIL_WAKE_MS + 32.0 {
        let _ = clock.advance_dt_ms(20.0);
        wake_ms += 20.0;
    }
    assert_eq!(clock.focus_veil.value(), 1.0);
    assert!(!clock.focus_veil_needs_pointer_wake());
    assert!(!clock.has_active());
}

#[test]
fn landing_pulse_and_focus_lamp_fade_complete_within_duration() {
    let mut clock = live_clock(false, false);
    clock.trigger_landing_pulse(1, 3);
    clock.trigger_focus_lamp(1, 0, 3);
    assert!(clock.has_active());

    let _ = clock.advance_dt_ms(40.0);
    let pulse = clock.active_landing_pulse().expect("pulse active");
    assert!(pulse.alpha() > 0.1, "landing pulse must be visible after 40 ms");
    let lamp = clock.active_focus_lamp().expect("lamp active");
    assert!(lamp.progress() > 0.0 && lamp.progress() < 1.0);

    let mut ms = 40.0;
    while ms < FOCUS_LAMP_MS + 32.0 {
        let _ = clock.advance_dt_ms(20.0);
        ms += 20.0;
    }
    assert!(clock.active_focus_lamp().is_none(), "focus lamp must finish by 160 ms");

    while ms < LANDING_PULSE_MS + 40.0 {
        let _ = clock.advance_dt_ms(24.0);
        ms += 24.0;
    }
    assert!(clock.active_landing_pulse().is_none(), "landing pulse must finish by 480 ms");
    assert!(!clock.has_active());
}

#[test]
fn f14_cancel_document_transient_motion_clears_all_transient_animations_and_last_frame() {
    let mut clock = live_clock(false, false);
    clock.trigger_landing_pulse(1, 4);
    clock.trigger_focus_lamp(1, 0, 4);
    clock.begin_caret_glide(
        1,
        Rect {
            x: 80.0,
            y: 40.0,
            width: 2.0,
            height: 22.0,
        },
    );
    let _ = clock.start_scroll_glide(1, 0.0, 640.0);
    // Advance once via wall clock so `last_frame` is populated.
    let _ = clock.advance(std::time::Instant::now());
    assert!(clock.has_active());

    clock.cancel_document_transient_motion();
    assert!(clock.active_landing_pulse().is_none());
    assert!(clock.active_focus_lamp().is_none());
    assert!(clock.active_caret_glide().is_none());
    assert!(clock.active_scroll_glide().is_none());
    assert!(!clock.has_active());
    clock.check_invariants();
}

#[test]
fn f14_focus_veil_skips_rearm_while_veiled_and_stops_pointer_wake_immediately_on_wake() {
    let mut clock = live_clock(false, false);
    clock.arm_focus_veil();
    assert!(clock.focus_veil_armed_epoch().is_some());

    // Firing timeout dims the focus veil toward FOCUS_VEIL_DIM_ALPHA.
    clock.on_focus_veil_timeout(true);
    assert!(clock.focus_veil_armed_epoch().is_none());
    assert!(clock.focus_veil_needs_pointer_wake());

    // Continuing to type while already dimming/veiled must NOT respawn a new deadline epoch.
    clock.arm_focus_veil();
    assert!(
        clock.focus_veil_armed_epoch().is_none(),
        "F14: typing while already dimming/veiled must not arm a fresh 1,100 ms timer"
    );

    // Let dim animation settle, then verify arm_focus_veil still does not respawn.
    let mut elapsed = 0.0;
    while elapsed < FOCUS_VEIL_DIM_MS + 32.0 {
        let _ = clock.advance_dt_ms(20.0);
        elapsed += 20.0;
    }
    clock.arm_focus_veil();
    assert!(
        clock.focus_veil_armed_epoch().is_none(),
        "F14: typing while fully veiled must not respawn a timer"
    );

    // Waking the veil sets target -> 1.0; pointer wake subscription must stop IMMEDIATELY
    // even while the 140 ms wake animation is still in progress.
    clock.disarm_and_wake_focus_veil();
    assert!(clock.has_active());
    assert!(
        !clock.focus_veil_needs_pointer_wake(),
        "F14: focus_veil_needs_pointer_wake must turn false immediately once waking toward 1.0"
    );
}

#[test]
fn canvas_motion_params_emits_landing_tick_and_interpolated_caret_without_shifting_layout_caret() {
    let mut doc = DocumentBuffer::from_markdown("# Heading\n\nSecond paragraph for motion test.\n");
    let session = EditorSession::new();
    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(512, 512);
    let block_cache = UiBlockCache::new();
    let palette = PaperTheme::PaperLight.palette();

    let base_params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 600.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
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
        motion: CanvasMotionParams::default(),
        transclusion: Default::default(),
    };
    let baseline = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &base_params,
        |_| None,
    );
    let true_caret = baseline.caret_viewport_rect;

    // Now render with an active caret glide from 20 px left AND a landing pulse on block 1
    let mut motion_params = base_params;
    let from_caret = Rect {
        x: true_caret.x - 20.0,
        y: true_caret.y,
        width: true_caret.width,
        height: true_caret.height,
    };
    motion_params.motion = CanvasMotionParams {
        caret_glide: Some((from_caret, 0.5)),
        landing_pulse: Some((1, 0.85)),
        ..CanvasMotionParams::default()
    };

    let animated = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &motion_params,
        |_| None,
    );

    // 1. Returned layout caret_viewport_rect remains the exact true layout position
    assert!((animated.caret_viewport_rect.x - true_caret.x).abs() < 0.01);

    // 2. Drawn caret quad is interpolated halfway (~10 px left of true_caret.x)
    let caret_quad = animated
        .quads
        .iter()
        .rev()
        .find(|q| q.kind == 0 && (q.pos_size[2] - 2.0).abs() < 0.05 && q.fg_color == palette.caret)
        .expect("caret quad must be emitted");
    let expected_x = true_caret.x - 10.0;
    assert!(
        (caret_quad.pos_size[0] - expected_x).abs() < 1.0,
        "expected gliding caret quad near x={expected_x}, got {}",
        caret_quad.pos_size[0]
    );

    // 3. Landing pulse emits a 2.5 px accent vertical rule left of the prose margin
    let has_landing_tick = animated.quads.iter().any(|q| {
        q.kind == 0
            && (q.pos_size[2] - 2.5).abs() < 0.1
            && (q.fg_color[0] - palette.accent[0]).abs() < 0.01
            && (q.fg_color[3] - palette.accent[3] * 0.85).abs() < 0.02
    });
    assert!(has_landing_tick, "landing pulse must emit a 2.5 px accent marginal tick quad");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_ease_out_expo_is_bounded_and_monotonic(
        a in 0.0f32..=1.0,
        b in 0.0f32..=1.0,
    ) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let elo = ease_out_expo(lo);
        let ehi = ease_out_expo(hi);
        prop_assert!((0.0..=1.0).contains(&elo));
        prop_assert!((0.0..=1.0).contains(&ehi));
        prop_assert!(ehi + 1e-6 >= elo, "non-monotonic: f({lo})={elo} > f({hi})={ehi}");
        prop_assert_eq!(ease_out_expo(0.0), 0.0);
        prop_assert_eq!(ease_out_expo(1.0), 1.0);
    }

    #[test]
    fn prop_tween_arbitrary_retargets_converge_to_final_target_and_deactivate(
        start in 0.0f32..=2.0,
        ops in prop::collection::vec((0.0f32..=2.0, 20.0f32..=320.0, 1.0f32..=50.0), 1..20),
    ) {
        let mut tw = Tween::settled(start);
        let mut min_seen = start;
        let mut max_seen = start;
        let mut final_target = start;

        for (target, dur, dt) in ops {
            min_seen = min_seen.min(target);
            max_seen = max_seen.max(target);
            final_target = target;
            tw.set_target(target, dur, false);
            tw.advance_ms(dt);
            prop_assert!(tw.value().is_finite());
            prop_assert!(
                tw.value() >= min_seen - 1e-4 && tw.value() <= max_seen + 1e-4,
                "value {} escaped envelope [{min_seen}, {max_seen}]",
                tw.value()
            );
        }

        // Stepping bounded finite frames must settle exactly on final_target with is_active == false
        for _ in 0..40 {
            tw.advance_ms(16.0);
        }
        prop_assert_eq!(tw.value(), final_target);
        prop_assert!(!tw.is_active());
    }

    #[test]
    fn prop_caret_glide_respects_snap_threshold_and_bounds(
        fx in 0.0f32..1000.0,
        fy in 0.0f32..1000.0,
        dx in -400.0f32..400.0,
        dy in -400.0f32..400.0,
        dt_ms in 1.0f32..60.0,
    ) {
        let from = Rect { x: fx, y: fy, width: 2.0, height: 24.0 };
        let target = Rect { x: (fx + dx).max(0.0), y: (fy + dy).max(0.0), width: 2.0, height: 24.0 };
        let mut clock = live_clock(false, false);
        clock.begin_caret_glide(1, from);
        let _ = clock.advance_dt_ms(dt_ms);
        let glide = clock.active_caret_glide().expect("active before 65 ms");
        let drawn = glide.resolve_draw_rect(target);
        let dist = (target.x - from.x).hypot(target.y - from.y);
        if dist > CARET_SNAP_DIST_PX {
            prop_assert_eq!(drawn, target);
        } else {
            let min_x = from.x.min(target.x) - 1e-3;
            let max_x = from.x.max(target.x) + 1e-3;
            let min_y = from.y.min(target.y) - 1e-3;
            let max_y = from.y.max(target.y) + 1e-3;
            prop_assert!(drawn.x >= min_x && drawn.x <= max_x);
            prop_assert!(drawn.y >= min_y && drawn.y <= max_y);
        }
    }

    #[test]
    fn prop_optical_transition_classifies_motions_and_selection_deltas(
        from_off in 0usize..=24,
        to_off in 0usize..=24,
        anchor_off in 0usize..=24,
        has_sel_before in any::<bool>(),
        has_sel_after in any::<bool>(),
        line_changed in any::<bool>(),
    ) {
        let sample = "alpha beta gamma delta!!";
        let make_sel = |a: usize, b: usize| {
            let lo = a.min(b);
            let hi = a.max(b);
            (lo < hi).then(|| folio_core::DocPos::new(0, lo)..folio_core::DocPos::new(0, hi))
        };
        let before_sel = if has_sel_before { make_sel(anchor_off, from_off) } else { None };
        let after_sel = if has_sel_after { make_sel(anchor_off, to_off) } else { None };

        let before = CursorOpticalSnapshot {
            cursor: folio_core::DocPos::new(0, from_off),
            selection: before_sel.clone(),
            selected_blocks: BTreeSet::new(),
            doc_version: 1,
        };
        let after = CursorOpticalSnapshot {
            cursor: folio_core::DocPos::new(0, to_off),
            selection: after_sel.clone(),
            selected_blocks: BTreeSet::new(),
            doc_version: 1,
        };

        let out = classify_optical_transition(&before, &after, |_| sample.to_owned(), line_changed);
        if after_sel.is_none() {
            let lo = from_off.min(to_off);
            let hi = from_off.max(to_off);
            let chars = sample[lo..hi].chars().count();
            if from_off == to_off {
                prop_assert!(!out.macro_glide);
                prop_assert!(out.flashes.is_empty());
            } else if chars > 1 || line_changed {
                prop_assert!(out.macro_glide);
                prop_assert_eq!(
                    out.flashes,
                    vec![(
                        FlashScope::InlineRange { block_idx: 0, start_byte: lo, end_byte: hi },
                        FlashKind::MotionDelta
                    )]
                );
            } else {
                prop_assert!(!out.macro_glide);
                prop_assert!(out.flashes.is_empty());
            }
        } else {
            let a = after_sel.unwrap();
            let added_range = match before_sel {
                None => Some((a.start.offset, a.end.offset)),
                Some(b) => {
                    if a.start.offset >= b.start.offset && a.end.offset <= b.end.offset {
                        None
                    } else if a.start.offset == b.start.offset && a.end.offset > b.end.offset {
                        Some((b.end.offset, a.end.offset))
                    } else if a.end.offset == b.end.offset && a.start.offset < b.start.offset {
                        Some((a.start.offset, b.start.offset))
                    } else {
                        Some((a.start.offset, a.end.offset))
                    }
                }
            };
            match added_range {
                None => {
                    prop_assert!(
                        out.flashes.is_empty(),
                        "shrinking or unchanged selection must not flash yellow"
                    );
                }
                Some((lo, hi)) => {
                    let chars = sample[lo..hi].chars().count();
                    if chars > 1 || line_changed {
                        prop_assert!(out.macro_glide);
                        prop_assert_eq!(
                            out.flashes,
                            vec![(
                                FlashScope::InlineRange { block_idx: 0, start_byte: lo, end_byte: hi },
                                FlashKind::SelectionDeltaCrossfade
                            )]
                        );
                    } else {
                        prop_assert!(!out.macro_glide);
                        prop_assert!(out.flashes.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn prop_flash_bg_crossfade_endpoints_and_bounds(
        theme_idx in 0usize..4,
        progress in 0.0f32..=1.0,
        in_sel in any::<bool>(),
    ) {
        let theme = PaperTheme::all()[theme_idx];
        let p = theme.palette();
        let yellow = flash_yellow_color(&p);
        let at_zero_sel = resolve_flash_bg(p.paper, true, FlashKind::SelectionDeltaCrossfade, 0.0, &p);
        for (a, b) in at_zero_sel.iter().zip(p.selection.iter()) {
            prop_assert!((a - b).abs() < 1e-4);
        }
        let at_one_sel = resolve_flash_bg(p.paper, true, FlashKind::SelectionDeltaCrossfade, 1.0, &p);
        let dist_to_yellow = (0..3).map(|c| (at_one_sel[c] - yellow[c]).abs()).sum::<f32>();
        let sel_to_yellow = (0..3).map(|c| (p.selection[c] - yellow[c]).abs()).sum::<f32>();
        prop_assert!(dist_to_yellow < sel_to_yellow * 0.35);

        let at_zero_motion = resolve_flash_bg(p.paper, false, FlashKind::MotionDelta, 0.0, &p);
        for (a, b) in at_zero_motion.iter().zip(p.paper.iter()) {
            prop_assert!((a - b).abs() < 1e-4);
        }
        let mid = resolve_flash_bg(p.paper, in_sel, FlashKind::ActionChange, progress, &p);
        for ch in mid {
            prop_assert!(ch.is_finite() && (0.0..=1.0).contains(&ch));
        }
    }

    #[test]
    fn prop_drag_parting_preserves_total_span_and_exact_pocket_height(
        heights in prop::collection::vec(24.0f32..96.0, 3..10),
        src_slot in 0usize..10,
        drop_slot in 0usize..11,
    ) {
        let n = heights.len();
        let src = src_slot % n;
        let drop_idx = drop_slot % (n + 1);
        let h_src = heights[src];
        let mut rest_y = Vec::with_capacity(n + 1);
        let mut acc = 24.0_f32;
        for &h in &heights {
            rest_y.push(acc);
            acc += h;
        }
        rest_y.push(acc);

        let parting = BlockPartingMotion {
            gaps: [
                Some(EasingBlockGap {
                    before_block: src + 1,
                    delta_px: -h_src,
                }),
                Some(EasingBlockGap {
                    before_block: drop_idx,
                    delta_px: h_src,
                }),
                None,
                None,
            ],
            drag_source_collapse: 1.0,
            ..BlockPartingMotion::default()
        };

        // Blocks outside [min(src, drop), max(src, drop)] must stay stationary (zero net drift)
        let lo = src.min(drop_idx);
        let hi = (src + 1).max(drop_idx);
        for i in 0..n {
            if i < lo || i >= hi {
                prop_assert!(
                    parting.y_offset_for(i).abs() < 1e-4,
                    "block {i} outside [{lo}, {hi}) drifted by {}",
                    parting.y_offset_for(i)
                );
            }
        }

        // Visual pocket at drop_idx has exact height h_src between previous visible block and drop_idx
        let pocket_top = rest_y[drop_idx] + parting.y_offset_for_gap_top(drop_idx);
        if drop_idx < n && drop_idx != src {
            let below_y = rest_y[drop_idx] + parting.y_offset_for(drop_idx);
            prop_assert!(
                ((below_y - pocket_top) - h_src).abs() < 1e-3,
                "pocket height {} != dragged height {h_src} (src={src}, drop={drop_idx})",
                below_y - pocket_top
            );
        }
    }
}

#[test]
fn range_flashes_and_macro_glide_render_on_canvas_and_settle_to_zero_idle() {
    let mut clock = live_clock(false, false);
    let from = Rect { x: 40.0, y: 120.0, width: 2.0, height: 24.0 };
    clock.begin_caret_glide_with_style(1, from, true);
    clock.trigger_range_flash(
        1,
        FlashScope::InlineRange { block_idx: 0, start_byte: 0, end_byte: 12 },
        FlashKind::SelectionDeltaCrossfade,
    );
    clock.trigger_range_flash(
        1,
        FlashScope::WholeBlocks { first_block: 1, last_block: 1 },
        FlashKind::ActionChange,
    );
    assert!(clock.has_active());
    let params = clock.canvas_motion_for_pane(1, true, true, PaperTheme::PaperLight.palette());
    assert!(params.caret_glide_macro);
    assert_eq!(params.range_flashes.iter().filter(|f| f.is_some()).count(), 2);

    let mut doc = DocumentBuffer::from_markdown("First paragraph selected here.\n\nSecond paragraph changed.");
    let mut session = EditorSession::new();
    session.mark = Some(folio_core::DocPos::new(0, 0));
    session.cursor = folio_core::DocPos::new(0, 12);
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let palette = PaperTheme::PaperLight.palette();
    let expected_sel_flash = resolve_flash_bg(
        palette.paper,
        true,
        FlashKind::SelectionDeltaCrossfade,
        1.0,
        &palette,
    );
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &DocumentFrameParams {
            viewport_width: 900.0,
            viewport_height: 600.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme: PaperTheme::PaperLight,
            surface: PaneSurface::Paper,
            typo: TypographyConfig::default(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            focus_filter: FocusFilter::None,
            typewriter_scroll: false,
            show_page_breaks: false,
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
            motion: CanvasMotionParams {
                range_flashes: [
                    Some(CanvasRangeFlash {
                        scope: FlashScope::InlineRange { block_idx: 0, start_byte: 0, end_byte: 12 },
                        kind: FlashKind::SelectionDeltaCrossfade,
                        progress: 1.0,
                    }),
                    Some(CanvasRangeFlash {
                        scope: FlashScope::WholeBlocks { first_block: 1, last_block: 1 },
                        kind: FlashKind::ActionChange,
                        progress: 1.0,
                    }),
                    None,
                    None,
                ],
                ..CanvasMotionParams::default()
            },
            transclusion: Default::default(),
        },
        |_| None,
    );
    let has_sel_flash_quad = frame.quads.iter().any(|q| {
        q.kind == 0 && (0..3).all(|c| (q.fg_color[c] - expected_sel_flash[c]).abs() < 0.02)
    });
    assert!(has_sel_flash_quad, "SelectionDeltaCrossfade must emit a yellow-blended highlight quad");
    let has_matching_glyph_bg = frame.quads.iter().any(|q| {
        (q.kind == 1 || q.kind == 2)
            && (0..3).all(|c| (q.bg_color[c] - expected_sel_flash[c]).abs() < 0.02)
    });
    assert!(
        has_matching_glyph_bg,
        "glyphs inside SelectionDeltaCrossfade must composite against the exact crossfaded bg_color"
    );

    let max_dur = CARET_GLIDE_MACRO_MS
        .max(MOTION_DELTA_FLASH_MS)
        .max(SELECTION_DELTA_FLASH_MS)
        .max(ACTION_CHANGE_FLASH_MS);
    let steps = (max_dur / 16.0).ceil() as usize + 2;
    for _ in 0..steps {
        let _ = clock.advance_dt_ms(16.0);
        clock.check_invariants();
    }
    assert!(!clock.has_active());
    assert!(clock.active_range_flashes(1).iter().all(Option::is_none));
}

#[test]
fn folio_app_live_motion_triggers_delta_crossfade_and_action_flash() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = folio_ui::app::FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: std::sync::Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    };
    let (mut app, _) = folio_ui::FolioApp::boot_with_config(config);
    app.set_motion_instant_mode(false);
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "alpha beta gamma");
    app.set_active_cursor_and_mark(folio_core::DocPos::new(0, 0), None);
    let _ = app.step_motion_ms(500.0);

    // 1. Single-char move (ArrowRight): micro glide only, zero flashes
    let _ = app.update(folio_ui::app::Message::Document(
        folio_ui::DocumentSignal::KeyStroke {
            pane_id: pane.0,
            stroke: folio_core::KeyStroke::new(
                folio_core::Key::ArrowRight,
                folio_core::Modifiers::NONE,
            ),
            external_clipboard: None,
        },
    ));
    assert!(
        app.motion_clock().active_range_flashes(pane.0).iter().all(Option::is_none),
        "1-char motion must not emit a range flash"
    );

    // 2. Multi-char word motion (Ctrl+ArrowRight in CUA): macro glide + MotionDelta flash
    let _ = app.update(folio_ui::app::Message::Document(
        folio_ui::DocumentSignal::KeyStroke {
            pane_id: pane.0,
            stroke: folio_core::KeyStroke::new(
                folio_core::Key::ArrowRight,
                folio_core::Modifiers::CTRL,
            ),
            external_clipboard: None,
        },
    ));
    let motion_flashes = app.motion_clock().active_range_flashes(pane.0);
    assert!(
        motion_flashes.iter().flatten().any(|f| f.kind == FlashKind::MotionDelta),
        "word motion (>1 char) must emit FlashKind::MotionDelta, got {motion_flashes:?}"
    );
    assert!(
        app.motion_clock().active_caret_glide().is_some_and(|g| g.macro_glide),
        "word motion (>1 char) must use macro_glide"
    );

    // 3. Multi-char word selection (Ctrl+Shift+ArrowRight): macro glide + SelectionDeltaCrossfade
    let _ = app.update(folio_ui::app::Message::Document(
        folio_ui::DocumentSignal::KeyStroke {
            pane_id: pane.0,
            stroke: folio_core::KeyStroke::new(
                folio_core::Key::ArrowRight,
                folio_core::Modifiers::CTRL | folio_core::Modifiers::SHIFT,
            ),
            external_clipboard: None,
        },
    ));
    let sel_flashes = app.motion_clock().active_range_flashes(pane.0);
    assert!(
        sel_flashes
            .iter()
            .flatten()
            .any(|f| f.kind == FlashKind::SelectionDeltaCrossfade),
        "word selection (>1 char) must emit FlashKind::SelectionDeltaCrossfade, got {sel_flashes:?}"
    );

    // 4. Inline formatting action (Bold): ActionChange flash over the formatted selection
    let _ = app.update(folio_ui::app::Message::SelectionFormat(
        folio_ui::app::SelectionFormatAction::Toggle(folio_core::InlineFormatKind::Bold),
    ));
    let act_flashes = app.motion_clock().active_range_flashes(pane.0);
    assert!(
        act_flashes
            .iter()
            .flatten()
            .any(|f| f.kind == FlashKind::ActionChange),
        "inline formatting action must emit FlashKind::ActionChange, got {act_flashes:?}"
    );
}

#[test]
fn block_drag_renders_full_height_ghost_below_blue_indicator_and_flashes_on_drop() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = folio_ui::app::FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: std::sync::Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    };
    let (mut app, _) = folio_ui::FolioApp::boot_with_config(config);
    app.set_motion_instant_mode(false);
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "Block zero");
    let _ = app.update(folio_ui::app::Message::InsertBlockType(pane, 1, folio_core::BlockType::Text));
    app.type_in_block_at(1, 0, "Block one");
    let _ = app.update(folio_ui::app::Message::InsertBlockType(pane, 2, folio_core::BlockType::Text));
    app.type_in_block_at(2, 0, "Block two");
    let _ = app.update(folio_ui::app::Message::InsertBlockType(pane, 3, folio_core::BlockType::Text));
    app.type_in_block_at(3, 0, "Block three");
    let _ = app.step_motion_ms(500.0);

    let ids_before = app.inspect_ui_state().active_doc_block_ids;
    // Start a multi-block drag of blocks [0, 1] down to gap 4
    app.hover_block_drag_at_gap_in_active_pane(&[0, 1], 4);
    let _ = app.step_motion_ms(80.0);

    let ghost = app
        .motion_clock()
        .active_drag_ghost(pane.0)
        .expect("active multi-block drag must populate DragGhostFrameParams");
    assert!(
        ghost.total_height_px > 50.0,
        "multi-block drag ghost must use full combined height of both dragged blocks, got {}",
        ghost.total_height_px
    );
    let parting = app
        .motion_clock()
        .active_block_parting(pane.0)
        .expect("active drag must populate BlockPartingMotion");
    assert!(
        parting.drag_source_collapse > 0.0,
        "drag source slot must begin collapsing smoothly"
    );

    // Releasing the drag commits move_blocks, clears drag parting, preserves BlockIds, and flashes yellow
    let _ = app.update(folio_ui::app::Message::BlockDragRelease);
    assert!(app.motion_clock().active_drag_ghost(pane.0).is_none());
    let ids_after = app.inspect_ui_state().active_doc_block_ids;
    assert_eq!(ids_after[2], ids_before[0]);
    assert_eq!(ids_after[3], ids_before[1]);
    assert!(
        app.motion_clock()
            .active_range_flashes(pane.0)
            .iter()
            .flatten()
            .any(|f| f.kind == FlashKind::ActionChange),
        "releasing a block drag must trigger a yellow ActionChange flash on the landed block(s)"
    );
}

#[test]
fn drag_ghost_frame_keeps_rest_block_rects_and_renders_translucent_ghost_below_drop_line() {
    let mut doc = DocumentBuffer::from_markdown("Alpha.\n\nBeta.\n\nGamma.\n\nDelta.");
    let session = EditorSession::new();
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let base_params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: false,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: CanvasMotionParams::default(),
        transclusion: Default::default(),
    };
    let rest_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &base_params,
        |_| None,
    );
    let h0 = rest_frame.block_rects[0].height;
    let drop_y = rest_frame.block_rects[2].y;
    let mut drag_params = base_params;
    drag_params.dragging_block = Some(0);
    drag_params.drop_indicator = Some(folio_ui::render_list::DropIndicator {
        y: drop_y,
        invalid: false,
    });
    drag_params.motion.block_parting = Some(BlockPartingMotion {
        gaps: [
            Some(EasingBlockGap {
                before_block: 1,
                delta_px: -h0,
            }),
            Some(EasingBlockGap {
                before_block: 2,
                delta_px: h0,
            }),
            None,
            None,
        ],
        drag_source_collapse: 1.0,
        ..BlockPartingMotion::default()
    });
    drag_params.motion.drag_ghost = Some(DragGhostFrameParams {
        drop_idx: 2,
        drop_y: drop_y - h0,
        total_height_px: h0,
        opacity: 0.58,
        open_progress: 1.0,
    });
    let drag_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &drag_params,
        |_| None,
    );
    assert!(
        (drag_frame.block_rects[2].y - rest_frame.block_rects[2].y).abs() < 0.01,
        "block_rects must preserve unparted rest Y for anti-oscillation hit-testing"
    );
    let visual_drop_y = drop_y - h0;
    let has_ghost_glyphs = drag_frame.quads.iter().any(|q| {
        (q.kind == 1 || q.kind == 2)
            && q.pos_size[1] >= visual_drop_y
            && q.fg_color[3] > 0.1
            && q.fg_color[3] < 0.75
    });
    assert!(
        has_ghost_glyphs,
        "drag ghost must emit translucent glyph quads below visual_drop_y={visual_drop_y}"
    );
}

#[test]
fn drag_and_wordstar_rail_parting_emit_exact_gaps_pockets_and_slide_offsets() {
    // 1. ActiveDragParting emits both source collapse gap and opened target pocket gap
    let mut clock = live_clock(false, false);
    clock.sync_block_drag_parting(7, &[(1, 40.0)], Some((3, 180.0)), 40.0);
    for _ in 0..20 {
        let _ = clock.advance_dt_ms(16.0);
    }
    let drag_parting = clock
        .active_block_parting(7)
        .expect("drag parting must stay active while hovering drop gap");
    assert!(
        (drag_parting.y_offset_for(1) + 40.0).abs() < 0.5,
        "source gap collapse must pull block 1 up by 40 px"
    );
    assert!(
        (drag_parting.y_offset_for(3)).abs() < 0.5,
        "target pocket (+40) cancels source collapse (-40) below drop gap 3"
    );
    clock.clear_block_drag_parting();

    // 2. ActiveRailParting: selection-only stage opens only the lower pocket between blocks
    clock.sync_wordstar_rail_parting(folio_ui::motion::WordStarRailSync {
        pane_id: 7,
        full_visible: false,
        sel_visible: true,
        deck_visible: false,
        frame_range: (2, 2),
        from_doc_frame: None,
    });
    for _ in 0..20 {
        let _ = clock.advance_dt_ms(16.0);
    }
    let sel_only = clock
        .active_block_parting(7)
        .expect("selection-only WordStar deck must part blocks below the active block");
    assert!(
        sel_only.above_px.abs() < 0.1,
        "selection-only WordStar deck must not part blocks above the active block"
    );
    assert!(
        sel_only.below_px > 30.0 && sel_only.below_px < 60.0,
        "selection-only WordStar deck must open a single-row pocket below (got {})",
        sel_only.below_px
    );

    // 3. Holding Ctrl fills in upper + full lower parting and slides moved blocks
    clock.sync_wordstar_rail_parting(folio_ui::motion::WordStarRailSync {
        pane_id: 7,
        full_visible: true,
        sel_visible: true,
        deck_visible: true,
        frame_range: (2, 4),
        from_doc_frame: None,
    });
    for _ in 0..20 {
        let _ = clock.advance_dt_ms(16.0);
    }
    clock.trigger_wordstar_block_slide(7, (2, 4), -36.0);
    let _ = clock.advance_dt_ms(16.0);
    let rail_parting = clock
        .active_block_parting(7)
        .expect("WordStar rail parting must be active while revealed");
    assert_eq!(rail_parting.frame_first_block, 2);
    assert_eq!(rail_parting.frame_last_block, 4);
    assert!(
        rail_parting.above_px > 20.0,
        "revealed WordStar rails must part blocks above the active frame"
    );
    assert!(
        rail_parting.below_px > 100.0,
        "revealed WordStar rails with selection must open lower deck + selection pocket"
    );
    assert!(
        rail_parting.focus_offset_y < -1.0,
        "WordStar block move must emit a live focus_offset_y slide"
    );
    assert!(rail_parting.y_offset_for(1) < -20.0);
    assert!(rail_parting.y_offset_for(5) > 100.0);
    assert!((rail_parting.y_offset_for(3) - rail_parting.focus_offset_y).abs() < 0.01);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn pbt_canonicalize_drag_drop_target_collapses_contiguous_home_gaps_and_preserves_non_contiguous(
        block_count in 1usize..=14,
        selected_mask in prop::collection::vec(any::<bool>(), 1..=14),
        raw_drop_offset in 0usize..=14,
        raw_drop_y in 20.0f32..900.0,
        home_top_y in proptest::option::of(20.0f32..800.0),
    ) {
        let drag_indices: Vec<usize> = (0..block_count)
            .filter(|&i| selected_mask.get(i).copied().unwrap_or(false))
            .collect();
        let raw_drop_idx = raw_drop_offset % (block_count + 1);
        let res = canonicalize_drag_drop_target(&drag_indices, raw_drop_idx, raw_drop_y, home_top_y);

        // Independently determine whether drag_indices is a non-empty contiguous run r0..=r1.
        let contiguous_run = if drag_indices.is_empty() {
            None
        } else {
            let r0 = drag_indices[0];
            let r1 = *drag_indices.last().unwrap();
            (r1 - r0 + 1 == drag_indices.len()).then_some((r0, r1))
        };

        if let Some((r0, r1)) = contiguous_run
            && raw_drop_idx >= r0
            && raw_drop_idx <= r1 + 1
        {
            prop_assert!(
                res.is_home_slot,
                "gap {} inside {}..={} must be home slot",
                raw_drop_idx,
                r0,
                r1 + 1
            );
            prop_assert_eq!(
                res.drop_idx,
                r0,
                "all home-slot gaps must canonicalize to run start {}",
                r0
            );
            let expected_y = home_top_y.map_or(raw_drop_y, |top| top - 2.0);
            prop_assert!((res.drop_y - expected_y).abs() < 1e-4);
        } else {
            prop_assert!(!res.is_home_slot, "non-home or non-contiguous drag gap must not mark is_home_slot");
            prop_assert_eq!(res.drop_idx, raw_drop_idx);
            prop_assert!((res.drop_y - raw_drop_y).abs() < 1e-4);
        }
    }
}

#[test]
fn regression_drag_pickup_with_active_ghost_never_draws_displaced_original_block() {
    // Frame builder must NEVER draw the original non-ghost dragged block displaced
    // downward while a live drag ghost is active, even at early drag_source_collapse < 0.95.
    let mut doc = DocumentBuffer::from_markdown(
        "Alpha paragraph with plenty of words so it has a tall height.\n\nBeta.\n\nGamma.",
    );
    let session = EditorSession::new();
    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let base_params = DocumentFrameParams {
        viewport_width: 375.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: false,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: CanvasMotionParams::default(),
        transclusion: Default::default(),
    };
    let rest_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &base_params,
        |_| None,
    );
    let r0 = rest_frame.block_rects[0];
    let r1 = rest_frame.block_rects[1];
    let h0 = r0.height;

    // Simulate early pickup of Block 0 at its home slot (collapse = 0.25, target pocket open = 0.25).
    let mut pickup_params = base_params;
    pickup_params.dragging_block = Some(0);
    pickup_params.drop_indicator = Some(folio_ui::render_list::DropIndicator {
        y: r0.y - 2.0,
        invalid: false,
    });
    pickup_params.motion.block_parting = Some(BlockPartingMotion {
        gaps: [
            Some(EasingBlockGap {
                before_block: 1,
                delta_px: -(h0 * 0.25),
            }),
            Some(EasingBlockGap {
                before_block: 0,
                delta_px: h0 * 0.25,
            }),
            None,
            None,
        ],
        drag_source_collapse: 0.25,
        ..BlockPartingMotion::default()
    });
    pickup_params.motion.drag_ghost = Some(DragGhostFrameParams {
        drop_idx: 0,
        drop_y: r0.y - 2.0,
        total_height_px: h0,
        opacity: 0.58,
        open_progress: 0.25,
    });
    let pickup_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &pickup_params,
        |_| None,
    );

    let duplicate_non_ghost_glyphs = pickup_frame
        .quads
        .iter()
        .filter(|q| {
            (q.kind == 1 || q.kind == 2) && q.pos_size[1] < r1.y - 2.0 && q.fg_color[3] > 0.65
        })
        .count();
    assert_eq!(
        duplicate_non_ghost_glyphs, 0,
        "when drag_ghost is active, original dragged block must NOT render duplicate non-ghost glyphs shooting downward"
    );
    assert!(
        (pickup_frame.block_rects[0].y - r0.y).abs() < 0.01,
        "dragged block VisibleBlockRect must stay at rest Y for oscillation-free hit-testing"
    );
}

#[test]
fn regression_home_slot_drag_pickup_starts_settled_with_zero_neighbor_shift_then_parts_on_move() {
    let h0 = 72.0_f32;
    let home_drop_y = 46.0_f32;
    let mut clock = live_clock(false, false);
    clock.sync_block_drag_parting_target(BlockDragPartingSync {
        pane_id: 9,
        source_spans: &[(1, h0)],
        drop_target: Some((0, home_drop_y)),
        total_ghost_height_px: h0,
        is_home_slot: true,
    });
    let home_parting = clock
        .active_block_parting(9)
        .expect("home-slot pickup must populate BlockPartingMotion immediately");
    assert!(
        (home_parting.drag_source_collapse - 1.0).abs() < 1e-4,
        "home-slot pickup must start settled (collapse=1.0), got {}",
        home_parting.drag_source_collapse
    );
    assert!(
        home_parting.y_offset_for(1).abs() < 1e-4,
        "neighbors below home-slot pickup must have 0.0 px vertical shift, got {}",
        home_parting.y_offset_for(1)
    );
    let home_ghost = clock
        .active_drag_ghost(9)
        .expect("home-slot pickup must populate DragGhostFrameParams");
    assert!(
        (home_ghost.drop_y - home_drop_y).abs() < 1e-4,
        "home-slot ghost must sit at block rest top without displacement"
    );

    clock.sync_block_drag_parting_target(BlockDragPartingSync {
        pane_id: 9,
        source_spans: &[(1, h0)],
        drop_target: Some((2, home_drop_y + h0 + 40.0)),
        total_ghost_height_px: h0,
        is_home_slot: false,
    });
    let _ = clock.advance_dt_ms(40.0);
    let mid_parting = clock.active_block_parting(9).expect("mid-drag parting");
    assert!(
        mid_parting.y_offset_for(1) < -1.0 && mid_parting.y_offset_for(1) > -h0,
        "moving off home slot must ease Block 1 smoothly upward, got {}",
        mid_parting.y_offset_for(1)
    );
    for _ in 0..20 {
        let _ = clock.advance_dt_ms(16.0);
    }
    let final_parting = clock.active_block_parting(9).expect("settled parting");
    assert!((final_parting.y_offset_for(1) + h0).abs() < 0.5);
}
