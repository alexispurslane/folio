//! Pointer, wheel, keyboard, clipboard, and IME event handling for `DocumentWidget`.

use super::geometry::{
    HitTestPoint, HoverUpdate, VerticalMove, check_trigger, find_hovered_link,
    is_buffer_mutating_command, selected_blocks_to_markdown, update_hover_state,
};
use super::{DocumentSignal, DocumentWidget, LiveTabModel, SelectionDragMode};
use folio_core::{
    BlockData, CitationTrigger, CommandEffect, DocPos, DocumentBuffer, EditOrigin, EditorCommand,
    Key, KeyOutcome, KeyPrefix, KeyStroke, word_range_at,
};
use folio_typo::Rect;
use iced::advanced::{Clipboard, Shell, input_method};
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::{Event, Rectangle};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(super) struct UpdateContext<'a, 'b, Message> {
    pub(super) bounds: Rectangle,
    pub(super) cursor: mouse::Cursor,
    pub(super) clipboard: &'a mut dyn Clipboard,
    pub(super) shell: &'a mut Shell<'b, Message>,
}

pub(crate) struct DocumentMutationInfo {
    pub(crate) doc_id: u64,
    pub(crate) version: u64,
    pub(crate) word_count: usize,
    pub(crate) block_count: usize,
}

impl DocumentMutationInfo {
    pub(crate) fn from_edit(tab: &LiveTabModel, doc: &DocumentBuffer) -> Self {
        Self {
            doc_id: tab.doc_id,
            version: doc.version(),
            word_count: doc.total_words(),
            block_count: doc.non_empty_block_count(),
        }
    }

    pub(crate) fn into_signal(self, pane_id: u64) -> DocumentSignal {
        DocumentSignal::DocumentMutated {
            pane_id,
            doc_id: self.doc_id,
            version: self.version,
            word_count: self.word_count,
            block_count: self.block_count,
        }
    }
}

pub(crate) fn accept_active_word_ghost_in_tab(
    tab: &mut LiveTabModel,
    services: &super::SharedRenderServices,
    typewriter_scroll: bool,
) -> Option<DocumentMutationInfo> {
    let ghost = tab.active_word_ghost.clone()?;
    if tab.session.selection().is_some()
        || tab.session.cursor != DocPos::new(ghost.block, ghost.word_raw_range.end)
    {
        return None;
    }
    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        if ghost.block >= doc.block_count()
            || doc
                .block_text(ghost.block)
                .get(ghost.word_raw_range.clone())
                != Some(ghost.typed.as_str())
        {
            tab.active_word_ghost = None;
            return None;
        }
        let range = DocPos::new(ghost.block, ghost.word_raw_range.start)
            ..DocPos::new(ghost.block, ghost.word_raw_range.end);
        let out = doc.replace_range(range, &ghost.replacement, tab.session.cursor);
        tab.session.cursor = out.new_cursor;
        tab.session.clear_selection();
        tab.active_word_ghost = None;
        if !typewriter_scroll {
            tab.scroll_caret_into_view(doc);
        }
        let vis = tab.visible_block_range(doc);
        services.index_hub.set_active_viewport(vis);
        Some(DocumentMutationInfo::from_edit(tab, doc))
    })
}

struct KeyStrokeMutationSummary {
    mutation: Option<DocumentMutationInfo>,
    cleared_block_sel: bool,
    app_cmd: Option<EditorCommand>,
    had_prefix: Option<KeyPrefix>,
    now_prefix: Option<KeyPrefix>,
    had_isearch: bool,
    isearch_q: Option<String>,
    trigger_update: Option<Option<CitationTrigger>>,
    caret_rect: Rect,
    selection_changed: bool,
}

