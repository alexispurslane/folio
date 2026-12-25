//! Sole-mutator handlers for all `DocumentSignal` messages emitted by `DocumentWidget::update`.

use super::{
    ActiveOverlay, BlockMenuState, ContextMenuState, FolioApp, Message,
};
use crate::doc_widget::{
    DocumentImeEvent, DocumentSignal, KeyStrokeClipboard, KeyStrokeEnv, KeyStrokeResult,
    LeftReleaseOutcome, PointerDragEvent, PointerEnv, SelectionHandleKind,
    TouchHandleDragEndOutcome, accept_active_word_ghost_in_tab, apply_drag_move, apply_ime_event,
    apply_left_press, apply_right_press, apply_touch_handle_drag_move,
    apply_touch_handle_drag_start, apply_touch_long_press, apply_touch_tap, apply_wheel_scroll,
    execute_key_stroke, finish_drag_selection, finish_touch_handle_drag,
};
use crate::workspace::{DocId, PaneId, TabId};
use folio_cite::BookmarkCitation;
use folio_core::{DocPos, KeyStroke};
use iced::Task;
use iced::keyboard;
use iced::mouse;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) struct CursorMotionAnchor {
    pub(super) tab_id: crate::workspace::TabId,
    pub(super) block: usize,
    pub(super) caret: folio_typo::Rect,
    pub(super) optical: crate::motion::CursorOpticalSnapshot,
}

