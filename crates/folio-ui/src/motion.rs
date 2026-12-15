//! Zero-idle-CPU motion engine (`MotionClock`), easing curves, and canvas optical motion state.
//!
//! All transitions run strictly while [`MotionClock::has_active`] is `true`, driving
//! `iced::window::frames()` only during active motion so resting CPU usage stays `0.0%`.

use crate::render_list::CanvasMotionParams;
use crate::theme::ThemePalette;
use folio_typo::Rect;
use std::collections::HashMap;
use std::time::Instant;

/// Sidebar slide-open duration in milliseconds.
pub const SIDEBAR_OPEN_MS: f32 = 180.0;
/// Sidebar slide-close duration in milliseconds.
pub const SIDEBAR_CLOSE_MS: f32 = 145.0;
/// Workbench paper-sheet framing open duration in milliseconds.
pub const SHEET_OPEN_MS: f32 = 180.0;
/// Workbench paper-sheet framing close duration in milliseconds.
pub const SHEET_CLOSE_MS: f32 = 145.0;
/// Active sidebar tab ink-rule glide duration in milliseconds.
pub const TAB_RULE_MS: f32 = 150.0;
/// Modal and popover entrance duration in milliseconds.
pub const MODAL_APPEAR_MS: f32 = 140.0;
/// Smooth jump-scroll ease-out duration in milliseconds.
pub const SCROLL_GLIDE_MS: f32 = 220.0;
/// Live typing caret glide chase duration in milliseconds.
pub const CARET_GLIDE_MS: f32 = 65.0;
/// Euclidean caret distance threshold (logical pixels) beyond which the caret snaps instead of streaking.
pub const CARET_SNAP_DIST_PX: f32 = 260.0;
/// Marginal landing ink-tick highlight duration in milliseconds after outline/search/citation jumps.
pub const LANDING_PULSE_MS: f32 = 480.0;
/// Reading-lamp focus dimming cross-fade duration in milliseconds.
pub const FOCUS_LAMP_MS: f32 = 160.0;
/// Split-pane Tonal Focus Wash surface cross-fade duration in milliseconds.
pub const PANE_WASH_MS: f32 = 180.0;
/// Idle hold duration in milliseconds before Focus Veil dims titlebar and status chrome in Focus mode.
pub const FOCUS_VEIL_IDLE_MS: u64 = 1_100;
/// Focus Veil dim-down fade duration in milliseconds.
pub const FOCUS_VEIL_DIM_MS: f32 = 300.0;
/// Focus Veil wake-up fade duration in milliseconds.
pub const FOCUS_VEIL_WAKE_MS: f32 = 140.0;
/// Resting foreground opacity multiplier while Focus Veil is dimmed.
pub const FOCUS_VEIL_DIM_ALPHA: f32 = 0.28;

const MAX_FRAME_STEP_MS: f32 = 64.0;
const EPSILON: f32 = 1e-4;

/// Fast-out exponential deceleration curve matching `cubic-bezier(0.16, 1, 0.3, 1)` feel.
///
/// Maps `t <= 0.0` to `0.0`, `t >= 1.0` to `1.0`, and is strictly monotonic on `[0.0, 1.0]`.
pub fn ease_out_expo(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    // Normalized exponential ease-out: reaches exact 1.0 at t = 1.0 with fast initial release.
    let raw = 1.0 - 2.0_f32.powf(-10.0 * t);
    let norm = 1.0 - 2.0_f32.powf(-10.0);
    (raw / norm).clamp(0.0, 1.0)
}

/// Linearly interpolates two sRGB `[r, g, b, a]` colors by `t` in `[0.0, 1.0]`.
pub fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let u = t.clamp(0.0, 1.0);
    let inv = 1.0 - u;
    [
        a[0] * inv + b[0] * u,
        a[1] * inv + b[1] * u,
        a[2] * inv + b[2] * u,
        a[3] * inv + b[3] * u,
    ]
}

/// Scalar time-bounded animation tween with continuous mid-flight retargeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    from: f32,
    value: f32,
    target: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    active: bool,
}

