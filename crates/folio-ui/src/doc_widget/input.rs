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
                let effective = ctx.state.pending_modifiers.or_else(|| {
                    self.tab.lock().ok().map(|tab| tab.current_modifiers)
                });
                if effective.is_some_and(|cur| *mods != cur) {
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
                let effective = ctx.state.pending_modifiers.or_else(|| {
                    self.tab.lock().ok().map(|tab| tab.current_modifiers)
                });
                if effective.is_some_and(|cur| cur != keyboard::Modifiers::default()) {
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
        let needs_sync = self.tab.lock().ok().is_some_and(|tab| {
            let size_changed = (tab.last_viewport_width - bounds.width).abs() > 0.5
                || (tab.last_viewport_height - bounds.height).abs() > 0.5;
            let epoch_changed = tab.last_synced_images_epoch != tab.images_layout_epoch;
            size_changed || epoch_changed
        });
        if needs_sync {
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
        let Ok(tab) = self.tab.lock() else {
            return;
        };
        let r = tab.last_caret_rect;
        shell.request_input_method(&input_method::InputMethod::Enabled {
            cursor: Rectangle {
                x: bounds.x + r.x,
                y: bounds.y + r.y,
                width: r.width.max(2.0),
                height: r.height.max(16.0),
            },
            purpose: input_method::Purpose::Normal,
            preedit: tab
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
                }));
            ctx.shell.request_redraw();
            ctx.shell.capture_event();
            return;
        }

        let Ok(tab) = self.tab.lock() else {
            return;
        };
        if let Some((_, press_pos)) = tab.pending_link_click {
            drop(tab);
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

        if tab.drag_selection.is_some() || ctx.state.left_button_down {
            drop(tab);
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
            let had_link = tab.hovered_link.is_some();
            drop(tab);
            if had_link {
                ctx.shell
                    .publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                        pane_id: self.pane_id,
                        target: None,
                    }));
            }
            return;
        };

        let hover = compute_hover_update(&tab, pos, ctx.bounds);
        drop(tab);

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
        let (has_pending_link, has_drag_sel) = self
            .tab
            .lock()
            .ok()
            .map_or((false, false), |tab| {
                (
                    tab.pending_link_click.is_some(),
                    tab.drag_selection.is_some(),
                )
            });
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
        let (mods_changed, had_hovered_cit, has_pending_prefix, can_accept_ghost) =
            self.tab.lock().ok().map_or((false, false, false, false), |tab| {
                let ghost_ready = tab.active_word_ghost.as_ref().is_some_and(|g| {
                    tab.session.selection().is_none()
                        && tab.session.cursor == DocPos::new(g.block, g.word_raw_range.end)
                });
                (
                    modifiers != tab.current_modifiers,
                    tab.hovered_citation.is_some(),
                    tab.keymap.pending_prefix().is_some(),
                    ghost_ready,
                )
            });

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

        let Some(stroke) = translate_iced_key(key, modifiers, text) else {
            return;
        };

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
