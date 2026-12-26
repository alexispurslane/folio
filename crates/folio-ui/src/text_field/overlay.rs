//! Iced overlay rendering teardrop selection handles and the floating Cut/Copy/Paste/Select All
//! action pill above parent scrollables and cards.

use super::editing::{
    ClipboardAction, ClipboardPillLayout, EditOutcome, FieldBuffer, FieldEditability,
    FieldSecurity, PILL_HEIGHT_PX, TEXT_FIELD_HANDLE_END_ID, TEXT_FIELD_HANDLE_START_ID,
    TEXT_FIELD_PILL_ID, clipboard_pill_actions, compute_clipboard_pill_layout_with_height,
    copy_selection, cut_selection, edge_autoscroll_delta, horizontal_scroll_offset,
    paste_sanitized, resolve_handle_drag,
};
use super::{FieldParagraph, TextFieldState};
use crate::doc_widget::{
    SelectionHandleKind, TOUCH_HANDLE_KNOB_DIAMETER_PX, hit_test_selection_handle,
    selection_handle_hit_rect, selection_handle_knob_center,
};
use crate::kit;
use crate::platform::{Duration, Instant};
use crate::render_list::SelectionHandleEndpoints;
use crate::theme::ThemePalette;
use folio_typo::Rect;
use iced::advanced::clipboard::{self, Clipboard};
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::text::{self as adv_text, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Id, Operation};
use iced::advanced::Shell;
use iced::{
    Background, Border, Color, Event, Pixels, Point, Rectangle, Size, keyboard, mouse, touch,
    window,
};

const PILL_FONT_SIZE_PX: f32 = 12.0;
const PILL_SEGMENT_PAD_X_PX: f32 = 22.0;
const PILL_SEGMENT_MIN_W_PX: f32 = 46.0;
const PILL_CORNER_RADIUS_PX: f32 = 8.0;
const AUTOSCROLL_FRAME_MS: u64 = 16;

/// Which floating overlay components are currently active for a focused [`super::FolioTextInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum OverlayVisibility {
    #[default]
    Hidden,
    HandlesOnly,
    PillOnly,
    HandlesAndPill,
}

impl OverlayVisibility {
    pub(super) const fn shows_handles(self) -> bool {
        matches!(self, Self::HandlesOnly | Self::HandlesAndPill)
    }

    pub(super) const fn shows_pill(self) -> bool {
        matches!(self, Self::PillOnly | Self::HandlesAndPill)
    }

