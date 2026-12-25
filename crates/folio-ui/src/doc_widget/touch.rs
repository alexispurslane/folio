//! Touch gesture recognition, kinetic fling velocity estimation, and selection drag handle
//! hit-testing for `DocumentWidget`.

use super::{DocumentSignal, DocumentViewSnapshot, PendingFocus};
use crate::render_list::SelectionHandleEndpoints;
use folio_typo::Rect;
use iced::touch;
use iced::{Point, Rectangle, mouse};
use crate::platform::{Duration, Instant};

/// Maximum finger movement in logical pixels before a pending tap becomes a vertical pan scroll.
pub const TOUCH_SLOP_PX: f32 = 8.0;
/// Hold duration in milliseconds before a stationary touch selects the word under the finger.
pub const TOUCH_LONG_PRESS_MS: u64 = 500;
/// Maximum interval in milliseconds between consecutive taps in a double- or triple-tap streak.
pub const TOUCH_MULTI_TAP_MS: u64 = 350;
/// Maximum distance in logical pixels between consecutive taps in a double- or triple-tap streak.
pub const TOUCH_MULTI_TAP_RADIUS_PX: f32 = 24.0;
/// Width and height of each selection handle's touch hit target in logical pixels.
pub const TOUCH_HANDLE_HIT_SIZE_PX: f32 = 44.0;
/// Minimum vertical release velocity in logical pixels per second to trigger kinetic fling scroll.
pub const TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC: f32 = 120.0;
/// Maximum vertical fling speed in logical pixels per second.
pub const TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC: f32 = 4200.0;
/// Diameter of the visible circular selection drag handle knob in logical pixels.
pub const TOUCH_HANDLE_KNOB_DIAMETER_PX: f32 = 14.0;
/// Vertical gap between caret bottom and knob center in logical pixels.
pub const TOUCH_HANDLE_STEM_DROP_PX: f32 = 8.0;
/// Maximum silence since last move event before release velocity decays to zero.
const TOUCH_FLING_MAX_STALE_MS: u64 = 120;

/// Which endpoint of an intra-block selection a touch handle controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectionHandleKind {
    Start,
    End,
}

/// Returns the viewport-local knob center `(cx, cy)` for `which` handle.
pub fn selection_handle_knob_center(caret: Rect, which: SelectionHandleKind) -> (f32, f32) {
    let r = TOUCH_HANDLE_KNOB_DIAMETER_PX * 0.5;
    let cx = match which {
        SelectionHandleKind::Start => caret.x - r * 0.45,
        SelectionHandleKind::End => caret.x + caret.width.max(2.0) + r * 0.45,
    };
    let cy = caret.y + caret.height.max(14.0) + TOUCH_HANDLE_STEM_DROP_PX;
    (cx, cy)
}

/// Returns the generous `44x44 px` touch hit rectangle centered on `which` selection handle.
pub fn selection_handle_hit_rect(caret: Rect, which: SelectionHandleKind) -> Rect {
    let (cx, cy) = selection_handle_knob_center(caret, which);
    let half = TOUCH_HANDLE_HIT_SIZE_PX * 0.5;
    Rect {
        x: cx - half,
        y: cy - half,
        width: TOUCH_HANDLE_HIT_SIZE_PX,
        height: TOUCH_HANDLE_HIT_SIZE_PX,
    }
}

