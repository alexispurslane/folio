//! Universal Folio single-line text field widget (`FolioTextInput`) with Folio selection colors,
//! draggable teardrop selection handles, floating clipboard action pill, touch/scroll ergonomics,
//! and full Iced `Focusable` + `TextInput` operation compatibility.

pub mod editing;
mod overlay;

pub use editing::{
    ClipboardAction, ClipboardPillLayout, DeleteScope, EditOutcome, FieldBuffer, FieldCursor,
    FieldEditability, FieldSecurity, FieldSelectionKind, HandleDragResult, MoveMode, MoveScope,
    PILL_GAP_ABOVE_PX, PILL_HANDLE_CLEARANCE_BELOW_PX, PILL_HEIGHT_PX, PILL_VIEWPORT_MARGIN_PX,
    PillSegmentRect, SelectionExtend, TEXT_FIELD_ACTION_COPY_ID, TEXT_FIELD_ACTION_CUT_ID,
    TEXT_FIELD_ACTION_PASTE_ID, TEXT_FIELD_ACTION_SELECT_ALL_ID, TEXT_FIELD_HANDLE_END_ID,
    TEXT_FIELD_HANDLE_START_ID, TEXT_FIELD_PILL_ID, clipboard_pill_actions,
    compute_clipboard_pill_layout, copy_selection, cut_selection, delete_backward, delete_forward,
    edge_autoscroll_delta, horizontal_scroll_offset, insert_str, move_left, move_right,
    next_word_boundary, paste_sanitized, prev_word_boundary, resolve_handle_drag,
    sanitize_single_line, select_word_at,
};

use crate::kit;
use crate::platform::{Duration, Instant};
use crate::theme::ThemePalette;
use iced::advanced::clipboard::{self, Clipboard};
use iced::advanced::input_method::{self, InputMethod};
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay as adv_overlay;
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::text::{self as adv_text, Paragraph as _, Renderer as _, paragraph};
use iced::advanced::widget::operation;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::Shell;
use iced::{
    Alignment, Background, Border, Element, Event, Length, Padding, Pixels, Point, Rectangle, Size,
    Vector, keyboard, mouse, touch, window,
};
use overlay::{
    ActiveHandleDrag, FieldHitMetrics, FieldParagraphSpec, OverlayGeometry, OverlayVisibility,
    TextFieldOverlay, hit_test_char_index, measure_char_x, sync_scroll_to_focus,
    sync_value_paragraph,
};

const CURSOR_BLINK_INTERVAL_MS: u128 = 500;
const TOUCH_LONG_PRESS_MS: u64 = 420;
const TOUCH_MULTI_TAP_MS: u64 = 450;
const TOUCH_MULTI_TAP_SLOP_PX: f32 = 28.0;
const TOUCH_CARET_PILL_RADIUS_PX: f32 = 22.0;
const TOUCH_GESTURE_SLOP_PX: f32 = 10.0;
const FIELD_CORNER_RADIUS_PX: f32 = 6.0;
const CARET_WIDTH_PX: f32 = 2.0;

/// Visual box framing mode for [`FolioTextInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldFrame {
    #[default]
    Bordered,
    Borderless,
}

#[derive(Debug, Clone, Copy)]
struct FocusState {
    updated_at: Instant,
    now: Instant,
    window_focused: bool,
}

#[derive(Debug, Clone, Copy)]
enum MouseDrag {
    Select,
    SelectWords { anchor: usize },
}

#[derive(Debug, Clone, Copy)]
struct TapRecord {
    at: Instant,
    pos: Point,
    streak: u8,
}

