//! Interactive executors for Action Groups 2, 3, 4, and 5:
//! - Keymap modes, Emacs `C-x`/`C-c` chords, selections, kill-ring, picker & context menu
//! - Markdown prefix shortcuts, Enter block triggers, `ExitBlockNewline` & `Image`/`Table` `raw_edit`
//! - Interactive spellcheck suggestions, personal dict, session ignore, autocorrect & `Tab` ghost
//! - Live citations, `[@` autocomplete, `CitationEditor` modal & `ForgetUrl`/`ForgetDomain`

use crate::actions::{ContextOpKind, EmacsChord, KillOpKind, SelectMotionKind, UiAction};
use crate::executor::apply_doc_citation_settings;
use crate::fixtures::{
    AUTOCOMPLETE_QUERIES, CITATION_EDIT_AUTHORS, CITATION_EDIT_TITLES, ENTER_TRIGGER_TEXTS,
    GHOST_PREFIXES, MD_PREFIX_SHORTCUTS, TEXT_SNIPPETS, shared_spell_dict,
};
use crate::model::{ModelBlock, OverlayToggle, ReferenceUiModel};
use folio_cite::MetadataUpdate;
use folio_core::{BlockType, DocPos, Key, KeyPrefix, KeyStroke, KeymapMode, Modifiers};
use folio_ui::app::{
    FileMenuSubmenu, FolioApp, LeftDrawer, Message, RightDrawer, StyleChoice,
};
use folio_ui::FocusDimmingMode;

// =========================================================================
// Action Group 2: Keymap, Chords, Selection, Kill-Ring & Context Menu
// =========================================================================

pub fn execute_keymap_and_kill_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    match action {
        UiAction::EmacsPrefixChord(chord) => execute_emacs_chord(app, model, *chord),
        UiAction::PositionCursorAndSelect {
            block_slot,
            pos_kind,
            motion,
        } => execute_position_and_select(app, model, *block_slot, *pos_kind, *motion),
        UiAction::EditorKillOp(op) => execute_editor_kill_op(app, model, *op),
        UiAction::UseKillRingPicker {
            query_slot,
            pick_slot,
            accept,
        } => execute_kill_ring_picker(app, model, *query_slot, *pick_slot, *accept),
        UiAction::ContextMenuOp(op) => execute_context_menu_op(app, model, *op),
        UiAction::DeleteSelectedBlocks { start_slot, count } => {
            execute_delete_selected_blocks(app, model, *start_slot, *count);
        }
        _ => {}
    }
}

fn execute_emacs_chord(app: &mut FolioApp, model: &mut ReferenceUiModel, chord: EmacsChord) {
    if model.settings.keymap_mode != KeymapMode::Emacs {
        let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
        model.set_keymap_mode(KeymapMode::Emacs);
    }
    let (prefix, p_stroke, second) = match chord {
        EmacsChord::SplitBelow => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('2')),
        EmacsChord::SplitRight => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('3')),
        EmacsChord::ClosePane => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('0')),
        EmacsChord::KeepOnlyPane => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('1')),
        EmacsChord::FocusNextPane => {
            (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('o'))
        }
        EmacsChord::NextTab => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('b')),
        EmacsChord::CloseTab => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('k')),
        EmacsChord::MarkWholeBuffer => {
            (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('h'))
        }
        EmacsChord::Undo => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::plain('u')),
        EmacsChord::ToggleOutline => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('o'))
        }
        EmacsChord::ToggleCitations => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('c'))
        }
        EmacsChord::ToggleBookmarks => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('b'))
        }
        EmacsChord::ToggleFocusDimming => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('f'))
        }
        EmacsChord::ToggleTypewriter => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('t'))
        }
        EmacsChord::BrowseKillRing => {
            (KeyPrefix::CtrlC, KeyStroke::ctrl('c'), KeyStroke::plain('y'))
        }
        EmacsChord::AbortCtrlX => (KeyPrefix::CtrlX, KeyStroke::ctrl('x'), KeyStroke::ctrl('g')),
        EmacsChord::AbortCtrlC => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::new(Key::Escape, Modifiers::NONE),
        ),
    };

    app.dispatch_editor_key_stroke(p_stroke);
    assert_eq!(
        app.active_tab_pending_prefix(),
        Some(prefix),
        "Emacs prefix stroke {p_stroke:?} must enter {prefix:?}"
    );
    app.dispatch_editor_key_stroke(second);
    assert_eq!(
        app.active_tab_pending_prefix(),
        None,
        "Second chord stroke {second:?} must clear pending prefix"
    );

    apply_emacs_chord_to_model(app, model, chord);
}