    pub(super) const fn is_active(self) -> bool {
        !matches!(self, Self::Hidden)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ActiveHandleDrag {
    pub(super) finger: Option<touch::Finger>,
    pub(super) which: SelectionHandleKind,
    pub(super) fixed_endpoint: usize,
    pub(super) last_pointer_x: f32,
    pub(super) last_tick: Instant,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FieldHitMetrics {
    pub(super) security: FieldSecurity,
    pub(super) text_bounds: Rectangle,
    pub(super) scroll_offset: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FieldParagraphSpec {
    pub(super) security: FieldSecurity,
    pub(super) size: Pixels,
    pub(super) height: f32,
}

/// Cached window-space overlay geometry shared between `layout`, `draw`, `update`, and `operate`.
#[derive(Debug, Default, Clone)]
pub(super) struct OverlayGeometry {
    pub(super) handles: Option<SelectionHandleEndpoints>,
    pub(super) pill: Option<ClipboardPillLayout>,
}

pub(super) struct TextFieldOverlay<'a, 'b, Message> {
    pub(super) state: &'b mut TextFieldState,
    pub(super) value: &'b mut FieldBuffer,
    pub(super) field_bounds: Rectangle,
    pub(super) text_bounds: Rectangle,
    pub(super) palette: ThemePalette,
    pub(super) security: FieldSecurity,
    pub(super) text_size: Pixels,
    pub(super) touch_density: crate::responsive::ChromeTouchDensity,
    pub(super) on_input: Option<&'b dyn Fn(String) -> Message>,
    pub(super) on_paste: Option<&'b dyn Fn(String) -> Message>,
    pub(super) clock: Option<&'b dyn Fn() -> Instant>,
    pub(super) _marker: std::marker::PhantomData<&'a ()>,
}

impl<Message> TextFieldOverlay<'_, '_, Message> {
    fn now(&self) -> Instant {
        self.clock.map_or_else(Instant::now, |f| f())
    }

    fn editability(&self) -> FieldEditability {
        if self.on_input.is_some() {
            FieldEditability::Editable
        } else {
            FieldEditability::ReadOnly
        }
    }

    fn hit_metrics(&self) -> FieldHitMetrics {
        FieldHitMetrics {
            security: self.security,
            text_bounds: self.text_bounds,
            scroll_offset: self.state.scroll_offset,
        }
    }

    fn recompute_geometry(&mut self, window_size: Size) {
        let len = self.value.len();
        let para = self.state.value_para.raw();
        let selection = self.state.cursor.selection(len);

        let handles = if self.state.overlay_mode.shows_handles() {
            selection.map(|(lo, hi)| {
                let left_x = measure_char_x(para, len, lo) - self.state.scroll_offset;
                let right_x = measure_char_x(para, len, hi) - self.state.scroll_offset;
                let min_x = self.text_bounds.x;
                let max_x = self.text_bounds.x + self.text_bounds.width;
                let start_x = (self.text_bounds.x + left_x).clamp(min_x, max_x);
                let end_x = (self.text_bounds.x + right_x).clamp(min_x, max_x);
                let h = self.text_bounds.height.max(14.0);
                SelectionHandleEndpoints {
                    start_caret: Rect {
                        x: start_x - 1.0,
                        y: self.text_bounds.y,
                        width: 2.0,
                        height: h,
                    },
                    end_caret: Rect {
                        x: end_x - 1.0,
                        y: self.text_bounds.y,
                        width: 2.0,
                        height: h,
                    },
                }
            })
        } else {
            None
        };

        let pill = if self.state.overlay_mode.shows_pill() {
            let sel_kind = self.state.cursor.selection_kind(len);
            let actions = clipboard_pill_actions(self.editability(), self.security, sel_kind);
            if actions.is_empty() {
                None
            } else {
                let pill_h = self.touch_density.min_target_dp().unwrap_or(PILL_HEIGHT_PX);
                let seg_widths = measure_pill_segments(&actions, self.touch_density);
                let anchor_x = self.pill_anchor_x(selection);
                let safe_viewport =
                    crate::platform::current_safe_insets().usable_viewport(window_size);
                compute_clipboard_pill_layout_with_height(
                    anchor_x,
                    self.field_bounds,
                    safe_viewport,
                    (handles.is_some(), pill_h),
                    &seg_widths,
                )
            }
        } else {
            None
        };

        self.state.overlay_geom = OverlayGeometry { handles, pill };
    }

    fn pill_anchor_x(&self, selection: Option<(usize, usize)>) -> f32 {
        let len = self.value.len();
        let para = self.state.value_para.raw();
        let raw_local_x = match selection {
            Some((lo, hi)) => {
                let lx = measure_char_x(para, len, lo) - self.state.scroll_offset;
                let rx = measure_char_x(para, len, hi) - self.state.scroll_offset;
                (lx + rx) * 0.5
            }
            None => {
                measure_char_x(para, len, self.state.cursor.focus_index(len))
                    - self.state.scroll_offset
            }
        };
        (self.text_bounds.x + raw_local_x)
            .clamp(self.text_bounds.x, self.text_bounds.x + self.text_bounds.width)
    }

    fn execute_pill_action(
        &mut self,
        action: ClipboardAction,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        let now = self.now();
        match action {
            ClipboardAction::Copy => {
                if self.security == FieldSecurity::Plain
                    && let Some(selected) = copy_selection(self.value, self.state.cursor)
                {
                    clipboard.write(clipboard::Kind::Standard, selected);
                }
                self.state.overlay_mode = if self.state.overlay_mode.shows_handles() {
                    OverlayVisibility::HandlesOnly
                } else {
                    OverlayVisibility::Hidden
                };
            }
            ClipboardAction::Cut => {
                if self.security == FieldSecurity::Plain
                    && let Some(on_input) = self.on_input
                    && let Some(cut) = cut_selection(self.value, &mut self.state.cursor)
                {
                    clipboard.write(clipboard::Kind::Standard, cut);
                    self.refresh_after_mutation(renderer, now);
                    self.state.overlay_mode = OverlayVisibility::Hidden;
                    shell.publish((on_input)(self.value.as_string()));
                }
            }
            ClipboardAction::Paste => {
                if let Some(on_input) = self.on_input {
                    let raw = clipboard
                        .read(clipboard::Kind::Standard)
                        .unwrap_or_default();
                    if paste_sanitized(self.value, &mut self.state.cursor, &raw)
                        == EditOutcome::Changed
                    {
                        self.refresh_after_mutation(renderer, now);
                        let content = self.value.as_string();
                        let msg = match self.on_paste {
                            Some(on_paste) => (on_paste)(content),
                            None => (on_input)(content),
                        };
                        shell.publish(msg);
                    }
                    self.state.overlay_mode = OverlayVisibility::Hidden;
                }
            }
            ClipboardAction::SelectAll => {
                self.state.cursor.select_all();
                sync_scroll_to_focus(self.state, self.value.len(), self.text_bounds.width);
                self.state.mark_focus_activity(now);
            }
        }
        shell.capture_event();
        shell.invalidate_layout();
        shell.request_redraw();
    }

    fn refresh_after_mutation(&mut self, renderer: &iced::Renderer, now: Instant) {
        let spec = FieldParagraphSpec {
            security: self.security,
            size: self.text_size,
            height: self.text_bounds.height,
        };
        sync_value_paragraph(renderer, self.state, self.value, spec);
        sync_scroll_to_focus(self.state, self.value.len(), self.text_bounds.width);
        self.state.mark_focus_activity(now);
    }

    fn update_active_handle_drag(
        &mut self,
        event: &Event,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        let Some(mut drag) = self.state.dragging_handle else {
            return false;
        };
        match event {
            Event::Touch(touch::Event::FingerMoved { id, position })
                if drag.finger == Some(*id) =>
            {
                self.on_handle_drag_move(&mut drag, position.x, shell);
                true
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if drag.finger.is_none() => {
                self.on_handle_drag_move(&mut drag, position.x, shell);
                true
            }
            Event::Touch(
                touch::Event::FingerLifted { id, .. } | touch::Event::FingerLost { id, .. },
            ) if drag.finger == Some(*id) => {
                self.finish_handle_drag(shell);
                true
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if drag.finger.is_none() =>
            {
                self.finish_handle_drag(shell);
                true
            }
            Event::Window(window::Event::RedrawRequested(frame_now)) => {
                let now = if self.clock.is_some() {
                    self.now()
                } else {
                    *frame_now
                };
                let dt = now
                    .saturating_duration_since(drag.last_tick)
                    .as_secs_f32()
                    .clamp(0.0, 0.05);
                drag.last_tick = now;
                let local_x = drag.last_pointer_x - self.text_bounds.x;
                let delta = edge_autoscroll_delta(local_x, self.text_bounds.width, dt);
                if delta.abs() > 0.01 {
                    let max_scroll = (self.state.value_para.raw().min_width() + 4.0
                        - self.text_bounds.width)
                        .max(0.0);
                    self.state.scroll_offset =
                        (self.state.scroll_offset + delta).clamp(0.0, max_scroll);
                    let pointer_x = drag.last_pointer_x;
                    self.apply_handle_drag_pointer(&mut drag, pointer_x);
                    shell.invalidate_layout();
                    shell.request_redraw_at(now + Duration::from_millis(AUTOSCROLL_FRAME_MS));
                }
                self.state.dragging_handle = Some(drag);
                false
            }
            _ => false,
        }
    }

    fn on_handle_drag_move(
        &mut self,
        drag: &mut ActiveHandleDrag,
        window_x: f32,
        shell: &mut Shell<'_, Message>,
    ) {
        self.apply_handle_drag_pointer(drag, window_x);
        let local_x = window_x - self.text_bounds.x;
        let now = self.now();
        drag.last_tick = now;
        if edge_autoscroll_delta(local_x, self.text_bounds.width, 0.016).abs() > 0.01 {
            shell.request_redraw_at(now + Duration::from_millis(AUTOSCROLL_FRAME_MS));
        }
        self.state.dragging_handle = Some(*drag);
        shell.capture_event();
        shell.invalidate_layout();
        shell.request_redraw();
    }

    fn apply_handle_drag_pointer(&mut self, drag: &mut ActiveHandleDrag, window_x: f32) {
        drag.last_pointer_x = window_x;
        let hit_idx = hit_test_char_index(
            self.state.value_para.raw(),
            self.value,
            self.hit_metrics(),
            window_x,
        );
        let res = resolve_handle_drag(drag.fixed_endpoint, hit_idx, drag.which, self.value.len());
        self.state.cursor.select_range(res.anchor, res.focus);
        drag.which = res.active_handle;
        sync_scroll_to_focus(self.state, self.value.len(), self.text_bounds.width);
    }

    fn finish_handle_drag(&mut self, shell: &mut Shell<'_, Message>) {
        self.state.dragging_handle = None;
        self.state.overlay_mode = OverlayVisibility::HandlesAndPill;
        shell.capture_event();
        shell.invalidate_layout();
        shell.request_redraw();
    }

    fn handle_pointer_press(
        &mut self,
        pos: Point,
        finger: Option<touch::Finger>,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Some(action) = hit_test_pill(&self.state.overlay_geom.pill, pos) {
            self.state.pressed_pill_action = Some(action);
            self.state.hovered_pill_action = Some(action);
            shell.capture_event();
            shell.request_redraw();
            return;
        }
        if let Some(handles) = self.state.overlay_geom.handles
            && pos.y >= self.text_bounds.y + self.text_bounds.height
            && let Some(which) = hit_test_selection_handle(handles, pos.x, pos.y)
            && let Some((lo, hi)) = self.state.cursor.selection(self.value.len())
        {
            let fixed_endpoint = match which {
                SelectionHandleKind::Start => hi,
                SelectionHandleKind::End => lo,
            };
            self.state.dragging_handle = Some(ActiveHandleDrag {
                finger,
                which,
                fixed_endpoint,
                last_pointer_x: pos.x,
                last_tick: self.now(),
            });
            self.state.overlay_mode = OverlayVisibility::HandlesOnly;
            shell.capture_event();
            shell.invalidate_layout();
            shell.request_redraw();
            return;
        }
        if !self.field_bounds.contains(pos) {
            self.state.overlay_mode = OverlayVisibility::Hidden;
            self.state.pressed_pill_action = None;
            self.state.hovered_pill_action = None;
            shell.invalidate_layout();
            shell.request_redraw();
        }
    }

    fn handle_pointer_release(
        &mut self,
        pos: Option<Point>,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        let Some(pressed) = self.state.pressed_pill_action.take() else {
            return;
        };
        let still_over = pos.and_then(|pt| hit_test_pill(&self.state.overlay_geom.pill, pt))
            == Some(pressed);
        if still_over {
            self.execute_pill_action(pressed, renderer, clipboard, shell);
        } else {
            shell.capture_event();
            shell.request_redraw();
        }
    }
}

impl<Message> overlay::Overlay<Message, iced::Theme, iced::Renderer>
    for TextFieldOverlay<'_, '_, Message>
{
    fn layout(&mut self, _renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        self.recompute_geometry(bounds);
        layout::Node::new(bounds)
    }

    fn draw(
        &self,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
    ) {
        let viewport = layout.bounds();
        if let Some(handles) = self.state.overlay_geom.handles {
            draw_teardrop_handles(renderer, handles, self.palette);
        }
        if let Some(ref pill) = self.state.overlay_geom.pill {
            let active = self
                .state
                .pressed_pill_action
                .or(self.state.hovered_pill_action);
            draw_clipboard_pill(renderer, pill, self.palette, active, viewport);
        }
    }

    fn update(
        &mut self,
        event: &Event,
        _layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        if self.update_active_handle_drag(event, shell) {
            return;
        }
        if let Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) = event
        {
            if self.state.overlay_mode.shows_pill() {
                self.state.overlay_mode = OverlayVisibility::Hidden;
                self.state.pressed_pill_action = None;
                shell.capture_event();
                shell.invalidate_layout();
                shell.request_redraw();
            } else {
                self.state.overlay_mode = OverlayVisibility::Hidden;
                shell.invalidate_layout();
            }
            return;
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = effective_pointer_position(cursor, event) {
                    self.handle_pointer_press(pos, None, shell);
                }
            }
            Event::Touch(touch::Event::FingerPressed { id, position }) => {
                self.handle_pointer_press(*position, Some(*id), shell);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                self.handle_pointer_release(cursor.position(), renderer, clipboard, shell);
            }
            Event::Touch(touch::Event::FingerLifted { position, .. }) => {
                self.handle_pointer_release(Some(*position), renderer, clipboard, shell);
            }
            Event::Touch(touch::Event::FingerLost { .. }) => {
                if self.state.pressed_pill_action.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let hovered = hit_test_pill(&self.state.overlay_geom.pill, *position);
                if hovered != self.state.hovered_pill_action {
                    self.state.hovered_pill_action = hovered;
                    shell.request_redraw();
                }
                if self.state.pressed_pill_action.is_some() {
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn operate(
        &mut self,
        _layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(handles) = self.state.overlay_geom.handles {
            let text_bottom = self.text_bounds.y + self.text_bounds.height;
            let s = field_handle_hit_rect(handles.start_caret, SelectionHandleKind::Start, text_bottom);
            let e = field_handle_hit_rect(handles.end_caret, SelectionHandleKind::End, text_bottom);
            operation.container(Some(&Id::new(TEXT_FIELD_HANDLE_START_ID)), s);
            operation.container(Some(&Id::new(TEXT_FIELD_HANDLE_END_ID)), e);
        }
        if let Some(ref pill) = self.state.overlay_geom.pill {
            operation.container(Some(&Id::new(TEXT_FIELD_PILL_ID)), pill.bounds);
            for seg in &pill.segments {
                operation.text(
                    Some(&Id::new(seg.action.semantic_id())),
                    seg.rect,
                    seg.action.label(),
                );
            }
        }
    }

    fn mouse_interaction(
        &self,
        _layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.state.dragging_handle.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(pos) = cursor.position() else {
            return mouse::Interaction::None;
        };
        if hit_test_pill(&self.state.overlay_geom.pill, pos).is_some() {
            return mouse::Interaction::Pointer;
        }
        if let Some(handles) = self.state.overlay_geom.handles
            && pos.y >= self.text_bounds.y + self.text_bounds.height
            && hit_test_selection_handle(handles, pos.x, pos.y).is_some()
        {
            return mouse::Interaction::Grab;
        }
        mouse::Interaction::None
    }
}

fn field_handle_hit_rect(caret: Rect, which: SelectionHandleKind, text_bottom: f32) -> Rectangle {
    let raw = selection_handle_hit_rect(caret, which);
    let top = raw.y.max(text_bottom);
    let bottom = (raw.y + raw.height).max(top + 1.0);
    Rectangle::new(Point::new(raw.x, top), Size::new(raw.width, bottom - top))
}

fn hit_test_pill(pill: &Option<ClipboardPillLayout>, pos: Point) -> Option<ClipboardAction> {
    let pill = pill.as_ref()?;
    pill.segments
        .iter()
        .find(|seg| seg.rect.contains(pos))
        .map(|seg| seg.action)
}

fn measure_pill_segments(
    actions: &[ClipboardAction],
    touch_density: crate::responsive::ChromeTouchDensity,
) -> Vec<(ClipboardAction, f32)> {
    type P = <iced::Renderer as adv_text::Renderer>::Paragraph;
    let font = kit::ui_font();
    let is_touch = touch_density.is_touch();
    let font_px = if is_touch { 14.5 } else { PILL_FONT_SIZE_PX };
    let pad_x = if is_touch { 26.0 } else { PILL_SEGMENT_PAD_X_PX };
    let min_w = if is_touch { 56.0 } else { PILL_SEGMENT_MIN_W_PX };
    actions
        .iter()
        .map(|&action| {
            let para = P::with_text(adv_text::Text {
                content: action.label(),
                bounds: Size::INFINITE,
                size: Pixels(font_px),
                line_height: adv_text::LineHeight::default(),
                font,
                align_x: adv_text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                shaping: adv_text::Shaping::Auto,
                wrapping: adv_text::Wrapping::None,
            });
            let width = (para.min_width() + pad_x).ceil().max(min_w);
            (action, width)
        })
        .collect()
}

fn draw_teardrop_handles(
    renderer: &mut iced::Renderer,
    handles: SelectionHandleEndpoints,
    p: ThemePalette,
) {
    let d = TOUCH_HANDLE_KNOB_DIAMETER_PX;
    let r = d * 0.5;
    let halo_d = d + 3.0;
    let halo_r = halo_d * 0.5;

    for (caret, which) in [
        (handles.start_caret, SelectionHandleKind::Start),
        (handles.end_caret, SelectionHandleKind::End),
    ] {
        let (cx, cy) = selection_handle_knob_center(caret, which);
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(caret.x, caret.y),
                    Size::new(2.0, caret.height.max(14.0)),
                ),
                ..renderer::Quad::default()
            },
            Background::Color(kit::rgba(p.accent)),
        );
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(cx - halo_r, cy - halo_r),
                    Size::new(halo_d, halo_d),
                ),
                border: Border {
                    radius: halo_r.into(),
                    ..Border::default()
                },
                ..renderer::Quad::default()
            },
            Background::Color(kit::rgba(p.paper)),
        );
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(Point::new(cx - r, cy - r), Size::new(d, d)),
                border: Border {
                    radius: r.into(),
                    ..Border::default()
                },
                ..renderer::Quad::default()
            },
            Background::Color(kit::rgba(p.accent)),
        );
    }
}

