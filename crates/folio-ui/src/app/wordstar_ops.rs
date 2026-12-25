//! Runtime execution of `KeymapMode::WordStar` dwell timing, motion/selection chords,
//! whole-block selection promotion, and mouse-clickable Action Deck verbs.

use super::selection_toolbar::SelectionFormatAction;
use super::{FolioApp, Message};
use crate::wordstar_grammar::{
    SentenceStepOutcome, WORDSTAR_DWELL_MS, WordStarRingMode, WordStarSlot, step_sentence_offset,
    sync_whole_block_selection_promotion,
};
use crate::workspace::PaneId;
use folio_core::{
    DocPos, EditOrigin, EditorCommand, InlineFormatKind, Key, KeyStroke, KeymapMode, Modifiers,
};
use iced::futures::{Stream, stream};
use iced::Task;
use crate::platform::{Duration, sleep};

/// Subscription identity key for the one-shot 180 ms WordStar dwell deadline timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct WordStarDwellDeadlineKey {
    pub(super) epoch: u64,
}

/// One-shot Iced subscription stream that sleeps once for [`WORDSTAR_DWELL_MS`] and emits
/// a single [`Message::WordStarDwellTimeout`] before terminating cleanly (0% idle CPU).
pub(super) fn wordstar_dwell_deadline_stream(
    key: &WordStarDwellDeadlineKey,
) -> impl Stream<Item = Message> + use<> {
    let epoch = key.epoch;
    stream::unfold(Some(epoch), |state| async move {
        let ep = state?;
        sleep(Duration::from_millis(WORDSTAR_DWELL_MS)).await;
        Some((Message::WordStarDwellTimeout(ep), None))
    })
}

impl FolioApp {
    /// Returns `true` while the full WordStar perimeter-rail HUD owns the active block's perimeter
    /// chrome (suppressing the left drag gripper and `+` insert bar).
    #[must_use]
    pub(super) fn is_wordstar_hud_visible(&self) -> bool {
        self.settings.keymap_mode == KeymapMode::WordStar
            && !self.overlay.is_open()
            && !self.drag.is_active()
            && (self.input.wordstar_hud.is_visible()
                || self
                    .motion
                    .wordstar_reveal_progress(self.workspace.focused_pane.0)
                    > 0.01)
    }

    /// Returns `true` while either the full WordStar HUD or the always-on Blue selection verbs
    /// rail occupies the parted gap below the active block (suppressing the bottom `+` bar).
    #[must_use]
    pub(super) fn is_wordstar_selection_deck_visible(&self) -> bool {
        if self.is_wordstar_hud_visible() {
            return true;
        }
        if self.settings.keymap_mode != KeymapMode::WordStar
            || self.overlay.is_open()
            || self.drag.is_active()
        {
            return false;
        }
        let pane_id = self.workspace.focused_pane;
        let (has_sel, _) = self.active_wordstar_selection_and_frame(pane_id);
        let drag_selecting = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .is_some_and(crate::doc_widget::LiveTabModel::is_drag_selecting);
        (has_sel && !drag_selecting && !self.input.shift_held)
            || self.motion.wordstar_sel_deck_progress(pane_id.0) > 0.01
    }

    /// Returns the current monotonic WordStar dwell epoch (used by headless tests and subscriptions).
    #[must_use]
    pub fn wordstar_dwell_epoch(&self) -> u64 {
        self.input.wordstar_hud.dwell_epoch
    }

    pub(super) fn set_wordstar_ring(&mut self, ring: WordStarRingMode) -> Task<Message> {
        if self.settings.wordstar_ring != ring {
            self.settings.wordstar_ring = ring;
            self.persist_settings();
        }
        Task::none()
    }

