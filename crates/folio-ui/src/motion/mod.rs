//! Zero-idle-CPU motion engine (`MotionClock`), easing curves, and canvas optical motion state.
//!
//! All transitions run strictly while [`MotionClock::has_active`] is `true`, driving
//! `iced::window::frames()` only during active motion so resting CPU usage stays `0.0%`.

mod kinetic;
mod parting;

pub use kinetic::{
    KineticScroll, TOUCH_FLING_CHAIN_WINDOW_MS, TOUCH_FLING_FRICTION_PER_SEC,
    TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC, TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC,
    TouchVelocityTracker, apply_flick_gain, combine_kinetic_velocity,
};
pub use parting::{
    BlockDragPartingSync, ResolvedDragDropTarget, WordStarRailSync, canonicalize_drag_drop_target,
};

use crate::render_list::{
    BlockPartingMotion, CanvasMotionParams, CanvasRangeFlash, DragGhostFrameParams, FlashKind,
    FlashScope, MAX_CANVAS_RANGE_FLASHES,
};
use parting::{ActiveDragParting, ActiveRailParting, ActiveWordStarFrameGlide};
use crate::theme::ThemePalette;
use folio_core::DocPos;
use folio_typo::Rect;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use crate::platform::Instant;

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
/// Live typing caret glide chase duration in milliseconds (single-character motion).
pub const CARET_GLIDE_MS: f32 = 65.0;
/// Exaggerated caret glide duration in milliseconds for `> 1 char` motions and selections.
pub const CARET_GLIDE_MACRO_MS: f32 = 145.0;
/// Euclidean caret distance threshold (logical pixels) beyond which micro glides snap.
pub const CARET_SNAP_DIST_PX: f32 = 260.0;
/// Euclidean caret distance threshold (logical pixels) beyond which macro glides snap.
pub const CARET_SNAP_DIST_MACRO_PX: f32 = 640.0;
/// Motion-delta faint yellow highlight fade duration in milliseconds.
pub const MOTION_DELTA_FLASH_MS: f32 = 220.0;
/// Selection-delta yellow-to-blue crossfade duration in milliseconds.
pub const SELECTION_DELTA_FLASH_MS: f32 = 280.0;
/// Completed action yellow area flash duration in milliseconds.
pub const ACTION_CHANGE_FLASH_MS: f32 = 320.0;
/// Drag-and-drop pocket opening / closing ease duration in milliseconds.
pub const DRAG_PARTING_MS: f32 = 150.0;
/// Translucent opacity of dragged block ghost preview inside the open drop pocket.
pub const DRAG_GHOST_OPACITY: f32 = 0.58;
/// WordStar perimeter-rail reveal open duration in milliseconds.
pub const WORDSTAR_RAIL_IN_MS: f32 = 210.0;
/// WordStar perimeter-rail hide duration in milliseconds.
pub const WORDSTAR_RAIL_OUT_MS: f32 = 150.0;
/// WordStar Selection Verbs strip open duration in milliseconds.
pub const WORDSTAR_SEL_ROW_IN_MS: f32 = 180.0;
/// WordStar Selection Verbs strip close duration in milliseconds.
pub const WORDSTAR_SEL_ROW_OUT_MS: f32 = 135.0;
/// Block-move vertical slide duration in milliseconds (`Ctrl+O` / `Ctrl+L`).
pub const WORDSTAR_BLOCK_SLIDE_MS: f32 = 155.0;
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

/// Minimal snapshot of cursor, selection, whole-block selection, and doc version for optical
/// delta classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorOpticalSnapshot {
    pub cursor: DocPos,
    pub selection: Option<Range<DocPos>>,
    pub selected_blocks: BTreeSet<usize>,
    pub doc_version: u64,
}

/// Pure optical feedback output derived from a `(before, after)` cursor/selection transition.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpticalTransition {
    pub macro_glide: bool,
    pub flashes: Vec<(FlashScope, FlashKind)>,
}