fn draw_clipboard_pill(
    renderer: &mut iced::Renderer,
    pill: &ClipboardPillLayout,
    p: ThemePalette,
    active_action: Option<ClipboardAction>,
    viewport: Rectangle,
) {
    let pill_h = pill.bounds.height;
    let font_px = if pill_h >= 47.0 {
        14.5
    } else {
        PILL_FONT_SIZE_PX
    };
    let shadow = kit::elevated_popover_surface(p).shadow;
    renderer.fill_quad(
        renderer::Quad {
            bounds: pill.bounds,
            border: Border {
                color: kit::rgba(p.border),
                width: 1.0,
                radius: PILL_CORNER_RADIUS_PX.into(),
            },
            shadow,
            ..renderer::Quad::default()
        },
        Background::Color(kit::rgba(p.paper)),
    );

    let count = pill.segments.len();
    let font = kit::ui_font();
    for (idx, seg) in pill.segments.iter().enumerate() {
        let active = active_action == Some(seg.action);
        if active {
            let left_r = if idx == 0 {
                PILL_CORNER_RADIUS_PX - 1.0
            } else {
                0.0
            };
            let right_r = if idx + 1 == count {
                PILL_CORNER_RADIUS_PX - 1.0
            } else {
                0.0
            };
            let inset = Rectangle::new(
                Point::new(seg.rect.x + 1.0, seg.rect.y + 1.0),
                Size::new((seg.rect.width - 2.0).max(1.0), (pill_h - 2.0).max(1.0)),
            );
            renderer.fill_quad(
                renderer::Quad {
                    bounds: inset,
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: iced::border::Radius {
                            top_left: left_r,
                            top_right: right_r,
                            bottom_right: right_r,
                            bottom_left: left_r,
                        },
                    },
                    ..renderer::Quad::default()
                },
                Background::Color(kit::rgba(p.selection)),
            );
        }

        let label_color = if active { p.accent } else { p.ink };
        let clip = seg.rect.intersection(&viewport).unwrap_or(seg.rect);
        renderer.fill_text(
            adv_text::Text {
                content: seg.action.label().to_owned(),
                bounds: Size::new(f32::INFINITY, seg.rect.height),
                size: Pixels(font_px),
                line_height: adv_text::LineHeight::default(),
                font,
                align_x: adv_text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                shaping: adv_text::Shaping::Advanced,
                wrapping: adv_text::Wrapping::None,
            },
            seg.rect.center(),
            kit::rgba(label_color),
            clip,
        );

        if idx + 1 < count {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(
                        Point::new(seg.rect.x + seg.rect.width, seg.rect.y + 5.0),
                        Size::new(1.0, (pill_h - 10.0).max(1.0)),
                    ),
                    ..renderer::Quad::default()
                },
                Background::Color(kit::rgba(p.border)),
            );
        }
    }
}