    pub(super) fn handle_wordstar_ctrl_changed(&mut self, held: bool) -> Task<Message> {
        if self.settings.keymap_mode != KeymapMode::WordStar {
            self.input.wordstar_hud.dismiss();
            self.sync_wordstar_rail_motion();
            return Task::none();
        }
        if held && (self.overlay.is_open() || self.drag.is_active()) {
            return Task::none();
        }
        let _ = self.input.wordstar_hud.on_ctrl_changed(held);
        self.sync_wordstar_rail_motion();
        Task::none()
    }

    pub(super) fn handle_wordstar_dwell_timeout(&mut self, epoch: u64) -> Task<Message> {
        if self.settings.keymap_mode != KeymapMode::WordStar
            || self.overlay.is_open()
            || self.drag.is_active()
        {
            self.input.wordstar_hud.dismiss();
            self.sync_wordstar_rail_motion();
            return Task::none();
        }
        self.input.wordstar_hud.on_dwell_timeout(epoch);
        self.sync_wordstar_rail_motion();
        Task::none()
    }

    /// Reconciles `MotionClock` command-rail parting with live `WordStarHudState` and active selection.
    pub(super) fn sync_wordstar_rail_motion(&mut self) {
        let pane_id = self.workspace.focused_pane;
        let eligible = self.settings.keymap_mode == KeymapMode::WordStar
            && !self.overlay.is_open()
            && !self.drag.is_active();
        let full_visible = eligible && self.input.wordstar_hud.is_visible();
        let (has_sel, range) = self.active_wordstar_selection_and_frame(pane_id);
        let drag_selecting = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .is_some_and(crate::doc_widget::LiveTabModel::is_drag_selecting);
        let sel_visible = eligible && has_sel && !drag_selecting && !self.input.shift_held;
        let deck_visible = full_visible && !self.input.shift_held;
        let from_doc_frame = if (full_visible || sel_visible || deck_visible)
            && let Some(prev_range) = self.motion.wordstar_frame_range(pane_id.0)
            && prev_range != range
        {
            self.live_wordstar_doc_frame(pane_id, prev_range)
        } else {
            None
        };
        self.motion
            .sync_wordstar_rail_parting(crate::motion::WordStarRailSync {
                pane_id: pane_id.0,
                full_visible,
                sel_visible,
                deck_visible,
                frame_range: range,
                from_doc_frame,
            });
    }

    fn live_wordstar_doc_frame(
        &self,
        pane_id: PaneId,
        prev_range: (usize, usize),
    ) -> Option<(f32, f32, f32, f32)> {
        let entry = self.workspace.active_tab_of(pane_id)?;
        let tab = self.tab_models.get(&entry.tab_id)?;
        let (origin_x, origin_y, _, _) = self.pane_canvas_window_origin(pane_id);
        let vp_w = tab.last_viewport_width.max(480.0);
        let vp_h = tab.last_viewport_height.max(320.0);
        let focus_offset_y = self.motion.wordstar_focus_offset_y(pane_id.0);
        let target_prev = super::wordstar_view::compute_active_block_frame(
            tab,
            prev_range,
            focus_offset_y,
            (origin_x, origin_y),
            (vp_w, vp_h),
        );
        let scroll_y = tab.last_drawn_scroll_y as f32;
        let live = self.motion.resolve_wordstar_hud_frame(
            pane_id.0,
            target_prev,
            (origin_x, origin_y),
            scroll_y,
        );
        Some((live.0 - origin_x, (live.1 - origin_y) + scroll_y, live.2, live.3))
    }

    /// Returns `(has_selection, (first_block, last_block))` for the active tab in `pane_id`.
    pub(super) fn active_wordstar_selection_and_frame(
        &self,
        pane_id: PaneId,
    ) -> (bool, (usize, usize)) {
        let Some(tab) = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
        else {
            return (false, (0, 0));
        };
        if let (Some(&first), Some(&last)) = (
            tab.selected_blocks.first(),
            tab.selected_blocks.last(),
        ) {
            return (true, (first, last));
        }
        if let Some(sel) = tab.session.selection() {
            let lo = sel.start.block.min(sel.end.block);
            let hi = sel.start.block.max(sel.end.block);
            return (true, (lo, hi));
        }
        let b = tab.session.cursor.block;
        (false, (b, b))
    }