fn apply_emacs_chord_to_model(app: &FolioApp, model: &mut ReferenceUiModel, chord: EmacsChord) {
    model.active_tab_mut().reset_kill_yank_chain();
    if !matches!(chord, EmacsChord::Undo) {
        model.active_doc_mut().break_undo_chain();
    }
    match chord {
        EmacsChord::SplitBelow => model.split_focused_keyboard(false),
        EmacsChord::SplitRight => model.split_focused_keyboard(true),
        EmacsChord::ClosePane => model.close_current_pane(),
        EmacsChord::KeepOnlyPane => model.keep_only_current_pane(),
        EmacsChord::FocusNextPane => model.focus_next_pane(),
        EmacsChord::NextTab => model.next_tab_in_focused_pane(),
        EmacsChord::CloseTab => model.close_active_tab_in_focused_pane(),
        EmacsChord::MarkWholeBuffer => {
            let prev_cur = model.active_tab().cursor;
            let end = model.active_doc().end_pos();
            let tab = model.active_tab_mut();
            tab.mark = Some(DocPos::ZERO);
            tab.mark_from_shift = true;
            tab.cursor = end;
            if end != prev_cur {
                model.sync_autocomplete_from_cursor();
            }
        }
        EmacsChord::Undo => {
            let doc_id = model.active_doc_id();
            let before_blocks = model.active_doc().blocks.clone();
            if model.active_doc_mut().undo() {
                crate::executor::sync_model_ignores_after_block_snapshot_transition(
                    model,
                    doc_id,
                    &before_blocks,
                );
                if let Some((cur, _)) = app.active_tab_cursor_and_mark()
                    && cur.block < model.active_doc().blocks.len()
                {
                    model.active_tab_mut().cursor = cur;
                }
                model.active_tab_mut().clear_selection();
                model.reset_kill_yank_chain_for_doc(doc_id);
                model.clamp_all_tabs_for_doc(doc_id);
                model.sync_autocomplete_from_cursor();
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        EmacsChord::ToggleOutline => {
            model.overlays.file_menu_open = false;
            model.overlays.file_menu_sub = FileMenuSubmenu::None;
            model.settings.panels.outline_open = !model.settings.panels.outline_open;
            if model.settings.panels.outline_open
                && model.settings.left_drawer_tab == LeftDrawer::Search
                && model.search.focused_idx.is_none()
            {
                model.sync_search_after_context_change(None);
            }
        }
        EmacsChord::ToggleCitations => toggle_right_drawer_model(model, RightDrawer::DocumentCitations),
        EmacsChord::ToggleBookmarks => toggle_right_drawer_model(model, RightDrawer::AllBookmarks),
        EmacsChord::ToggleFocusDimming => {
            model.settings.focus_dimming = match model.settings.focus_dimming {
                FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
                FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
                FocusDimmingMode::Sentence => FocusDimmingMode::Off,
            };
        }
        EmacsChord::ToggleTypewriter => {
            model.settings.typewriter_scroll = !model.settings.typewriter_scroll;
        }
        EmacsChord::BrowseKillRing => {
            model.overlays.autocomplete_open = false;
            model.overlays.kill_ring_picker = OverlayToggle::Open;
        }
        EmacsChord::AbortCtrlX | EmacsChord::AbortCtrlC => {
            model.active_tab_mut().clear_selection();
        }
    }
}

fn toggle_right_drawer_model(model: &mut ReferenceUiModel, drawer: RightDrawer) {
    model.overlays.file_menu_open = false;
    model.overlays.file_menu_sub = FileMenuSubmenu::None;
    model.overlays.settings_open = false;
    if model.settings.panels.right_panel_open && model.settings.right_drawer_tab == drawer {
        model.settings.panels.right_panel_open = false;
    } else {
        model.settings.panels.right_panel_open = true;
        model.settings.right_drawer_tab = drawer;
    }
}

fn execute_position_and_select(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    pos_kind: crate::actions::BlockOffsetPos,
    motion: SelectMotionKind,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    let blk = &model.active_doc().blocks[b_idx];
    if !blk.is_text_editable() {
        return;
    }
    let start_off = pos_kind.byte_offset(&blk.text);
    let anchor = DocPos::new(b_idx, start_off);
    app.set_active_cursor_and_mark(anchor, None);
    {
        let tab = model.active_tab_mut();
        tab.cursor = anchor;
        tab.clear_selection();
    }

    match motion {
        SelectMotionKind::CharForward => {
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::ArrowRight, Modifiers::SHIFT));
        }
        SelectMotionKind::CharBackward => {
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::ArrowLeft, Modifiers::SHIFT));
        }
        SelectMotionKind::WordForward => {
            app.dispatch_editor_key_stroke(KeyStroke::new(
                Key::ArrowRight,
                Modifiers::CTRL | Modifiers::SHIFT,
            ));
        }
        SelectMotionKind::WordBackward => {
            app.dispatch_editor_key_stroke(KeyStroke::new(
                Key::ArrowLeft,
                Modifiers::CTRL | Modifiers::SHIFT,
            ));
        }
        SelectMotionKind::CrossBlockForward => {
            let end_b = (b_idx + 1).min(user_len - 1);
            let end_off = model.active_doc().blocks[end_b].text.len();
            if model.active_doc().blocks[end_b].is_text_editable() {
                app.set_active_cursor_and_mark(DocPos::new(end_b, end_off), Some(anchor));
            }
        }
        SelectMotionKind::SetMarkForwardWord => {
            if model.settings.keymap_mode == KeymapMode::Emacs {
                app.dispatch_editor_key_stroke(KeyStroke::new(Key::Space, Modifiers::CTRL));
                app.dispatch_editor_key_stroke(KeyStroke::alt('f'));
            } else {
                app.dispatch_editor_key_stroke(KeyStroke::new(
                    Key::ArrowRight,
                    Modifiers::CTRL | Modifiers::SHIFT,
                ));
            }
        }
    }

    // Sync selection bounds cleanly from cursor/mark if inside user blocks.
    model.active_tab_mut().reset_kill_yank_chain();
    let mut cursor_moved = false;
    if let Some((cur, mk)) = app.active_tab_cursor_and_mark() {
        let user_blocks = model.active_doc().blocks.len();
        let tab = model.active_tab_mut();
        if cur.block < user_blocks && mk.is_none_or(|m| m.block < user_blocks) {
            cursor_moved = cur != anchor;
            tab.cursor = cur;
            tab.mark = mk;
            tab.mark_from_shift = !matches!(motion, SelectMotionKind::SetMarkForwardWord);
        }
    }
    if !matches!(motion, SelectMotionKind::CrossBlockForward) {
        model.active_doc_mut().break_undo_chain();
        if cursor_moved {
            model.sync_autocomplete_from_cursor();
        }
    }
}

