//! Pure read-only Iced event-to-`DocumentSignal` translator for `DocumentWidget`.
//!
//! `DocumentWidget::update` never mutates `DocumentBuffer`, `LiveTabModel`, or
//! `focused_editor_pane`. Every input event is translated into typed `DocumentSignal`
//! messages that `FolioApp::update` applies as the sole state mutator.

use super::geometry::compute_hover_update;
use super::{DocWidgetState, DocumentImeEvent, DocumentSignal, DocumentWidget, PendingFocus};
use folio_core::{DocPos, Key, KeyStroke};
use iced::advanced::{Clipboard, Shell, input_method};
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::{Event, Rectangle};
use std::sync::atomic::Ordering;

pub(super) struct UpdateContext<'a, 'b, Message> {
    pub(super) state: &'a mut DocWidgetState,
    pub(super) bounds: Rectangle,
    pub(super) cursor: mouse::Cursor,
    pub(super) clipboard: &'a mut dyn Clipboard,
    pub(super) shell: &'a mut Shell<'b, Message>,
}

impl<Message> DocumentWidget<Message> {
    fn is_effectively_focused(&self, state: &DocWidgetState) -> bool {
        self.flags.is_accepts_keyboard()
            && match state.pending_focus {
                PendingFocus::Focused => true,
                PendingFocus::Blurred => false,
                PendingFocus::None => {
                    self.focused_editor_pane.load(Ordering::Acquire) == self.pane_id
                }
            }
    }