// =========================================================================
// Shared measurement & paragraph-sync helpers (single authority for mod + overlay)
// =========================================================================

pub(super) fn effective_pointer_position(cursor: mouse::Cursor, event: &Event) -> Option<Point> {
    match event {
        Event::Touch(
            touch::Event::FingerPressed { position, .. }
            | touch::Event::FingerMoved { position, .. }
            | touch::Event::FingerLifted { position, .. },
        ) => Some(*position),
        _ => cursor.position(),
    }
}

pub(super) fn measure_char_x(para: &FieldParagraph, len: usize, char_idx: usize) -> f32 {
    if len == 0 || char_idx == 0 {
        return 0.0;
    }
    if char_idx >= len {
        return para.min_width();
    }
    para.grapheme_position(0, char_idx)
        .map_or_else(|| para.min_width(), |pt| pt.x)
}

pub(super) fn hit_test_char_index(
    para: &FieldParagraph,
    buf: &FieldBuffer,
    metrics: FieldHitMetrics,
    window_x: f32,
) -> usize {
    if buf.is_empty() {
        return 0;
    }
    let local_x = window_x - metrics.text_bounds.x + metrics.scroll_offset;
    if local_x <= 0.0 {
        return 0;
    }
    if local_x >= para.min_width() {
        return buf.len();
    }
    if let Some(hit) = para.hit_test(Point::new(local_x, metrics.text_bounds.height * 0.5)) {
        let byte_off = hit.cursor();
        return if metrics.security == FieldSecurity::Secure {
            (byte_off / '•'.len_utf8()).min(buf.len())
        } else {
            buf.byte_offset_to_char_index(byte_off)
        };
    }
    if local_x > para.min_width() * 0.5 {
        buf.len()
    } else {
        0
    }
}