#[derive(Debug, Clone, Copy, Default)]
enum TouchPhase {
    #[default]
    Idle,
    PendingTap {
        finger: touch::Finger,
        start_pos: Point,
        pressed_at: Instant,
        tap_intent: TapFocusIntent,
    },
    HorizontalPan {
        finger: touch::Finger,
        last_x: f32,
    },
    YieldedToScroll {
        finger: touch::Finger,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TapFocusIntent {
    Unfocused,
    FocusedElsewhere,
    FocusedNearCaretOrEmpty,
    LongPressHandled,
}

#[derive(Debug, Clone, Copy)]
enum MutationOrigin {
    Typing,
    Paste,
}

struct FieldUpdateCtx<'a, 'b, Message> {
    bounds: Rectangle,
    text_bounds: Rectangle,
    cursor: mouse::Cursor,
    renderer: &'a iced::Renderer,
    clipboard: &'a mut dyn Clipboard,
    shell: &'a mut Shell<'b, Message>,
}

type FieldParagraph = <iced::Renderer as adv_text::Renderer>::Paragraph;

/// Persistent Iced widget tree state for [`FolioTextInput`].
#[derive(Default)]
struct TextFieldState {
    value_para: paragraph::Plain<FieldParagraph>,
    placeholder_para: paragraph::Plain<FieldParagraph>,
    focus: Option<FocusState>,
    cursor: FieldCursor,
    scroll_offset: f32,
    keyboard_modifiers: keyboard::Modifiers,
    preedit: Option<input_method::Preedit>,
    preedit_span: Option<(usize, usize)>,
    last_click: Option<TapRecord>,
    mouse_drag: Option<MouseDrag>,
    touch_phase: TouchPhase,
    last_tap: Option<TapRecord>,
    overlay_mode: OverlayVisibility,
    overlay_geom: OverlayGeometry,
    dragging_handle: Option<ActiveHandleDrag>,
    hovered_pill_action: Option<ClipboardAction>,
    pressed_pill_action: Option<ClipboardAction>,
}

impl TextFieldState {
    fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    fn focus_at(&mut self, now: Instant) {
        self.focus = Some(FocusState {
            updated_at: now,
            now,
            window_focused: true,
        });
    }

    fn mark_focus_activity(&mut self, now: Instant) {
        if let Some(f) = &mut self.focus {
            f.updated_at = now;
            f.now = now;
        }
    }

    fn blur(&mut self) {
        self.focus = None;
        self.mouse_drag = None;
        self.touch_phase = TouchPhase::Idle;
        self.dragging_handle = None;
        self.overlay_mode = OverlayVisibility::Hidden;
        self.hovered_pill_action = None;
        self.pressed_pill_action = None;
        self.preedit = None;
        self.preedit_span = None;
    }
}

impl operation::Focusable for TextFieldState {
    fn is_focused(&self) -> bool {
        self.focus.is_some()
    }

    fn focus(&mut self) {
        self.focus_at(Instant::now());
        self.cursor.move_to(usize::MAX);
    }

    fn unfocus(&mut self) {
        self.blur();
    }
}

impl operation::TextInput for TextFieldState {
    fn text(&self) -> &str {
        if self.value_para.content().is_empty() {
            self.placeholder_para.content()
        } else {
            self.value_para.content()
        }
    }

    fn move_cursor_to_front(&mut self) {
        self.cursor.move_to(0);
    }

    fn move_cursor_to_end(&mut self) {
        self.cursor.move_to(usize::MAX);
    }

    fn move_cursor_to(&mut self, position: usize) {
        self.cursor.move_to(position);
    }

    fn select_all(&mut self) {
        self.cursor.select_all();
    }

    fn select_range(&mut self, start: usize, end: usize) {
        self.cursor.select_range(start, end);
    }
}

/// Universal Folio single-line text input widget.
pub struct FolioTextInput<'a, Message> {
    id: Option<Id>,
    placeholder: &'a str,
    value: FieldBuffer,
    palette: ThemePalette,
    size: Pixels,
    padding: Padding,
    width: Length,
    touch_density: crate::responsive::ChromeTouchDensity,
    security: FieldSecurity,
    frame: FieldFrame,
    on_input: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_paste: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_submit: Option<Message>,
    clock: Option<Box<dyn Fn() -> Instant + 'a>>,
}

impl<'a, Message: Clone + 'a> FolioTextInput<'a, Message> {
    /// Creates a new [`FolioTextInput`] with Folio defaults (`12.5 px`, `[6, 9]` padding, fill width).
    pub fn new(placeholder: &'a str, value: &'a str, palette: ThemePalette) -> Self {
        let touch_density = kit::active_touch_density();
        let is_touch = touch_density.is_touch();
        Self {
            id: None,
            placeholder,
            value: FieldBuffer::new(value),
            palette,
            size: Pixels(if is_touch { 15.0 } else { 12.5 }),
            padding: Padding::from(if is_touch { [13, 12] } else { [6, 9] }),
            width: Length::Fill,
            touch_density,
            security: FieldSecurity::Plain,
            frame: FieldFrame::Bordered,
            on_input: None,
            on_paste: None,
            on_submit: None,
            clock: None,
        }
    }

    /// Attaches a stable widget [`Id`].
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the message callback emitted on every text mutation.
    pub fn on_input(mut self, on_input: impl Fn(String) -> Message + 'a) -> Self {
        self.on_input = Some(Box::new(on_input));
        self
    }

    /// Sets the optional message callback emitted when text is pasted.
    pub fn on_paste(mut self, on_paste: impl Fn(String) -> Message + 'a) -> Self {
        self.on_paste = Some(Box::new(on_paste));
        self
    }

    /// Sets the message emitted when pressing Enter while focused.
    pub fn on_submit(mut self, message: Message) -> Self {
        self.on_submit = Some(message);
        self
    }

    /// Sets the font size in logical pixels (default `12.5`, touch-scaled internally by `kit`).
    pub fn size(mut self, size: impl Into<Pixels>) -> Self {
        let base = size.into().0;
        self.size = Pixels(if self.touch_density.is_touch() { (base * 1.2).round().max(15.0) } else { base });
        self
    }