    pub(super) fn handle_update_event(
        &self,
        event: &Event,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) {
        self.request_ime_if_needed(ctx.state, ctx.bounds, ctx.shell);

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                let cur = ctx
                    .state
                    .pending_modifiers
                    .unwrap_or(self.view.current_modifiers);
                if *mods != cur {
                    ctx.state.pending_modifiers = Some(*mods);
                    ctx.shell
                        .publish((self.on_signal)(DocumentSignal::ModifiersChanged {
                            pane_id: self.pane_id,
                            modifiers: *mods,
                        }));
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                ctx.state.left_button_down = false;
                ctx.state.left_press_local = None;
                ctx.state.touch.reset();
                let cur = ctx
                    .state
                    .pending_modifiers
                    .unwrap_or(self.view.current_modifiers);
                if cur != keyboard::Modifiers::default() {
                    ctx.state.pending_modifiers = Some(keyboard::Modifiers::default());
                    ctx.shell
                        .publish((self.on_signal)(DocumentSignal::WindowUnfocused {
                            pane_id: self.pane_id,
                        }));
                }
            }
            Event::Window(
                iced::window::Event::Opened { .. }
                | iced::window::Event::Resized(_)
                | iced::window::Event::RedrawRequested(_),
            ) => {
                self.sync_viewport_if_needed(ctx.bounds, ctx.shell);
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                self.handle_wheel_scrolled(*delta, ctx);
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                self.handle_cursor_moved(*position, ctx);
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                self.handle_left_button_pressed(ctx);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                self.handle_left_button_released(ctx);
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                self.handle_right_button_pressed(ctx);
            }
            Event::Touch(touch_ev) => {
                if self.flags.is_block_drag_pending() {
                    match *touch_ev {
                        iced::touch::Event::FingerMoved { position, .. } => {
                            ctx.shell.publish((self.on_signal)(
                                DocumentSignal::BlockDragMoved {
                                    pane_id: self.pane_id,
                                    window_y: position.y,
                                    from_touch: true,
                                },
                            ));
                            ctx.shell.request_redraw();
                            ctx.shell.capture_event();
                        }
                        iced::touch::Event::FingerLifted { .. }
                        | iced::touch::Event::FingerLost { .. } => {
                            ctx.shell
                                .publish((self.on_signal)(DocumentSignal::LeftReleased {
                                    pane_id: self.pane_id,
                                }));
                            ctx.shell.request_redraw();
                            ctx.shell.capture_event();
                        }
                        iced::touch::Event::FingerPressed { .. } => {}
                    }
                    return;
                }
                if matches!(touch_ev, iced::touch::Event::FingerPressed { .. })
                    && matches!(ctx.cursor, mouse::Cursor::Levitating(_))
                {
                    return;
                }
                let out = ctx.state.touch.handle_event(
                    *touch_ev,
                    super::touch::TouchInputCtx {
                        pane_id: self.pane_id,
                        bounds: ctx.bounds,
                        view: &self.view,
                        is_focused: self.is_effectively_focused(ctx.state),
                        now: crate::platform::Instant::now(),
                    },
                );
                if let Some(focus) = out.pending_focus {
                    ctx.state.pending_focus = focus;
                    self.request_ime_if_needed(ctx.state, ctx.bounds, ctx.shell);
                }
                for sig in out.signals {
                    ctx.shell.publish((self.on_signal)(sig));
                }
                if out.redraw {
                    ctx.shell.request_redraw();
                }
                if out.capture {
                    ctx.shell.capture_event();
                }
            }
            Event::InputMethod(ime_ev)
                if self.is_effectively_focused(ctx.state) && !ctx.shell.is_event_captured() =>
            {
                self.handle_ime_event(ime_ev, ctx.shell);
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) if self.is_effectively_focused(ctx.state) && !ctx.shell.is_event_captured() => {
                self.handle_key_pressed(key, *modifiers, text.as_deref(), ctx);
            }
            _ => {}
        }
    }

    fn sync_viewport_if_needed(&self, bounds: Rectangle, shell: &mut Shell<'_, Message>) {
        if bounds.width < 1.0 || bounds.height < 1.0 {
            return;
        }
        let size_changed = (self.view.viewport.width - bounds.width).abs() > 0.5
            || (self.view.viewport.height - bounds.height).abs() > 0.5;
        let epoch_changed =
            self.view.viewport.last_synced_images_epoch != self.view.viewport.images_layout_epoch;
        if size_changed || epoch_changed {
            shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                pane_id: self.pane_id,
                width: bounds.width,
                height: bounds.height,
            }));
        }
    }

    fn request_ime_if_needed(
        &self,
        state: &DocWidgetState,
        bounds: Rectangle,
        shell: &mut Shell<'_, Message>,
    ) {
        if !self.is_effectively_focused(state) {
            return;
        }
        let r = self.view.current_caret_rect();
        shell.request_input_method(&input_method::InputMethod::Enabled {
            cursor: Rectangle {
                x: bounds.x + r.x,
                y: bounds.y + r.y,
                width: r.width.max(2.0),
                height: r.height.max(16.0),
            },
            purpose: input_method::Purpose::Normal,
            preedit: self
                .view
                .ime_preedit
                .as_ref()
                .map(|content| input_method::Preedit {
                    content: content.clone(),
                    selection: None,
                    text_size: Some(iced::Pixels(self.typo.font_size_px)),
                }),
        });
    }

    fn handle_wheel_scrolled(
        &self,
        delta: mouse::ScrollDelta,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) {
        let pointer_in_pane = ctx.cursor.is_over(ctx.bounds)
            || ctx.bounds.contains(ctx.state.last_pointer_window_pos);
        if !pointer_in_pane {
            return;
        }
        ctx.shell
            .publish((self.on_signal)(DocumentSignal::WheelScrolled {
                pane_id: self.pane_id,
                delta,
                viewport_height: ctx.bounds.height,
            }));
        ctx.shell.request_redraw();
        ctx.shell.capture_event();
    }

    fn handle_cursor_moved(
        &self,
        position: iced::Point,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) {
        ctx.state.last_pointer_window_pos = position;

        if self.flags.is_block_drag_pending() {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::BlockDragMoved {
                    pane_id: self.pane_id,
                    window_y: position.y,
                    from_touch: false,
                }));
            ctx.shell.request_redraw();
            ctx.shell.capture_event();
            return;
        }

        if let Some(press_pos) = self.view.pending_link_press_pos {
            if let Some(abs_pos) = ctx.cursor.position() {
                let local_x = abs_pos.x - ctx.bounds.x;
                let local_y = abs_pos.y - ctx.bounds.y;
                if (local_x - press_pos.x).hypot(local_y - press_pos.y) > 4.0 {
                    ctx.shell
                        .publish((self.on_signal)(DocumentSignal::PointerDragged {
                            pane_id: self.pane_id,
                            local_x,
                            local_y,
                            viewport_width: ctx.bounds.width,
                            viewport_height: ctx.bounds.height,
                            window_pos: position,
                        }));
                    ctx.shell.request_redraw();
                    ctx.shell.capture_event();
                }
            }
            return;
        }

        if self.view.is_drag_selecting || ctx.state.left_button_down {
            if let Some(abs_pos) = ctx.cursor.position() {
                let local_x = abs_pos.x - ctx.bounds.x;
                let local_y = abs_pos.y - ctx.bounds.y;
                ctx.shell
                    .publish((self.on_signal)(DocumentSignal::PointerDragged {
                        pane_id: self.pane_id,
                        local_x,
                        local_y,
                        viewport_width: ctx.bounds.width,
                        viewport_height: ctx.bounds.height,
                        window_pos: position,
                    }));
                ctx.shell.request_redraw();
                ctx.shell.capture_event();
            }
            return;
        }

        let Some(pos) = ctx.cursor.position_in(ctx.bounds) else {
            if self.view.hover.link.is_some() {
                ctx.shell
                    .publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                        pane_id: self.pane_id,
                        target: None,
                    }));
            }
            return;
        };

        let hover = compute_hover_update(&self.view, pos, ctx.bounds);

        if let Some(hovered) = hover.block {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::HoverChanged {
                    pane_id: self.pane_id,
                    hovered,
                    pointer_window_y: position.y,
                }));
        }
        if let Some(hovered) = hover.citation {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                    pane_id: self.pane_id,
                    hovered,
                }));
        }
        if let Some(target) = hover.link {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                    pane_id: self.pane_id,
                    target,
                }));
        }
    }

    fn handle_left_button_pressed(&self, ctx: &mut UpdateContext<'_, '_, Message>) {
        if let Some(pos) = ctx.cursor.position_in(ctx.bounds) {
            ctx.state.left_button_down = true;
            ctx.state.left_press_local = Some(pos);
            ctx.state.pending_focus = PendingFocus::Focused;
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::LeftPressed {
                    pane_id: self.pane_id,
                    local_x: pos.x,
                    local_y: pos.y,
                    viewport_width: ctx.bounds.width,
                }));
            ctx.shell.request_redraw();
            ctx.shell.capture_event();
        } else {
            ctx.state.left_button_down = false;
            ctx.state.left_press_local = None;
            ctx.state.pending_focus = PendingFocus::Blurred;
            if self.focused_editor_pane.load(Ordering::Acquire) == self.pane_id {
                ctx.shell
                    .publish((self.on_signal)(DocumentSignal::Blurred {
                        pane_id: self.pane_id,
                    }));
                ctx.shell.request_redraw();
            }
        }
    }

    fn handle_left_button_released(&self, ctx: &mut UpdateContext<'_, '_, Message>) {
        let was_down = std::mem::take(&mut ctx.state.left_button_down);
        ctx.state.left_press_local = None;
        let has_pending_link = self.view.pending_link_press_pos.is_some();
        let has_drag_sel = self.view.is_drag_selecting;
        let block_drag_pending = self.flags.is_block_drag_pending();
        if block_drag_pending || was_down || has_pending_link || has_drag_sel {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::LeftReleased {
                    pane_id: self.pane_id,
                }));
            ctx.shell.request_redraw();
            if block_drag_pending || has_pending_link {
                ctx.shell.capture_event();
            }
        }
    }

    fn handle_right_button_pressed(&self, ctx: &mut UpdateContext<'_, '_, Message>) {
        let Some(pos) = ctx.cursor.position_in(ctx.bounds) else {
            return;
        };
        ctx.state.pending_focus = PendingFocus::Focused;
        ctx.shell
            .publish((self.on_signal)(DocumentSignal::RightPressed {
                pane_id: self.pane_id,
                local_x: pos.x,
                local_y: pos.y,
                window_x: ctx.bounds.x + pos.x,
                window_y: ctx.bounds.y + pos.y,
                viewport_width: ctx.bounds.width,
            }));
        ctx.shell.request_redraw();
        ctx.shell.capture_event();
    }

    fn handle_ime_event(&self, ime_ev: &input_method::Event, shell: &mut Shell<'_, Message>) {
        match ime_ev {
            input_method::Event::Preedit(text, _) => {
                shell.publish((self.on_signal)(DocumentSignal::Ime {
                    pane_id: self.pane_id,
                    event: DocumentImeEvent::Preedit((!text.is_empty()).then(|| text.clone())),
                }));
                shell.request_redraw();
                shell.capture_event();
            }
            input_method::Event::Commit(text) => {
                if !text.is_empty() {
                    shell.publish((self.on_signal)(DocumentSignal::Ime {
                        pane_id: self.pane_id,
                        event: DocumentImeEvent::Commit(text.clone()),
                    }));
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            input_method::Event::Closed => {
                shell.publish((self.on_signal)(DocumentSignal::Ime {
                    pane_id: self.pane_id,
                    event: DocumentImeEvent::Closed,
                }));
                shell.request_redraw();
            }
            input_method::Event::Opened => {}
        }
    }

    fn handle_key_pressed(
        &self,
        key: &keyboard::Key,
        modifiers: keyboard::Modifiers,
        text: Option<&str>,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) {
        let can_accept_ghost = self.view.active_word_ghost.as_ref().is_some_and(|g| {
            self.view.cursor_state.selection.is_none()
                && self.view.cursor_state.cursor == DocPos::new(g.block, g.word_raw_range.end)
        });
        let mods_changed = modifiers != self.view.current_modifiers;
        let had_hovered_cit = self.view.hover.citation.is_some();
        let has_pending_prefix = self.view.has_pending_prefix;

        if mods_changed {
            ctx.state.pending_modifiers = Some(modifiers);
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::ModifiersChanged {
                    pane_id: self.pane_id,
                    modifiers,
                }));
        }
        if had_hovered_cit {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                    pane_id: self.pane_id,
                    hovered: None,
                }));
        }
        if !has_pending_prefix
            && self.flags.is_autocomplete_open()
            && self.handle_autocomplete_key(key, ctx.shell)
        {
            return;
        }
        if !has_pending_prefix
            && !self.flags.is_autocomplete_open()
            && matches!(key, keyboard::Key::Named(Named::Tab))
            && !modifiers.shift()
            && !modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo()
            && can_accept_ghost
        {
            ctx.shell
                .publish((self.on_signal)(DocumentSignal::AcceptWordGhost {
                    pane_id: self.pane_id,
                }));
            ctx.shell.request_redraw();
            ctx.shell.capture_event();
            return;
        }

        if !has_pending_prefix
            && !modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo()
            && let Some(t) = text
        {
            let filtered: String = t.chars().filter(|c| !c.is_control()).collect();
            if filtered.chars().count() > 1
                || (matches!(key, keyboard::Key::Unidentified) && !filtered.is_empty())
            {
                ctx.shell
                    .publish((self.on_signal)(DocumentSignal::Ime {
                        pane_id: self.pane_id,
                        event: DocumentImeEvent::Commit(filtered),
                    }));
                ctx.shell.request_redraw();
                ctx.shell.capture_event();
                return;
            }
        }

        let Some(stroke) = translate_iced_key(key, modifiers, text) else {
            return;
        };

        if !has_pending_prefix && is_alt_script_digit(stroke) {
            let caret_block = self.view.cursor_state.cursor.block;
            let in_script = self
                .view
                .doc
                .read(|doc| caret_block < doc.block_count() && doc.block(caret_block).data.is_script());
            if !in_script {
                return;
            }
        }

        let external_clipboard = needs_clipboard_read(stroke)
            .then(|| ctx.clipboard.read(iced::advanced::clipboard::Kind::Standard))
            .flatten();
        ctx.shell.request_redraw();
        ctx.shell
            .publish((self.on_signal)(DocumentSignal::KeyStroke {
                pane_id: self.pane_id,
                stroke,
                external_clipboard,
            }));
        ctx.shell.capture_event();
    }

    fn handle_autocomplete_key(&self, key: &keyboard::Key, shell: &mut Shell<'_, Message>) -> bool {
        let signal = match key {
            keyboard::Key::Named(Named::Tab) | keyboard::Key::Named(Named::Enter) => {
                DocumentSignal::AcceptCitationAutocomplete {
                    pane_id: self.pane_id,
                }
            }
            keyboard::Key::Named(Named::Escape) => DocumentSignal::CloseAutocomplete {
                pane_id: self.pane_id,
            },
            keyboard::Key::Named(Named::ArrowDown) => DocumentSignal::AutocompleteMove {
                pane_id: self.pane_id,
                delta: 1,
            },
            keyboard::Key::Named(Named::ArrowUp) => DocumentSignal::AutocompleteMove {
                pane_id: self.pane_id,
                delta: -1,
            },
            _ => return false,
        };
        shell.publish((self.on_signal)(signal));
        shell.capture_event();
        true
    }
}