impl<Message> DocumentWidget<Message> {
    pub(super) fn handle_update_event(
        &self,
        event: &Event,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) {
        self.request_ime_if_needed(ctx.bounds, ctx.shell);

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.current_modifiers = *mods;
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.current_modifiers = keyboard::Modifiers::default();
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
                self.handle_wheel_scrolled(*delta, ctx.bounds, ctx.cursor, ctx.shell);
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                self.handle_cursor_moved(*position, ctx.bounds, ctx.cursor, ctx.shell);
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                self.handle_left_button_pressed(ctx.bounds, ctx.cursor, ctx.shell);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                self.handle_left_button_released(ctx.shell);
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                self.handle_right_button_pressed(ctx.bounds, ctx.cursor, ctx.shell);
            }
            Event::InputMethod(ime_ev)
                if self.is_keyboard_focused() && !ctx.shell.is_event_captured() =>
            {
                self.handle_ime_event(ime_ev, ctx.shell);
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) if self.is_keyboard_focused() && !ctx.shell.is_event_captured() => {
                self.handle_key_pressed(key, *modifiers, text.as_deref(), ctx);
            }
            _ => {}
        }
    }

    fn sync_viewport_if_needed(&self, bounds: Rectangle, shell: &mut Shell<'_, Message>) {
        if bounds.width < 1.0 || bounds.height < 1.0 {
            return;
        }
        let needs_sync = if let Ok(mut tab) = self.tab.lock() {
            let size_changed = (tab.last_viewport_width - bounds.width).abs() > 0.5
                || (tab.last_viewport_height - bounds.height).abs() > 0.5;
            let epoch_changed = tab.last_synced_images_epoch != tab.images_layout_epoch;
            if size_changed {
                tab.last_viewport_width = bounds.width;
                tab.last_viewport_height = bounds.height;
                tab.visible_images.clear();
                tab.visible_videos.clear();
                tab.visible_metadata = None;
            }
            if size_changed || epoch_changed {
                tab.last_synced_images_epoch = tab.images_layout_epoch;
                true
            } else {
                false
            }
        } else {
            false
        };
        if needs_sync {
            shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                pane_id: self.pane_id,
            }));
        }
    }

    fn request_ime_if_needed(&self, bounds: Rectangle, shell: &mut Shell<'_, Message>) {
        if !self.is_keyboard_focused() {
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
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        let pointer_in_pane = cursor.is_over(bounds)
            || self
                .tab
                .lock()
                .ok()
                .is_some_and(|t| bounds.contains(t.last_pointer_window_pos));
        if !pointer_in_pane {
            return;
        }
        let dy = match delta {
            mouse::ScrollDelta::Lines { y, .. } => -f64::from(y) * 54.0,
            mouse::ScrollDelta::Pixels { y, .. } => -f64::from(y),
        };
        let (hovered_after, cit_hovered_after, link_hovered_after, needs_viewport_sync) =
            if let Ok(mut tab) = self.tab.lock() {
                let doc_handle = tab.doc.clone();
                let sync_images = doc_handle.read(|doc| {
                    let sync = tab.apply_scroll_delta(doc, dy, bounds.height);
                    let vis = tab.visible_block_range(doc);
                    if self.services.index_hub.active_doc_id() == tab.doc_id {
                        self.services.index_hub.set_active_viewport(vis.clone());
                        let center = vis.start + vis.len() / 2;
                        self.services
                            .height_worker
                            .recenter_viewport(tab.doc_id, center);
                    }
                    shell.request_redraw();
                    shell.capture_event();
                    sync
                });
                tab.pending_link_click = None;
                (
                    tab.hovered_block.take(),
                    tab.hovered_citation.take(),
                    tab.hovered_link.take(),
                    sync_images,
                )
            } else {
                (None, None, None, false)
            };

        if hovered_after.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::HoverChanged {
                pane_id: self.pane_id,
                hovered: None,
            }));
        }
        if cit_hovered_after.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                pane_id: self.pane_id,
                hovered: None,
            }));
        }
        if link_hovered_after.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                pane_id: self.pane_id,
                target: None,
            }));
        }
        if needs_viewport_sync {
            shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                pane_id: self.pane_id,
            }));
        }
    }

    fn handle_cursor_moved(
        &self,
        position: iced::Point,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Ok(mut tab) = self.tab.lock() {
            tab.last_pointer_window_y = position.y;
            tab.last_pointer_window_pos = position;
        }
        if self.flags.is_block_drag_pending() {
            shell.publish((self.on_signal)(DocumentSignal::BlockDragMoved {
                pane_id: self.pane_id,
                window_y: position.y,
            }));
            shell.request_redraw();
            shell.capture_event();
            return;
        }
        let pending_link_origin = self
            .tab
            .lock()
            .ok()
            .and_then(|t| t.pending_link_click.as_ref().map(|(_, p)| *p));
        if let Some(press_pos) = pending_link_origin {
            self.handle_pending_link_drag(press_pos, bounds, cursor, shell);
            return;
        }
        let is_dragging = self
            .tab
            .lock()
            .ok()
            .is_some_and(|t| t.drag_selection.is_some());
        if is_dragging {
            if let Some(abs_pos) = cursor.position() {
                let local_x = abs_pos.x - bounds.x;
                let local_y = abs_pos.y - bounds.y;
                if self.handle_drag_move(local_x, local_y, bounds.width, bounds.height) {
                    shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                        pane_id: self.pane_id,
                    }));
                }
                shell.request_redraw();
                shell.capture_event();
            }
            return;
        }

        let Some(pos) = cursor.position_in(bounds) else {
            let cleared_link = self
                .tab
                .lock()
                .ok()
                .is_some_and(|mut t| t.hovered_link.take().is_some());
            if cleared_link {
                shell.publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                    pane_id: self.pane_id,
                    target: None,
                }));
            }
            return;
        };
        let hover = if let Ok(mut tab) = self.tab.lock() {
            update_hover_state(&mut tab, pos, bounds)
        } else {
            HoverUpdate {
                block: None,
                citation: None,
                link: None,
            }
        };
        if let Some(hovered) = hover.block {
            shell.publish((self.on_signal)(DocumentSignal::HoverChanged {
                pane_id: self.pane_id,
                hovered,
            }));
        }
        if let Some(hovered) = hover.citation {
            shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                pane_id: self.pane_id,
                hovered,
            }));
        }
        if let Some(target) = hover.link {
            shell.publish((self.on_signal)(DocumentSignal::LinkHoverChanged {
                pane_id: self.pane_id,
                target,
            }));
        }
    }

    fn handle_pending_link_drag(
        &self,
        press_pos: iced::Point,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        let Some(abs_pos) = cursor.position() else {
            return;
        };
        let local_x = abs_pos.x - bounds.x;
        let local_y = abs_pos.y - bounds.y;
        if (local_x - press_pos.x).hypot(local_y - press_pos.y) <= 4.0 {
            return;
        }
        if let Ok(mut tab) = self.tab.lock() {
            tab.pending_link_click = None;
        }
        let _ = self.handle_left_press(press_pos.x, press_pos.y, bounds.width);
        if self.handle_drag_move(local_x, local_y, bounds.width, bounds.height) {
            shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                pane_id: self.pane_id,
            }));
        }
        shell.request_redraw();
        shell.capture_event();
    }

    fn handle_left_button_pressed(
        &self,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Some(pos) = cursor.position_in(bounds) {
            let was_focused = self
                .focused_editor_pane
                .swap(self.pane_id, Ordering::AcqRel)
                == self.pane_id;
            if !self.flags.is_focused() || !was_focused {
                shell.publish((self.on_signal)(DocumentSignal::Focused {
                    pane_id: self.pane_id,
                }));
            }
            let (cleared_cit, defer_link_click) = if let Ok(mut t) = self.tab.lock() {
                let cleared_cit = t.hovered_citation.take().is_some();
                let link_hit = (!t.current_modifiers.shift())
                    .then(|| find_hovered_link(&t, pos))
                    .flatten();
                if let Some(rect) = link_hit {
                    t.pending_link_click = Some((rect, pos));
                    t.drag_selection = None;
                    (cleared_cit, true)
                } else {
                    t.pending_link_click = None;
                    (cleared_cit, false)
                }
            } else {
                (false, false)
            };
            if cleared_cit {
                shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                    pane_id: self.pane_id,
                    hovered: None,
                }));
            }
            let cleared_blocks = if defer_link_click {
                self.tab.lock().ok().is_some_and(|mut t| {
                    let had = !t.selected_blocks.is_empty();
                    t.selected_blocks.clear();
                    had
                })
            } else {
                self.handle_left_press(pos.x, pos.y, bounds.width)
            };
            if cleared_blocks || self.flags.is_block_menu_open() {
                shell.publish((self.on_signal)(DocumentSignal::BlockSelectionCleared {
                    pane_id: self.pane_id,
                }));
            }
            if self.focused_spell_issue.is_some() {
                shell.publish((self.on_signal)(DocumentSignal::ClearSpellFocus {
                    pane_id: self.pane_id,
                }));
            }
            shell.request_redraw();
            shell.capture_event();
        } else if self
            .focused_editor_pane
            .compare_exchange(self.pane_id, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            shell.request_redraw();
        }
    }

    fn handle_left_button_released(&self, shell: &mut Shell<'_, Message>) {
        if self.flags.is_block_drag_pending() {
            shell.publish((self.on_signal)(DocumentSignal::BlockDragReleased {
                pane_id: self.pane_id,
            }));
            shell.request_redraw();
            shell.capture_event();
            return;
        }
        let activated_link = self
            .tab
            .lock()
            .ok()
            .and_then(|mut t| t.pending_link_click.take());
        if let Some((link_rect, _)) = activated_link {
            shell.publish((self.on_signal)(DocumentSignal::LinkActivated {
                pane_id: self.pane_id,
                target: link_rect.target,
            }));
            shell.capture_event();
            return;
        }
        let (open_block_menu_anchor, drag_ended) = self.finish_drag_selection(shell);
        if let Some(anchor_block) = open_block_menu_anchor {
            shell.publish((self.on_signal)(
                DocumentSignal::BlockSelectionMenuRequested {
                    pane_id: self.pane_id,
                    anchor_block,
                },
            ));
        } else if drag_ended {
            shell.publish((self.on_signal)(DocumentSignal::SelectionChanged {
                pane_id: self.pane_id,
            }));
        }
    }

    fn finish_drag_selection(&self, shell: &mut Shell<'_, Message>) -> (Option<usize>, bool) {
        let Ok(mut tab) = self.tab.lock() else {
            return (None, false);
        };
        if tab.drag_selection.take().is_none() {
            return (None, false);
        }
        shell.request_redraw();
        if !tab.selected_blocks.is_empty() {
            let anchor = tab.selected_blocks.iter().next_back().copied();
            if let Some(a) = anchor {
                tab.hovered_block = Some(a);
            }
            return (anchor, true);
        }
        if tab.session.mark == Some(tab.session.cursor) {
            tab.session.clear_selection();
        }
        (None, true)
    }

    fn handle_right_button_pressed(
        &self,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        let Some(pos) = cursor.position_in(bounds) else {
            return;
        };
        let was_focused = self
            .focused_editor_pane
            .swap(self.pane_id, Ordering::AcqRel)
            == self.pane_id;
        if !self.flags.is_focused() || !was_focused {
            shell.publish((self.on_signal)(DocumentSignal::Focused {
                pane_id: self.pane_id,
            }));
        }
        let (has_selection, click_pos) = self.handle_right_press(pos.x, pos.y, bounds.width);
        shell.request_redraw();
        shell.publish((self.on_signal)(DocumentSignal::ContextMenuRequested {
            pane_id: self.pane_id,
            window_x: bounds.x + pos.x,
            window_y: bounds.y + pos.y,
            has_selection,
            click_pos,
        }));
        shell.capture_event();
    }

    fn handle_ime_event(&self, ime_ev: &input_method::Event, shell: &mut Shell<'_, Message>) {
        match ime_ev {
            input_method::Event::Preedit(text, _) => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.ime_preedit = (!text.is_empty()).then(|| text.clone());
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            input_method::Event::Commit(text) => {
                if !text.is_empty() {
                    self.apply_text_insert(text, shell);
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            input_method::Event::Closed => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.ime_preedit = None;
                    shell.request_redraw();
                }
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
        let (cleared_cit, has_pending_prefix) = if let Ok(mut tab) = self.tab.lock() {
            tab.current_modifiers = modifiers;
            (
                tab.hovered_citation.take().is_some(),
                tab.keymap.pending_prefix().is_some(),
            )
        } else {
            (false, false)
        };
        if cleared_cit {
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
            && self.handle_shortcut_key(key, modifiers, ctx.shell)
        {
            return;
        }

        let Some(stroke) = translate_iced_key(key, modifiers, text) else {
            return;
        };

        self.handle_key_stroke(stroke, ctx);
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

    fn handle_shortcut_key(
        &self,
        key: &keyboard::Key,
        modifiers: keyboard::Modifiers,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        if matches!(key, keyboard::Key::Named(Named::Tab))
            && !modifiers.shift()
            && !modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo()
            && self.try_accept_active_word_ghost(shell)
        {
            shell.capture_event();
            return true;
        }
        false
    }

    fn handle_left_press(&self, local_x: f32, local_y: f32, viewport_width: f32) -> bool {
        let Ok(mut tab) = self.tab.lock() else {
            return false;
        };
        let doc_handle = tab.doc.clone();
        doc_handle.edit(EditOrigin::User, |doc| {
            let had_block_sel = !tab.selected_blocks.is_empty();
            tab.selected_blocks.clear();

            let prev_block = tab.session.cursor.block;
            tab.session.reset_kill_yank_chain();
            let pos = self.hit_test_pos(
                doc,
                &tab,
                HitTestPoint {
                    local_x,
                    local_y,
                    viewport_width,
                },
            );
            tab.preferred_visual_x = None;

            // Detect double-click (word) and triple-click (whole block).
            let now = Instant::now();
            let is_multi = tab.last_click_time.is_some_and(|t| {
                now.duration_since(t) <= Duration::from_millis(500)
                    && (local_x - tab.last_click_pos.0).hypot(local_y - tab.last_click_pos.1) <= 6.0
            });
            tab.click_streak = if is_multi {
                (tab.click_streak % 3) + 1
            } else {
                1
            };
            tab.last_click_time = Some(now);
            tab.last_click_pos = (local_x, local_y);

            if tab.current_modifiers.shift() {
                tab.session.ensure_shift_mark();
                let anchor = tab.session.mark.unwrap_or(tab.session.cursor);
                if pos.block != anchor.block {
                    select_block_range(&mut tab, anchor.block, pos.block);
                } else {
                    tab.session.cursor = pos;
                }
                tab.drag_selection = Some(SelectionDragMode::Char(anchor));
            } else {
                match tab.click_streak {
                    2 => {
                        let text = doc.block_text(pos.block).into_owned();
                        let wr = word_range_at(&text, pos.offset);
                        tab.session.mark = Some(DocPos::new(pos.block, wr.start));
                        tab.session.mark_from_shift = true;
                        tab.session.cursor = DocPos::new(pos.block, wr.end);
                        tab.drag_selection = Some(SelectionDragMode::Word {
                            block: pos.block,
                            anchor: wr,
                        });
                    }
                    3 => {
                        let len = doc.block_text_len(pos.block);
                        tab.session.mark = Some(DocPos::new(pos.block, 0));
                        tab.session.mark_from_shift = true;
                        tab.session.cursor = DocPos::new(pos.block, len);
                        tab.drag_selection = Some(SelectionDragMode::Block {
                            anchor_block: pos.block,
                        });
                    }
                    _ => {
                        tab.session.cursor = pos;
                        tab.session.clear_selection();
                        tab.drag_selection = Some(SelectionDragMode::Char(pos));
                    }
                }
            }

            if tab.session.cursor.block != prev_block && prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            tab.active_word_ghost = self.services.predict_active_ghost(
                doc,
                &tab.session,
                self.flags.is_spellcheck_enabled() && !self.flags.is_autocomplete_open(),
            );
            had_block_sel && tab.selected_blocks.is_empty()
        })
    }

    fn handle_drag_move(
        &self,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
        viewport_height: f32,
    ) -> bool {
        let Ok(mut tab) = self.tab.lock() else {
            return false;
        };
        let Some(mode) = tab.drag_selection.clone() else {
            return false;
        };
        let prev_scroll = tab.scroll_y;
        let doc_handle = tab.doc.clone();
        doc_handle.read(|doc| {
            // Gentle edge auto-scroll when dragging past top/bottom of viewport.
            if local_y < 16.0 {
                tab.scroll_y = (tab.scroll_y - 24.0).max(0.0);
            } else if local_y > viewport_height - 16.0 {
                let max_s = (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0);
                tab.scroll_y = (tab.scroll_y + 24.0).min(max_s);
            }

            let pos = self.hit_test_pos(
                doc,
                &tab,
                HitTestPoint {
                    local_x,
                    local_y: local_y.clamp(0.0, viewport_height),
                    viewport_width,
                },
            );

            apply_selection_drag_mode(&mut tab, doc, mode, pos);
        });
        (tab.scroll_y - prev_scroll).abs() > 0.01
    }

    fn handle_right_press(
        &self,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
    ) -> (bool, DocPos) {
        let Ok(mut tab) = self.tab.lock() else {
            return (false, DocPos::new(0, 0));
        };
        let doc_handle = tab.doc.clone();
        doc_handle.read(|doc| {
            let pos = self.hit_test_pos(
                doc,
                &tab,
                HitTestPoint {
                    local_x,
                    local_y,
                    viewport_width,
                },
            );
            let inside_existing = tab
                .session
                .selection()
                .is_some_and(|sel| pos >= sel.start && pos <= sel.end);
            if !inside_existing {
                tab.session.cursor = pos;
                tab.session.clear_selection();
            }
            (tab.session.selection().is_some(), pos)
        })
    }

    fn try_accept_active_word_ghost(&self, shell: &mut Shell<'_, Message>) -> bool {
        let Ok(mut tab) = self.tab.lock() else {
            return false;
        };
        let Some(mutation) = accept_active_word_ghost_in_tab(
            &mut tab,
            &self.services,
            self.flags.is_typewriter_scroll(),
        ) else {
            return false;
        };
        drop(tab);

        shell.request_redraw();
        shell.publish((self.on_signal)(mutation.into_signal(self.pane_id)));
        true
    }

    fn apply_text_insert(&self, text: &str, shell: &mut Shell<'_, Message>) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        tab.ime_preedit = None;
        tab.preferred_visual_x = None;
        let doc_handle = tab.doc.clone();
        let result = doc_handle.edit(EditOrigin::User, |doc| {
            let cur = doc.clamp_pos(tab.session.cursor);
            if matches!(
                doc.block(cur.block).data,
                BlockData::BibliographyEntry { .. }
            ) {
                return None;
            }
            tab.session.insert_text(doc, text);
            if !self.flags.is_typewriter_scroll() {
                tab.scroll_caret_into_view(doc);
            }
            let trigger = check_trigger(doc, tab.session.cursor);
            tab.active_word_ghost = self.services.predict_active_ghost(
                doc,
                &tab.session,
                self.flags.is_spellcheck_enabled() && trigger.is_none(),
            );
            let vis = tab.visible_block_range(doc);
            self.services.index_hub.set_active_viewport(vis);
            Some((
                trigger,
                DocumentMutationInfo::from_edit(&tab, doc),
                tab.last_caret_rect,
            ))
        });
        drop(tab);

        let Some((trigger, mutation, caret_rect)) = result else {
            return;
        };
        if trigger.is_some() || self.flags.is_autocomplete_open() {
            shell.publish((self.on_signal)(DocumentSignal::CitationTriggerChanged {
                pane_id: self.pane_id,
                trigger,
                caret_rect,
            }));
        }
        shell.publish((self.on_signal)(mutation.into_signal(self.pane_id)));
    }

    fn handle_key_stroke(&self, stroke: KeyStroke, ctx: &mut UpdateContext<'_, '_, Message>) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        let doc_handle = tab.doc.clone();
        let summary = doc_handle.edit(EditOrigin::User, |doc| {
            // Route typing, Enter, and Escape directly inside active incremental search (`C-s` / `C-r`).
            let had_isearch = tab.session.isearch.is_some();
            if had_isearch && self.handle_isearch_key_stroke(&mut tab, doc, stroke, ctx.shell) {
                return None;
            }

            let prev_version = doc.version();
            let prev_words = doc.total_words();
            let prev_blocks = doc.non_empty_block_count();
            let prev_cursor = tab.session.cursor;
            let prev_selection = tab.session.selection();
            let had_selection = tab.session.mark.is_some();
            let had_prefix = tab.keymap.pending_prefix();
            let outcome = tab.keymap.dispatch(stroke);
            let now_prefix = tab.keymap.pending_prefix();

            let is_visual_vert = matches!(
                outcome,
                KeyOutcome::Command(
                    EditorCommand::NextLine
                        | EditorCommand::PreviousLine
                        | EditorCommand::SelectNextLine
                        | EditorCommand::SelectPreviousLine
                )
            );
            if !is_visual_vert {
                tab.preferred_visual_x = None;
            }

            // Any non-isearch command exits active I-search cleanly before running.
            if had_isearch && !is_isearch_preserving_outcome(&outcome) {
                tab.session.isearch = None;
            }

            let (app_cmd, cleared_block_sel) = if !tab.selected_blocks.is_empty() {
                (
                    None,
                    handle_block_selection_outcome(doc, &mut tab, stroke, &outcome, ctx.clipboard),
                )
            } else {
                (
                    self.handle_editor_outcome(doc, &mut tab, &outcome, ctx),
                    false,
                )
            };

            if !self.flags.is_typewriter_scroll() {
                tab.scroll_caret_into_view(doc);
            }

            let mutated = doc.version() != prev_version;
            if mutated {
                let vis = tab.visible_block_range(doc);
                self.services.index_hub.set_active_viewport(vis);
            }
            let mutation = DocumentMutationInfo::from_edit(&tab, doc);
            let cursor_moved = tab.session.cursor != prev_cursor;
            let trigger_evaluated = app_cmd.is_none() && (mutated || cursor_moved);
            let trigger = trigger_evaluated
                .then(|| check_trigger(doc, tab.session.cursor))
                .flatten();
            let trigger_update = (trigger_evaluated
                && (trigger.is_some() || self.flags.is_autocomplete_open()))
            .then_some(trigger);
            tab.active_word_ghost = self.services.predict_active_ghost(
                doc,
                &tab.session,
                self.flags.is_spellcheck_enabled()
                    && trigger_update.as_ref().and_then(Option::as_ref).is_none(),
            );
            let publish_mutation = mutated
                && (matches!(outcome, KeyOutcome::Command(_))
                    || had_selection
                    || mutation.word_count != prev_words
                    || mutation.block_count != prev_blocks
                    || prev_version <= 1
                    || matches!(&outcome, KeyOutcome::InsertText(s) if s.contains('\n') || s.contains(']')));
            Some(KeyStrokeMutationSummary {
                mutation: publish_mutation.then_some(mutation),
                cleared_block_sel,
                app_cmd,
                had_prefix,
                now_prefix,
                had_isearch,
                isearch_q: tab.session.isearch.as_ref().map(|s| s.query.clone()),
                trigger_update,
                caret_rect: tab.last_caret_rect,
                selection_changed: tab.session.selection() != prev_selection,
            })
        });
        drop(tab);

        if let Some(summary) = summary {
            self.publish_key_stroke_signals(summary, ctx.shell);
        }
    }

    fn handle_isearch_key_stroke(
        &self,
        tab: &mut LiveTabModel,
        doc: &DocumentBuffer,
        stroke: KeyStroke,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        let isearch_query = match stroke.key {
            Key::Enter if !stroke.mods.ctrl() && !stroke.mods.alt() => {
                // Accept the current match and exit I-search without inserting a newline.
                tab.session.isearch = None;
                None
            }
            Key::Escape => {
                if let Some(st) = tab.session.isearch.take() {
                    tab.session.cursor = doc.clamp_pos(st.origin_cursor);
                    tab.scroll_caret_into_view(doc);
                }
                None
            }
            Key::Char(c) if !stroke.mods.ctrl() && !stroke.mods.alt() && !stroke.mods.meta() => {
                tab.session.isearch_push_char(doc, c);
                tab.scroll_caret_into_view(doc);
                tab.session.isearch.as_ref().map(|s| s.query.clone())
            }
            Key::Space if !stroke.mods.ctrl() && !stroke.mods.alt() => {
                tab.session.isearch_push_char(doc, ' ');
                tab.scroll_caret_into_view(doc);
                tab.session.isearch.as_ref().map(|s| s.query.clone())
            }
            Key::Backspace => {
                tab.session.isearch_backspace(doc);
                tab.scroll_caret_into_view(doc);
                tab.session.isearch.as_ref().map(|s| s.query.clone())
            }
            _ => return false,
        };

        shell.request_redraw();
        shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
            pane_id: self.pane_id,
            prefix: None,
            isearch_query,
        }));
        true
    }

    fn handle_editor_outcome(
        &self,
        doc: &mut DocumentBuffer,
        tab: &mut LiveTabModel,
        outcome: &KeyOutcome,
        ctx: &mut UpdateContext<'_, '_, Message>,
    ) -> Option<EditorCommand> {
        let viewport_width = ctx.bounds.width;
        match outcome {
            KeyOutcome::InsertText(s) => {
                insert_text_at_cursor(doc, tab, s);
                None
            }
            KeyOutcome::PendingPrefix(_) | KeyOutcome::Unhandled => None,
            KeyOutcome::Command(EditorCommand::NextLine) => {
                doc.break_undo_chain();
                self.move_visual_vertical(
                    doc,
                    tab,
                    VerticalMove {
                        delta: 1,
                        extend_selection: false,
                        viewport_width,
                    },
                );
                None
            }
            KeyOutcome::Command(EditorCommand::PreviousLine) => {
                doc.break_undo_chain();
                self.move_visual_vertical(
                    doc,
                    tab,
                    VerticalMove {
                        delta: -1,
                        extend_selection: false,
                        viewport_width,
                    },
                );
                None
            }
            KeyOutcome::Command(EditorCommand::SelectNextLine) => {
                doc.break_undo_chain();
                self.move_visual_vertical(
                    doc,
                    tab,
                    VerticalMove {
                        delta: 1,
                        extend_selection: true,
                        viewport_width,
                    },
                );
                None
            }
            KeyOutcome::Command(EditorCommand::SelectPreviousLine) => {
                doc.break_undo_chain();
                self.move_visual_vertical(
                    doc,
                    tab,
                    VerticalMove {
                        delta: -1,
                        extend_selection: true,
                        viewport_width,
                    },
                );
                None
            }
            KeyOutcome::Command(EditorCommand::Yank) => {
                self.handle_yank(doc, tab, ctx.clipboard);
                None
            }
            KeyOutcome::Command(cmd) => execute_editor_command(doc, tab, *cmd, ctx.clipboard),
        }
    }

    fn handle_yank(
        &self,
        doc: &mut DocumentBuffer,
        tab: &mut LiveTabModel,
        clipboard: &mut dyn Clipboard,
    ) {
        let cur = doc.clamp_pos(tab.session.cursor);
        if matches!(
            doc.block(cur.block).data,
            BlockData::BibliographyEntry { .. }
        ) {
            return;
        }
        // Sync external OS clipboard changes into the top of the kill ring (Emacs
        // `interprogram-paste-function` semantics) before yanking. When pasting a
        // single-line link into active `[@` citation autocomplete, strip trailing
        // newlines/spaces so the trigger does not split across blocks.
        if let Some(raw_clip) = clipboard.read(iced::advanced::clipboard::Kind::Standard)
            && !raw_clip.is_empty()
        {
            let clip = if self.flags.is_autocomplete_open() && !raw_clip.trim().contains('\n') {
                raw_clip.trim().to_owned()
            } else {
                raw_clip
            };
            if !clip.is_empty() && tab.session.kill_ring.current() != Some(clip.as_str()) {
                tab.session.kill_ring.push(clip, false, false);
            }
        }
        let _ = tab.session.execute(doc, EditorCommand::Yank);
    }

    fn publish_key_stroke_signals(
        &self,
        summary: KeyStrokeMutationSummary,
        shell: &mut Shell<'_, Message>,
    ) {
        shell.request_redraw();

        if self.focused_spell_issue.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::ClearSpellFocus {
                pane_id: self.pane_id,
            }));
        }
        if summary.cleared_block_sel {
            shell.publish((self.on_signal)(DocumentSignal::BlockSelectionCleared {
                pane_id: self.pane_id,
            }));
        }
        if summary.selection_changed {
            shell.publish((self.on_signal)(DocumentSignal::SelectionChanged {
                pane_id: self.pane_id,
            }));
        }
        if let Some(command) = summary.app_cmd {
            shell.publish((self.on_signal)(DocumentSignal::AppCommand {
                pane_id: self.pane_id,
                command,
            }));
        }
        if summary.had_prefix != summary.now_prefix
            || summary.had_isearch != summary.isearch_q.is_some()
            || summary.isearch_q.is_some()
        {
            shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                pane_id: self.pane_id,
                prefix: summary.now_prefix,
                isearch_query: summary.isearch_q,
            }));
        }
        if let Some(trigger) = summary.trigger_update {
            shell.publish((self.on_signal)(DocumentSignal::CitationTriggerChanged {
                pane_id: self.pane_id,
                trigger,
                caret_rect: summary.caret_rect,
            }));
        }
        if let Some(m) = summary.mutation {
            shell.publish((self.on_signal)(m.into_signal(self.pane_id)));
        }
    }
}