    pub(super) fn handle_wordstar_slot(
        &mut self,
        slot: WordStarSlot,
        select: bool,
        from_mouse: bool,
    ) -> Task<Message> {
        if self.settings.keymap_mode != KeymapMode::WordStar
            || self.overlay.is_open()
            || self.drag.is_active()
        {
            return Task::none();
        }
        if !from_mouse && !self.is_editor_focused() {
            return Task::none();
        }
        if self.settings.wordstar_ring == WordStarRingMode::Minimal && slot.is_extended_motion() {
            return Task::none();
        }
        let pane_id = self.workspace.focused_pane;
        let (has_sel, _) = self.active_wordstar_selection_and_frame(pane_id);
        if slot.is_selection_verb() && !has_sel {
            return Task::none();
        }
        self.input.wordstar_hud.last_fired = Some(slot);

        let task = match slot {
            WordStarSlot::LineUp => self.run_wordstar_visual_line(pane_id, false, select),
            WordStarSlot::LineDown => self.run_wordstar_visual_line(pane_id, true, select),
            WordStarSlot::CharLeft => self.run_wordstar_editor_motion(
                pane_id,
                if select {
                    EditorCommand::SelectBackwardChar
                } else {
                    EditorCommand::BackwardChar
                },
                select,
            ),
            WordStarSlot::CharRight => self.run_wordstar_editor_motion(
                pane_id,
                if select {
                    EditorCommand::SelectForwardChar
                } else {
                    EditorCommand::ForwardChar
                },
                select,
            ),
            WordStarSlot::WordLeft => self.run_wordstar_editor_motion(
                pane_id,
                if select {
                    EditorCommand::SelectBackwardWord
                } else {
                    EditorCommand::BackwardWord
                },
                select,
            ),
            WordStarSlot::WordRight => self.run_wordstar_editor_motion(
                pane_id,
                if select {
                    EditorCommand::SelectForwardWord
                } else {
                    EditorCommand::ForwardWord
                },
                select,
            ),
            WordStarSlot::SentencePrev => self.run_wordstar_sentence_step(pane_id, false, select),
            WordStarSlot::SentenceNext => self.run_wordstar_sentence_step(pane_id, true, select),
            WordStarSlot::BlockUp => self.run_wordstar_block_step(pane_id, false, select),
            WordStarSlot::BlockDown => self.run_wordstar_block_step(pane_id, true, select),
            WordStarSlot::SelBold => {
                self.update_selection_format(SelectionFormatAction::Toggle(InlineFormatKind::Bold))
            }
            WordStarSlot::SelItalic => {
                self.update_selection_format(SelectionFormatAction::Toggle(InlineFormatKind::Italic))
            }
            WordStarSlot::SelUnderline => self.update_selection_format(
                SelectionFormatAction::Toggle(InlineFormatKind::Underline),
            ),
            WordStarSlot::SelStrikethrough => self.update_selection_format(
                SelectionFormatAction::Toggle(InlineFormatKind::Strikethrough),
            ),
            WordStarSlot::SelLink => {
                self.input.wordstar_hud.dismiss();
                self.open_link_editor_from_shortcut(pane_id)
            }
            WordStarSlot::SelCopy => self.run_wordstar_copy(pane_id),
            WordStarSlot::SelCut => self.run_wordstar_cut(pane_id),
            WordStarSlot::EditPaste => self.run_wordstar_paste(pane_id),
            WordStarSlot::EditUndo => self.dispatch_update(Message::ContextUndo),
            WordStarSlot::EditRedo => self.dispatch_update(Message::ContextRedo),
            WordStarSlot::BlockMoveUp => self.run_wordstar_block_move(pane_id, false),
            WordStarSlot::BlockMoveDown => self.run_wordstar_block_move(pane_id, true),
            WordStarSlot::BlockDuplicate => self.run_wordstar_block_duplicate(pane_id),
            WordStarSlot::BlockTurnInto => {
                self.input.wordstar_hud.dismiss();
                self.dispatch_update(Message::OpenConvertPickerFocused)
            }
            WordStarSlot::BlockInsertBelow => {
                self.input.wordstar_hud.dismiss();
                self.dispatch_update(Message::OpenInsertBelowPickerFocused)
            }
        };
        self.sync_wordstar_rail_motion();
        if from_mouse
            && !matches!(
                slot,
                WordStarSlot::SelLink
                    | WordStarSlot::BlockTurnInto
                    | WordStarSlot::BlockInsertBelow
            )
        {
            return Task::batch([task, self.focus_editor()]);
        }
        task
    }