fn is_alt_script_digit(stroke: KeyStroke) -> bool {
    stroke.mods.alt()
        && !stroke.mods.ctrl()
        && !stroke.mods.meta()
        && !stroke.mods.shift()
        && matches!(stroke.key, Key::Char('1'..='7'))
}

fn needs_clipboard_read(stroke: KeyStroke) -> bool {
    (stroke.mods.ctrl() || stroke.mods.meta())
        && matches!(stroke.key, Key::Char('v' | 'V' | 'y' | 'Y'))
}

fn translate_iced_key(
    key: &keyboard::Key,
    mods: keyboard::Modifiers,
    text: Option<&str>,
) -> Option<KeyStroke> {
    let m = folio_core::Modifiers::NONE
        .with_ctrl(mods.control())
        .with_alt(mods.alt())
        .with_shift(mods.shift())
        .with_meta(mods.logo());

    let k = match key {
        keyboard::Key::Named(named) => match named {
            Named::Space => Key::Space,
            Named::Enter => Key::Enter,
            Named::Tab => Key::Tab,
            Named::Backspace => Key::Backspace,
            Named::Delete => Key::Delete,
            Named::Escape => Key::Escape,
            Named::ArrowLeft => Key::ArrowLeft,
            Named::ArrowRight => Key::ArrowRight,
            Named::ArrowUp => Key::ArrowUp,
            Named::ArrowDown => Key::ArrowDown,
            Named::Home => Key::Home,
            Named::End => Key::End,
            Named::PageUp => Key::PageUp,
            Named::PageDown => Key::PageDown,
            _ => return None,
        },
        keyboard::Key::Character(s) => {
            if !m.ctrl()
                && !m.alt()
                && !m.meta()
                && let Some(t) = text
                && let Some(ch) = t.chars().next()
                && !ch.is_control()
            {
                Key::Char(ch)
            } else {
                let ch = s.chars().next()?;
                Key::Char(ch)
            }
        }
        keyboard::Key::Unidentified => return None,
    };

    Some(KeyStroke::new(k, m))
}