fn count_chars_in_slice(text: &str, lo: usize, hi: usize) -> usize {
    let len = text.len();
    let mut a = lo.min(len);
    let mut b = hi.min(len);
    while a > 0 && !text.is_char_boundary(a) {
        a -= 1;
    }
    while b < len && !text.is_char_boundary(b) {
        b += 1;
    }
    if a >= b {
        0
    } else {
        text[a..b].chars().count()
    }
}

fn push_inline_diff_flashes(
    start: DocPos,
    end: DocPos,
    kind: FlashKind,
    block_text_for: &impl Fn(usize) -> String,
    out: &mut Vec<(FlashScope, FlashKind)>,
) -> usize {
    if start >= end {
        return 0;
    }
    if start.block == end.block {
        let text = block_text_for(start.block);
        let chars = count_chars_in_slice(&text, start.offset, end.offset);
        if start.offset < end.offset {
            out.push((
                FlashScope::InlineRange {
                    block_idx: start.block,
                    start_byte: start.offset,
                    end_byte: end.offset,
                },
                kind,
            ));
        }
        return chars;
    }
    let first_text = block_text_for(start.block);
    if start.offset < first_text.len() {
        out.push((
            FlashScope::InlineRange {
                block_idx: start.block,
                start_byte: start.offset,
                end_byte: first_text.len(),
            },
            kind,
        ));
    }
    if end.block > start.block + 1 {
        out.push((
            FlashScope::WholeBlocks {
                first_block: start.block + 1,
                last_block: end.block - 1,
            },
            kind,
        ));
    }
    if end.offset > 0 {
        out.push((
            FlashScope::InlineRange {
                block_idx: end.block,
                start_byte: 0,
                end_byte: end.offset,
            },
            kind,
        ));
    }
    2
}

fn classify_selection_addition(
    before: &CursorOpticalSnapshot,
    after: &CursorOpticalSnapshot,
    block_text_for: &impl Fn(usize) -> String,
    visual_line_changed: bool,
) -> OpticalTransition {
    let mut out = OpticalTransition::default();

    let added_blocks: Vec<usize> = after
        .selected_blocks
        .difference(&before.selected_blocks)
        .copied()
        .collect();
    if let (Some(&first_block), Some(&last_block)) = (added_blocks.first(), added_blocks.last()) {
        out.macro_glide = true;
        out.flashes.push((
            FlashScope::WholeBlocks {
                first_block,
                last_block,
            },
            FlashKind::SelectionDeltaCrossfade,
        ));
        return out;
    }

    let Some(ref a) = after.selection else {
        return out;
    };
    if a.start >= a.end {
        return out;
    }
    let delta: Option<(DocPos, DocPos)> = match &before.selection {
        None => Some((a.start, a.end)),
        Some(b) => {
            if a.start >= b.start && a.end <= b.end {
                None
            } else if a.start == b.start && a.end > b.end {
                Some((b.end, a.end))
            } else if a.end == b.end && a.start < b.start {
                Some((a.start, b.start))
            } else {
                Some((a.start, a.end))
            }
        }
    };
    let Some((d_start, d_end)) = delta else {
        return out;
    };
    let mut candidate_flashes = Vec::new();
    let chars = push_inline_diff_flashes(
        d_start,
        d_end,
        FlashKind::SelectionDeltaCrossfade,
        block_text_for,
        &mut candidate_flashes,
    );
    if chars > 1 || visual_line_changed || d_start.block != d_end.block {
        out.macro_glide = true;
        out.flashes = candidate_flashes;
    }
    out
}