impl LiveTabModel {
    /// Applies vertical scroll `dy` clamped to document bounds and shifts cached visible rects.
    /// Returns `true` when `scroll_y` actually moved.
    pub(crate) fn apply_scroll_delta(
        &mut self,
        doc: &DocumentBuffer,
        dy: f64,
        viewport_height: f32,
    ) -> bool {
        let old_scroll = self.scroll_y;
        let max_scroll = (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0);
        self.scroll_y = (self.scroll_y + dy).clamp(0.0, max_scroll);
        let applied_dy = (self.scroll_y - old_scroll) as f32;
        if applied_dy.abs() <= 0.01 {
            return false;
        }
        for img in &mut self.visible_images {
            img.y -= applied_dy;
        }
        for vid in &mut self.visible_videos {
            vid.y -= applied_dy;
        }
        if let Some(ref mut meta) = self.visible_metadata {
            meta.y -= applied_dy;
        }
        for br in &mut self.visible_blocks {
            br.y -= applied_dy;
            br.grip_y -= applied_dy;
        }
        for cit in &mut self.visible_citations {
            cit.y -= applied_dy;
        }
        for link in &mut self.visible_links {
            link.y -= applied_dy;
        }
        true
    }
}

fn is_isearch_preserving_outcome(outcome: &KeyOutcome) -> bool {
    matches!(
        outcome,
        KeyOutcome::Command(
            EditorCommand::ISearchForward
                | EditorCommand::ISearchBackward
                | EditorCommand::KeyboardQuit
        ) | KeyOutcome::PendingPrefix(_)
    )
}