impl Tween {
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            value,
            target: value,
            elapsed_ms: 0.0,
            duration_ms: 0.0,
            active: false,
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_target(&mut self, target: f32, duration_ms: f32, instant: bool) {
        if !target.is_finite() {
            return;
        }
        if instant || duration_ms <= 0.0 || (self.value - target).abs() <= EPSILON {
            self.snap(target);
            return;
        }
        if (self.target - target).abs() <= EPSILON && self.active {
            return;
        }
        self.from = self.value;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.duration_ms = duration_ms;
        self.active = true;
    }

    pub fn restart_from(&mut self, from: f32, target: f32, duration_ms: f32, instant: bool) {
        if instant || duration_ms <= 0.0 || (from - target).abs() <= EPSILON {
            self.snap(target);
            return;
        }
        self.from = from;
        self.value = from;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.duration_ms = duration_ms;
        self.active = true;
    }

    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.value = value;
        self.target = value;
        self.elapsed_ms = 0.0;
        self.duration_ms = 0.0;
        self.active = false;
    }

    pub fn advance_ms(&mut self, dt_ms: f32) {
        if !self.active {
            return;
        }
        let step = dt_ms.clamp(0.0, MAX_FRAME_STEP_MS);
        self.elapsed_ms += step;
        if self.elapsed_ms >= self.duration_ms || self.duration_ms <= 0.0 {
            self.snap(self.target);
        } else {
            let t = ease_out_expo(self.elapsed_ms / self.duration_ms);
            self.value = self.from + (self.target - self.from) * t;
        }
    }

    fn check_invariants(&self) {
        assert!(self.from.is_finite());
        assert!(self.value.is_finite());
        assert!(self.target.is_finite());
        assert!(self.elapsed_ms.is_finite() && self.elapsed_ms >= 0.0);
        assert!(self.duration_ms.is_finite() && self.duration_ms >= 0.0);
        if !self.active {
            assert!(
                (self.value - self.target).abs() <= EPSILON,
                "inactive tween value {} != target {}",
                self.value,
                self.target
            );
        }
    }
}

/// Smooth ease-out vertical scroll glide for outline, search, spelling, citation, and entity jumps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollGlide {
    pub tab_id: u64,
    pub from_y: f64,
    pub target_y: f64,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl ScrollGlide {
    pub fn current_y(&self) -> f64 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return self.target_y;
        }
        let t = f64::from(ease_out_expo(self.elapsed_ms / self.duration_ms));
        self.from_y + (self.target_y - self.from_y) * t
    }

    pub fn is_active(&self) -> bool {
        self.elapsed_ms < self.duration_ms
    }
}

/// Short 65 ms gliding caret chase between consecutive cursor positions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretGlide {
    pub pane_id: u64,
    pub from: Rect,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl CaretGlide {
    pub fn progress(&self) -> f32 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return 1.0;
        }
        ease_out_expo(self.elapsed_ms / self.duration_ms)
    }

    pub fn resolve_draw_rect(&self, target: Rect) -> Rect {
        resolve_caret_glide_rect(self.from, target, self.progress())
    }
}

/// Resolves the drawn caret rectangle for a glide from `from` to `target` at eased progress `t`,
/// snapping immediately to `target` when Euclidean distance exceeds [`CARET_SNAP_DIST_PX`].
pub fn resolve_caret_glide_rect(from: Rect, target: Rect, t: f32) -> Rect {
    let dist = (target.x - from.x).hypot(target.y - from.y);
    if !dist.is_finite() || dist > CARET_SNAP_DIST_PX || t >= 1.0 {
        return target;
    }
    let u = t.clamp(0.0, 1.0);
    Rect {
        x: from.x + (target.x - from.x) * u,
        y: from.y + (target.y - from.y) * u,
        width: target.width,
        height: from.height + (target.height - from.height) * u,
    }
}