    fn run_wordstar_visual_line(&mut self, pane_id: PaneId, down: bool, select: bool) -> Task<Message> {
        let key = if down { Key::ArrowDown } else { Key::ArrowUp };
        let mods = if select {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        let task = self.dispatch_update(Message::Document(crate::DocumentSignal::KeyStroke {
            pane_id: pane_id.0,
            stroke: KeyStroke::new(key, mods),
            external_clipboard: None,
        }));
        self.sync_wordstar_tab_promotion(pane_id, select);
        task
    }

    fn run_wordstar_cursor_op(
        &mut self,
        pane_id: PaneId,
        op: impl FnOnce(&mut crate::doc_widget::LiveTabModel),
    ) -> Task<Message> {
        let anchor = self.active_pane_cursor_anchor(pane_id);
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id) else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_id) else {
            return Task::none();
        };
        op(tab);
        let next_block = tab.session.cursor.block;
        if let Some(a) = anchor {
            self.apply_cursor_motion_delta(pane_id, a, next_block);
        }
        Task::none()
    }

    fn run_wordstar_editor_motion(
        &mut self,
        pane_id: PaneId,
        cmd: EditorCommand,
        select: bool,
    ) -> Task<Message> {
        self.run_wordstar_cursor_op(pane_id, |tab| {
            if !select {
                tab.selected_blocks.clear();
            }
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let _ = tab.session.execute(doc, cmd);
                tab.scroll_caret_into_view(doc);
                if select {
                    sync_whole_block_selection_promotion(doc, &tab.session, &mut tab.selected_blocks);
                }
            });
        })
    }

    fn run_wordstar_sentence_step(
        &mut self,
        pane_id: PaneId,
        forward: bool,
        select: bool,
    ) -> Task<Message> {
        self.run_wordstar_cursor_op(pane_id, |tab| {
            apply_sentence_step_in_tab(tab, forward, select);
        })
    }

    fn run_wordstar_block_step(
        &mut self,
        pane_id: PaneId,
        forward: bool,
        select: bool,
    ) -> Task<Message> {
        self.run_wordstar_cursor_op(pane_id, |tab| {
            apply_block_step_in_tab(tab, forward, select);
        })
    }

    fn sync_wordstar_tab_promotion(&mut self, pane_id: PaneId, select: bool) {
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id) else {
            return;
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            if !select {
                tab.selected_blocks.clear();
                return;
            }
            let doc_handle = tab.doc.clone();
            doc_handle.read(|doc| {
                sync_whole_block_selection_promotion(doc, &tab.session, &mut tab.selected_blocks);
            });
        }
    }

    fn run_wordstar_copy(&mut self, pane_id: PaneId) -> Task<Message> {
        let Some(tab) = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
        else {
            return Task::none();
        };
        if let (Some(&first), Some(&last)) = (tab.selected_blocks.first(), tab.selected_blocks.last())
        {
            self.motion.trigger_range_flash(
                pane_id.0,
                crate::render_list::FlashScope::WholeBlocks {
                    first_block: first,
                    last_block: last,
                },
                crate::render_list::FlashKind::ActionChange,
            );
            return self.dispatch_update(Message::BlockMenuCopy(pane_id, first));
        }
        if let Some(sel) = tab.session.selection() {
            let scope = if sel.start.block == sel.end.block {
                crate::render_list::FlashScope::InlineRange {
                    block_idx: sel.start.block,
                    start_byte: sel.start.offset,
                    end_byte: sel.end.offset,
                }
            } else {
                crate::render_list::FlashScope::WholeBlocks {
                    first_block: sel.start.block,
                    last_block: sel.end.block,
                }
            };
            self.motion.trigger_range_flash(
                pane_id.0,
                scope,
                crate::render_list::FlashKind::ActionChange,
            );
            return self.dispatch_update(Message::ContextCopy);
        }
        Task::none()
    }

    fn run_wordstar_cut(&mut self, pane_id: PaneId) -> Task<Message> {
        let block_idx = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .and_then(|tab| tab.selected_blocks.first().copied());
        if let Some(first_blk) = block_idx {
            return self.dispatch_update(Message::BlockMenuCut(pane_id, first_blk));
        }
        self.dispatch_update(Message::ContextCut)
    }

    fn run_wordstar_paste(&mut self, pane_id: PaneId) -> Task<Message> {
        if let Some(payload) = self.clipboard.resolve_paste_blocks_only() {
            let insert_at = self
                .workspace
                .active_tab_of(pane_id)
                .and_then(|e| self.tab_models.get(&e.tab_id))
                .map_or(0, |tab| {
                    tab.selected_blocks
                        .last()
                        .copied()
                        .unwrap_or(tab.session.cursor.block)
                        + 1
                });
            return self.commit_paste_blocks_payload(pane_id, insert_at, payload, true);
        }
        self.dispatch_update(Message::ContextPaste)
    }

    fn run_wordstar_block_move(&mut self, pane_id: PaneId, down: bool) -> Task<Message> {
        let Some(entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let moved: Option<((usize, usize), f32)> = self
            .tab_models
            .get_mut(&entry.tab_id)
            .and_then(|tab| move_active_blocks_by_one(tab, down));
        let Some(((first, last), slide_from_y)) = moved else {
            return Task::none();
        };
        self.mark_document_dirty(entry.doc_id);
        self.motion
            .trigger_wordstar_block_slide(pane_id.0, (first, last), slide_from_y);
        self.motion.trigger_range_flash(
            pane_id.0,
            crate::render_list::FlashScope::WholeBlocks {
                first_block: first,
                last_block: last,
            },
            crate::render_list::FlashKind::ActionChange,
        );
        Task::none()
    }

    fn run_wordstar_block_duplicate(&mut self, pane_id: PaneId) -> Task<Message> {
        let blk = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map_or(0, |tab| {
                tab.selected_blocks
                    .first()
                    .copied()
                    .unwrap_or(tab.session.cursor.block)
            });
        self.dispatch_update(Message::BlockMenuDuplicate(pane_id, blk))
    }
}