    /// Sets the inner padding around the text area (default `[6, 9]`, touch-scaled internally by `kit`).
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        let p = padding.into();
        self.padding = if self.touch_density.is_touch() {
            Padding { top: p.top.max(12.0), right: p.right.max(10.0), bottom: p.bottom.max(12.0), left: p.left.max(10.0) }
        } else {
            p
        };
        self
    }

    /// Sets the horizontal [`Length`] (default `Length::Fill`).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Marks the input as a password/secret field (masks glyphs and suppresses Cut/Copy).
    pub fn secure(mut self, is_secure: bool) -> Self {
        self.security = if is_secure {
            FieldSecurity::Secure
        } else {
            FieldSecurity::Plain
        };
        self
    }

    /// Renders without box background or border (used in the Command Palette header).
    pub fn borderless(mut self, is_borderless: bool) -> Self {
        self.frame = if is_borderless {
            FieldFrame::Borderless
        } else {
            FieldFrame::Bordered
        };
        self
    }

    /// Injects a deterministic clock for headless timing tests (long-press, multi-tap, blink).
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + 'a) -> Self {
        self.clock = Some(Box::new(clock));
        self
    }

    fn current_time(&self) -> Instant {
        self.clock.as_deref().map_or_else(Instant::now, |f| f())
    }

    fn paragraph_spec(&self, height: f32) -> FieldParagraphSpec {
        FieldParagraphSpec {
            security: self.security,
            size: self.size,
            height,
        }
    }

    fn hit_metrics(&self, state: &TextFieldState, text_bounds: Rectangle) -> FieldHitMetrics {
        FieldHitMetrics {
            security: self.security,
            text_bounds,
            scroll_offset: state.scroll_offset,
        }
    }

    fn request_ime(
        &self,
        state: &TextFieldState,
        text_bounds: Rectangle,
        shell: &mut Shell<'_, Message>,
    ) {
        let ime = if state.focus.is_some_and(|f| f.window_focused) {
            let len = self.value.len();
            let caret_idx = state
                .cursor
                .selection(len)
                .map_or_else(|| state.cursor.focus_index(len), |(lo, _)| lo);
            let caret_x = measure_char_x(state.value_para.raw(), len, caret_idx);
            let x = (text_bounds.x + caret_x - state.scroll_offset)
                .clamp(text_bounds.x, text_bounds.x + text_bounds.width)
                .floor();
            InputMethod::Enabled {
                cursor: Rectangle::new(
                    Point::new(x, text_bounds.y),
                    Size::new(CARET_WIDTH_PX, text_bounds.height),
                ),
                purpose: match self.security {
                    FieldSecurity::Secure => input_method::Purpose::Secure,
                    FieldSecurity::Plain => input_method::Purpose::Normal,
                },
                preedit: state.preedit.as_ref().map(input_method::Preedit::as_ref),
            }
        } else {
            InputMethod::Disabled
        };
        shell.request_input_method(&ime);
    }

    fn commit_text_mutation(
        &mut self,
        state: &mut TextFieldState,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
        origin: MutationOrigin,
    ) {
        let now = self.current_time();
        let spec = self.paragraph_spec(ctx.text_bounds.height);
        sync_value_paragraph(ctx.renderer, state, &self.value, spec);
        sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
        state.mark_focus_activity(now);
        state.overlay_mode = OverlayVisibility::Hidden;
        let content = self.value.as_string();
        if matches!(origin, MutationOrigin::Paste)
            && let Some(on_paste) = self.on_paste.as_ref()
        {
            ctx.shell.publish((on_paste)(content));
        } else if let Some(on_input) = self.on_input.as_ref() {
            ctx.shell.publish((on_input)(content));
        }
        ctx.shell.capture_event();
        ctx.shell.invalidate_layout();
        ctx.shell.request_redraw();
    }

    fn handle_mouse_press(
        &mut self,
        state: &mut TextFieldState,
        button: mouse::Button,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let Some(pos) = ctx.cursor.position_over(ctx.bounds) else {
            if matches!(button, mouse::Button::Left | mouse::Button::Right) && state.is_focused() {
                state.blur();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            return;
        };
        let now = self.current_time();
        let hit_idx = hit_test_char_index(
            state.value_para.raw(),
            &self.value,
            self.hit_metrics(state, ctx.text_bounds),
            pos.x,
        );
        match button {
            mouse::Button::Left => {
                state.focus_at(now);
                state.overlay_mode = OverlayVisibility::Hidden;
                let streak = state
                    .last_click
                    .filter(|prev| {
                        now.saturating_duration_since(prev.at) <= Duration::from_millis(400)
                            && pos.distance(prev.pos) <= 6.0
                    })
                    .map_or(1, |prev| (prev.streak % 3) + 1);
                state.last_click = Some(TapRecord {
                    at: now,
                    pos,
                    streak,
                });
                match streak {
                    1 => {
                        if state.keyboard_modifiers.shift() {
                            let (anchor, _) = state.cursor.clamped(self.value.len());
                            state.cursor.select_range(anchor, hit_idx);
                        } else {
                            state.cursor.move_to(hit_idx);
                        }
                        state.mouse_drag = Some(MouseDrag::Select);
                    }
                    2 => {
                        if self.security == FieldSecurity::Secure {
                            state.cursor.select_all();
                            state.mouse_drag = None;
                        } else {
                            let (lo, hi) = select_word_at(&self.value, hit_idx);
                            state.cursor.select_range(lo, hi);
                            state.mouse_drag = Some(MouseDrag::SelectWords { anchor: hit_idx });
                        }
                    }
                    _ => {
                        state.cursor.select_all();
                        state.mouse_drag = None;
                    }
                }
                sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
                self.request_ime(state, ctx.text_bounds, ctx.shell);
                ctx.shell.capture_event();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            mouse::Button::Right => {
                let had_selection =
                    state.is_focused() && state.cursor.selection(self.value.len()).is_some();
                state.focus_at(now);
                if !had_selection {
                    state.cursor.move_to(hit_idx);
                }
                state.mouse_drag = None;
                state.overlay_mode = OverlayVisibility::PillOnly;
                sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
                self.request_ime(state, ctx.text_bounds, ctx.shell);
                ctx.shell.capture_event();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            _ => {}
        }
    }

    fn handle_mouse_move(
        &mut self,
        state: &mut TextFieldState,
        raw_pos: Point,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let Some(drag) = state.mouse_drag else {
            return;
        };
        let pos = ctx.cursor.land().position().unwrap_or(raw_pos);
        let hit_idx = hit_test_char_index(
            state.value_para.raw(),
            &self.value,
            self.hit_metrics(state, ctx.text_bounds),
            pos.x,
        );
        match drag {
            MouseDrag::Select => {
                let (anchor, _) = state.cursor.clamped(self.value.len());
                state.cursor.select_range(anchor, hit_idx);
            }
            MouseDrag::SelectWords { anchor } => {
                let (a_lo, a_hi) = select_word_at(&self.value, anchor);
                let (h_lo, h_hi) = select_word_at(&self.value, hit_idx);
                if hit_idx < anchor {
                    state.cursor.select_range(a_hi, h_lo);
                } else {
                    state.cursor.select_range(a_lo, h_hi);
                }
            }
        }
        sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
        state.mark_focus_activity(self.current_time());
        ctx.shell.capture_event();
        ctx.shell.request_redraw();
    }

    fn handle_touch_event(
        &mut self,
        state: &mut TextFieldState,
        ev: touch::Event,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        match ev {
            touch::Event::FingerPressed { id, position } => {
                self.on_touch_press(state, id, position, ctx);
            }
            touch::Event::FingerMoved { id, position } => {
                self.on_touch_move(state, id, position, ctx);
            }
            touch::Event::FingerLifted { id, position } => {
                self.on_touch_lift(state, id, position, ctx);
            }
            touch::Event::FingerLost { id, .. } => {
                if touch_phase_matches_finger(state.touch_phase, id) {
                    state.touch_phase = TouchPhase::Idle;
                }
            }
        }
    }

    fn on_touch_press(
        &mut self,
        state: &mut TextFieldState,
        id: touch::Finger,
        raw_position: Point,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let hit_pos = match ctx.cursor {
            mouse::Cursor::Unavailable => ctx.bounds.contains(raw_position).then_some(raw_position),
            _ => ctx.cursor.position_over(ctx.bounds),
        };
        let Some(position) = hit_pos else {
            if state.is_focused() {
                state.blur();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            return;
        };
        let now = self.current_time();
        let tap_intent = if !state.is_focused() {
            TapFocusIntent::Unfocused
        } else if self.value.is_empty() {
            TapFocusIntent::FocusedNearCaretOrEmpty
        } else if state.cursor.selection(self.value.len()).is_none() {
            let caret_x = ctx.text_bounds.x
                + measure_char_x(
                    state.value_para.raw(),
                    self.value.len(),
                    state.cursor.focus_index(self.value.len()),
                )
                - state.scroll_offset;
            if (position.x - caret_x).abs() <= TOUCH_CARET_PILL_RADIUS_PX {
                TapFocusIntent::FocusedNearCaretOrEmpty
            } else {
                TapFocusIntent::FocusedElsewhere
            }
        } else {
            TapFocusIntent::FocusedElsewhere
        };
        state.touch_phase = TouchPhase::PendingTap {
            finger: id,
            start_pos: position,
            pressed_at: now,
            tap_intent,
        };
        ctx.shell
            .request_redraw_at(now + Duration::from_millis(TOUCH_LONG_PRESS_MS));
    }

    fn on_touch_move(
        &mut self,
        state: &mut TextFieldState,
        id: touch::Finger,
        raw_position: Point,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let position = ctx.cursor.land().position().unwrap_or(raw_position);
        match state.touch_phase {
            TouchPhase::PendingTap {
                finger,
                start_pos,
                tap_intent,
                ..
            } if finger == id => {
                if tap_intent == TapFocusIntent::LongPressHandled {
                    ctx.shell.capture_event();
                    return;
                }
                let dx = position.x - start_pos.x;
                let dy = position.y - start_pos.y;
                if dy.abs() > dx.abs() && dy.abs() > TOUCH_GESTURE_SLOP_PX {
                    state.touch_phase = TouchPhase::YieldedToScroll { finger: id };
                } else if dx.abs() > TOUCH_GESTURE_SLOP_PX && dx.abs() >= dy.abs() {
                    let max_scroll = (state.value_para.raw().min_width() + 4.0
                        - ctx.text_bounds.width)
                        .max(0.0);
                    if max_scroll > 0.0 {
                        state.touch_phase = TouchPhase::HorizontalPan {
                            finger: id,
                            last_x: position.x,
                        };
                        state.scroll_offset = (state.scroll_offset - dx).clamp(0.0, max_scroll);
                        ctx.shell.capture_event();
                        ctx.shell.request_redraw();
                    }
                }
            }
            TouchPhase::HorizontalPan { finger, last_x } if finger == id => {
                let max_scroll =
                    (state.value_para.raw().min_width() + 4.0 - ctx.text_bounds.width).max(0.0);
                state.scroll_offset =
                    (state.scroll_offset - (position.x - last_x)).clamp(0.0, max_scroll);
                state.touch_phase = TouchPhase::HorizontalPan {
                    finger: id,
                    last_x: position.x,
                };
                ctx.shell.capture_event();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            _ => {}
        }
    }

    fn on_touch_lift(
        &mut self,
        state: &mut TextFieldState,
        id: touch::Finger,
        raw_position: Point,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let phase = state.touch_phase;
        if !touch_phase_matches_finger(phase, id) {
            return;
        }
        state.touch_phase = TouchPhase::Idle;
        let position = ctx.cursor.land().position().unwrap_or(raw_position);

        let TouchPhase::PendingTap { tap_intent, .. } = phase else {
            if matches!(phase, TouchPhase::HorizontalPan { .. }) {
                ctx.shell.capture_event();
            }
            return;
        };
        if tap_intent == TapFocusIntent::LongPressHandled {
            ctx.shell.capture_event();
            return;
        }

        let now = self.current_time();
        let streak = state
            .last_tap
            .filter(|prev| {
                now.saturating_duration_since(prev.at) <= Duration::from_millis(TOUCH_MULTI_TAP_MS)
                    && position.distance(prev.pos) <= TOUCH_MULTI_TAP_SLOP_PX
            })
            .map_or(1, |prev| (prev.streak % 3) + 1);
        state.last_tap = Some(TapRecord {
            at: now,
            pos: position,
            streak,
        });

        let hit_idx = hit_test_char_index(
            state.value_para.raw(),
            &self.value,
            self.hit_metrics(state, ctx.text_bounds),
            position.x,
        );
        state.focus_at(now);
        self.apply_touch_tap_streak(state, streak, tap_intent, hit_idx);
        sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
        self.request_ime(state, ctx.text_bounds, ctx.shell);
        iced_winit::platform_ime::request_show_keyboard();
        ctx.shell.capture_event();
        ctx.shell.invalidate_layout();
        ctx.shell.request_redraw();
    }

    fn apply_touch_tap_streak(
        &self,
        state: &mut TextFieldState,
        streak: u8,
        tap_intent: TapFocusIntent,
        hit_idx: usize,
    ) {
        match streak {
            1 => {
                if tap_intent == TapFocusIntent::FocusedNearCaretOrEmpty {
                    state.overlay_mode = OverlayVisibility::PillOnly;
                } else {
                    state.cursor.move_to(hit_idx);
                    state.overlay_mode = OverlayVisibility::Hidden;
                }
            }
            2 => {
                if self.value.is_empty() {
                    state.overlay_mode = OverlayVisibility::PillOnly;
                } else if self.security == FieldSecurity::Secure {
                    state.cursor.select_all();
                    state.overlay_mode = OverlayVisibility::HandlesAndPill;
                } else {
                    let (lo, hi) = select_word_at(&self.value, hit_idx);
                    state.cursor.select_range(lo, hi);
                    state.overlay_mode = OverlayVisibility::HandlesAndPill;
                }
            }
            _ => {
                if self.value.is_empty() {
                    state.overlay_mode = OverlayVisibility::PillOnly;
                } else {
                    state.cursor.select_all();
                    state.overlay_mode = OverlayVisibility::HandlesAndPill;
                }
            }
        }
    }

    fn handle_redraw_requested(
        &mut self,
        state: &mut TextFieldState,
        frame_now: Instant,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let now = if self.clock.is_some() {
            self.current_time()
        } else {
            frame_now
        };

        if let TouchPhase::PendingTap {
            finger,
            start_pos,
            pressed_at,
            tap_intent,
        } = state.touch_phase
            && tap_intent != TapFocusIntent::LongPressHandled
        {
            let hold = Duration::from_millis(TOUCH_LONG_PRESS_MS);
            if now.saturating_duration_since(pressed_at) >= hold {
                state.touch_phase = TouchPhase::PendingTap {
                    finger,
                    start_pos,
                    pressed_at,
                    tap_intent: TapFocusIntent::LongPressHandled,
                };
                self.trigger_touch_long_press(state, start_pos, now, ctx);
            } else {
                ctx.shell.request_redraw_at(pressed_at + hold);
            }
        }

        if let Some(focus) = &mut state.focus
            && focus.window_focused
        {
            if state.cursor.selection(self.value.len()).is_none() && self.on_input.is_some() {
                focus.now = now;
                let elapsed = now.saturating_duration_since(focus.updated_at).as_millis();
                let wait_ms = CURSOR_BLINK_INTERVAL_MS - (elapsed % CURSOR_BLINK_INTERVAL_MS);
                ctx.shell
                    .request_redraw_at(now + Duration::from_millis(wait_ms as u64));
            }
            self.request_ime(state, ctx.text_bounds, ctx.shell);
        }
    }

    fn trigger_touch_long_press(
        &mut self,
        state: &mut TextFieldState,
        pos: Point,
        now: Instant,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        state.focus_at(now);
        if self.value.is_empty() {
            state.cursor.move_to(0);
            state.overlay_mode = OverlayVisibility::PillOnly;
        } else if self.security == FieldSecurity::Secure {
            state.cursor.select_all();
            state.overlay_mode = OverlayVisibility::HandlesAndPill;
        } else {
            let hit_idx = hit_test_char_index(
                state.value_para.raw(),
                &self.value,
                self.hit_metrics(state, ctx.text_bounds),
                pos.x,
            );
            let (lo, hi) = select_word_at(&self.value, hit_idx);
            state.cursor.select_range(lo, hi);
            state.overlay_mode = OverlayVisibility::HandlesAndPill;
        }
        sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
        self.request_ime(state, ctx.text_bounds, ctx.shell);
        iced_winit::platform_ime::request_show_keyboard();
        ctx.shell.invalidate_layout();
        ctx.shell.request_redraw();
    }

    fn handle_key_pressed(
        &mut self,
        state: &mut TextFieldState,
        event: &keyboard::Event,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            modifiers,
            text,
            ..
        } = event
        else {
            return;
        };
        if !state.is_focused() {
            return;
        }
        let mods = *modifiers | state.keyboard_modifiers;

        if mods.command()
            && self.handle_command_shortcut(
                state,
                (key, modified_key, *physical_key, mods),
                ctx,
            )
        {
            return;
        }

        if let Some(raw_text) = text.as_deref()
            && !mods.control()
            && !mods.alt()
            && !mods.logo()
        {
            let clean = sanitize_single_line(raw_text);
            if !clean.is_empty() {
                if self.on_input.is_some()
                    && insert_str(&mut self.value, &mut state.cursor, &clean)
                        == EditOutcome::Changed
                {
                    self.commit_text_mutation(state, ctx, MutationOrigin::Typing);
                }
                return;
            }
        }

        let named = match modified_key.as_ref() {
            keyboard::Key::Named(n) => Some(n),
            _ => match key.as_ref() {
                keyboard::Key::Named(n) => Some(n),
                _ => None,
            },
        };
        if let Some(named_key) = named {
            self.handle_named_key(state, named_key, mods, ctx);
        }
    }

    fn handle_command_shortcut(
        &mut self,
        state: &mut TextFieldState,
        shortcut: (
            &keyboard::Key,
            &keyboard::Key,
            keyboard::key::Physical,
            keyboard::Modifiers,
        ),
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) -> bool {
        let (key, modified_key, physical_key, mods) = shortcut;
        let Some(ch) = resolve_latin_letter(key, modified_key, physical_key) else {
            return false;
        };
        match ch {
            'c' => {
                if self.security == FieldSecurity::Plain
                    && let Some(selected) = copy_selection(&self.value, state.cursor)
                {
                    ctx.clipboard.write(clipboard::Kind::Standard, selected);
                }
                ctx.shell.capture_event();
                true
            }
            'x' => {
                if self.security == FieldSecurity::Plain
                    && self.on_input.is_some()
                    && let Some(cut) = cut_selection(&mut self.value, &mut state.cursor)
                {
                    ctx.clipboard.write(clipboard::Kind::Standard, cut);
                    self.commit_text_mutation(state, ctx, MutationOrigin::Typing);
                } else {
                    ctx.shell.capture_event();
                }
                true
            }
            'v' if !mods.alt() => {
                if self.on_input.is_some() {
                    let raw = ctx
                        .clipboard
                        .read(clipboard::Kind::Standard)
                        .unwrap_or_default();
                    if paste_sanitized(&mut self.value, &mut state.cursor, &raw)
                        == EditOutcome::Changed
                    {
                        self.commit_text_mutation(state, ctx, MutationOrigin::Paste);
                    } else {
                        ctx.shell.capture_event();
                    }
                } else {
                    ctx.shell.capture_event();
                }
                true
            }
            'a' => {
                state.cursor.select_all();
                sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
                state.mark_focus_activity(self.current_time());
                ctx.shell.capture_event();
                ctx.shell.request_redraw();
                true
            }
            _ => false,
        }
    }

    fn handle_named_key(
        &mut self,
        state: &mut TextFieldState,
        named: keyboard::key::Named,
        mods: keyboard::Modifiers,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let is_secure = self.security == FieldSecurity::Secure;
        let extend = if mods.shift() { SelectionExtend::Extend } else { SelectionExtend::Collapse };
        let jump_to_edge = (is_secure && mods.jump()) || mods.macos_command();
        let word_or_edge = if jump_to_edge {
            MoveScope::LineEdge
        } else if mods.jump() {
            MoveScope::Word
        } else {
            MoveScope::Char
        };
        let delete_scope = if jump_to_edge {
            DeleteScope::ToEdge
        } else if mods.jump() {
            DeleteScope::Word
        } else {
            DeleteScope::Char
        };
        let mode = |scope| MoveMode { scope, extend };

        match named {
            keyboard::key::Named::Enter => {
                if let Some(msg) = self.on_submit.clone() {
                    ctx.shell.publish(msg);
                    ctx.shell.capture_event();
                }
            }
            keyboard::key::Named::Backspace if self.on_input.is_some() => {
                if delete_backward(&mut self.value, &mut state.cursor, delete_scope)
                    == EditOutcome::Changed
                {
                    self.commit_text_mutation(state, ctx, MutationOrigin::Typing);
                } else {
                    ctx.shell.capture_event();
                }
            }
            keyboard::key::Named::Delete if self.on_input.is_some() => {
                if delete_forward(&mut self.value, &mut state.cursor, delete_scope)
                    == EditOutcome::Changed
                {
                    self.commit_text_mutation(state, ctx, MutationOrigin::Typing);
                } else {
                    ctx.shell.capture_event();
                }
            }
            keyboard::key::Named::ArrowLeft => {
                move_left(&self.value, &mut state.cursor, mode(word_or_edge));
                self.finish_navigation(state, ctx);
            }
            keyboard::key::Named::ArrowRight => {
                move_right(&self.value, &mut state.cursor, mode(word_or_edge));
                self.finish_navigation(state, ctx);
            }
            keyboard::key::Named::Home => {
                move_left(&self.value, &mut state.cursor, mode(MoveScope::LineEdge));
                self.finish_navigation(state, ctx);
            }
            keyboard::key::Named::End => {
                move_right(&self.value, &mut state.cursor, mode(MoveScope::LineEdge));
                self.finish_navigation(state, ctx);
            }
            keyboard::key::Named::Escape => {
                state.blur();
                state.keyboard_modifiers = keyboard::Modifiers::default();
                ctx.shell.capture_event();
                ctx.shell.invalidate_layout();
                ctx.shell.request_redraw();
            }
            _ => {}
        }
    }

    fn finish_navigation(
        &self,
        state: &mut TextFieldState,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        sync_scroll_to_focus(state, self.value.len(), ctx.text_bounds.width);
        state.overlay_mode = OverlayVisibility::Hidden;
        state.mark_focus_activity(self.current_time());
        ctx.shell.capture_event();
        ctx.shell.invalidate_layout();
        ctx.shell.request_redraw();
    }

    fn handle_ime_event(
        &mut self,
        state: &mut TextFieldState,
        ev: &input_method::Event,
        ctx: &mut FieldUpdateCtx<'_, '_, Message>,
    ) {
        let spec = self.paragraph_spec(ctx.text_bounds.height);
        match ev {
            input_method::Event::Opened => {
                state.preedit = Some(input_method::Preedit::new());
                state.preedit_span = None;
                ctx.shell.request_redraw();
            }
            input_method::Event::Closed => {
                state.preedit = None;
                state.preedit_span = None;
                sync_value_paragraph(ctx.renderer, state, &self.value, spec);
                ctx.shell.request_redraw();
            }
            input_method::Event::Preedit(content, selection) => {
                if !state.is_focused() {
                    return;
                }
                state.preedit = Some(input_method::Preedit {
                    content: content.clone(),
                    selection: selection.clone(),
                    text_size: Some(self.size),
                });
                sync_value_paragraph(ctx.renderer, state, &self.value, spec);
                ctx.shell.request_redraw();
            }
            input_method::Event::Commit(committed) => {
                if !state.is_focused() || self.on_input.is_none() {
                    return;
                }
                state.preedit = None;
                state.preedit_span = None;
                if insert_str(&mut self.value, &mut state.cursor, committed) == EditOutcome::Changed
                {
                    self.commit_text_mutation(state, ctx, MutationOrigin::Typing);
                } else {
                    sync_value_paragraph(ctx.renderer, state, &self.value, spec);
                    ctx.shell.request_redraw();
                }
            }
        }
    }

    fn draw_text_contents(
        &self,
        state: &TextFieldState,
        renderer: &mut iced::Renderer,
        text_bounds: Rectangle,
    ) {
        let p = self.palette;
        let disabled = self.on_input.is_none();
        let scroll = if state.is_focused() {
            state.scroll_offset
        } else {
            0.0
        };
        let has_preedit = state
            .preedit
            .as_ref()
            .is_some_and(|pe| !pe.content.is_empty());
        let show_placeholder = self.value.is_empty() && !has_preedit;
        let para = if show_placeholder {
            state.placeholder_para.raw()
        } else {
            state.value_para.raw()
        };
        let active_focus = state.focus.filter(|f| f.window_focused);
        let selection = active_focus
            .filter(|_| !has_preedit)
            .and_then(|_| state.cursor.selection(self.value.len()));

        if let Some((lo, hi)) = selection {
            let lx = measure_char_x(para, self.value.len(), lo);
            let rx = measure_char_x(para, self.value.len(), hi);
            let sel_rect = Rectangle::new(
                Point::new(text_bounds.x + lx - scroll, text_bounds.y),
                Size::new((rx - lx).max(CARET_WIDTH_PX), text_bounds.height),
            );
            if let Some(clipped) = sel_rect.intersection(&text_bounds) {
                fill_solid_quad(renderer, clipped, 2.0, p.selection);
            }
        }

        let text_col = if disabled {
            p.dimmed_ink
        } else if show_placeholder {
            p.muted_ink
        } else {
            p.ink
        };
        let origin = text_bounds.anchor(para.min_bounds(), Alignment::Start, Alignment::Center)
            + Vector::new(-scroll, 0.0);
        renderer.fill_paragraph(para, origin, kit::rgba(text_col), text_bounds);

        if let Some((p_start, p_end)) = state.preedit_span.filter(|_| has_preedit) {
            let total_len = state.value_para.content().chars().count();
            let lx = measure_char_x(para, total_len, p_start);
            let rx = measure_char_x(para, total_len, p_end);
            let line = Rectangle::new(
                Point::new(text_bounds.x + lx - scroll, text_bounds.y + text_bounds.height - 2.0),
                Size::new((rx - lx).max(CARET_WIDTH_PX), 1.5),
            );
            if let Some(clipped) = line.intersection(&text_bounds) {
                fill_solid_quad(renderer, clipped, 0.0, p.accent);
            }
        }

        if let Some(focus) = active_focus
            && selection.is_none()
            && !disabled
        {
            let elapsed = focus.now.saturating_duration_since(focus.updated_at).as_millis();
            if (elapsed / CURSOR_BLINK_INTERVAL_MS).is_multiple_of(2) {
                let (caret_idx, total_len) =
                    if let Some((_, p_end)) = state.preedit_span.filter(|_| has_preedit) {
                        (p_end, state.value_para.content().chars().count())
                    } else {
                        (state.cursor.focus_index(self.value.len()), self.value.len())
                    };
                let cx = measure_char_x(state.value_para.raw(), total_len, caret_idx);
                let caret = Rectangle::new(
                    Point::new((text_bounds.x + cx - scroll).floor(), text_bounds.y + 1.0),
                    Size::new(CARET_WIDTH_PX, (text_bounds.height - 2.0).max(1.0)),
                );
                if let Some(clipped) = caret.intersection(&text_bounds) {
                    fill_solid_quad(renderer, clipped, 0.0, p.caret);
                }
            }
        }
    }
}

impl<'a, Message: Clone + 'a> Widget<Message, iced::Theme, iced::Renderer>
    for FolioTextInput<'a, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TextFieldState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TextFieldState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<TextFieldState>();
        let font = renderer.default_font();
        let line_height = adv_text::LineHeight::default();
        let padding = self.padding.fit(Size::ZERO, limits.max());
        let height = line_height.to_absolute(self.size);

        let inner_limits = limits.width(self.width).shrink(padding);
        let text_size = inner_limits.resolve(self.width, height, Size::ZERO);

        let _ = state.placeholder_para.update(adv_text::Text {
            content: self.placeholder,
            bounds: Size::new(f32::INFINITY, text_size.height),
            size: self.size,
            line_height,
            font,
            align_x: adv_text::Alignment::Default,
            align_y: iced::alignment::Vertical::Center,
            shaping: adv_text::Shaping::Advanced,
            wrapping: adv_text::Wrapping::None,
        });

        let spec = self.paragraph_spec(text_size.height);
        sync_value_paragraph(renderer, state, &self.value, spec);

        let max_scroll = (state.value_para.raw().min_width() + 4.0 - text_size.width).max(0.0);
        state.scroll_offset = if state.is_focused() {
            state.scroll_offset.clamp(0.0, max_scroll)
        } else {
            0.0
        };

        let raw_size = text_size.expand(padding);
        let min_h = self.touch_density.min_target_dp().unwrap_or(0.0);
        let total_h = raw_size.height.max(min_h).min(limits.max().height);
        let y_off = if total_h > raw_size.height {
            ((total_h - text_size.height) * 0.5).max(0.0)
        } else {
            padding.top
        };
        let text_node = layout::Node::new(text_size).move_to(Point::new(padding.left, y_off));
        layout::Node::with_children(Size::new(raw_size.width, total_h), vec![text_node])
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<TextFieldState>();
        let p = self.palette;
        let bounds = layout.bounds();
        let text_bounds = layout.children().next().expect("text child layout").bounds();

        if self.frame == FieldFrame::Bordered {
            let disabled = self.on_input.is_none();
            let bg = if disabled { p.chrome_bg } else { p.paper };
            let border_col = if disabled {
                p.border
            } else if state.is_focused() {
                p.accent
            } else {
                p.control_border()
            };
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border {
                        color: kit::rgba(border_col),
                        width: 1.0,
                        radius: FIELD_CORNER_RADIUS_PX.into(),
                    },
                    ..renderer::Quad::default()
                },
                Background::Color(kit::rgba(bg)),
            );
        }

        self.draw_text_contents(state, renderer, text_bounds);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<TextFieldState>();
        let mut ctx = FieldUpdateCtx {
            bounds: layout.bounds(),
            text_bounds: layout.children().next().expect("text child layout").bounds(),
            cursor,
            renderer,
            clipboard,
            shell,
        };

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(btn)) => {
                self.handle_mouse_press(state, *btn, &mut ctx);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.mouse_drag = None;
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                self.handle_mouse_move(state, *position, &mut ctx);
            }
            Event::Touch(touch_ev) => {
                self.handle_touch_event(state, *touch_ev, &mut ctx);
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                state.keyboard_modifiers = *mods;
            }
            Event::Keyboard(ev @ keyboard::Event::KeyPressed { .. }) => {
                self.handle_key_pressed(state, ev, &mut ctx);
            }
            Event::InputMethod(ime_ev) => {
                self.handle_ime_event(state, ime_ev, &mut ctx);
            }
            Event::Window(window::Event::Unfocused) => {
                if let Some(f) = &mut state.focus {
                    f.window_focused = false;
                }
            }
            Event::Window(window::Event::Focused) => {
                if let Some(f) = &mut state.focus {
                    let now = self.current_time();
                    f.window_focused = true;
                    f.updated_at = now;
                    f.now = now;
                    ctx.shell.request_redraw();
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                self.handle_redraw_requested(state, *now, &mut ctx);
            }
            _ => {}
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<TextFieldState>();
        operation.text_input(self.id.as_ref(), layout.bounds(), state);
        operation.focusable(self.id.as_ref(), layout.bounds(), state);
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            if self.on_input.is_some() {
                mouse::Interaction::Text
            } else {
                mouse::Interaction::Idle
            }
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<adv_overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let state = tree.state.downcast_mut::<TextFieldState>();
        if !state.is_focused()
            || (!state.overlay_mode.is_active() && state.dragging_handle.is_none())
        {
            return None;
        }
        let field_bounds = layout.bounds() + translation;
        let text_bounds = layout.children().next()?.bounds() + translation;
        if state.dragging_handle.is_none()
            && viewport.width > 0.0
            && viewport.height > 0.0
            && field_bounds.intersection(viewport).is_none()
        {
            state.overlay_mode = OverlayVisibility::Hidden;
            return None;
        }
        Some(adv_overlay::Element::new(Box::new(TextFieldOverlay {
            state,
            value: &mut self.value,
            field_bounds,
            text_bounds,
            palette: self.palette,
            security: self.security,
            text_size: self.size,
            touch_density: self.touch_density,
            on_input: self.on_input.as_deref(),
            on_paste: self.on_paste.as_deref(),
            clock: self.clock.as_deref(),
            _marker: std::marker::PhantomData,
        })))
    }
}