/// Accent marginal landing ink tick displayed briefly beside a block targeted by a jump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandingPulse {
    pub pane_id: u64,
    pub block_idx: usize,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl LandingPulse {
    pub fn alpha(&self) -> f32 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return 0.0;
        }
        let u = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        // Fast attack over the first 12% of duration, then smooth quadratic fade-out.
        if u < 0.12 {
            (u / 0.12).clamp(0.0, 1.0)
        } else {
            let tail = ((u - 0.12) / 0.88).clamp(0.0, 1.0);
            (1.0 - tail) * (1.0 - tail)
        }
    }
}

/// Reading-lamp Focus Dimming ink cross-fade between outgoing and incoming blocks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusLampFade {
    pub pane_id: u64,
    pub outgoing_block: usize,
    pub incoming_block: usize,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl FocusLampFade {
    pub fn progress(&self) -> f32 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return 1.0;
        }
        ease_out_expo(self.elapsed_ms / self.duration_ms)
    }
}

/// Initial settled snapshot parameters used to construct [`MotionClock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionClockInit {
    pub panels: crate::settings::PanelSettings,
    pub workbench_framed: bool,
    pub left_tab_idx: usize,
    pub right_tab_idx: usize,
    pub reduce_motion: bool,
    pub instant_mode: bool,
}

/// Single-owner UI and canvas motion clock guaranteeing `0.0%` idle CPU when settled.
#[derive(Debug, Clone)]
pub struct MotionClock {
    instant_mode: bool,
    reduce_motion: bool,
    last_frame: Option<Instant>,
    pub left_sidebar: Tween,
    pub right_sidebar: Tween,
    pub workbench_sheet: Tween,
    pub left_tab_rule: Tween,
    pub right_tab_rule: Tween,
    pub modal_appear: Tween,
    pub focus_veil: Tween,
    focus_veil_armed_epoch: u64,
    scroll_glide: Option<ScrollGlide>,
    caret_glide: Option<CaretGlide>,
    landing_pulse: Option<LandingPulse>,
    focus_lamp: Option<FocusLampFade>,
    pane_focus: HashMap<u64, Tween>,
}

impl MotionClock {
    pub fn new(init: MotionClockInit) -> Self {
        Self {
            instant_mode: init.instant_mode,
            reduce_motion: init.reduce_motion,
            last_frame: None,
            left_sidebar: Tween::settled(if init.panels.outline_open { 1.0 } else { 0.0 }),
            right_sidebar: Tween::settled(if init.panels.right_panel_open { 1.0 } else { 0.0 }),
            workbench_sheet: Tween::settled(if init.workbench_framed { 1.0 } else { 0.0 }),
            left_tab_rule: Tween::settled(init.left_tab_idx as f32),
            right_tab_rule: Tween::settled(init.right_tab_idx as f32),
            modal_appear: Tween::settled(1.0),
            focus_veil: Tween::settled(1.0),
            focus_veil_armed_epoch: 0,
            scroll_glide: None,
            caret_glide: None,
            landing_pulse: None,
            focus_lamp: None,
            pane_focus: HashMap::new(),
        }
    }

    pub fn set_instant_mode(&mut self, instant: bool) {
        self.instant_mode = instant;
        if instant {
            self.snap_all_to_targets();
        }
    }

    pub fn is_instant_mode(&self) -> bool {
        self.instant_mode
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
        if reduce {
            self.snap_spatial_to_targets();
        }
    }

    pub fn is_reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    pub fn spatial_instant(&self) -> bool {
        self.instant_mode || self.reduce_motion
    }

    pub fn has_active(&self) -> bool {
        self.left_sidebar.is_active()
            || self.right_sidebar.is_active()
            || self.workbench_sheet.is_active()
            || self.left_tab_rule.is_active()
            || self.right_tab_rule.is_active()
            || self.modal_appear.is_active()
            || self.focus_veil.is_active()
            || self.scroll_glide.is_some()
            || self.caret_glide.is_some()
            || self.landing_pulse.is_some()
            || self.focus_lamp.is_some()
            || self.pane_focus.values().any(Tween::is_active)
    }