fn handle_block_selection_outcome(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    stroke: KeyStroke,
    outcome: &KeyOutcome,
    clipboard: &mut dyn Clipboard,
) -> bool {
    let indices: Vec<usize> = tab.selected_blocks.iter().copied().collect();
    match outcome {
        KeyOutcome::Command(
            EditorCommand::DeleteBackwardChar | EditorCommand::DeleteForwardChar,
        ) => {
            let cur = tab.session.cursor;
            let out = doc.delete_blocks(&indices, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Command(EditorCommand::KeyboardQuit) => {
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Unhandled if matches!(stroke.key, Key::Escape) => {
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Command(EditorCommand::CopyRegion) => {
            let md = selected_blocks_to_markdown(doc, &indices);
            tab.session.kill_ring.push(md.clone(), false, false);
            clipboard.write(iced::advanced::clipboard::Kind::Standard, md);
            false
        }
        KeyOutcome::Command(EditorCommand::KillRegion) => {
            let md = selected_blocks_to_markdown(doc, &indices);
            tab.session.kill_ring.push(md.clone(), false, false);
            clipboard.write(iced::advanced::clipboard::Kind::Standard, md);
            let cur = tab.session.cursor;
            let out = doc.delete_blocks(&indices, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            true
        }
        _ => false,
    }
}

pub(crate) fn insert_text_at_cursor(doc: &mut DocumentBuffer, tab: &mut LiveTabModel, s: &str) {
    let cur = doc.clamp_pos(tab.session.cursor);
    if matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    ) {
        // Derived bibliography entries are read-only; edits happen in prose citations.
    } else if matches!(
        doc.block(cur.block).data,
        BlockData::Image { .. } | BlockData::Video { .. } | BlockData::DocumentMetadata(_)
    ) {
        // Typing while an Image block is focused creates a Text block right below
        // instead of corrupting the image path.
        let out = doc.insert_block(cur.block + 1, BlockData::text(s), cur);
        tab.session.cursor = DocPos::new(out.new_cursor.block, s.len());
        tab.session.clear_selection();
    } else {
        tab.session.insert_text(doc, s);
    }
}

fn execute_editor_command(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    cmd: EditorCommand,
    clipboard: &mut dyn Clipboard,
) -> Option<EditorCommand> {
    let cur = doc.clamp_pos(tab.session.cursor);
    let on_read_only_bib = matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    );
    if on_read_only_bib && is_buffer_mutating_command(cmd) {
        // Derived bibliography entries are read-only; allow navigation, copy, undo,
        // search, and app actions while ignoring local text edits.
        return None;
    }
    match tab.session.execute(doc, cmd) {
        CommandEffect::Handled => None,
        CommandEffect::CopiedToClipboard(copied) => {
            clipboard.write(iced::advanced::clipboard::Kind::Standard, copied);
            None
        }
        CommandEffect::AppAction(action) => Some(action),
    }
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

fn select_block_range(tab: &mut LiveTabModel, anchor_block: usize, target_block: usize) {
    let lo = anchor_block.min(target_block);
    let hi = anchor_block.max(target_block);
    tab.selected_blocks = (lo..=hi).collect();
    tab.session.clear_selection();
    tab.session.cursor = DocPos::new(target_block, 0);
}

fn apply_selection_drag_mode(
    tab: &mut LiveTabModel,
    doc: &DocumentBuffer,
    mode: SelectionDragMode,
    pos: DocPos,
) {
    match mode {
        SelectionDragMode::Char(anchor) => {
            if pos.block != anchor.block {
                // Dragging across block boundaries promotes cleanly to whole-block selection
                // so releasing opens the Block Action Menu just like Shift-clicking handles.
                select_block_range(tab, anchor.block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            if pos != anchor {
                tab.session.mark = Some(anchor);
                tab.session.mark_from_shift = true;
                tab.session.cursor = pos;
            } else {
                tab.session.cursor = pos;
                tab.session.clear_selection();
            }
        }
        SelectionDragMode::Word { block, anchor } => {
            if pos.block != block {
                select_block_range(tab, block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            let text = doc.block_text(pos.block).into_owned();
            let cur_wr = word_range_at(&text, pos.offset);
            let anchor_start = DocPos::new(block, anchor.start);
            let anchor_end = DocPos::new(block, anchor.end);
            let cur_start = DocPos::new(pos.block, cur_wr.start);
            let cur_end = DocPos::new(pos.block, cur_wr.end);
            if cur_end >= anchor_end {
                tab.session.mark = Some(anchor_start);
                tab.session.cursor = cur_end;
            } else {
                tab.session.mark = Some(anchor_end);
                tab.session.cursor = cur_start;
            }
            tab.session.mark_from_shift = true;
        }
        SelectionDragMode::Block { anchor_block } => {
            if pos.block != anchor_block {
                select_block_range(tab, anchor_block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            let hi_len = doc.block_text_len(anchor_block);
            tab.session.mark = Some(DocPos::new(anchor_block, 0));
            tab.session.cursor = DocPos::new(anchor_block, hi_len);
            tab.session.mark_from_shift = true;
        }
    }
}