/// Pure, deterministic classifier mapping `(before, after)` cursor/selection state to macro
/// caret glide intensity and canvas highlight flashes.
pub fn classify_optical_transition(
    before: &CursorOpticalSnapshot,
    after: &CursorOpticalSnapshot,
    block_text_for: impl Fn(usize) -> String,
    visual_line_changed: bool,
) -> OpticalTransition {
    if before.doc_version != after.doc_version {
        return OpticalTransition::default();
    }
    if after.selection.is_some() || !after.selected_blocks.is_empty() {
        return classify_selection_addition(before, after, &block_text_for, visual_line_changed);
    }
    if before.cursor == after.cursor {
        return OpticalTransition::default();
    }
    let (lo, hi) = if before.cursor <= after.cursor {
        (before.cursor, after.cursor)
    } else {
        (after.cursor, before.cursor)
    };
    let mut candidate_flashes = Vec::new();
    let chars = push_inline_diff_flashes(
        lo,
        hi,
        FlashKind::MotionDelta,
        &block_text_for,
        &mut candidate_flashes,
    );
    if chars > 1 || visual_line_changed || lo.block != hi.block {
        OpticalTransition {
            macro_glide: true,
            flashes: candidate_flashes,
        }
    } else {
        OpticalTransition::default()
    }
}

/// Short gliding caret chase between consecutive cursor positions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretGlide {
    pub pane_id: u64,
    pub from: Rect,
    pub macro_glide: bool,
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
        resolve_caret_glide_rect_with_snap(self.from, target, self.progress(), self.macro_glide)
    }
}

/// Resolves the drawn caret rectangle for a glide from `from` to `target` at eased progress `t`,
/// snapping immediately to `target` when Euclidean distance exceeds [`CARET_SNAP_DIST_PX`].
pub fn resolve_caret_glide_rect(from: Rect, target: Rect, t: f32) -> Rect {
    resolve_caret_glide_rect_with_snap(from, target, t, false)
}

