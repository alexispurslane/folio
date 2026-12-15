//! Level 1 BDD scenarios and Level 2 stateless property-based specifications for Folio's
//! zero-idle-CPU motion clock (`MotionClock`) and canvas optical motion (`CanvasMotionParams`).

use folio_core::{DocumentBuffer, EditorSession};
use folio_typo::{FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, Rect, TypographyConfig};
use folio_ui::motion::{
    CARET_GLIDE_MS, CARET_SNAP_DIST_PX, FOCUS_LAMP_MS, FOCUS_VEIL_DIM_ALPHA, FOCUS_VEIL_DIM_MS,
    FOCUS_VEIL_WAKE_MS, LANDING_PULSE_MS, MotionClock, MotionClockInit, SIDEBAR_CLOSE_MS,
    SIDEBAR_OPEN_MS, Tween, ease_out_expo,
};
use folio_ui::{
    CanvasMotionParams, DocumentFrameParams, FocusDimmingMode, FocusFilter, FrameRenderResources,
    PaneSurface, PaperTheme, SpellFrameParams, UiBlockCache, build_document_frame,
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
        focus_lamp: None,
        surface_bg_override: None,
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
}
