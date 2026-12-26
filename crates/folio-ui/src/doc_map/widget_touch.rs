//! Touch gesture handling (tap, viewport rail scrub, and vertical pan scroll) for `UnifiedDocumentMap`.

use super::widget::{DocMapWidgetState, MAP_WHEEL_SPEED_MULTIPLIER, ScrubDragState, UnifiedDocumentMap};
use super::{DocumentMapFrame, DocumentMapHit, hit_test_document_map, viewport_handle_hit_rect};
use iced::advanced::Shell;
use iced::{Point, Rectangle, mouse, touch};

const TOUCH_MAP_SLOP_PX: f32 = 8.0;

/// Touch pan mode selected when a finger begins dragging on `UnifiedDocumentMap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentMapTouchPanMode {
    /// Scrub the blue viewport band in the direction of finger motion via `on_scrub_fraction`.
    ScrubViewportRail,
    /// Pan the blue viewport band in the direction of finger motion via `on_scroll_viewport`.
    PanViewportBand,
    /// Scroll overflowing miniature map rows in the direction of finger motion via `on_scroll_viewport`.
    ScrollMapRows,
}

/// Classifies a touch drag on `UnifiedDocumentMap` using the "grab what moves" rule.
///
/// On non-overflowing maps where miniature rows remain stationary, dragging anywhere pans the blue
/// viewport band with the finger. On overflowing maps, dragging inside the blue viewport band
/// scrubs the viewport with the finger, while swiping outside the blue viewport band scrolls the
/// overflowing outline rows naturally.
pub fn classify_document_map_touch_pan(
    frame: &DocumentMapFrame,
    local_y: f32,
    has_scrub_handler: bool,
) -> DocumentMapTouchPanMode {
    if !frame.map_overflows_viewport {
        return DocumentMapTouchPanMode::PanViewportBand;
    }
    let on_viewport_band = frame.viewport_bracket.is_some_and(|bracket| {
        let (top_y, bot_y) = viewport_handle_hit_rect(bracket);
        local_y >= top_y && local_y <= bot_y
    });
    if on_viewport_band {
        if has_scrub_handler && frame.scrollable {
            DocumentMapTouchPanMode::ScrubViewportRail
        } else {
            DocumentMapTouchPanMode::PanViewportBand
        }
    } else {
        DocumentMapTouchPanMode::ScrollMapRows
    }
}

fn scroll_delta_for_pan_mode(pan_mode: DocumentMapTouchPanMode, prev_y: f32, next_y: f32) -> f64 {
    match pan_mode {
        DocumentMapTouchPanMode::PanViewportBand | DocumentMapTouchPanMode::ScrubViewportRail => {
            f64::from(next_y - prev_y) * MAP_WHEEL_SPEED_MULTIPLIER
        }
        DocumentMapTouchPanMode::ScrollMapRows => {
            f64::from(prev_y - next_y) * MAP_WHEEL_SPEED_MULTIPLIER
        }
    }
}

#[derive(Debug, Default)]
pub(super) enum DocMapTouchState {
    #[default]
    Idle,
    PendingTap {
        finger: touch::Finger,
        start: Point,
        hit: Option<DocumentMapHit>,
        pan_mode: DocumentMapTouchPanMode,
        scrub_anchor: Option<ScrubDragState>,
    },
    Scrolling {
        finger: touch::Finger,
        last_y: f32,
        pan_mode: DocumentMapTouchPanMode,
    },
    Scrubbing {
        finger: touch::Finger,
    },
}

struct TouchPressPlan {
    immediate_rail_scrub: Option<ScrubDragState>,
    hit: Option<DocumentMapHit>,
    pan_mode: DocumentMapTouchPanMode,
    scrub_anchor: Option<ScrubDragState>,
}

pub(super) struct TouchContext {
    pub(super) bounds: Rectangle,
    pub(super) visible: Option<Rectangle>,
}

impl<Message> UnifiedDocumentMap<Message> {
    pub(super) fn handle_touch_event(
        &self,
        state: &mut DocMapWidgetState,
        touch_ev: touch::Event,
        ctx: TouchContext,
        shell: &mut Shell<'_, Message>,
    ) {
        match touch_ev {
            touch::Event::FingerPressed { id, position } => {
                self.on_touch_press(state, (id, position), ctx, shell);
            }
            touch::Event::FingerMoved { id, position } => {
                self.on_touch_move(state, (id, position), ctx.bounds, shell);
            }
            touch::Event::FingerLifted { id, .. } => {
                self.on_touch_lift(state, id, shell);
            }
            touch::Event::FingerLost { id, .. } => {
                let matches = matches!(
                    state.touch,
                    DocMapTouchState::PendingTap { finger, .. }
                        | DocMapTouchState::Scrolling { finger, .. }
                        | DocMapTouchState::Scrubbing { finger }
                    if finger == id
                );
                if matches {
                    state.touch = DocMapTouchState::Idle;
                    state.scrubbing = None;
                    shell.request_redraw();
                }
            }
        }
    }