impl<'a, Message: Clone + 'a> From<FolioTextInput<'a, Message>> for Element<'a, Message> {
    fn from(input: FolioTextInput<'a, Message>) -> Self {
        Self::new(input)
    }
}

fn fill_solid_quad(renderer: &mut iced::Renderer, bounds: Rectangle, radius: f32, color: [f32; 4]) {
    renderer.fill_quad(
        renderer::Quad {
            bounds,
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
            ..renderer::Quad::default()
        },
        Background::Color(kit::rgba(color)),
    );
}

fn touch_phase_matches_finger(phase: TouchPhase, id: touch::Finger) -> bool {
    match phase {
        TouchPhase::Idle => false,
        TouchPhase::PendingTap { finger, .. }
        | TouchPhase::HorizontalPan { finger, .. }
        | TouchPhase::YieldedToScroll { finger } => finger == id,
    }
}

fn resolve_latin_letter(
    key: &keyboard::Key,
    modified_key: &keyboard::Key,
    physical_key: keyboard::key::Physical,
) -> Option<char> {
    if let Some(ch) = key.to_latin(physical_key) {
        return Some(ch.to_ascii_lowercase());
    }
    for k in [key, modified_key] {
        if let keyboard::Key::Character(s) = k
            && s.len() == 1
        {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphabetic() {
                return Some((b as char).to_ascii_lowercase());
            }
        }
    }
    None
}