fn execute_editor_kill_op(app: &mut FolioApp, model: &mut ReferenceUiModel, op: KillOpKind) {
    let cur = model.active_tab().cursor;
    let user_len = model.active_doc().blocks.len();
    if cur.block >= user_len || !model.active_doc().blocks[cur.block].is_text_editable() {
        return;
    }
    match op {
        KillOpKind::KillLine => execute_kill_line(app, model, cur),
        KillOpKind::KillRegion => execute_kill_region(app, model, user_len),
        KillOpKind::CopyRegion => execute_copy_region(app, model, user_len),
        KillOpKind::Yank => execute_yank(app, model, cur),
        KillOpKind::YankPop => execute_yank_pop(app, model),
    }
}

fn execute_kill_line(app: &mut FolioApp, model: &mut ReferenceUiModel, cur: DocPos) {
    let doc_id = model.active_doc_id();
    let blk = &model.active_doc().blocks[cur.block];
    let text_len = blk.text.len();
    if cur.offset >= text_len || blk.text[cur.offset..].contains('\n') {
        return;
    }
    let killed = blk.text[cur.offset..text_len].to_owned();
    let uid = blk.uid;
    if app.active_tab_cursor_and_mark() != Some((cur, None)) {
        app.set_active_cursor_and_mark(cur, None);
        model.active_tab_mut().reset_kill_yank_chain();
    }
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    let before = model.active_doc().blocks.clone();
    model.active_doc_mut().blocks[cur.block]
        .text
        .drain(cur.offset..text_len);
    model.active_doc_mut().record_mutation(before);
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..text_len, 0);
    let append = model.active_tab().last_was_kill;
    let tab = model.active_tab_mut();
    tab.push_kill(killed, append, false);
    tab.last_was_kill = true;
    tab.last_yank_range = None;
    tab.clear_selection();
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_autocomplete_from_cursor();
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_kill_region(app: &mut FolioApp, model: &mut ReferenceUiModel, user_len: usize) {
    let doc_id = model.active_doc_id();
    let is_emacs = model.settings.keymap_mode == KeymapMode::Emacs;
    let Some(sel) = model.active_tab().selection() else {
        return;
    };
    if sel.start.block != sel.end.block
        || sel.start.block >= user_len
        || !model.active_doc().blocks[sel.start.block].is_text_editable()
    {
        return;
    }
    let killed =
        model.active_doc().blocks[sel.start.block].text[sel.start.offset..sel.end.offset]
            .to_owned();
    let uid = model.active_doc().blocks[sel.start.block].uid;
    app.set_active_cursor_and_mark(sel.end, Some(sel.start));
    let stroke = if is_emacs {
        KeyStroke::ctrl('w')
    } else {
        KeyStroke::ctrl('x')
    };
    app.dispatch_editor_key_stroke(stroke);
    model.active_doc_mut().replace_single_block_range(
        sel.start.block,
        sel.start.offset..sel.end.offset,
        "",
    );
    model.search.adjust_ignores_for_block_edit(
        doc_id,
        uid,
        sel.start.offset..sel.end.offset,
        0,
    );
    let tab = model.active_tab_mut();
    tab.push_kill(killed, false, false);
    tab.cursor = sel.start;
    tab.clear_selection();
    tab.last_was_kill = true;
    tab.last_yank_range = None;
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_autocomplete_from_cursor();
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_copy_region(app: &mut FolioApp, model: &mut ReferenceUiModel, user_len: usize) {
    let is_emacs = model.settings.keymap_mode == KeymapMode::Emacs;
    let Some(sel) = model.active_tab().selection() else {
        return;
    };
    if sel.start.block != sel.end.block || sel.start.block >= user_len {
        return;
    }
    let copied =
        model.active_doc().blocks[sel.start.block].text[sel.start.offset..sel.end.offset]
            .to_owned();
    app.set_active_cursor_and_mark(sel.end, Some(sel.start));
    let stroke = if is_emacs {
        KeyStroke::alt('w')
    } else {
        KeyStroke::ctrl('c')
    };
    app.dispatch_editor_key_stroke(stroke);
    let tab = model.active_tab_mut();
    tab.push_kill(copied, false, false);
    tab.last_was_kill = false;
    tab.last_yank_range = None;
    model.active_doc_mut().break_undo_chain();
    model.sync_autocomplete_from_cursor();
}

fn execute_yank(app: &mut FolioApp, model: &mut ReferenceUiModel, cur: DocPos) {
    let doc_id = model.active_doc_id();
    let is_emacs = model.settings.keymap_mode == KeymapMode::Emacs;
    let Some(text) = model.active_tab().current_kill().map(str::to_owned) else {
        return;
    };
    if text.contains('\n') {
        return;
    }
    app.set_active_cursor_and_mark(cur, None);
    let stroke = if is_emacs {
        KeyStroke::ctrl('y')
    } else {
        KeyStroke::ctrl('v')
    };
    app.dispatch_editor_key_stroke(stroke);
    let uid = model.active_doc().blocks[cur.block].uid;
    model
        .active_doc_mut()
        .type_in_block(cur.block, cur.offset, &text);
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..cur.offset, text.len());
    let end_pos = DocPos::new(cur.block, cur.offset + text.len());
    let tab = model.active_tab_mut();
    tab.cursor = end_pos;
    tab.clear_selection();
    tab.last_was_kill = false;
    tab.last_yank_range = Some(cur..end_pos);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_autocomplete_from_cursor();
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_yank_pop(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    if model.settings.keymap_mode != KeymapMode::Emacs {
        return;
    }
    let doc_id = model.active_doc_id();
    let Some(prev_range) = model.active_tab().last_yank_range.clone() else {
        return;
    };
    if prev_range.start.block != prev_range.end.block || model.active_tab().kill_ring.len() < 2 {
        return;
    }
    let next_idx = (model.active_tab().yank_index + 1) % model.active_tab().kill_ring.len();
    let next_text = model.active_tab().kill_ring[next_idx].clone();
    if next_text.contains('\n') {
        return;
    }
    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    let uid = model.active_doc().blocks[prev_range.start.block].uid;
    model.active_doc_mut().replace_single_block_range(
        prev_range.start.block,
        prev_range.start.offset..prev_range.end.offset,
        &next_text,
    );
    model.search.adjust_ignores_for_block_edit(
        doc_id,
        uid,
        prev_range.start.offset..prev_range.end.offset,
        next_text.len(),
    );
    let end_pos = DocPos::new(
        prev_range.start.block,
        prev_range.start.offset + next_text.len(),
    );
    let tab = model.active_tab_mut();
    tab.yank_index = next_idx;
    tab.cursor = end_pos;
    tab.last_yank_range = Some(prev_range.start..end_pos);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_autocomplete_from_cursor();
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_kill_ring_picker(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    query_slot: usize,
    pick_slot: usize,
    accept: bool,
) {
    let queries = ["", "part", "prose"];
    let cur = model.active_tab().cursor;
    let user_len = model.active_doc().blocks.len();
    if cur.block >= user_len || !model.active_doc().blocks[cur.block].is_text_editable() {
        return;
    }
    // Open picker via `C-c y` in Emacs mode.
    if !model.overlays.kill_ring_picker.is_open() {
        execute_emacs_chord(app, model, EmacsChord::BrowseKillRing);
    }
    let q = queries[query_slot % queries.len()];
    let _ = app.update(Message::KillRingQueryChanged(q.to_owned()));

    let ring = app.active_tab_kill_ring();
    if accept && !ring.is_empty() {
        let idx = pick_slot % ring.len();
        let picked = ring[idx].clone();
        if !picked.contains('\n') {
            app.set_active_cursor_and_mark(cur, None);
            let _ = app.update(Message::KillRingPick(idx));
            let doc_id = model.active_doc_id();
            let uid = model.active_doc().blocks[cur.block].uid;
            model
                .active_doc_mut()
                .type_in_block(cur.block, cur.offset, &picked);
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..cur.offset, picked.len());
            let end_pos = DocPos::new(cur.block, cur.offset + picked.len());
            let tab = model.active_tab_mut();
            let _ = tab.promote_kill(idx);
            tab.cursor = end_pos;
            tab.clear_selection();
            model.overlays.kill_ring_picker = OverlayToggle::Closed;
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_search_after_context_change(model.search.focused_idx);
            return;
        }
    }
    let _ = app.update(Message::CloseKillRingPicker);
    model.overlays.kill_ring_picker = OverlayToggle::Closed;
}

fn execute_context_menu_op(app: &mut FolioApp, model: &mut ReferenceUiModel, op: ContextOpKind) {
    let doc_id = model.active_doc_id();
    let user_len = model.active_doc().blocks.len();
    match op {
        ContextOpKind::SelectAll => {
            let _ = app.update(Message::ContextSelectAll);
            let end = model.active_doc().end_pos();
            let tab = model.active_tab_mut();
            tab.mark = Some(DocPos::ZERO);
            tab.mark_from_shift = true;
            tab.cursor = end;
        }
        ContextOpKind::Paste(snip_idx) => {
            let cur = model.active_tab().cursor;
            if cur.block >= user_len || !model.active_doc().blocks[cur.block].is_text_editable() {
                return;
            }
            let text = TEXT_SNIPPETS[snip_idx % TEXT_SNIPPETS.len()];
            app.set_active_cursor_and_mark(cur, None);
            let _ = app.update(Message::ContextPasteReady(Some(text.to_owned())));
            let uid = model.active_doc().blocks[cur.block].uid;
            model
                .active_doc_mut()
                .type_in_block(cur.block, cur.offset, text);
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..cur.offset, text.len());
            let end_pos = DocPos::new(cur.block, cur.offset + text.len());
            let tab = model.active_tab_mut();
            if tab.current_kill() != Some(text) {
                tab.push_kill(text.to_owned(), false, false);
            }
            tab.yank_index = 0;
            tab.last_was_kill = false;
            tab.last_yank_range = Some(cur..end_pos);
            tab.cursor = end_pos;
            tab.clear_selection();
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_autocomplete_from_cursor();
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        ContextOpKind::Cut => {
            let Some(sel) = model.active_tab().selection() else {
                return;
            };
            if sel.start.block != sel.end.block
                || sel.start.block >= user_len
                || !model.active_doc().blocks[sel.start.block].is_text_editable()
            {
                return;
            }
            let killed =
                model.active_doc().blocks[sel.start.block].text[sel.start.offset..sel.end.offset]
                    .to_owned();
            let uid = model.active_doc().blocks[sel.start.block].uid;
            app.set_active_cursor_and_mark(sel.end, Some(sel.start));
            let _ = app.update(Message::ContextCut);
            model.active_doc_mut().replace_single_block_range(
                sel.start.block,
                sel.start.offset..sel.end.offset,
                "",
            );
            model.search.adjust_ignores_for_block_edit(
                doc_id,
                uid,
                sel.start.offset..sel.end.offset,
                0,
            );
            let tab = model.active_tab_mut();
            tab.push_kill(killed, false, false);
            tab.last_was_kill = true;
            tab.last_yank_range = None;
            tab.cursor = sel.start;
            tab.clear_selection();
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_autocomplete_from_cursor();
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        ContextOpKind::Copy => {
            let Some(sel) = model.active_tab().selection() else {
                return;
            };
            if sel.start.block != sel.end.block || sel.start.block >= user_len {
                return;
            }
            let copied =
                model.active_doc().blocks[sel.start.block].text[sel.start.offset..sel.end.offset]
                    .to_owned();
            app.set_active_cursor_and_mark(sel.end, Some(sel.start));
            let _ = app.update(Message::ContextCopy);
            let tab = model.active_tab_mut();
            tab.push_kill(copied, false, false);
            tab.last_was_kill = false;
            tab.last_yank_range = None;
            model.active_doc_mut().break_undo_chain();
        }
    }
}

fn execute_delete_selected_blocks(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    start_slot: usize,
    count: usize,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let start = start_slot % user_len;
    let end = (start + count.max(1)).min(user_len);
    let indices: Vec<usize> = (start..end).collect();
    app.select_blocks_in_active_pane(&indices);
    let _ = app.update(Message::DeleteSelectedBlocks);
    let doc_id = model.active_doc_id();
    let new_cur = model.active_doc_mut().delete_blocks(&indices);
    model.active_tab_mut().cursor = new_cur;
    model.active_tab_mut().clear_selection();
    model.reset_kill_yank_chain_for_doc(doc_id);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 3: Markdown Shortcuts & `raw_edit` Transitions
// =========================================================================

pub fn execute_markdown_and_raw_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    let doc_id = model.active_doc_id();
    match action {
        UiAction::TypeMarkdownPrefixShortcut {
            block_slot,
            shortcut_idx,
        } => {
            let user_len = model.active_doc().blocks.len();
            if user_len == 0 {
                return;
            }
            let b_idx = block_slot % user_len;
            if model.active_doc().blocks[b_idx].kind != BlockType::Text {
                return;
            }
            let (prefix, target_kind) = MD_PREFIX_SHORTCUTS[shortcut_idx % MD_PREFIX_SHORTCUTS.len()];
            app.set_active_cursor_and_mark(DocPos::new(b_idx, 0), None);
            for ch in prefix.chars() {
                let stroke = if ch == ' ' {
                    KeyStroke::new(Key::Space, Modifiers::NONE)
                } else {
                    KeyStroke::plain(ch)
                };
                app.dispatch_editor_key_stroke(stroke);
            }
            // Typing the chars inserts `prefix` (one undo step per char) then the final space converts
            // the Text block into `target_kind` and strips `prefix` (one more splice undo step).
            let orig_text = model.active_doc().blocks[b_idx].text.clone();
            let mut running = orig_text.clone();
            for (i, ch) in prefix.char_indices() {
                let before = model.active_doc().blocks.clone();
                running.insert(i, ch);
                model.active_doc_mut().blocks[b_idx].text = running.clone();
                model.active_doc_mut().record_mutation(before);
            }
            let before_conv = model.active_doc().blocks.clone();
            let uid = model.active_doc_mut().alloc_uid();
            model.active_doc_mut().blocks[b_idx] = ModelBlock::with_uid(uid, target_kind, orig_text);
            model.active_doc_mut().record_mutation(before_conv);
            model.active_tab_mut().cursor = DocPos::new(b_idx, 0);
            model.active_tab_mut().clear_selection();
            model.overlays.autocomplete_open = false;
            model.reset_kill_yank_chain_for_doc(doc_id);
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::TriggerEnterBlockShortcut {
            block_slot,
            trigger_idx,
        } => {
            if model.overlays.autocomplete_open {
                return;
            }
            let pane_id = app.workspace.focused_pane;
            let user_len = model.active_doc().blocks.len().max(1);
            let after_idx = block_slot % user_len;
            let trigger_str = ENTER_TRIGGER_TEXTS[trigger_idx % ENTER_TRIGGER_TEXTS.len()];
            // Insert a fresh empty Text block, type trigger text, then press Enter.
            let _ = app.update(Message::InsertBlockType(pane_id, after_idx, BlockType::Text));
            let new_idx = model
                .active_doc_mut()
                .insert_block(after_idx, BlockType::Text, "")
                .block;
            app.type_in_block_at(new_idx, 0, trigger_str);
            model.active_doc_mut().type_in_block(new_idx, 0, trigger_str);
            app.set_active_cursor_and_mark(DocPos::new(new_idx, trigger_str.len()), None);
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
            let new_cur = model
                .active_doc_mut()
                .press_enter(new_idx, trigger_str.len());
            model.active_tab_mut().cursor = new_cur;
            model.active_tab_mut().clear_selection();
            model.reset_kill_yank_chain_for_doc(doc_id);
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::ExitBlockNewline { block_slot } => {
            if model.overlays.autocomplete_open {
                return;
            }
            let user_len = model.active_doc().blocks.len();
            if user_len == 0 {
                return;
            }
            let b_idx = block_slot % user_len;
            app.set_active_cursor_and_mark(DocPos::new(b_idx, 0), None);
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::CTRL));
            let new_cur = model
                .active_doc_mut()
                .insert_block(b_idx, BlockType::Text, "");
            model.active_tab_mut().cursor = new_cur;
            model.active_tab_mut().clear_selection();
            model.reset_kill_yank_chain_for_doc(doc_id);
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::RawEditLifecycle {
            block_slot,
            is_image,
            edit_idx,
            commit,
        } => execute_raw_edit_lifecycle(
            app,
            model,
            RawEditParams {
                block_slot: *block_slot,
                is_image: *is_image,
                edit_idx: *edit_idx,
                commit: *commit,
            },
        ),
        _ => {}
    }
}

struct RawEditParams {
    block_slot: usize,
    is_image: bool,
    edit_idx: usize,
    commit: bool,
}

fn execute_raw_edit_lifecycle(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    params: RawEditParams,
) {
    let RawEditParams {
        block_slot,
        is_image,
        edit_idx,
        commit,
    } = params;
    let doc_id = model.active_doc_id();
    let user_len = model.active_doc().blocks.len().max(1);
    let after_idx = block_slot % user_len;
    if is_image {
        app.insert_image_block_in_active_pane(after_idx, "Figure", "diagram.png");
        let img_idx = model
            .active_doc_mut()
            .insert_block(after_idx, BlockType::Image, "![Figure](diagram.png)")
            .block;
        // Edit inside alt text: `![Figure` -> `![Figure One](diagram.png)` (valid image syntax).
        let suffix = match edit_idx % 2 {
            0 => " One",
            _ => " Two",
        };
        app.edit_block_raw_transient(img_idx, 8, suffix);
        let mut expected = "![Figure](diagram.png)".to_owned();
        expected.insert_str(8, suffix);
        let before = model.active_doc().blocks.clone();
        model.active_doc_mut().blocks[img_idx].text = expected;
        model.active_doc_mut().record_mutation(before);
        if commit {
            app.commit_active_transient_edit(img_idx);
        }
    } else {
        let pane_id = app.workspace.focused_pane;
        let _ = app.update(Message::InsertBlockType(pane_id, after_idx, BlockType::Table));
        let default_table = "| Column 1 | Column 2 |\n|  |  |";
        let tbl_idx = model
            .active_doc_mut()
            .insert_block(after_idx, BlockType::Table, default_table)
            .block;
        let cell_edit = match edit_idx % 2 {
            0 => "A",
            _ => "B",
        };
        // Insert into `"Column 1"` -> `"Column 1A"` (valid pipe table preserved across commit!).
        app.edit_block_raw_transient(tbl_idx, 10, cell_edit);
        let mut expected = default_table.to_owned();
        expected.insert_str(10, cell_edit);
        let before = model.active_doc().blocks.clone();
        model.active_doc_mut().blocks[tbl_idx].text = expected;
        model.active_doc_mut().record_mutation(before);
        if commit {
            app.commit_active_transient_edit(tbl_idx);
        }
    }
    model.active_tab_mut().clear_selection();
    model.reset_kill_yank_chain_for_doc(doc_id);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 4: Interactive Spellcheck & Word-Ghost
// =========================================================================

pub fn execute_spell_action(app: &mut FolioApp, model: &mut ReferenceUiModel, action: &UiAction) {
    if shared_spell_dict().is_empty() {
        return;
    }
    let doc_id = model.active_doc_id();
    match action {
        UiAction::ApplySpellSuggestion {
            issue_slot,
            suggestion_slot,
        } => {
            app.flush_background_workers_sync();
            let issues = app.recompute_active_spell_issues();
            if issues.is_empty() {
                return;
            }
            let (block, raw_range, word) = issues[issue_slot % issues.len()].clone();
            if block >= model.active_doc().blocks.len() {
                return;
            }
            let suggestions = suggest_from_oracle(app, &word, 4);
            if suggestions.is_empty() {
                return;
            }
            let replacement = suggestions[suggestion_slot % suggestions.len()].clone();
            let _ = app.update(Message::ApplySpellSuggestion {
                block,
                raw_range: raw_range.clone(),
                word,
                replacement: replacement.clone(),
            });
            if let Some(uid) = model.active_doc_mut().replace_single_block_range(
                block,
                raw_range.clone(),
                &replacement,
            ) {
                model
                    .search
                    .adjust_ignores_for_block_edit(doc_id, uid, raw_range, replacement.len());
                model.active_tab_mut().clear_selection();
                model.reset_kill_yank_chain_for_doc(doc_id);
                model.clamp_all_tabs_for_doc(doc_id);
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::AddWordToDictionary { issue_slot } => {
            app.flush_background_workers_sync();
            let issues = app.recompute_active_spell_issues();
            if issues.is_empty() {
                return;
            }
            let (_, _, word) = &issues[issue_slot % issues.len()];
            let _ = app.update(Message::AddWordToDictionary(word.clone()));
            model.add_personal_word(word);
        }
        UiAction::IgnoreWordInSession { issue_slot } => {
            app.flush_background_workers_sync();
            let issues = app.recompute_active_spell_issues();
            if issues.is_empty() {
                return;
            }
            let (_, _, word) = &issues[issue_slot % issues.len()];
            let _ = app.update(Message::IgnoreWordInSession(word.clone()));
            model.ignore_word_in_session(word);
        }
        UiAction::StepSpellingIssue { forward } => {
            let _ = app.update(Message::StepSpellingIssue { forward: *forward });
        }
        UiAction::FocusSpellingIssueAt(idx) => {
            let _ = app.update(Message::FocusSpellingIssueAt(*idx));
        }
        UiAction::AutoCorrectFocusedIssue => {
            app.flush_background_workers_sync();
            let issues = app.recompute_active_spell_issues();
            if issues.is_empty() {
                return;
            }
            // Mirror `autocorrect_focused_issue`'s target index (0 when unfocused).
            let _ = app.update(Message::AutoCorrectFocusedIssue);
            // Determine which single issue was actually replaced by comparing diff against model.
            sync_model_after_autocorrect(app, model, doc_id);
        }
        UiAction::AutoCorrectAllIssues => {
            app.flush_background_workers_sync();
            let issues = app.recompute_active_spell_issues();
            if issues.is_empty() {
                return;
            }
            let _ = app.update(Message::AutoCorrectAllIssues);
            sync_model_after_autocorrect(app, model, doc_id);
        }
        UiAction::TypePartialWordAndAcceptGhost {
            block_slot,
            prefix_idx,
        } => execute_type_and_accept_ghost(app, model, *block_slot, *prefix_idx),
        UiAction::StepGhostMinChars(delta) => {
            let _ = app.update(Message::StepGhostMinChars(*delta));
            let next = (i16::from(model.settings.ghost_min_chars) + i16::from(*delta)).clamp(
                folio_spell::MIN_GHOST_MIN_CHARS as i16,
                folio_spell::MAX_GHOST_MIN_CHARS as i16,
            ) as u8;
            model.settings.ghost_min_chars = next;
        }
        _ => {}
    }
}

fn suggest_from_oracle(app: &FolioApp, word: &str, max_results: usize) -> Vec<String> {
    let personal = app.active_personal_words();
    let ignore = app.active_session_ignored_words();
    let authors = app.active_cited_authors();
    let ctx = folio_spell::CheckContext {
        personal: &personal,
        session_ignore: &ignore,
        cited_authors: &authors,
    };
    shared_spell_dict().suggest(word, max_results, &ctx)
}

fn sync_model_after_autocorrect(app: &FolioApp, model: &mut ReferenceUiModel, doc_id: usize) {
    let user_len = model.active_doc().blocks.len();
    let actual_snap = app.inspect_ui_state().active_doc_blocks;
    let before = model.active_doc().blocks.clone();
    let mut changed = false;
    for i in 0..user_len {
        if let Some((_, actual_text)) = actual_snap.get(i)
            && *actual_text != model.active_doc().blocks[i].text
        {
            model.active_doc_mut().blocks[i].text = actual_text.clone();
            changed = true;
        }
    }
    if changed {
        model.active_doc_mut().record_mutation(before);
        model.active_tab_mut().clear_selection();
        model.reset_kill_yank_chain_for_doc(doc_id);
        model.clamp_all_tabs_for_doc(doc_id);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn execute_type_and_accept_ghost(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    prefix_idx: usize,
) {
    if !model.settings.spellcheck_enabled || model.overlays.autocomplete_open {
        return;
    }
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    if !model.active_doc().blocks[b_idx].is_text_editable() {
        return;
    }
    let prefix = GHOST_PREFIXES[prefix_idx % GHOST_PREFIXES.len()];
    let end_off = model.active_doc().blocks[b_idx].text.len();
    app.set_active_cursor_and_mark(DocPos::new(b_idx, end_off), None);
    model.active_tab_mut().clear_selection();
    for ch in prefix.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    let doc_id = model.active_doc_id();
    let uid = model.active_doc().blocks[b_idx].uid;
    let mut off = end_off;
    for ch in prefix.chars() {
        let mut s = [0u8; 4];
        let piece = ch.encode_utf8(&mut s);
        model.active_doc_mut().type_in_block(b_idx, off, piece);
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, off..off, piece.len());
        off += piece.len();
    }

    if let Some(ghost) = app.active_tab_word_ghost() {
        app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
        model.active_doc_mut().replace_single_block_range(
            ghost.block,
            ghost.word_raw_range.clone(),
            &ghost.replacement,
        );
        model.search.adjust_ignores_for_block_edit(
            doc_id,
            uid,
            ghost.word_raw_range.clone(),
            ghost.replacement.len(),
        );
        model.active_tab_mut().cursor =
            DocPos::new(ghost.block, ghost.word_raw_range.start + ghost.replacement.len());
    } else {
        model.active_tab_mut().cursor = DocPos::new(b_idx, off);
    }
    model.reset_kill_yank_chain_for_doc(doc_id);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 5: Live Citations, `[@` Autocomplete & CitationEditor
// =========================================================================

pub fn execute_citation_action(app: &mut FolioApp, model: &mut ReferenceUiModel, action: &UiAction) {
    let (before_full, _) = crate::oracles::expected_reconciled_blocks_and_authors(model);
    match action {
        UiAction::TriggerCitationAutocomplete {
            block_slot,
            query_idx,
            move_delta,
            accept,
        } => execute_citation_autocomplete(
            app,
            model,
            AutocompleteParams {
                block_slot: *block_slot,
                query_idx: *query_idx,
                move_delta: *move_delta,
                accept: *accept,
            },
        ),
        UiAction::CiteBookmarkKey(slot) => {
            let keys: Vec<String> = model.citation_library.keys().cloned().collect();
            if keys.is_empty() {
                return;
            }
            let cur = model.active_tab().cursor;
            let user_len = model.active_doc().blocks.len();
            if cur.block >= user_len || !model.active_doc().blocks[cur.block].is_text_editable() {
                return;
            }
            let key = keys[slot % keys.len()].clone();
            let insertion = format!("[@{key}]");
            app.set_active_cursor_and_mark(cur, None);
            model.active_tab_mut().clear_selection();
            let _ = app.update(Message::CiteBookmarkKey(key));
            let doc_id = model.active_doc_id();
            let uid = model.active_doc().blocks[cur.block].uid;
            model
                .active_doc_mut()
                .type_in_block(cur.block, cur.offset, &insertion);
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..cur.offset, insertion.len());
            model.active_tab_mut().cursor = DocPos::new(cur.block, cur.offset + insertion.len());
            model.reset_kill_yank_chain_for_doc(doc_id);
            model.clamp_all_tabs_for_doc(doc_id);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::EditCitationModal {
            key_slot,
            title_slot,
            author_slot,
            save,
        } => execute_citation_editor(
            app,
            model,
            CitationEditorParams {
                key_slot: *key_slot,
                title_slot: *title_slot,
                author_slot: *author_slot,
                save: *save,
            },
        ),
        UiAction::ForgetCitationUrl(slot) => {
            let entries: Vec<String> = model
                .citation_library
                .values()
                .map(|c| c.url.clone())
                .collect();
            if entries.len() <= 1 {
                return;
            }
            let url = entries[slot % entries.len()].clone();
            app.forget_url_sync(&url);
            model.forget_url(&url);
        }
        UiAction::ForgetCitationDomain(slot) => {
            let entries: Vec<String> = model
                .citation_library
                .values()
                .map(|c| c.domain())
                .collect();
            if entries.len() <= 2 {
                return;
            }
            let dom = entries[slot % entries.len()].clone();
            app.forget_domain_sync(&dom);
            model.forget_domain(&dom);
        }
        UiAction::SetDocCitationStyle(style) => {
            apply_doc_citation_settings(app, model, Some(*style), None);
        }
        UiAction::SetDocPlacement(placement) => {
            apply_doc_citation_settings(app, model, None, Some(*placement));
        }
        UiAction::ResetDocCitations => {
            let _ = app.update(Message::ResetDocumentCitationsToDefault);
            let def_style = model.settings.citation_style;
            let def_place = model.settings.placement;
            let path = {
                let doc = model.active_doc_mut();
                doc.citation_style = def_style;
                doc.placement = def_place;
                doc.has_custom_citations = false;
                doc.path.clone()
            };
            if let Some(p) = path {
                model.settings.clear_document_citation_settings(&p);
            }
        }
        UiAction::SetDefaultCitationStyle(style) => {
            let _ = app.update(Message::SelectDefaultCitationStyle(StyleChoice(*style)));
            model.settings.citation_style = *style;
        }
        UiAction::SetDefaultPlacement(placement) => {
            let _ = app.update(Message::SelectDefaultPlacement(*placement));
            model.settings.placement = *placement;
        }
        _ => {}
    }
    let (after_full, _) = crate::oracles::expected_reconciled_blocks_and_authors(model);
    if after_full != before_full && !model.search.pattern.is_empty() {
        let doc_id = model.active_doc_id();
        let prev_match = model
            .search
            .recompute_matches_on_blocks(doc_id, &before_full)
            .ok()
            .and_then(|ms| model.search.focused_idx.and_then(|i| ms.get(i).cloned()));
        let saved_override = model.search.preview_override.clone();
        model.sync_search_after_context_change(model.search.focused_idx);
        let next_match = model
            .search
            .recompute_matches_on_blocks(doc_id, &after_full)
            .ok()
            .and_then(|ms| model.search.focused_idx.and_then(|i| ms.get(i).cloned()));
        if next_match.is_some() && next_match == prev_match {
            model.search.preview_override = saved_override;
        }
    }
}

struct AutocompleteParams {
    block_slot: usize,
    query_idx: usize,
    move_delta: isize,
    accept: bool,
}

fn execute_citation_autocomplete(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    params: AutocompleteParams,
) {
    let AutocompleteParams {
        block_slot,
        query_idx,
        move_delta,
        accept,
    } = params;
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    if !model.active_doc().blocks[b_idx].is_text_editable() {
        return;
    }
    let query = AUTOCOMPLETE_QUERIES[query_idx % AUTOCOMPLETE_QUERIES.len()];
    let raw_trigger = format!(" [@{query}");
    let start_off = model.active_doc().blocks[b_idx].text.len();
    let doc_id = model.active_doc_id();
    let uid = model.active_doc().blocks[b_idx].uid;

    app.set_active_cursor_and_mark(DocPos::new(b_idx, start_off), None);
    model.active_tab_mut().clear_selection();
    let mut off = start_off;
    for ch in raw_trigger.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
        let mut s = [0u8; 4];
        let piece = ch.encode_utf8(&mut s);
        model.active_doc_mut().type_in_block(b_idx, off, piece);
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, off..off, piece.len());
        off += piece.len();
    }

    if let Some((_sel, keys)) = app.active_autocomplete_snapshot() {
        model.overlays.autocomplete_open = true;
        if !keys.is_empty() && move_delta != 0 {
            let key = if move_delta > 0 {
                Key::ArrowDown
            } else {
                Key::ArrowUp
            };
            for _ in 0..move_delta.unsigned_abs() {
                app.dispatch_editor_key_stroke(KeyStroke::new(key, Modifiers::NONE));
            }
        }
        let after_move = app.active_autocomplete_snapshot();
        if accept
            && let Some((sel_idx, after_keys)) = after_move
            && let Some(chosen_key) = after_keys.get(sel_idx).cloned()
        {
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
            let trig_start = start_off + 1; // right after leading space
            let replacement = format!("[@{chosen_key}]");
            model
                .active_doc_mut()
                .replace_single_block_range(b_idx, trig_start..off, &replacement);
            model.search.adjust_ignores_for_block_edit(
                doc_id,
                uid,
                trig_start..off,
                replacement.len(),
            );
            model.active_tab_mut().cursor = DocPos::new(b_idx, trig_start + replacement.len());
            model.overlays.autocomplete_open = false;
        } else {
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Escape, Modifiers::NONE));
            model.active_tab_mut().cursor = DocPos::new(b_idx, off);
            model.overlays.autocomplete_open = false;
        }
    } else {
        model.active_tab_mut().cursor = DocPos::new(b_idx, off);
        model.overlays.autocomplete_open = false;
    }
    model.reset_kill_yank_chain_for_doc(doc_id);
    model.clamp_all_tabs_for_doc(doc_id);
    model.sync_search_after_context_change(model.search.focused_idx);
}

struct CitationEditorParams {
    key_slot: usize,
    title_slot: usize,
    author_slot: usize,
    save: bool,
}

fn execute_citation_editor(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    params: CitationEditorParams,
) {
    let CitationEditorParams {
        key_slot,
        title_slot,
        author_slot,
        save,
    } = params;
    let keys: Vec<String> = model.citation_library.keys().cloned().collect();
    if keys.is_empty() {
        return;
    }
    let key = keys[key_slot % keys.len()].clone();
    let _ = app.update(Message::OpenCitationEditor(key.clone()));
    model.overlays.settings_open = false;
    model.overlays.autocomplete_open = false;
    model.overlays.citation_editor_key = Some(key.clone());

    let new_title = CITATION_EDIT_TITLES[title_slot % CITATION_EDIT_TITLES.len()];
    let new_authors_str = CITATION_EDIT_AUTHORS[author_slot % CITATION_EDIT_AUTHORS.len()];
    let _ = app.update(Message::EditorTitleChanged(new_title.to_owned()));
    let _ = app.update(Message::EditorAuthorsChanged(new_authors_str.to_owned()));

    if save {
        let _ = app.update(Message::SaveCitationEditor);
        let authors: Vec<String> = new_authors_str
            .split(';')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let patch = MetadataUpdate {
            title: Some(new_title.to_owned()),
            authors: Some(authors),
            enriched: Some(true),
            ..MetadataUpdate::default()
        };
        model.patch_citation_metadata(&key, &patch);
        model.overlays.citation_editor_key = None;
    } else {
        let _ = app.update(Message::CloseCitationEditor);
        model.overlays.citation_editor_key = None;
    }
}