impl FolioApp {
    pub(super) fn handle_document_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::Focused { pane_id } => self.handle_focused_signal(PaneId(pane_id)),
            DocumentSignal::Blurred { pane_id } => self.handle_blurred_signal(pane_id),
            DocumentSignal::HoverChanged {
                pane_id,
                hovered,
                pointer_window_y,
            } => self.handle_hover_changed_signal(PaneId(pane_id), hovered, pointer_window_y),
            DocumentSignal::CitationHoverChanged { pane_id, hovered } => {
                self.handle_citation_hover_signal(PaneId(pane_id), hovered)
            }
            DocumentSignal::LinkHoverChanged { pane_id, target } => {
                self.handle_link_hover_signal(PaneId(pane_id), target)
            }
            DocumentSignal::LinkActivated { pane_id, target } => {
                self.handle_link_activated(PaneId(pane_id), &target)
            }
            DocumentSignal::EntityActivated {
                pane_id,
                entity_name,
            } => self.inspect_entity_from_canvas(PaneId(pane_id), &entity_name),
            DocumentSignal::BlockDragMoved {
                window_y,
                from_touch,
                ..
            } => {
                if from_touch {
                    self.dispatch_update(Message::TouchBlockDragMove(window_y))
                } else {
                    self.dispatch_update(Message::BlockDragMove(window_y))
                }
            }
            DocumentSignal::BlockSelectionMenuRequested {
                pane_id,
                anchor_block,
            } => self.handle_block_selection_menu_requested(PaneId(pane_id), anchor_block),
            DocumentSignal::ViewportChanged {
                pane_id,
                width,
                height,
            } => self.handle_viewport_changed_signal(PaneId(pane_id), width, height),
            DocumentSignal::ContextMenuRequested {
                pane_id,
                window_x,
                window_y,
                has_selection,
                click_pos,
            } => self.handle_context_menu_requested(
                PaneId(pane_id),
                (window_x, window_y),
                has_selection,
                click_pos,
            ),
            DocumentSignal::CloseAutocomplete { .. } => {
                self.dismiss_autocomplete();
                Task::none()
            }
            DocumentSignal::StatusChanged {
                prefix,
                isearch_query,
                ..
            } => self.handle_status_changed_signal(prefix, isearch_query),
            DocumentSignal::CitationTriggerChanged {
                pane_id,
                trigger,
                caret_rect,
            } => self.handle_citation_trigger_signal(PaneId(pane_id), trigger, caret_rect),
            DocumentSignal::AutocompleteMove { delta, .. } => {
                self.handle_autocomplete_move_signal(delta)
            }
            DocumentSignal::AcceptCitationAutocomplete { .. } => {
                let idx = self.overlay.as_autocomplete().map_or(0, |a| a.selected);
                self.accept_autocomplete(idx)
            }
            DocumentSignal::DocumentMutated {
                doc_id,
                word_count,
                block_count,
                ..
            } => self.handle_document_mutated(DocId(doc_id), word_count, block_count),
            DocumentSignal::AppCommand { pane_id, command } => {
                self.handle_app_command(PaneId(pane_id), command)
            }
            DocumentSignal::KeyStroke {
                pane_id,
                stroke,
                external_clipboard,
            } => self.handle_key_stroke_signal(PaneId(pane_id), stroke, external_clipboard),
            DocumentSignal::AcceptWordGhost { pane_id } => {
                self.handle_accept_word_ghost_signal(PaneId(pane_id))
            }
            DocumentSignal::Ime { pane_id, event } => {
                self.handle_ime_signal(PaneId(pane_id), event)
            }
            DocumentSignal::ModifiersChanged { pane_id, modifiers } => {
                self.set_tab_modifiers(PaneId(pane_id), modifiers)
            }
            DocumentSignal::WindowUnfocused { pane_id } => {
                self.set_tab_modifiers(PaneId(pane_id), keyboard::Modifiers::default())
            }
            DocumentSignal::WheelScrolled {
                pane_id,
                delta,
                viewport_height,
            } => self.handle_wheel_scrolled_signal(PaneId(pane_id), delta, viewport_height),
            DocumentSignal::LeftPressed {
                pane_id,
                local_x,
                local_y,
                viewport_width,
            } => self.handle_left_pressed_signal(PaneId(pane_id), local_x, local_y, viewport_width),
            DocumentSignal::PointerDragged {
                pane_id,
                local_x,
                local_y,
                viewport_width,
                viewport_height,
                window_pos,
            } => self.handle_pointer_dragged_signal(
                PaneId(pane_id),
                PointerDragEvent {
                    local: iced::Point::new(local_x, local_y),
                    viewport: iced::Size::new(viewport_width, viewport_height),
                    window_pos,
                },
            ),
            DocumentSignal::LeftReleased { pane_id } => {
                self.handle_left_released_signal(PaneId(pane_id))
            }
            DocumentSignal::RightPressed {
                pane_id,
                local_x,
                local_y,
                window_x,
                window_y,
                viewport_width,
            } => self.handle_right_pressed_signal(
                PaneId(pane_id),
                iced::Point::new(local_x, local_y),
                (window_x, window_y),
                viewport_width,
            ),
            touch_sig => self.handle_touch_signal(touch_sig),
        }
    }

    fn handle_touch_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::TouchHoldStarted {
                pane_id,
                seq,
                local_x,
                local_y,
                window_x,
                window_y,
                viewport_width,
            } => self.handle_touch_hold_started(super::app_state::PendingTouchHold {
                pane_id: PaneId(pane_id),
                seq,
                local_x,
                local_y,
                window_x,
                window_y,
                viewport_width,
                fired: false,
            }),
            DocumentSignal::TouchHoldCancelled { pane_id, seq } => {
                if self
                    .input
                    .pending_touch_hold
                    .is_some_and(|h| h.pane_id == PaneId(pane_id) && h.seq == seq)
                {
                    self.input.pending_touch_hold = None;
                }
                Task::none()
            }
            DocumentSignal::TouchTapped {
                pane_id,
                local_x,
                local_y,
                viewport_width,
                tap_streak,
            } => self.handle_touch_tapped(
                PaneId(pane_id),
                iced::Point::new(local_x, local_y),
                viewport_width,
                tap_streak,
            ),
            DocumentSignal::TouchFlingStarted {
                pane_id,
                velocity_px_per_sec,
                viewport_height,
            } => self.handle_touch_fling_started(
                PaneId(pane_id),
                velocity_px_per_sec,
                viewport_height,
            ),
            DocumentSignal::TouchHandleDragStarted { pane_id, which } => {
                self.handle_touch_handle_drag_started(PaneId(pane_id), which)
            }
            DocumentSignal::TouchHandleDragged {
                pane_id,
                which,
                local_x,
                local_y,
                viewport_width,
                viewport_height,
            } => self.handle_touch_handle_dragged(
                PaneId(pane_id),
                which,
                iced::Point::new(local_x, local_y),
                iced::Size::new(viewport_width, viewport_height),
            ),
            DocumentSignal::TouchHandleDragEnded { pane_id } => {
                self.handle_touch_handle_drag_ended(PaneId(pane_id))
            }
            _ => Task::none(),
        }
    }

    fn handle_blurred_signal(&self, pane_id: u64) -> Task<Message> {
        let _ = self.input.focused_editor_pane.compare_exchange(
            pane_id,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        Task::none()
    }

    /// Single-owner transition clearing both `self.hover.block` and every tab's mirrored
    /// `hovered_block` key so `DocumentWidget::compute_hover_update` never suppresses a fresh
    /// `HoverChanged` signal against stale tab hover state.
    pub(super) fn clear_block_hover(&mut self) {
        self.hover.block = None;
        for tab in self.tab_models.values_mut() {
            tab.hovered_block = None;
        }
    }

    fn handle_hover_changed_signal(
        &mut self,
        pid: PaneId,
        hovered: Option<crate::render_list::HoveredBlock>,
        pointer_window_y: f32,
    ) -> Task<Message> {
        if hovered.is_some() {
            self.input.last_input_was_touch = false;
        }
        let normalized = hovered.map(|hb| crate::render_list::HoveredBlock::new(hb.rect, hb.insert_edge));
        let suppress = self.drag.is_active() || self.overlay.blocks_drag_gripper();
        if let Some(tab_id) = self.workspace.active_tab_of(pid).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            if pointer_window_y > 0.0 {
                tab.last_pointer_window_y = pointer_window_y;
            }
            if !suppress {
                tab.hovered_block = normalized.map(|hb| (hb.rect.block_idx, hb.insert_edge));
            }
        }
        if !suppress {
            self.hover.block = normalized.map(|hb| (pid, hb));
        }
        Task::none()
    }

    fn handle_citation_hover_signal(
        &mut self,
        pid: PaneId,
        hovered: Option<crate::render_list::VisibleCitationRect>,
    ) -> Task<Message> {
        if let Some(tab_id) = self.workspace.active_tab_of(pid).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.hovered_citation = hovered.clone();
        }
        self.handle_citation_hover_changed(pid, hovered)
    }

    fn handle_link_hover_signal(
        &mut self,
        pid: PaneId,
        target: Option<String>,
    ) -> Task<Message> {
        if let Some(tab_id) = self.workspace.active_tab_of(pid).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.hovered_link = target.clone();
        }
        self.handle_link_hover_changed(pid, target);
        Task::none()
    }

    fn handle_status_changed_signal(
        &mut self,
        prefix: Option<folio_core::KeyPrefix>,
        isearch_query: Option<String>,
    ) -> Task<Message> {
        if prefix.is_some() {
            self.overlay.close_autocomplete();
        }
        self.input.active_prefix = prefix;
        self.input.active_isearch = isearch_query;
        Task::none()
    }

    fn handle_citation_trigger_signal(
        &mut self,
        pane_id: PaneId,
        trigger: Option<super::AutocompleteTrigger>,
        caret_rect: folio_typo::Rect,
    ) -> Task<Message> {
        if let Some(trig) = trigger {
            return self.open_or_update_unified_autocomplete(pane_id, trig, caret_rect);
        }
        self.clear_slash_dismissal();
        self.overlay.close_autocomplete();
        Task::none()
    }

    fn handle_autocomplete_move_signal(&mut self, delta: isize) -> Task<Message> {
        if let Some(ac) = self.overlay.as_autocomplete_mut() {
            let total = ac.total_items();
            if total > 0 {
                if ac.is_slash_empty_grid() {
                    ac.selected = crate::block_picker::step_picker_grid(ac.selected, total, 0, delta);
                } else {
                    let len = total as isize;
                    ac.selected = (ac.selected as isize + delta).rem_euclid(len) as usize;
                }
            }
        }
        Task::none()
    }

    fn set_tab_modifiers(
        &mut self,
        pane_id: PaneId,
        modifiers: keyboard::Modifiers,
    ) -> Task<Message> {
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.current_modifiers = modifiers;
        }
        Task::none()
    }

    fn handle_focused_signal(&mut self, target: PaneId) -> Task<Message> {
        self.overlay.close_settings();
        if !self.focus_pane_and_sync(target) {
            self.dismiss_pane_popups();
        }
        self.focus_editor()
    }

    fn handle_viewport_changed_signal(
        &mut self,
        pane_id: PaneId,
        width: f32,
        height: f32,
    ) -> Task<Message> {
        let mut size_changed = false;
        if width >= 1.0
            && height >= 1.0
            && let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            size_changed = (tab.last_viewport_width - width).abs() > 0.5
                || (tab.last_viewport_height - height).abs() > 0.5;
            if size_changed {
                tab.last_viewport_width = width;
                tab.last_viewport_height = height;
                tab.visible_images = Arc::from([]);
                tab.visible_videos = Arc::from([]);
                tab.visible_metadata = None;
            }
            tab.last_synced_images_epoch = tab.images_layout_epoch;
        }
        if size_changed && pane_id == self.workspace.focused_pane {
            self.sync_height_worker_typography_if_changed();
        }
        self.ensure_visible_images_loaded();
        self.recenter_convergence_for_viewport();
        self.sync_selection_toolbar_on_change();
        Task::none()
    }

    fn handle_wheel_scrolled_signal(
        &mut self,
        pane_id: PaneId,
        delta: mouse::ScrollDelta,
        viewport_height: f32,
    ) -> Task<Message> {
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id) else {
            return Task::none();
        };
        self.motion.cancel_scroll_glide(Some(tab_id.0));
        let Some(tab) = self.tab_models.get_mut(&tab_id) else {
            return Task::none();
        };
        let outcome = apply_wheel_scroll(tab, delta, viewport_height, &self.services);
        if outcome.cleared.block && !self.drag.is_active() && !self.overlay.blocks_drag_gripper() {
            self.hover.block = None;
        }
        if outcome.cleared.citation {
            self.hover.citation = None;
        }
        if outcome.cleared.link {
            self.handle_link_hover_changed(pane_id, None);
        }
        self.suspend_typewriter_on_user_scroll(tab_id, outcome.scrolled);
        if outcome.scrolled {
            self.ensure_visible_images_loaded();
            self.recenter_convergence_for_viewport();
            self.sync_selection_toolbar_on_change();
        }
        Task::none()
    }

    /// Single owner of typewriter suspension: marks `tab_id` as scrolled away by the user when
    /// the typewriter preference is on and the scroll really moved (`moved`). Programmatic
    /// scrolls never call this.
    pub(super) fn suspend_typewriter_on_user_scroll(&mut self, tab_id: TabId, moved: bool) {
        if moved
            && self.settings.typewriter_scroll
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.typewriter_suspended = true;
        }
    }

    fn focus_pane_on_press(&mut self, pane_id: PaneId, dismiss_popups: bool) -> Task<Message> {
        self.overlay.close_settings();
        if dismiss_popups {
            self.dismiss_pane_popups();
        }
        if self.overlay.blocks_editor_keyboard() {
            self.input.focused_editor_pane.store(0, Ordering::Release);
            return Task::none();
        }
        let was_editor_focused = self
            .input
            .focused_editor_pane
            .swap(pane_id.0, Ordering::AcqRel)
            == pane_id.0;
        if self.focus_pane_and_sync(pane_id) {
            return self.focus_editor();
        }
        if !was_editor_focused {
            self.focus_editor()
        } else {
            Task::none()
        }
    }

    fn with_pane_pointer_env<R>(
        &mut self,
        pane_id: PaneId,
        f: impl FnOnce(&mut crate::doc_widget::LiveTabModel, &PointerEnv<'_>) -> R,
    ) -> Option<R> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let autocomplete_open = self
            .overlay
            .as_autocomplete()
            .is_some_and(|a| a.pane_id == pane_id);
        let typewriter_scroll = self
            .tab_models
            .get(&tab_id)?
            .typewriter_engaged(self.settings.typewriter_scroll);
        let env = PointerEnv {
            services: &self.services,
            typo: &self.typo,
            spellcheck_enabled: self.settings.spellcheck_enabled,
            autocomplete_open,
            typewriter_scroll,
        };
        let tab = self.tab_models.get_mut(&tab_id)?;
        Some(f(tab, &env))
    }

    fn pane_active_tab_mut(&mut self, pane_id: PaneId) -> Option<&mut crate::doc_widget::LiveTabModel> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        self.tab_models.get_mut(&tab_id)
    }

    fn classify_tab_optical_transition(
        tab: &crate::doc_widget::LiveTabModel,
        anchor: &CursorMotionAnchor,
    ) -> crate::motion::OpticalTransition {
        let after = Self::tab_optical_snapshot(tab);
        let line_changed = (tab.current_caret_rect().y - anchor.caret.y).abs() > 2.0;
        tab.doc.read(|doc| {
            crate::motion::classify_optical_transition(
                &anchor.optical,
                &after,
                |idx| {
                    if idx < doc.block_count() {
                        doc.block_text(idx).into_owned()
                    } else {
                        String::new()
                    }
                },
                line_changed,
            )
        })
    }

    fn tab_optical_snapshot(
        tab: &crate::doc_widget::LiveTabModel,
    ) -> crate::motion::CursorOpticalSnapshot {
        let doc_version = tab.doc.read(folio_core::DocumentBuffer::version);
        crate::motion::CursorOpticalSnapshot {
            cursor: tab.session.cursor,
            selection: tab.session.selection(),
            selected_blocks: tab.selected_blocks.clone(),
            doc_version,
        }
    }

    pub(super) fn active_pane_cursor_anchor(&self, pane_id: PaneId) -> Option<CursorMotionAnchor> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let tab = self.tab_models.get(&tab_id)?;
        Some(CursorMotionAnchor {
            tab_id,
            block: tab.session.cursor.block,
            caret: tab.current_caret_rect(),
            optical: Self::tab_optical_snapshot(tab),
        })
    }

    pub(super) fn apply_cursor_motion_delta(
        &mut self,
        pane_id: PaneId,
        anchor: CursorMotionAnchor,
        next_block: usize,
    ) {
        self.motion.cancel_scroll_glide(Some(anchor.tab_id.0));
        let transition = self
            .tab_models
            .get(&anchor.tab_id)
            .map(|tab| Self::classify_tab_optical_transition(tab, &anchor))
            .unwrap_or_default();
        self.motion
            .begin_caret_glide_with_style(pane_id.0, anchor.caret, transition.macro_glide);
        for (scope, kind) in transition.flashes {
            self.motion.trigger_range_flash(pane_id.0, scope, kind);
        }
        if self.settings.focus_dimming != crate::render_list::FocusDimmingMode::Off
            && anchor.block != next_block
        {
            self.motion
                .trigger_focus_lamp(pane_id.0, anchor.block, next_block);
        }
    }

    fn handle_left_pressed_signal(
        &mut self,
        pane_id: PaneId,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
    ) -> Task<Message> {
        self.input.last_input_was_touch = false;
        let focus_task = self.focus_pane_on_press(pane_id, true);
        let prev_anchor = self.active_pane_cursor_anchor(pane_id);

        let Some(outcome) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_left_press(tab, local_x, local_y, viewport_width, env)
        }) else {
            return focus_task;
        };
        if let Some(anchor) = prev_anchor
            && let Some(next_block) = self
                .tab_models
                .get(&anchor.tab_id)
                .map(|t| t.session.cursor.block)
        {
            self.apply_cursor_motion_delta(pane_id, anchor, next_block);
        }
        if outcome.cleared_citation_hover {
            self.hover.citation = None;
        }
        if outcome.cleared_blocks {
            self.overlay.close_block_menu();
        }
        if self.spelling.focused_issue.is_some() {
            self.spelling.focused_issue = None;
        }
        self.sync_wordstar_rail_motion();
        focus_task
    }

    fn handle_pointer_dragged_signal(
        &mut self,
        pane_id: PaneId,
        drag: PointerDragEvent,
    ) -> Task<Message> {
        let Some(scrolled) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_drag_move(tab, drag, env)
        }) else {
            return Task::none();
        };
        if scrolled {
            self.ensure_visible_images_loaded();
            self.recenter_convergence_for_viewport();
        }
        Task::none()
    }

    fn handle_left_released_signal(&mut self, pane_id: PaneId) -> Task<Message> {
        if self.drag.as_block().is_some() {
            return self.dispatch_update(Message::BlockDragRelease);
        }
        let Some(tab) = self.pane_active_tab_mut(pane_id) else {
            return Task::none();
        };
        let outcome = finish_drag_selection(tab);
        match outcome {
            LeftReleaseOutcome::LinkActivated(target) => {
                self.handle_link_activated(pane_id, &target)
            }
            LeftReleaseOutcome::EntityActivated(entity_name) => {
                self.inspect_entity_from_canvas(pane_id, &entity_name)
            }
            LeftReleaseOutcome::WordGhostAccepted => self.handle_accept_word_ghost_signal(pane_id),
            LeftReleaseOutcome::SelectionChanged => {
                self.sync_selection_toolbar_on_change();
                Task::none()
            }
            LeftReleaseOutcome::None => Task::none(),
        }
    }

    fn handle_right_pressed_signal(
        &mut self,
        pane_id: PaneId,
        local: iced::Point,
        window_pos: (f32, f32),
        viewport_width: f32,
    ) -> Task<Message> {
        self.input.last_input_was_touch = false;
        let focus_task = self.focus_pane_on_press(pane_id, false);

        let Some((has_selection, click_pos)) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_right_press(tab, local.x, local.y, viewport_width, env)
        }) else {
            return focus_task;
        };
        let menu_task =
            self.handle_context_menu_requested(pane_id, window_pos, has_selection, click_pos);
        Task::batch([focus_task, menu_task])
    }

    fn handle_accept_word_ghost_signal(&mut self, pane_id: PaneId) -> Task<Message> {
        if let Some(task) = self.try_route_word_ghost_to_transclusion(pane_id) {
            return task;
        }
        let services = Arc::clone(&self.services);
        let preference_on = self.settings.typewriter_scroll;
        let Some(tab) = self.pane_active_tab_mut(pane_id) else {
            return Task::none();
        };
        tab.resume_typewriter();
        let typewriter = tab.typewriter_engaged(preference_on);
        let mutation = accept_active_word_ghost_in_tab(tab, &services, typewriter);
        if let Some(m) = mutation {
            return self.handle_document_mutated(DocId(m.doc_id), m.word_count, m.block_count);
        }
        Task::none()
    }

    fn handle_ime_signal(&mut self, pane_id: PaneId, event: DocumentImeEvent) -> Task<Message> {
        let routed_task = match &event {
            DocumentImeEvent::Commit(text) => {
                self.try_route_ime_commit_to_transclusion(pane_id, text)
            }
            DocumentImeEvent::ReplaceSurrounding {
                delete_before_chars,
                delete_after_chars,
                text,
            } => self.try_route_ime_replace_surrounding_to_transclusion(
                pane_id,
                *delete_before_chars,
                *delete_after_chars,
                text,
            ),
            DocumentImeEvent::Preedit(_) | DocumentImeEvent::Closed => None,
        };
        if let Some(task) = routed_task {
            self.sync_selection_toolbar_on_change();
            return task;
        }
        let ac_open = self
            .overlay
            .as_autocomplete()
            .is_some_and(|a| a.pane_id == pane_id);
        let prev_anchor = self.active_pane_cursor_anchor(pane_id);
        let Some(Some(commit)) =
            self.with_pane_pointer_env(pane_id, |tab, env| apply_ime_event(tab, event, env))
        else {
            return Task::none();
        };
        self.sync_selection_toolbar_on_change();
        if let Some(anchor) = prev_anchor
            && let Some(next_block) = self
                .tab_models
                .get(&anchor.tab_id)
                .map(|t| t.session.cursor.block)
        {
            self.apply_cursor_motion_delta(pane_id, anchor, next_block);
        }
        self.arm_focus_veil_if_eligible();
        let mut tasks = Vec::new();
        if commit.trigger.is_some() || ac_open {
            if let Some(trig) = commit.trigger {
                tasks.push(self.open_or_update_unified_autocomplete(
                    pane_id,
                    trig,
                    commit.caret_rect,
                ));
            } else {
                self.overlay.close_autocomplete();
            }
        }
        tasks.push(self.handle_document_mutated(
            DocId(commit.mutation.doc_id),
            commit.mutation.word_count,
            commit.mutation.block_count,
        ));
        Task::batch(tasks)
    }

    fn try_smart_block_paste_on_keystroke(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        stroke: KeyStroke,
        external_clipboard: Option<&str>,
    ) -> Option<Task<Message>> {
        let is_yank = self.tab_models.get(&tab_id).is_some_and(|tab| {
            if tab.session.isearch.is_some() {
                return false;
            }
            let mut probe = tab.keymap.clone();
            matches!(
                probe.dispatch(stroke),
                folio_core::KeyOutcome::Command(folio_core::EditorCommand::Yank)
            )
        });
        if !is_yank {
            return None;
        }
        if let Some(ext) = external_clipboard {
            self.clipboard.reconcile_external_read(Some(ext));
        }
        let payload = self.clipboard.resolve_paste_blocks_only()?;
        let insert_at = {
            let tab = self.tab_models.get_mut(&tab_id)?;
            let _ = tab.keymap.dispatch(stroke);
            tab.selected_blocks
                .last()
                .copied()
                .unwrap_or(tab.session.cursor.block)
                + 1
        };
        self.input.active_prefix = None;
        self.overlay.close_autocomplete();
        Some(self.commit_paste_blocks_payload(pane_id, insert_at, payload, true))
    }

    fn handle_key_stroke_signal(
        &mut self,
        pane_id: PaneId,
        stroke: KeyStroke,
        external_clipboard: Option<String>,
    ) -> Task<Message> {
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id) else {
            return Task::none();
        };
        if let Some(task) = self.try_smart_block_paste_on_keystroke(
            pane_id,
            tab_id,
            stroke,
            external_clipboard.as_deref(),
        ) {
            return task;
        }
        if let Some(task) = self.try_route_keystroke_to_transclusion(
            pane_id,
            stroke,
            external_clipboard.clone(),
        ) {
            return task;
        }
        let ac_open = self
            .overlay
            .as_autocomplete()
            .is_some_and(|a| a.pane_id == pane_id);
        let preference_on = self.settings.typewriter_scroll;
        let Some(tab) = self.tab_models.get_mut(&tab_id) else {
            return Task::none();
        };
        tab.resume_typewriter();
        let prev_caret = tab.current_caret_rect();
        let prev_block = tab.session.cursor.block;
        let prev_optical = Self::tab_optical_snapshot(tab);
        let mut env = KeyStrokeEnv {
            services: &self.services,
            typo: &self.typo,
            viewport_width: tab.last_viewport_width,
            autocomplete_open: ac_open,
            spellcheck_enabled: self.settings.spellcheck_enabled,
            typewriter_scroll: tab.typewriter_engaged(preference_on),
            writing: self.settings.writing,
            external_clipboard,
            clipboard_write: KeyStrokeClipboard::None,
        };
        let result = execute_key_stroke(tab, stroke, &mut env);
        let next_block = tab.session.cursor.block;
        self.apply_cursor_motion_delta(
            pane_id,
            CursorMotionAnchor {
                tab_id,
                block: prev_block,
                caret: prev_caret,
                optical: prev_optical,
            },
            next_block,
        );
        self.arm_focus_veil_if_eligible();
        match result {
            KeyStrokeResult::IsearchHandled { isearch_query } => {
                self.input.active_prefix = None;
                self.input.active_isearch = isearch_query;
                Task::none()
            }
            KeyStrokeResult::Applied(summary) => {
                let mut tasks = Vec::new();
                if self.spelling.focused_issue.is_some() {
                    self.spelling.focused_issue = None;
                }
                if summary.cleared_block_sel {
                    self.overlay.close_block_menu();
                }
                if summary.selection_changed {
                    self.sync_selection_toolbar_on_change();
                } else if prev_block != next_block {
                    self.sync_wordstar_rail_motion();
                }
                if let Some(command) = summary.app_cmd {
                    tasks.push(self.handle_app_command(pane_id, command));
                }
                if summary.had_prefix != summary.now_prefix
                    || summary.had_isearch != summary.isearch_q.is_some()
                    || summary.isearch_q.is_some()
                {
                    if summary.now_prefix.is_some() {
                        self.overlay.close_autocomplete();
                    }
                    self.input.active_prefix = summary.now_prefix;
                    self.input.active_isearch = summary.isearch_q;
                }
                if let Some(trigger) = summary.trigger_update {
                    if let Some(trig) = trigger {
                        tasks.push(self.open_or_update_unified_autocomplete(
                            pane_id,
                            trig,
                            summary.caret_rect,
                        ));
                    } else {
                        self.clear_slash_dismissal();
                        self.overlay.close_autocomplete();
                    }
                }
                if let Some(m) = summary.mutation {
                    tasks.push(self.handle_document_mutated(
                        DocId(m.doc_id),
                        m.word_count,
                        m.block_count,
                    ));
                } else if let Some(doc_id) = summary.mutated_doc_id {
                    self.on_document_edited_for_autosave(DocId(doc_id));
                }
                match summary.clipboard_write {
                    KeyStrokeClipboard::None => {}
                    KeyStrokeClipboard::Text(clip_text) => {
                        self.clipboard.record_text_copy(&clip_text);
                        tasks.push(iced::clipboard::write(clip_text));
                    }
                    KeyStrokeClipboard::Blocks { blocks, markdown } => {
                        self.clipboard.record_blocks_copy(blocks, markdown.clone());
                        if !markdown.is_empty() {
                            tasks.push(iced::clipboard::write(markdown));
                        }
                    }
                }
                Task::batch(tasks)
            }
        }
    }

    fn handle_citation_hover_changed(
        &mut self,
        pane_id: PaneId,
        hovered: Option<crate::render_list::VisibleCitationRect>,
    ) -> Task<Message> {
        if self.drag.is_active() || self.overlay.blocks_hover_chrome() {
            self.hover.citation = None;
            return Task::none();
        }
        self.hover.citation = hovered.map(|rect| (pane_id, rect));
        if let Some((_, ref cit)) = self.hover.citation {
            let snap = self.citations_ui.search_index.load();
            let domains: Vec<String> = cit
                .keys
                .iter()
                .filter_map(|k| snap.get_by_key(k).map(BookmarkCitation::domain))
                .collect();
            return self.queue_missing_favicons(domains);
        }
        Task::none()
    }

    fn handle_block_selection_menu_requested(
        &mut self,
        pid: PaneId,
        anchor_block: usize,
    ) -> Task<Message> {
        self.focus_pane_and_sync(pid);
        let anchor_rect = self
            .workspace
            .active_tab_of(pid)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .and_then(|t| {
                t.visible_blocks
                    .iter()
                    .copied()
                    .find(|br| br.block_idx == anchor_block)
                    .or_else(|| {
                        t.visible_blocks
                            .iter()
                            .copied()
                            .find(|br| t.selected_blocks.contains(&br.block_idx))
                    })
            });
        if let Some(br) = anchor_rect {
            self.hover.block = Some((pid, crate::render_list::HoveredBlock::bottom(br)));
        }
        let (x, y) = anchor_rect
            .map(|br| ((br.x - 4.0).max(44.0), br.grip_y.max(16.0)))
            .unwrap_or((120.0, 120.0));
        let selected = self.initial_block_menu_selected(pid, anchor_block);
        let opened_from_bubble = self.block_bubble_exposes_actions(pid);
        self.open_overlay(ActiveOverlay::BlockMenu(BlockMenuState {
            pane_id: pid,
            block_idx: anchor_block,
            x,
            y,
            query: String::new(),
            selected,
            open_submenu: None,
            opened_from_bubble,
        }));
        self.focus_popup_input_for_pointer(crate::block_picker::BLOCK_MENU_SEARCH_ID)
    }

    fn handle_context_menu_requested(
        &mut self,
        pid: PaneId,
        local_pos: (f32, f32),
        has_selection: bool,
        click_pos: DocPos,
    ) -> Task<Message> {
        self.focus_pane_and_sync(pid);
        let spell_hit = self.lookup_context_spell_hit(pid, click_pos);
        let link_target = self.lookup_context_link_target(pid, click_pos);
        self.open_overlay(ActiveOverlay::ContextMenu(Box::new(ContextMenuState {
            pane_id: pid,
            x: local_pos.0,
            y: local_pos.1,
            has_selection,
            spell_hit,
            link_target,
        })));
        Task::none()
    }

    fn handle_touch_hold_started(
        &mut self,
        hold: super::app_state::PendingTouchHold,
    ) -> Task<Message> {
        self.input.last_input_was_touch = true;
        let focus_task = self.focus_pane_on_press(hold.pane_id, true);
        if let Some(tab_id) = self.workspace.active_tab_of(hold.pane_id).map(|t| t.tab_id) {
            self.motion
                .pause_kinetic_scroll_for_touch(tab_id.0, crate::platform::Instant::now());
        }
        self.input.pending_touch_hold = Some(hold);
        focus_task
    }

    pub(super) fn handle_touch_long_press_tick(&mut self, pane_id: PaneId, seq: u64) -> Task<Message> {
        let Some(mut hold) = self.input.pending_touch_hold else {
            return Task::none();
        };
        if hold.pane_id != pane_id || hold.seq != seq || hold.fired {
            return Task::none();
        }
        hold.fired = true;
        self.input.pending_touch_hold = Some(hold);
        let point = crate::doc_widget::HitTestPoint {
            local_x: hold.local_x,
            local_y: hold.local_y,
            viewport_width: hold.viewport_width,
        };
        let Some(menu_req) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_touch_long_press(tab, point, seq, env)
        }) else {
            return Task::none();
        };
        if let Some((has_selection, click_pos)) = menu_req {
            return self.handle_context_menu_requested(
                pane_id,
                (hold.window_x, hold.window_y),
                has_selection,
                click_pos,
            );
        }
        self.sync_selection_toolbar_on_change();
        Task::none()
    }

    fn handle_touch_tapped(
        &mut self,
        pane_id: PaneId,
        local: iced::Point,
        viewport_width: f32,
        tap_streak: u8,
    ) -> Task<Message> {
        self.input.last_input_was_touch = true;
        let focus_task = self.focus_pane_on_press(pane_id, true);
        let prev_anchor = self.active_pane_cursor_anchor(pane_id);
        let point = crate::doc_widget::HitTestPoint {
            local_x: local.x,
            local_y: local.y,
            viewport_width,
        };
        let Some(outcome) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_touch_tap(tab, point, tap_streak, env)
        }) else {
            return focus_task;
        };
        if let Some(anchor) = prev_anchor
            && let Some(next_block) = self
                .tab_models
                .get(&anchor.tab_id)
                .map(|t| t.session.cursor.block)
        {
            self.apply_cursor_motion_delta(pane_id, anchor, next_block);
        }
        if self.spelling.focused_issue.is_some() {
            self.spelling.focused_issue = None;
        }
        self.sync_selection_toolbar_on_change();
        let extra = match outcome {
            LeftReleaseOutcome::LinkActivated(target) => {
                self.handle_link_activated(pane_id, &target)
            }
            LeftReleaseOutcome::EntityActivated(name) => {
                self.inspect_entity_from_canvas(pane_id, &name)
            }
            LeftReleaseOutcome::WordGhostAccepted => {
                let accept_task = self.handle_accept_word_ghost_signal(pane_id);
                iced_winit::platform_ime::request_show_keyboard();
                accept_task
            }
            _ => {
                iced_winit::platform_ime::request_show_keyboard();
                Task::none()
            }
        };
        Task::batch([focus_task, extra])
    }

    fn handle_touch_fling_started(
        &mut self,
        pane_id: PaneId,
        velocity_px_per_sec: f32,
        viewport_height: f32,
    ) -> Task<Message> {
        self.input.last_input_was_touch = true;
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id) else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get(&tab_id) else {
            return Task::none();
        };
        let scroll_y = tab.scroll_y;
        let max_scroll_y = tab.doc.read(|doc| {
            (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0)
        });
        if max_scroll_y <= 0.0 {
            return Task::none();
        }
        self.motion
            .start_kinetic_scroll(tab_id.0, scroll_y, max_scroll_y, velocity_px_per_sec);
        Task::none()
    }

    fn handle_touch_handle_drag_started(
        &mut self,
        pane_id: PaneId,
        which: SelectionHandleKind,
    ) -> Task<Message> {
        self.input.last_input_was_touch = true;
        if let Some(tab) = self.pane_active_tab_mut(pane_id) {
            apply_touch_handle_drag_start(tab, which);
        }
        Task::none()
    }

    fn handle_touch_handle_dragged(
        &mut self,
        pane_id: PaneId,
        which: SelectionHandleKind,
        local: iced::Point,
        viewport: iced::Size,
    ) -> Task<Message> {
        let point = crate::doc_widget::HitTestPoint {
            local_x: local.x,
            local_y: local.y,
            viewport_width: viewport.width,
        };
        let Some(scrolled) = self.with_pane_pointer_env(pane_id, |tab, env| {
            apply_touch_handle_drag_move(tab, which, point, viewport.height, env)
        }) else {
            return Task::none();
        };
        if scrolled {
            self.ensure_visible_images_loaded();
            self.recenter_convergence_for_viewport();
        }
        self.sync_selection_toolbar_on_change();
        Task::none()
    }

    fn handle_touch_handle_drag_ended(&mut self, pane_id: PaneId) -> Task<Message> {
        self.input.pending_touch_hold = None;
        let outcome = self
            .pane_active_tab_mut(pane_id)
            .map_or(TouchHandleDragEndOutcome::Collapsed, finish_touch_handle_drag);
        self.sync_selection_toolbar_on_change();
        match outcome {
            TouchHandleDragEndOutcome::WholeBlocksSelected
            | TouchHandleDragEndOutcome::InlineSelection
            | TouchHandleDragEndOutcome::Collapsed => Task::none(),
        }
    }
}