fn apply_sentence_step_in_tab(
    tab: &mut crate::doc_widget::LiveTabModel,
    forward: bool,
    select: bool,
) {
    if !select {
        tab.session.clear_selection();
        tab.selected_blocks.clear();
    } else if tab.session.mark.is_none() {
        tab.session.mark = Some(tab.session.cursor);
        tab.session.mark_from_shift = true;
    }
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        let count = doc.block_count();
        if count == 0 {
            return;
        }
        let cur = doc.clamp_pos(tab.session.cursor);
        let text = doc.block_text(cur.block);
        let next_pos = match step_sentence_offset(&text, cur.offset, forward, select) {
            SentenceStepOutcome::Moved(off) | SentenceStepOutcome::AtEndOfBlock(off) => {
                DocPos::new(cur.block, off)
            }
            SentenceStepOutcome::CrossPrevBlock if cur.block > 0 => {
                let prev = cur.block - 1;
                DocPos::new(prev, doc.block_text_len(prev))
            }
            SentenceStepOutcome::CrossPrevBlock => DocPos::new(0, 0),
            SentenceStepOutcome::CrossNextBlock if cur.block + 1 < count => {
                DocPos::new(cur.block + 1, 0)
            }
            SentenceStepOutcome::CrossNextBlock => {
                DocPos::new(cur.block, doc.block_text_len(cur.block))
            }
        };
        tab.session.cursor = doc.clamp_pos(next_pos);
        if select {
            sync_whole_block_selection_promotion(doc, &tab.session, &mut tab.selected_blocks);
        }
        tab.scroll_caret_into_view(doc);
    });
}