pub(super) fn sync_value_paragraph(
    renderer: &iced::Renderer,
    state: &mut TextFieldState,
    value: &FieldBuffer,
    spec: FieldParagraphSpec,
) {
    let font = renderer.default_font();
    let (display, preedit_span) = if spec.security == FieldSecurity::Secure {
        (value.secure_display(), None)
    } else if let Some(pe) = state.preedit.as_ref().filter(|pe| !pe.content.is_empty()) {
        let (s, start, end) = value.display_with_preedit(state.cursor, &pe.content);
        (s, Some((start, end)))
    } else {
        (value.as_string(), None)
    };
    state.preedit_span = preedit_span;
    let _ = state.value_para.update(adv_text::Text {
        content: display.as_str(),
        bounds: Size::new(f32::INFINITY, spec.height),
        size: spec.size,
        line_height: adv_text::LineHeight::default(),
        font,
        align_x: adv_text::Alignment::Default,
        align_y: iced::alignment::Vertical::Center,
        shaping: adv_text::Shaping::Advanced,
        wrapping: adv_text::Wrapping::None,
    });
}

pub(super) fn sync_scroll_to_focus(state: &mut TextFieldState, len: usize, viewport_width: f32) {
    let focus_idx = state.cursor.focus_index(len);
    let caret_x = measure_char_x(state.value_para.raw(), len, focus_idx);
    state.scroll_offset = horizontal_scroll_offset(
        state.scroll_offset,
        caret_x,
        state.value_para.raw().min_width(),
        viewport_width,
    );
}