/// Returns the nearest selection handle whose `44x44 px` hit target contains `(local_x, local_y)`.
pub fn hit_test_selection_handle(
    handles: SelectionHandleEndpoints,
    local_x: f32,
    local_y: f32,
) -> Option<SelectionHandleKind> {
    let start_rect = selection_handle_hit_rect(handles.start_caret, SelectionHandleKind::Start);
    let end_rect = selection_handle_hit_rect(handles.end_caret, SelectionHandleKind::End);
    let contains = |r: Rect| {
        local_x >= r.x && local_x <= r.x + r.width && local_y >= r.y && local_y <= r.y + r.height
    };
    let in_start = contains(start_rect);
    let in_end = contains(end_rect);
    match (in_start, in_end) {
        (true, false) => Some(SelectionHandleKind::Start),
        (false, true) => Some(SelectionHandleKind::End),
        (true, true) => {
            let (sx, sy) = selection_handle_knob_center(handles.start_caret, SelectionHandleKind::Start);
            let (ex, ey) = selection_handle_knob_center(handles.end_caret, SelectionHandleKind::End);
            let ds = (local_x - sx).hypot(local_y - sy);
            let de = (local_x - ex).hypot(local_y - ey);
            if ds <= de {
                Some(SelectionHandleKind::Start)
            } else {
                Some(SelectionHandleKind::End)
            }
        }
        (false, false) => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TouchMode {
    #[default]
    Idle,
    PendingTap {
        hold_seq: u64,
    },
    Scrolling,
    LongPressSelecting,
    DraggingHandle {
        which: SelectionHandleKind,
    },
}

/// Signals and widget flags emitted by processing one `Event::Touch` on `DocumentWidget`.
#[derive(Debug, Default)]
pub(super) struct TouchOutput {
    pub(super) signals: Vec<DocumentSignal>,
    pub(super) capture: bool,
    pub(super) redraw: bool,
    pub(super) pending_focus: Option<PendingFocus>,
}

/// Ephemeral touch tracking state kept inside `DocWidgetState`.
#[derive(Debug, Default)]
pub(super) struct TouchGestureState {
    active_finger: Option<touch::Finger>,
    mode: TouchMode,
    start_local: Point,
    last_local: Point,
    last_move_time: Option<Instant>,
    velocity_y_px_per_sec: f32,
    next_hold_seq: u64,
    last_tap_time: Option<Instant>,
    last_tap_local: Point,
    tap_streak: u8,
}

pub(super) struct TouchInputCtx<'a> {
    pub(super) pane_id: u64,
    pub(super) bounds: Rectangle,
    pub(super) view: &'a DocumentViewSnapshot,
    pub(super) is_focused: bool,
    pub(super) now: Instant,
}

impl TouchGestureState {
    pub(super) fn reset(&mut self) {
        self.active_finger = None;
        self.mode = TouchMode::Idle;
        self.last_move_time = None;
        self.velocity_y_px_per_sec = 0.0;
    }

    pub(super) fn handle_event(&mut self, event: touch::Event, ctx: TouchInputCtx<'_>) -> TouchOutput {
        match event {
            touch::Event::FingerPressed { id, position } => self.on_press(id, position, ctx),
            touch::Event::FingerMoved { id, position } => self.on_move(id, position, ctx),
            touch::Event::FingerLifted { id, position } => self.on_lift(id, position, ctx),
            touch::Event::FingerLost { id, .. } => self.on_lost(id, ctx.pane_id),
        }
    }

    fn on_press(&mut self, id: touch::Finger, position: Point, ctx: TouchInputCtx<'_>) -> TouchOutput {
        if self.active_finger.is_some() {
            return TouchOutput::default();
        }
        let mut out = TouchOutput::default();
        if !ctx.bounds.contains(position) {
            if ctx.is_focused {
                out.pending_focus = Some(PendingFocus::Blurred);
                out.signals.push(DocumentSignal::Blurred {
                    pane_id: ctx.pane_id,
                });
                out.redraw = true;
            }
            return out;
        }
        let local = Point::new(position.x - ctx.bounds.x, position.y - ctx.bounds.y);
        self.active_finger = Some(id);
        self.start_local = local;
        self.last_local = local;
        self.last_move_time = Some(ctx.now);
        self.velocity_y_px_per_sec = 0.0;
        out.capture = true;
        out.redraw = true;
        out.pending_focus = Some(PendingFocus::Focused);

        if ctx.view.touch_selection_active
            && let Some(handles) = ctx.view.last_selection_handles
            && let Some(which) = hit_test_selection_handle(handles, local.x, local.y)
        {
            self.mode = TouchMode::DraggingHandle { which };
            out.signals.push(DocumentSignal::TouchHandleDragStarted {
                pane_id: ctx.pane_id,
                which,
            });
            return out;
        }

        self.next_hold_seq = self.next_hold_seq.wrapping_add(1).max(1);
        let seq = self.next_hold_seq;
        self.mode = TouchMode::PendingTap { hold_seq: seq };
        out.signals.push(DocumentSignal::TouchHoldStarted {
            pane_id: ctx.pane_id,
            seq,
            local_x: local.x,
            local_y: local.y,
            window_x: position.x,
            window_y: position.y,
            viewport_width: ctx.bounds.width,
        });
        out
    }

    fn on_move(&mut self, id: touch::Finger, position: Point, ctx: TouchInputCtx<'_>) -> TouchOutput {
        if self.active_finger != Some(id) {
            return TouchOutput::default();
        }
        let local = Point::new(position.x - ctx.bounds.x, position.y - ctx.bounds.y);
        let mut out = TouchOutput {
            capture: true,
            redraw: true,
            ..TouchOutput::default()
        };

        if let TouchMode::PendingTap { hold_seq } = self.mode {
            if ctx.view.touch_long_press_fired_seq == Some(hold_seq) {
                self.mode = TouchMode::LongPressSelecting;
            } else if local.distance(self.start_local) > TOUCH_SLOP_PX {
                out.signals.push(DocumentSignal::TouchHoldCancelled {
                    pane_id: ctx.pane_id,
                    seq: hold_seq,
                });
                self.mode = TouchMode::Scrolling;
            } else {
                return TouchOutput::default();
            }
        }

        match self.mode {
            TouchMode::Scrolling => {
                let delta_y = local.y - self.last_local.y;
                let dt_s = self
                    .last_move_time
                    .map_or(1.0 / 60.0, |t| ctx.now.saturating_duration_since(t).as_secs_f32())
                    .max(1.0 / 120.0);
                // Scroll position increases as finger moves up (negative delta_y).
                let inst_vel = (-delta_y / dt_s)
                    .clamp(-TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC, TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC);
                self.velocity_y_px_per_sec = self.velocity_y_px_per_sec * 0.4 + inst_vel * 0.6;
                self.last_local = local;
                self.last_move_time = Some(ctx.now);
                if delta_y.abs() > 0.01 {
                    out.signals.push(DocumentSignal::WheelScrolled {
                        pane_id: ctx.pane_id,
                        delta: mouse::ScrollDelta::Pixels { x: 0.0, y: delta_y },
                        viewport_height: ctx.bounds.height,
                    });
                }
            }
            TouchMode::DraggingHandle { which } => {
                self.last_local = local;
                out.signals.push(DocumentSignal::TouchHandleDragged {
                    pane_id: ctx.pane_id,
                    which,
                    local_x: local.x,
                    local_y: local.y,
                    viewport_width: ctx.bounds.width,
                    viewport_height: ctx.bounds.height,
                });
            }
            TouchMode::LongPressSelecting => {
                self.last_local = local;
                out.signals.push(DocumentSignal::TouchHandleDragged {
                    pane_id: ctx.pane_id,
                    which: SelectionHandleKind::End,
                    local_x: local.x,
                    local_y: local.y,
                    viewport_width: ctx.bounds.width,
                    viewport_height: ctx.bounds.height,
                });
            }
            TouchMode::Idle | TouchMode::PendingTap { .. } => {}
        }
        out
    }

    fn on_lift(&mut self, id: touch::Finger, position: Point, ctx: TouchInputCtx<'_>) -> TouchOutput {
        if self.active_finger != Some(id) {
            return TouchOutput::default();
        }
        let local = Point::new(position.x - ctx.bounds.x, position.y - ctx.bounds.y);
        let mode = self.mode;
        let last_move = self.last_move_time;
        let vel = self.velocity_y_px_per_sec;
        self.reset();

        let mut out = TouchOutput {
            capture: true,
            redraw: true,
            ..TouchOutput::default()
        };
        match mode {
            TouchMode::PendingTap { hold_seq } => {
                out.signals.push(DocumentSignal::TouchHoldCancelled {
                    pane_id: ctx.pane_id,
                    seq: hold_seq,
                });
                if ctx.view.touch_long_press_fired_seq != Some(hold_seq) {
                    let is_multi = self.last_tap_time.is_some_and(|t| {
                        ctx.now.saturating_duration_since(t)
                            <= Duration::from_millis(TOUCH_MULTI_TAP_MS)
                            && local.distance(self.last_tap_local) <= TOUCH_MULTI_TAP_RADIUS_PX
                    });
                    self.tap_streak = if is_multi {
                        (self.tap_streak % 3) + 1
                    } else {
                        1
                    };
                    self.last_tap_time = Some(ctx.now);
                    self.last_tap_local = local;
                    out.signals.push(DocumentSignal::TouchTapped {
                        pane_id: ctx.pane_id,
                        local_x: local.x,
                        local_y: local.y,
                        viewport_width: ctx.bounds.width,
                        tap_streak: self.tap_streak,
                    });
                }
            }
            TouchMode::Scrolling => {
                let fresh = last_move.is_some_and(|t| {
                    ctx.now.saturating_duration_since(t)
                        <= Duration::from_millis(TOUCH_FLING_MAX_STALE_MS)
                });
                if fresh && vel.abs() >= TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC {
                    out.signals.push(DocumentSignal::TouchFlingStarted {
                        pane_id: ctx.pane_id,
                        velocity_px_per_sec: vel,
                        viewport_height: ctx.bounds.height,
                    });
                }
            }
            TouchMode::DraggingHandle { .. } | TouchMode::LongPressSelecting => {
                out.signals.push(DocumentSignal::TouchHandleDragEnded {
                    pane_id: ctx.pane_id,
                });
            }
            TouchMode::Idle => {}
        }
        out
    }

    fn on_lost(&mut self, id: touch::Finger, pane_id: u64) -> TouchOutput {
        if self.active_finger != Some(id) {
            return TouchOutput::default();
        }
        let mode = self.mode;
        self.reset();
        let mut out = TouchOutput {
            redraw: true,
            ..TouchOutput::default()
        };
        match mode {
            TouchMode::PendingTap { hold_seq } => {
                out.signals.push(DocumentSignal::TouchHoldCancelled {
                    pane_id,
                    seq: hold_seq,
                });
            }
            TouchMode::DraggingHandle { .. } | TouchMode::LongPressSelecting => {
                out.signals.push(DocumentSignal::TouchHandleDragEnded { pane_id });
            }
            TouchMode::Scrolling | TouchMode::Idle => {}
        }
        out
    }
}