    fn snap_spatial_to_targets(&mut self) {
        self.left_sidebar.snap(self.left_sidebar.target());
        self.right_sidebar.snap(self.right_sidebar.target());
        self.workbench_sheet.snap(self.workbench_sheet.target());
        self.left_tab_rule.snap(self.left_tab_rule.target());
        self.right_tab_rule.snap(self.right_tab_rule.target());
        self.modal_appear.snap(1.0);
        self.scroll_glide = None;
        self.caret_glide = None;
        for tw in self.pane_focus.values_mut() {
            tw.snap(tw.target());
        }
        if !self.has_active() {
            self.last_frame = None;
        }
    }

    fn snap_all_to_targets(&mut self) {
        self.snap_spatial_to_targets();
        self.focus_veil.snap(self.focus_veil.target());
        self.focus_veil_armed_epoch = 0;
        self.landing_pulse = None;
        self.focus_lamp = None;
        self.last_frame = None;
    }

    pub fn advance_dt_ms(&mut self, dt_ms: f32) -> Option<(u64, f64)> {
        let step = dt_ms.clamp(0.0, MAX_FRAME_STEP_MS);
        self.left_sidebar.advance_ms(step);
        self.right_sidebar.advance_ms(step);
        self.workbench_sheet.advance_ms(step);
        self.left_tab_rule.advance_ms(step);
        self.right_tab_rule.advance_ms(step);
        self.modal_appear.advance_ms(step);
        self.focus_veil.advance_ms(step);
        for tw in self.pane_focus.values_mut() {
            tw.advance_ms(step);
        }

        let scroll_update = if let Some(ref mut sg) = self.scroll_glide {
            sg.elapsed_ms += step;
            let y = sg.current_y();
            let tab_id = sg.tab_id;
            if !sg.is_active() {
                self.scroll_glide = None;
            }
            Some((tab_id, y))
        } else {
            None
        };

        if let Some(ref mut cg) = self.caret_glide {
            cg.elapsed_ms += step;
            if cg.elapsed_ms >= cg.duration_ms {
                self.caret_glide = None;
            }
        }

        if let Some(ref mut lp) = self.landing_pulse {
            lp.elapsed_ms += step;
            if lp.elapsed_ms >= lp.duration_ms {
                self.landing_pulse = None;
            }
        }

        if let Some(ref mut fl) = self.focus_lamp {
            fl.elapsed_ms += step;
            if fl.elapsed_ms >= fl.duration_ms {
                self.focus_lamp = None;
            }
        }

        if !self.has_active() {
            self.last_frame = None;
        }

        scroll_update
    }

    pub fn advance(&mut self, now: Instant) -> Option<(u64, f64)> {
        let dt_ms = match self.last_frame {
            Some(prev) => (now.saturating_duration_since(prev).as_secs_f32() * 1000.0)
                .clamp(0.5, MAX_FRAME_STEP_MS),
            None => 16.0,
        };
        let out = self.advance_dt_ms(dt_ms);
        if self.has_active() {
            self.last_frame = Some(now);
        } else {
            self.last_frame = None;
        }
        out
    }

    pub fn set_left_sidebar(&mut self, open: bool) {
        let dur = if open {
            SIDEBAR_OPEN_MS
        } else {
            SIDEBAR_CLOSE_MS
        };
        self.left_sidebar
            .set_target(if open { 1.0 } else { 0.0 }, dur, self.spatial_instant());
    }

    pub fn set_right_sidebar(&mut self, open: bool) {
        let dur = if open {
            SIDEBAR_OPEN_MS
        } else {
            SIDEBAR_CLOSE_MS
        };
        self.right_sidebar
            .set_target(if open { 1.0 } else { 0.0 }, dur, self.spatial_instant());
    }

    pub fn set_workbench_sheet(&mut self, framed: bool) {
        let dur = if framed {
            SHEET_OPEN_MS
        } else {
            SHEET_CLOSE_MS
        };
        self.workbench_sheet.set_target(
            if framed { 1.0 } else { 0.0 },
            dur,
            self.spatial_instant(),
        );
    }