/// Resolves the drawn caret rectangle using [`CARET_SNAP_DIST_MACRO_PX`] for `> 1 char` macro
/// glides and [`CARET_SNAP_DIST_PX`] for single-character glides.
pub fn resolve_caret_glide_rect_with_snap(
    from: Rect,
    target: Rect,
    t: f32,
    macro_glide: bool,
) -> Rect {
    let snap_px = if macro_glide {
        CARET_SNAP_DIST_MACRO_PX
    } else {
        CARET_SNAP_DIST_PX
    };
    let dist = (target.x - from.x).hypot(target.y - from.y);
    if !dist.is_finite() || dist > snap_px || t >= 1.0 {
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

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveRangeFlash {
    pane_id: u64,
    scope: FlashScope,
    kind: FlashKind,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl ActiveRangeFlash {
    fn progress(&self) -> f32 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return 0.0;
        }
        let u = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        (1.0 - ease_out_expo(u)).clamp(0.0, 1.0)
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
    last_advanced_at: Option<Instant>,
    pub left_sidebar: Tween,
    pub right_sidebar: Tween,
    pub workbench_sheet: Tween,
    pub left_tab_rule: Tween,
    pub right_tab_rule: Tween,
    pub modal_appear: Tween,
    pub focus_veil: Tween,
    focus_veil_armed_epoch: u64,
    scroll_glide: Option<ScrollGlide>,
    kinetic_scroll: Option<KineticScroll>,
    interrupted_kinetic: Option<(u64, f32, Instant)>,
    caret_glide: Option<CaretGlide>,
    landing_pulse: Option<LandingPulse>,
    focus_lamp: Option<FocusLampFade>,
    range_flashes: Vec<ActiveRangeFlash>,
    drag_parting: Option<ActiveDragParting>,
    rail_parting: Option<ActiveRailParting>,
    pane_focus: HashMap<u64, Tween>,
}

impl MotionClock {
    pub fn new(init: MotionClockInit) -> Self {
        Self {
            instant_mode: init.instant_mode,
            reduce_motion: init.reduce_motion,
            last_frame: None,
            last_advanced_at: None,
            left_sidebar: Tween::settled(if init.panels.outline_open { 1.0 } else { 0.0 }),
            right_sidebar: Tween::settled(if init.panels.right_panel_open { 1.0 } else { 0.0 }),
            workbench_sheet: Tween::settled(if init.workbench_framed { 1.0 } else { 0.0 }),
            left_tab_rule: Tween::settled(init.left_tab_idx as f32),
            right_tab_rule: Tween::settled(init.right_tab_idx as f32),
            modal_appear: Tween::settled(1.0),
            focus_veil: Tween::settled(1.0),
            focus_veil_armed_epoch: 0,
            scroll_glide: None,
            kinetic_scroll: None,
            interrupted_kinetic: None,
            caret_glide: None,
            landing_pulse: None,
            focus_lamp: None,
            range_flashes: Vec::new(),
            drag_parting: None,
            rail_parting: None,
            pane_focus: HashMap::new(),
        }
    }

    fn clear_frame_timestamps_if_settled(&mut self) {
        if !self.has_active() {
            self.last_frame = None;
            self.last_advanced_at = None;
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

    /// Returns the last `RedrawRequested` timestamp consumed by [`Self::advance`] while active.
    #[must_use]
    pub const fn last_advanced_at(&self) -> Option<Instant> {
        self.last_advanced_at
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
            || self.kinetic_scroll.is_some()
            || self.caret_glide.is_some()
            || self.landing_pulse.is_some()
            || self.focus_lamp.is_some()
            || !self.range_flashes.is_empty()
            || self.drag_parting.as_ref().is_some_and(ActiveDragParting::is_animating)
            || self.rail_parting.as_ref().is_some_and(ActiveRailParting::is_animating)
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
        self.kinetic_scroll = None;
        self.interrupted_kinetic = None;
        self.caret_glide = None;
        if let Some(ref mut dp) = self.drag_parting {
            dp.snap_spatial();
        }
        if let Some(ref mut rp) = self.rail_parting {
            rp.snap_spatial();
        }
        for tw in self.pane_focus.values_mut() {
            tw.snap(tw.target());
        }
        self.clear_frame_timestamps_if_settled();
    }

    fn snap_all_to_targets(&mut self) {
        self.snap_spatial_to_targets();
        self.focus_veil.snap(self.focus_veil.target());
        self.focus_veil_armed_epoch = 0;
        self.landing_pulse = None;
        self.focus_lamp = None;
        self.range_flashes.clear();
        self.last_frame = None;
        self.last_advanced_at = None;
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
        } else if let Some(ref mut ks) = self.kinetic_scroll {
            let tab_id = ks.tab_id;
            let (y, still_active) = ks.advance_ms(step);
            if !still_active {
                self.kinetic_scroll = None;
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

        self.range_flashes.retain_mut(|rf| {
            rf.elapsed_ms += step;
            rf.elapsed_ms < rf.duration_ms
        });

        if let Some(ref mut dp) = self.drag_parting {
            dp.advance_ms(step);
        }
        if let Some(ref mut rp) = self.rail_parting {
            rp.advance_ms(step);
            if !rp.is_animating() && !rp.is_visible() {
                self.rail_parting = None;
            }
        }

        self.clear_frame_timestamps_if_settled();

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
            self.last_advanced_at = Some(now);
        } else {
            self.last_frame = None;
            self.last_advanced_at = None;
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
        self.kinetic_scroll = None;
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

    pub fn pause_kinetic_scroll_for_touch(&mut self, tab_id: u64, now: Instant) {
        if let Some(ks) = self.kinetic_scroll
            && ks.tab_id == tab_id
        {
            self.interrupted_kinetic = Some((tab_id, ks.velocity_px_per_sec, now));
            self.kinetic_scroll = None;
            self.clear_frame_timestamps_if_settled();
        }
        self.cancel_scroll_glide_only(Some(tab_id));
    }

    fn cancel_scroll_glide_only(&mut self, tab_id: Option<u64>) {
        let glide_matches = match (self.scroll_glide, tab_id) {
            (Some(sg), Some(id)) => sg.tab_id == id,
            (Some(_), None) => true,
            _ => false,
        };
        if glide_matches {
            self.scroll_glide = None;
            self.clear_frame_timestamps_if_settled();
        }
    }

    pub fn start_kinetic_scroll(
        &mut self,
        tab_id: u64,
        scroll_y: f64,
        max_scroll_y: f64,
        velocity_px_per_sec: f32,
    ) {
        self.scroll_glide = None;
        let now = Instant::now();
        let interrupted = self
            .interrupted_kinetic
            .take()
            .filter(|&(prev_tab, _, ts)| {
                prev_tab == tab_id
                    && now.saturating_duration_since(ts)
                        <= crate::platform::Duration::from_millis(TOUCH_FLING_CHAIN_WINDOW_MS)
            })
            .map(|(_, vel, _)| vel);
        if self.spatial_instant() || !velocity_px_per_sec.is_finite() || max_scroll_y <= 0.0 {
            self.kinetic_scroll = None;
            return;
        }
        let gained = apply_flick_gain(velocity_px_per_sec);
        let stacked = combine_kinetic_velocity(interrupted, gained);
        self.kinetic_scroll = Some(KineticScroll {
            tab_id,
            scroll_y: scroll_y.clamp(0.0, max_scroll_y),
            max_scroll_y,
            velocity_px_per_sec: stacked,
        });
        if self.last_frame.is_none() {
            self.last_frame = Some(now);
        }
    }

    pub fn active_kinetic_scroll(&self) -> Option<KineticScroll> {
        self.kinetic_scroll
    }

    pub fn cancel_scroll_glide(&mut self, tab_id: Option<u64>) {
        let glide_matches = match (self.scroll_glide, tab_id) {
            (Some(sg), Some(id)) => sg.tab_id == id,
            (Some(_), None) => true,
            _ => false,
        };
        let kinetic_matches = match (self.kinetic_scroll, tab_id) {
            (Some(ks), Some(id)) => ks.tab_id == id,
            (Some(_), None) => true,
            _ => false,
        };
        if glide_matches {
            self.scroll_glide = None;
        }
        if kinetic_matches {
            self.kinetic_scroll = None;
        }
        if glide_matches || kinetic_matches {
            self.clear_frame_timestamps_if_settled();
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
        self.kinetic_scroll = None;
        self.range_flashes.clear();
        self.drag_parting = None;
        self.rail_parting = None;
        self.clear_frame_timestamps_if_settled();
    }

    pub fn begin_caret_glide(&mut self, pane_id: u64, from: Rect) {
        self.begin_caret_glide_with_style(pane_id, from, false);
    }

    pub fn begin_caret_glide_with_style(&mut self, pane_id: u64, from: Rect, macro_glide: bool) {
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
            macro_glide,
            elapsed_ms: 0.0,
            duration_ms: if macro_glide {
                CARET_GLIDE_MACRO_MS
            } else {
                CARET_GLIDE_MS
            },
        });
    }

    pub fn trigger_range_flash(&mut self, pane_id: u64, scope: FlashScope, kind: FlashKind) {
        if self.instant_mode {
            return;
        }
        let duration_ms = match kind {
            FlashKind::MotionDelta => MOTION_DELTA_FLASH_MS,
            FlashKind::SelectionDeltaCrossfade => SELECTION_DELTA_FLASH_MS,
            FlashKind::ActionChange => ACTION_CHANGE_FLASH_MS,
        };
        self.range_flashes
            .retain(|f| !(f.pane_id == pane_id && f.scope == scope && f.kind == kind));
        if self.range_flashes.len() >= MAX_CANVAS_RANGE_FLASHES {
            self.range_flashes.remove(0);
        }
        self.range_flashes.push(ActiveRangeFlash {
            pane_id,
            scope,
            kind,
            elapsed_ms: 0.0,
            duration_ms,
        });
    }

    pub fn active_range_flashes(
        &self,
        pane_id: u64,
    ) -> [Option<CanvasRangeFlash>; MAX_CANVAS_RANGE_FLASHES] {
        let mut out = [None; MAX_CANVAS_RANGE_FLASHES];
        let mut slot = 0;
        for rf in &self.range_flashes {
            if rf.pane_id != pane_id || slot >= MAX_CANVAS_RANGE_FLASHES {
                continue;
            }
            let progress = rf.progress();
            if progress > 0.005 {
                out[slot] = Some(CanvasRangeFlash {
                    scope: rf.scope,
                    kind: rf.kind,
                    progress,
                });
                slot += 1;
            }
        }
        out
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
        let caret_glide_macro = self
            .caret_glide
            .is_some_and(|cg| cg.pane_id == pane_id && cg.macro_glide);
        let range_flashes = self.active_range_flashes(pane_id);
        let block_parting = self.active_block_parting(pane_id);
        let drag_ghost = self.active_drag_ghost(pane_id);
        CanvasMotionParams {
            caret_glide,
            caret_glide_macro,
            landing_pulse,
            focus_lamp,
            surface_bg_override,
            range_flashes,
            block_parting,
            drag_ghost,
        }
    }

    /// Updates eased drag-and-drop block parting and ghost state from a full target snapshot.
    ///
    /// When a drag starts inside its own contiguous home slot (`sync.is_home_slot`), the source
    /// slot and home pocket initialize settled (`1.0`) so neighboring blocks stay completely still
    /// while the lifted ghost appears in place.
    pub fn sync_block_drag_parting_target(&mut self, sync: BlockDragPartingSync<'_>) {
        let instant = self.spatial_instant();
        match self.drag_parting {
            Some(ref mut existing) if existing.pane_id == sync.pane_id => {
                existing.update_from_sync(sync, instant);
            }
            _ => {
                self.drag_parting = Some(ActiveDragParting::new_for_sync(sync, instant));
            }
        }
    }

    /// Updates eased drag-and-drop block parting and ghost state for `pane_id`.
    pub fn sync_block_drag_parting(
        &mut self,
        pane_id: u64,
        source_spans: &[(usize, f32)],
        drop_target: Option<(usize, f32)>,
        total_ghost_height_px: f32,
    ) {
        self.sync_block_drag_parting_target(BlockDragPartingSync {
            pane_id,
            source_spans,
            drop_target,
            total_ghost_height_px,
            is_home_slot: false,
        });
    }

    /// Clears any active drag-and-drop parting/ghost immediately (on drop commit or cancel).
    pub fn clear_block_drag_parting(&mut self) {
        self.drag_parting = None;
        self.clear_frame_timestamps_if_settled();
    }

    /// Synchronizes WordStar command-rail parting, independent Selection Verbs and Action Deck
    /// visibility, and cursor-paced block-to-block HUD frame gliding.
    pub fn sync_wordstar_rail_parting(&mut self, sync: WordStarRailSync) {
        let instant = self.spatial_instant();
        let any_visible = sync.full_visible || sync.sel_visible || sync.deck_visible;
        if !any_visible && self.rail_parting.is_none() {
            return;
        }
        let glide_duration_ms = self
            .caret_glide
            .filter(|cg| cg.pane_id == sync.pane_id)
            .map_or(CARET_GLIDE_MACRO_MS, |cg| cg.duration_ms);
        let rp = match self.rail_parting {
            Some(ref mut existing) if existing.pane_id == sync.pane_id => existing,
            _ => {
                if !any_visible {
                    self.rail_parting = None;
                    return;
                }
                self.rail_parting = Some(ActiveRailParting {
                    pane_id: sync.pane_id,
                    frame_range: sync.frame_range,
                    reveal: Tween::settled(0.0),
                    sel_row: Tween::settled(0.0),
                    deck_row: Tween::settled(0.0),
                    block_slide: Tween::settled(0.0),
                    frame_glide: None,
                });
                self.rail_parting.as_mut().expect("just inserted")
            }
        };
        if any_visible {
            let prev_range = rp.frame_range;
            if prev_range != sync.frame_range {
                if !instant
                    && rp.is_visible()
                    && let Some(from_doc_frame) = sync.from_doc_frame
                {
                    rp.frame_glide = Some(ActiveWordStarFrameGlide {
                        prev_range,
                        from_doc_frame,
                        elapsed_ms: 0.0,
                        duration_ms: glide_duration_ms.max(1.0),
                    });
                } else {
                    rp.frame_glide = None;
                }
                rp.frame_range = sync.frame_range;
            }
        }
        let deck_dur = if sync.deck_visible {
            if rp.reveal.value() > 0.5 {
                WORDSTAR_SEL_ROW_IN_MS
            } else {
                WORDSTAR_RAIL_IN_MS
            }
        } else if sync.full_visible {
            WORDSTAR_SEL_ROW_OUT_MS
        } else {
            WORDSTAR_RAIL_OUT_MS
        };
        rp.reveal.set_target(
            if sync.full_visible { 1.0 } else { 0.0 },
            if sync.full_visible {
                WORDSTAR_RAIL_IN_MS
            } else {
                WORDSTAR_RAIL_OUT_MS
            },
            instant,
        );
        rp.sel_row.set_target(
            if sync.sel_visible { 1.0 } else { 0.0 },
            if sync.sel_visible {
                WORDSTAR_SEL_ROW_IN_MS
            } else {
                WORDSTAR_SEL_ROW_OUT_MS
            },
            instant,
        );
        rp.deck_row
            .set_target(if sync.deck_visible { 1.0 } else { 0.0 }, deck_dur, instant);
        if !rp.is_animating() && !rp.is_visible() {
            self.rail_parting = None;
        }
    }

    /// Triggers an eased vertical slide on the active framed block(s) after `Ctrl+O` / `Ctrl+L`.
    pub fn trigger_wordstar_block_slide(
        &mut self,
        pane_id: u64,
        frame_range: (usize, usize),
        from_delta_y: f32,
    ) {
        if self.spatial_instant() || from_delta_y.abs() < 1.0 {
            return;
        }
        let rp = self.rail_parting.get_or_insert_with(|| ActiveRailParting {
            pane_id,
            frame_range,
            reveal: Tween::settled(0.0),
            sel_row: Tween::settled(0.0),
            deck_row: Tween::settled(0.0),
            block_slide: Tween::settled(0.0),
            frame_glide: None,
        });
        rp.pane_id = pane_id;
        rp.frame_range = frame_range;
        rp.frame_glide = None;
        rp.block_slide
            .restart_from(from_delta_y, 0.0, WORDSTAR_BLOCK_SLIDE_MS, false);
    }

    /// Returns the currently tracked WordStar framed block range for `pane_id` while visible.
    #[must_use]
    pub fn wordstar_frame_range(&self, pane_id: u64) -> Option<(usize, usize)> {
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id && r.is_visible())
            .map(|r| r.frame_range)
    }

    /// Current eased vertical slide offset (logical px) on the framed block(s) during `Ctrl+O`/`Ctrl+L`.
    #[must_use]
    pub fn wordstar_focus_offset_y(&self, pane_id: u64) -> f32 {
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id)
            .map_or(0.0, |r| r.block_slide.value())
    }

    /// Resolves the live WordStar HUD frame rectangle `(x, y, width, height)` in window coordinates,
    /// gliding smoothly from the previous block's frame at the same `ease_out_expo` pace as
    /// [`CaretGlide`] while a block-to-block transition is active.
    #[must_use]
    pub fn resolve_wordstar_hud_frame(
        &self,
        pane_id: u64,
        target_frame: (f32, f32, f32, f32),
        pane_origin: (f32, f32),
        scroll_y: f32,
    ) -> (f32, f32, f32, f32) {
        let Some(fg) = self
            .rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id)
            .and_then(|r| r.frame_glide)
        else {
            return target_frame;
        };
        let u = fg.progress();
        if u >= 1.0 {
            return target_frame;
        }
        let from_x = pane_origin.0 + fg.from_doc_frame.0;
        let from_y = pane_origin.1 + (fg.from_doc_frame.1 - scroll_y);
        let from_w = fg.from_doc_frame.2;
        let from_h = fg.from_doc_frame.3;
        if (target_frame.1 - from_y).abs() > CARET_SNAP_DIST_MACRO_PX {
            return target_frame;
        }
        (
            from_x + (target_frame.0 - from_x) * u,
            from_y + (target_frame.1 - from_y) * u,
            from_w + (target_frame.2 - from_w) * u,
            from_h + (target_frame.3 - from_h) * u,
        )
    }

    /// Current WordStar perimeter-rail reveal progress in `[0.0, 1.0]` for `pane_id`.
    #[must_use]
    pub fn wordstar_reveal_progress(&self, pane_id: u64) -> f32 {
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id)
            .map_or(0.0, |r| r.reveal.value().clamp(0.0, 1.0))
    }

    /// Current WordStar Blue selection-verbs deck reveal progress in `[0.0, 1.0]` for `pane_id`.
    #[must_use]
    pub fn wordstar_sel_deck_progress(&self, pane_id: u64) -> f32 {
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id)
            .map_or(0.0, |r| r.sel_row.value().clamp(0.0, 1.0))
    }

    /// Current WordStar Teal always-on Action Deck reveal progress in `[0.0, 1.0]` for `pane_id`.
    #[must_use]
    pub fn wordstar_deck_progress(&self, pane_id: u64) -> f32 {
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id)
            .map_or(0.0, |r| r.deck_row.value().clamp(0.0, 1.0))
    }

    /// Returns the active [`BlockPartingMotion`] for `pane_id`, preferring drag parting when active.
    pub fn active_block_parting(&self, pane_id: u64) -> Option<BlockPartingMotion> {
        if let Some(dp) = self.drag_parting.as_ref().filter(|d| d.pane_id == pane_id) {
            return Some(dp.to_block_parting());
        }
        self.rail_parting
            .as_ref()
            .filter(|r| r.pane_id == pane_id && r.is_visible())
            .map(ActiveRailParting::to_block_parting)
    }

    /// Returns the active [`DragGhostFrameParams`] for `pane_id`, if any.
    pub fn active_drag_ghost(&self, pane_id: u64) -> Option<DragGhostFrameParams> {
        let dp = self.drag_parting.as_ref().filter(|d| d.pane_id == pane_id)?;
        let parting = dp.to_block_parting();
        dp.to_drag_ghost(&parting)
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
        assert!(self.range_flashes.len() <= MAX_CANVAS_RANGE_FLASHES);
        for rf in &self.range_flashes {
            assert!(rf.elapsed_ms.is_finite() && rf.elapsed_ms >= 0.0);
            assert!(rf.duration_ms.is_finite() && rf.duration_ms > 0.0);
            let p = rf.progress();
            assert!(p.is_finite() && (0.0..=1.0).contains(&p));
        }
        if let Some(ref ks) = self.kinetic_scroll {
            ks.check_invariants();
        }
        if let Some(ref dp) = self.drag_parting {
            dp.check_invariants();
        }
        if let Some(ref rp) = self.rail_parting {
            rp.check_invariants();
        }
        if !self.has_active() {
            assert!(
                self.last_frame.is_none() && self.last_advanced_at.is_none(),
                "settled MotionClock must clear last_frame and last_advanced_at"
            );
        }
    }
}