fn apply_block_step_in_tab(
    tab: &mut crate::doc_widget::LiveTabModel,
    forward: bool,
    select: bool,
) {
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        let count = doc.block_count();
        if count == 0 {
            return;
        }
        let cur_blk = tab.session.cursor.block.min(count - 1);
        if !select {
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            let next_blk = if forward {
                (cur_blk + 1).min(count - 1)
            } else {
                cur_blk.saturating_sub(1)
            };
            tab.session.cursor = DocPos::new(next_blk, 0);
            tab.scroll_caret_into_view(doc);
            return;
        }
        let (first, last) = match (tab.selected_blocks.first(), tab.selected_blocks.last()) {
            (Some(&lo), Some(&hi)) if forward => (lo, (hi + 1).min(count - 1)),
            (Some(&lo), Some(&hi)) => (lo.saturating_sub(1), hi),
            _ => (cur_blk, cur_blk),
        };
        tab.selected_blocks.clear();
        for idx in first..=last {
            tab.selected_blocks.insert(idx);
        }
        let end_len = doc.block_text_len(last);
        tab.session.mark = Some(DocPos::new(first, 0));
        tab.session.mark_from_shift = true;
        tab.session.cursor = DocPos::new(last, end_len);
        tab.scroll_caret_into_view(doc);
    });
}

fn move_active_blocks_by_one(
    tab: &mut crate::doc_widget::LiveTabModel,
    down: bool,
) -> Option<((usize, usize), f32)> {
    let doc_handle = tab.doc.clone();
    let cur = tab.session.cursor;
    let had_block_sel = !tab.selected_blocks.is_empty();
    let indices: Vec<usize> = if had_block_sel {
        tab.selected_blocks.iter().copied().collect()
    } else {
        vec![cur.block]
    };
    doc_handle.edit(EditOrigin::User, |doc| {
        let count = doc.block_count();
        if count <= 1 || indices.is_empty() {
            return None;
        }
        let first = *indices.first()?;
        let last = *indices.last()?;
        if (!down && first == 0) || (down && last + 1 >= count) {
            return None;
        }
        let neighbor_idx = if down { last + 1 } else { first - 1 };
        let neighbor_h = doc.block(neighbor_idx).height().max(24.0);
        let gap = if down { last + 2 } else { first - 1 };
        let prev_ver = doc.version();
        let out = if indices.len() == 1 {
            let target = if down { first + 1 } else { first - 1 };
            doc.move_block(first, target, cur)
        } else {
            doc.move_blocks(&indices, gap, cur)
        };
        if doc.version() == prev_ver {
            return None;
        }
        let new_first = if down { first + 1 } else { first - 1 };
        let new_last = new_first + indices.len() - 1;
        tab.session.cursor = out.new_cursor;
        if had_block_sel {
            tab.selected_blocks.clear();
            for i in new_first..=new_last {
                tab.selected_blocks.insert(i);
            }
            let end_len = doc.block_text_len(new_last);
            tab.session.mark = Some(DocPos::new(new_first, 0));
            tab.session.cursor = DocPos::new(new_last, end_len);
        }
        tab.scroll_caret_into_view(doc);
        let slide_from_y = if down { -neighbor_h } else { neighbor_h };
        Some(((new_first, new_last), slide_from_y))
    })
}