    pub fn set_left_tab_index(&mut self, idx: usize) {
        self.left_tab_rule
            .set_target(idx as f32, TAB_RULE_MS, self.spatial_instant());
    }

    pub fn set_right_tab_index(&mut self, idx: usize) {
        self.right_tab_rule
            .set_target(idx as f32, TAB_RULE_MS, self.spatial_instant());
    }

    pub fn trigger_modal_appear(&mut self) {
        self.modal_appear
            .restart_from(0.0, 1.0, MODAL_APPEAR_MS, self.spatial_instant());
    }

    pub fn start_scroll_glide(&mut self, tab_id: u64, from_y: f64, target_y: f64) -> f64 {
        if self.spatial_instant() || (target_y - from_y).abs() < 4.0 {
            self.scroll_glide = None;
            return target_y;
        }
        self.scroll_glide = Some(ScrollGlide {
            tab_id,
            from_y,
            target_y,
            elapsed_ms: 0.0,
            duration_ms: SCROLL_GLIDE_MS,
        });
        from_y
    }

    pub fn cancel_scroll_glide(&mut self, tab_id: Option<u64>) {
        let matches = match (self.scroll_glide, tab_id) {
            (Some(sg), Some(id)) => sg.tab_id == id,
            (Some(_), None) => true,
            _ => false,
        };
        if matches {
            self.scroll_glide = None;
            if !self.has_active() {
                self.last_frame = None;
            }
        }
    }

    pub fn active_scroll_glide(&self) -> Option<ScrollGlide> {
        self.scroll_glide
    }

    pub fn cancel_document_transient_motion(&mut self) {
        self.landing_pulse = None;
        self.caret_glide = None;
        self.focus_lamp = None;
        self.scroll_glide = None;
        if !self.has_active() {
            self.last_frame = None;
        }
    }

    pub fn begin_caret_glide(&mut self, pane_id: u64, from: Rect) {
        if self.spatial_instant() {
            self.caret_glide = None;
            return;
        }
        let start_from = match self.caret_glide {
            Some(prev) if prev.pane_id == pane_id => prev.resolve_draw_rect(from),
            _ => from,
        };
        self.caret_glide = Some(CaretGlide {
            pane_id,
            from: start_from,
            elapsed_ms: 0.0,
            duration_ms: CARET_GLIDE_MS,
        });
    }

    pub fn active_caret_glide(&self) -> Option<CaretGlide> {
        self.caret_glide
    }

    pub fn trigger_landing_pulse(&mut self, pane_id: u64, block_idx: usize) {
        if self.instant_mode {
            self.landing_pulse = None;
            return;
        }
        self.landing_pulse = Some(LandingPulse {
            pane_id,
            block_idx,
            elapsed_ms: 0.0,
            duration_ms: LANDING_PULSE_MS,
        });
    }

    pub fn active_landing_pulse(&self) -> Option<LandingPulse> {
        self.landing_pulse
    }

    pub fn trigger_focus_lamp(
        &mut self,
        pane_id: u64,
        outgoing_block: usize,
        incoming_block: usize,
    ) {
        if self.instant_mode || outgoing_block == incoming_block {
            self.focus_lamp = None;
            return;
        }
        self.focus_lamp = Some(FocusLampFade {
            pane_id,
            outgoing_block,
            incoming_block,
            elapsed_ms: 0.0,
            duration_ms: FOCUS_LAMP_MS,
        });
    }

    pub fn active_focus_lamp(&self) -> Option<FocusLampFade> {
        self.focus_lamp
    }

    pub fn sync_pane_focus(&mut self, focused_pane: u64, live_panes: &[u64]) {
        self.pane_focus.retain(|id, _| live_panes.contains(id));
        let single = live_panes.len() <= 1;
        let instant = self.spatial_instant();
        for &pane_id in live_panes {
            let target = if single || pane_id == focused_pane {
                1.0
            } else {
                0.0
            };
            self.pane_focus
                .entry(pane_id)
                .and_modify(|tw| tw.set_target(target, PANE_WASH_MS, instant))
                .or_insert_with(|| Tween::settled(target));
        }
    }

