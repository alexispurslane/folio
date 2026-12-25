//! Touch gesture handling (tap, viewport rail scrub, and vertical pan scroll) for `UnifiedDocumentMap`.

use super::widget::{DocMapWidgetState, MAP_WHEEL_SPEED_MULTIPLIER, ScrubDragState, UnifiedDocumentMap};
use super::{DocumentMapHit, hit_test_document_map};
use iced::advanced::Shell;
use iced::{Point, Rectangle, mouse, touch};

const TOUCH_MAP_SLOP_PX: f32 = 8.0;

#[derive(Debug, Default)]
pub(super) enum DocMapTouchState {
    #[default]
    Idle,
    PendingTap {
        finger: touch::Finger,
        start: Point,
        hit: Option<DocumentMapHit>,
    },
    Scrolling {
        finger: touch::Finger,
        last_y: f32,
    },
    Scrubbing {
        finger: touch::Finger,
    },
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
        let vp = self.viewport_spec(ctx.bounds);
        let (scrub, hit) = {
            let mut cache = state.cache.lock().expect("doc map cache lock");
            cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
            if let Some(h) = self.hit_test_viewport_handle(&cache.frame, local) {
                (Some((cache.frame.scroll_fraction, h)), None)
            } else {
                (
                    None,
                    hit_test_document_map(
                        &cache.frame.layout,
                        local.x,
                        local.y,
                        self.view.show_highlights,
                    ),
                )
            }
        };
        if let Some((start_fraction, handle_h)) = scrub {
            state.scrubbing = Some(ScrubDragState {
                start_y: local.y,
                start_fraction,
                handle_h,
            });
            state.touch = DocMapTouchState::Scrubbing { finger: id };
        } else {
            state.touch = DocMapTouchState::PendingTap {
                finger: id,
                start: local,
                hit,
            };
        }
        shell.capture_event();
        shell.request_redraw();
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
            DocMapTouchState::PendingTap { finger, start, .. } if finger == id => {
                if start.distance(local) > TOUCH_MAP_SLOP_PX {
                    let dy = f64::from(start.y - local.y) * MAP_WHEEL_SPEED_MULTIPLIER;
                    if let Some(ref on_scroll) = self.handlers.on_scroll_viewport {
                        shell.publish(on_scroll(dy));
                    }
                    state.touch = DocMapTouchState::Scrolling {
                        finger: id,
                        last_y: local.y,
                    };
                    shell.capture_event();
                }
            }
            DocMapTouchState::Scrolling {
                finger,
                ref mut last_y,
            } if finger == id => {
                let dy = f64::from(*last_y - local.y) * MAP_WHEEL_SPEED_MULTIPLIER;
                *last_y = local.y;
                if let Some(ref on_scroll) = self.handlers.on_scroll_viewport {
                    shell.publish(on_scroll(dy));
                }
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