    fn plan_touch_press(
        &self,
        state: &mut DocMapWidgetState,
        local: Point,
        bounds: Rectangle,
    ) -> TouchPressPlan {
        let vp = self.viewport_spec(bounds);
        let mut cache = state.cache.lock().expect("doc map cache lock");
        cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
        if let Some(handle_h) = self.hit_test_viewport_handle(&cache.frame, local) {
            return TouchPressPlan {
                immediate_rail_scrub: Some(ScrubDragState {
                    start_y: local.y,
                    start_fraction: cache.frame.scroll_fraction,
                    handle_h,
                }),
                hit: None,
                pan_mode: DocumentMapTouchPanMode::ScrubViewportRail,
                scrub_anchor: None,
            };
        }
        let hit = hit_test_document_map(
            &cache.frame.layout,
            local.x,
            local.y,
            self.view.show_highlights,
        );
        let pan_mode = classify_document_map_touch_pan(
            &cache.frame,
            local.y,
            self.handlers.on_scrub_fraction.is_some(),
        );
        let scrub_anchor = if pan_mode == DocumentMapTouchPanMode::ScrubViewportRail {
            cache.frame.viewport_bracket.map(|bracket| {
                let (top_y, bot_y) = viewport_handle_hit_rect(bracket);
                ScrubDragState {
                    start_y: local.y,
                    start_fraction: cache.frame.scroll_fraction,
                    handle_h: bot_y - top_y,
                }
            })
        } else {
            None
        };
        TouchPressPlan {
            immediate_rail_scrub: None,
            hit,
            pan_mode,
            scrub_anchor,
        }
    }

    fn on_touch_press(
        &self,
        state: &mut DocMapWidgetState,
        finger_pos: (touch::Finger, Point),
        ctx: TouchContext,
        shell: &mut Shell<'_, Message>,
    ) {
        let (id, position) = finger_pos;
        if !ctx.visible.is_some_and(|v| v.contains(position)) {
            return;
        }
        let local = Point::new(position.x - ctx.bounds.x, position.y - ctx.bounds.y);
        let plan = self.plan_touch_press(state, local, ctx.bounds);
        if let Some(scrub) = plan.immediate_rail_scrub {
            state.scrubbing = Some(scrub);
            state.touch = DocMapTouchState::Scrubbing { finger: id };
        } else {
            state.touch = DocMapTouchState::PendingTap {
                finger: id,
                start: local,
                hit: plan.hit,
                pan_mode: plan.pan_mode,
                scrub_anchor: plan.scrub_anchor,
            };
        }
        shell.capture_event();
        shell.request_redraw();
    }

    fn publish_scroll_pan(
        &self,
        pan_mode: DocumentMapTouchPanMode,
        prev_y: f32,
        next_y: f32,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Some(ref on_scroll) = self.handlers.on_scroll_viewport {
            let dy = scroll_delta_for_pan_mode(pan_mode, prev_y, next_y);
            shell.publish(on_scroll(dy));
        }
    }

    fn on_touch_move(
        &self,
        state: &mut DocMapWidgetState,
        finger_pos: (touch::Finger, Point),
        bounds: Rectangle,
        shell: &mut Shell<'_, Message>,
    ) {
        let (id, position) = finger_pos;
        let local = Point::new(position.x - bounds.x, position.y - bounds.y);
        match state.touch {
            DocMapTouchState::Scrubbing { finger } if finger == id => {
                self.handle_cursor_moved_event(
                    state,
                    bounds,
                    mouse::Cursor::Available(position),
                    shell,
                );
                shell.capture_event();
            }
            DocMapTouchState::PendingTap {
                finger,
                start,
                pan_mode,
                scrub_anchor,
                ..
            } if finger == id && start.distance(local) > TOUCH_MAP_SLOP_PX => {
                if pan_mode == DocumentMapTouchPanMode::ScrubViewportRail
                    && let Some(anchor) = scrub_anchor
                {
                    state.scrubbing = Some(anchor);
                    state.touch = DocMapTouchState::Scrubbing { finger: id };
                    self.handle_cursor_moved_event(
                        state,
                        bounds,
                        mouse::Cursor::Available(position),
                        shell,
                    );
                } else {
                    self.publish_scroll_pan(pan_mode, start.y, local.y, shell);
                    state.touch = DocMapTouchState::Scrolling {
                        finger: id,
                        last_y: local.y,
                        pan_mode,
                    };
                }
                shell.capture_event();
            }
            DocMapTouchState::Scrolling {
                finger,
                ref mut last_y,
                pan_mode,
            } if finger == id => {
                let prev_y = *last_y;
                *last_y = local.y;
                self.publish_scroll_pan(pan_mode, prev_y, local.y, shell);
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn on_touch_lift(
        &self,
        state: &mut DocMapWidgetState,
        id: touch::Finger,
        shell: &mut Shell<'_, Message>,
    ) {
        match std::mem::take(&mut state.touch) {
            DocMapTouchState::PendingTap { finger, hit, .. } if finger == id => {
                if let Some(hit) = hit {
                    self.dispatch_click_hit(hit, shell);
                }
                shell.capture_event();
                shell.request_redraw();
            }
            DocMapTouchState::Scrubbing { finger } if finger == id => {
                state.scrubbing = None;
                shell.capture_event();
                shell.request_redraw();
            }
            DocMapTouchState::Scrolling { finger, .. } if finger == id => {
                shell.capture_event();
            }
            other => state.touch = other,
        }
    }
}