    pub fn pane_focus_value(&self, pane_id: u64, is_focused: bool) -> f32 {
        self.pane_focus
            .get(&pane_id)
            .map(Tween::value)
            .unwrap_or(if is_focused { 1.0 } else { 0.0 })
    }

    pub fn arm_focus_veil(&mut self) {
        if self.instant_mode || self.focus_veil.target() <= FOCUS_VEIL_DIM_ALPHA + 0.005 {
            return;
        }
        self.focus_veil_armed_epoch = self.focus_veil_armed_epoch.wrapping_add(1).max(1);
    }

    pub fn disarm_and_wake_focus_veil(&mut self) {
        self.focus_veil_armed_epoch = 0;
        self.focus_veil
            .set_target(1.0, FOCUS_VEIL_WAKE_MS, self.instant_mode);
    }

    pub fn on_focus_veil_timeout(&mut self, eligible_for_veil: bool) {
        self.focus_veil_armed_epoch = 0;
        if eligible_for_veil && !self.instant_mode {
            self.focus_veil
                .set_target(FOCUS_VEIL_DIM_ALPHA, FOCUS_VEIL_DIM_MS, false);
        } else {
            self.focus_veil
                .set_target(1.0, FOCUS_VEIL_WAKE_MS, self.instant_mode);
        }
    }

    pub fn focus_veil_armed_epoch(&self) -> Option<u64> {
        (self.focus_veil_armed_epoch > 0).then_some(self.focus_veil_armed_epoch)
    }

    pub fn focus_veil_needs_pointer_wake(&self) -> bool {
        self.focus_veil.target() < 0.995
    }

    pub fn canvas_motion_for_pane(
        &self,
        pane_id: u64,
        is_focused: bool,
        is_single_pane: bool,
        palette: ThemePalette,
    ) -> CanvasMotionParams {
        let caret_glide = self
            .caret_glide
            .filter(|cg| cg.pane_id == pane_id)
            .map(|cg| (cg.from, cg.progress()));
        let landing_pulse = self
            .landing_pulse
            .filter(|lp| lp.pane_id == pane_id)
            .map(|lp| (lp.block_idx, lp.alpha()))
            .filter(|(_, alpha)| *alpha > 0.005);
        let focus_lamp = self
            .focus_lamp
            .filter(|fl| fl.pane_id == pane_id)
            .map(|fl| (fl.outgoing_block, fl.incoming_block, fl.progress()));
        let surface_bg_override = if is_single_pane {
            None
        } else {
            let t = self.pane_focus_value(pane_id, is_focused);
            (t > 0.005 && t < 0.995).then(|| lerp_rgba(palette.paper_recessed, palette.paper, t))
        };
        CanvasMotionParams {
            caret_glide,
            landing_pulse,
            focus_lamp,
            surface_bg_override,
        }
    }

    pub fn check_invariants(&self) {
        self.left_sidebar.check_invariants();
        self.right_sidebar.check_invariants();
        self.workbench_sheet.check_invariants();
        self.left_tab_rule.check_invariants();
        self.right_tab_rule.check_invariants();
        self.modal_appear.check_invariants();
        self.focus_veil.check_invariants();
        assert!((0.0..=1.0).contains(&self.left_sidebar.value()));
        assert!((0.0..=1.0).contains(&self.right_sidebar.value()));
        assert!((0.0..=1.0).contains(&self.workbench_sheet.value()));
        assert!((0.0..=1.0).contains(&self.modal_appear.value()));
        assert!((0.0..=1.0).contains(&self.focus_veil.value()));
        for tw in self.pane_focus.values() {
            tw.check_invariants();
            assert!((0.0..=1.0).contains(&tw.value()));
        }
        if !self.has_active() {
            assert!(
                self.last_frame.is_none(),
                "settled MotionClock must clear last_frame"
            );
        }
    }
}
