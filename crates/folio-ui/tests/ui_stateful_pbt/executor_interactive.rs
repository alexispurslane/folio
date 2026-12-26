//! Interactive executors for Action Groups 2, 3, 4, and 5:
//! - Keymap modes, Emacs `C-x`/`C-c` chords, selections, kill-ring, picker & context menu
//! - Markdown prefix shortcuts, Enter block triggers, `ExitBlockNewline` & `Image`/`Table` `raw_edit`
//! - Interactive spellcheck suggestions, personal dict, session ignore, autocorrect & `Tab` ghost
//! - Live citations, `[@` autocomplete, `CitationEditor` modal & `ForgetUrl`/`ForgetDomain`

use crate::actions::{
    ContextOpKind, EmacsChord, KillOpKind, RawEditKind, SelectMotionKind, UiAction,
};
use crate::executor::{
    apply_doc_citation_settings, live_any_user_selection,
    sync_model_ignores_after_structural_change,
};
use crate::fixtures::{
    AUTOCOMPLETE_QUERIES, CITATION_EDIT_AUTHORS, CITATION_EDIT_TITLES, ENTER_TRIGGER_TEXTS,
    GHOST_PREFIXES, MD_PREFIX_SHORTCUTS, SLASH_QUERIES, TEXT_SNIPPETS, shared_spell_dict,
};
use crate::model::{ModelBlock, ReferenceUiModel};
use crate::sub_driver::IcedSubscriptionDriver;
use folio_cite::MetadataUpdate;
use folio_core::{BlockType, DocPos, Key, KeyPrefix, KeyStroke, KeymapMode, Modifiers};
use folio_ui::FocusDimmingMode;
use folio_ui::app::{FolioApp, LeftDrawer, Message, RightDrawer, StyleChoice};
use std::cell::RefCell;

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
        UiAction::OpenUnicodePickerAndInsert {
            query_slot,
            step_right,
            accept,
        } => execute_unicode_picker(app, model, *query_slot, *step_right, *accept),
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
        EmacsChord::SplitBelow => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('2'),
        ),
        EmacsChord::SplitRight => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('3'),
        ),
        EmacsChord::ClosePane => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('0'),
        ),
        EmacsChord::KeepOnlyPane => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('1'),
        ),
        EmacsChord::FocusNextPane => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('o'),
        ),
        EmacsChord::NextTab => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('b'),
        ),
        EmacsChord::CloseTab => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('k'),
        ),
        EmacsChord::MarkWholeBuffer => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('h'),
        ),
        EmacsChord::Undo => (
            KeyPrefix::CtrlX,
            KeyStroke::ctrl('x'),
            KeyStroke::plain('u'),
        ),
        EmacsChord::ToggleOutline => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('o'),
        ),
        EmacsChord::ToggleCitations => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('c'),
        ),
        EmacsChord::ToggleBookmarks => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('b'),
        ),
        EmacsChord::ToggleFocusDimming => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('f'),
        ),
        EmacsChord::ToggleTypewriter => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('t'),
        ),
        EmacsChord::BrowseKillRing => (
            KeyPrefix::CtrlC,
            KeyStroke::ctrl('c'),
            KeyStroke::plain('y'),
        ),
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

fn apply_emacs_chord_to_model(app: &mut FolioApp, model: &mut ReferenceUiModel, chord: EmacsChord) {
    if !matches!(chord, EmacsChord::Undo) {
        model.active_doc_mut().break_undo_chain();
    }
    match chord {
        EmacsChord::SplitBelow => {
            if crate::executor::effective_allows_pane_splitting(app) {
                model.split_focused_keyboard(false);
            }
        }
        EmacsChord::SplitRight => {
            if crate::executor::effective_allows_pane_splitting(app) {
                model.split_focused_keyboard(true);
            }
        }
        EmacsChord::ClosePane => crate::executor::finish_pane_close_discard(
            app,
            model,
            crate::executor::PaneCloseKind::ClosePane,
        ),
        EmacsChord::KeepOnlyPane => crate::executor::finish_pane_close_discard(
            app,
            model,
            crate::executor::PaneCloseKind::KeepOnlyPane,
        ),
        EmacsChord::FocusNextPane => model.focus_next_pane(),
        EmacsChord::NextTab => model.next_tab_in_focused_pane(),
        EmacsChord::CloseTab => crate::executor::finish_active_tab_close_discard(app, model),
        EmacsChord::MarkWholeBuffer => {}
        EmacsChord::Undo => {
            let doc_id = model.active_doc_id();
            let before_blocks = model.active_doc().blocks.clone();
            if model.active_doc_mut().undo() {
                crate::executor::sync_model_ignores_after_block_snapshot_transition(
                    model,
                    doc_id,
                    &before_blocks,
                );
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        EmacsChord::ToggleOutline => {
            model.settings.panels.outline_open = !model.settings.panels.outline_open;
            if model.settings.panels.outline_open
                && model.settings.left_drawer_tab == LeftDrawer::Search
                && model.search.focused_idx.is_none()
            {
                model.sync_search_after_context_change(None);
            }
        }
        EmacsChord::ToggleCitations => {
            toggle_right_drawer_model(model, RightDrawer::DocumentCitations)
        }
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
            assert!(
                app.is_kill_ring_picker_open(),
                "C-c y must open the Kill-Ring Picker modal"
            );
            assert!(app.active_autocomplete_snapshot().is_none());
        }
        EmacsChord::AbortCtrlX | EmacsChord::AbortCtrlC => {}
    }
}

fn toggle_right_drawer_model(model: &mut ReferenceUiModel, drawer: RightDrawer) {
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
    let tree_b_idx = model.logical_to_tree_block_idx(b_idx);
    let anchor = DocPos::new(tree_b_idx, start_off);
    app.set_active_cursor_and_mark(anchor, None);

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
                let tree_end_b = model.logical_to_tree_block_idx(end_b);
                app.set_active_cursor_and_mark(DocPos::new(tree_end_b, end_off), Some(anchor));
            }
        }
        SelectMotionKind::ChordCharBackward | SelectMotionKind::ChordCharForward => {
            let text = &model.active_doc().blocks[b_idx].text;
            let forward = matches!(motion, SelectMotionKind::ChordCharForward);
            let expected_off = if forward {
                text[start_off..]
                    .chars()
                    .next()
                    .map(|c| start_off + c.len_utf8())
            } else {
                text[..start_off]
                    .chars()
                    .next_back()
                    .map(|c| start_off - c.len_utf8())
            };
            let stroke = match (forward, model.settings.keymap_mode) {
                (true, KeymapMode::Emacs) => {
                    KeyStroke::new(Key::Char('F'), Modifiers::CTRL | Modifiers::SHIFT)
                }
                (true, KeymapMode::Cua | KeymapMode::WordStar) => {
                    KeyStroke::new(Key::ArrowRight, Modifiers::SHIFT)
                }
                (false, KeymapMode::Emacs) => {
                    KeyStroke::new(Key::Char('B'), Modifiers::CTRL | Modifiers::SHIFT)
                }
                (false, KeymapMode::Cua | KeymapMode::WordStar) => {
                    KeyStroke::new(Key::ArrowLeft, Modifiers::SHIFT)
                }
            };
            app.dispatch_editor_key_stroke(stroke);
            if let Some(off) = expected_off {
                assert_eq!(
                    app.active_tab_cursor_and_mark(),
                    Some((DocPos::new(tree_b_idx, off), Some(anchor))),
                    "{stroke:?} must move the caret one character and keep the shift anchor"
                );
            }
        }
        SelectMotionKind::MetaShiftWordForward => {
            if model.settings.keymap_mode == KeymapMode::Emacs {
                app.dispatch_editor_key_stroke(KeyStroke::new(
                    Key::ArrowRight,
                    Modifiers::CTRL | Modifiers::SHIFT,
                ));
                let via_ctrl_right = app.active_tab_cursor_and_mark();
                app.set_active_cursor_and_mark(anchor, None);
                app.dispatch_editor_key_stroke(KeyStroke::new(
                    Key::Char('F'),
                    Modifiers::ALT | Modifiers::SHIFT,
                ));
                assert_eq!(
                    app.active_tab_cursor_and_mark(),
                    via_ctrl_right,
                    "Alt+Shift+F must select exactly what Ctrl+Shift+Right selects in Emacs mode"
                );
            } else {
                app.dispatch_editor_key_stroke(KeyStroke::new(
                    Key::Char('F'),
                    Modifiers::ALT | Modifiers::SHIFT,
                ));
                assert_eq!(
                    app.active_tab_cursor_and_mark(),
                    Some((anchor, None)),
                    "Alt+Shift+F must be unhandled in pure CUA mode"
                );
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

    let dispatched_cmd = !matches!(motion, SelectMotionKind::CrossBlockForward)
        && !(matches!(motion, SelectMotionKind::MetaShiftWordForward)
            && model.settings.keymap_mode != KeymapMode::Emacs);
    if dispatched_cmd {
        model.active_doc_mut().break_undo_chain();
    }
}

fn execute_editor_kill_op(app: &mut FolioApp, model: &mut ReferenceUiModel, op: KillOpKind) {
    let Some((tree_cur, _)) = app.active_tab_cursor_and_mark() else {
        return;
    };
    let Some(logical_b) = model.tree_to_logical_block_idx(tree_cur.block) else {
        return;
    };
    if !model.active_doc().blocks[logical_b].is_text_editable() {
        return;
    }
    let logical_cur = DocPos::new(logical_b, tree_cur.offset);
    match op {
        KillOpKind::KillLine => execute_kill_line(app, model, tree_cur, logical_cur),
        KillOpKind::KillRegion => execute_kill_region(app, model),
        KillOpKind::CopyRegion => execute_copy_region(app, model),
        KillOpKind::Yank => execute_yank(app, model, tree_cur, logical_cur),
        KillOpKind::YankPop => execute_yank_pop(app, model, tree_cur, logical_cur),
    }
}

fn execute_kill_line(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    tree_cur: DocPos,
    cur: DocPos,
) {
    if model.settings.keymap_mode != KeymapMode::Emacs {
        return;
    }
    let doc_id = model.active_doc_id();
    let blk = &model.active_doc().blocks[cur.block];
    let text_len = blk.text.len();
    if cur.offset >= text_len || blk.text[cur.offset..].contains('\n') {
        return;
    }
    let killed = blk.text[cur.offset..text_len].to_owned();
    let uid = blk.uid;
    if app.active_tab_cursor_and_mark() != Some((tree_cur, None)) {
        app.set_active_cursor_and_mark(tree_cur, None);
    }
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    assert!(
        app.active_tab_kill_ring()
            .first()
            .is_some_and(|top| top.ends_with(&killed)),
        "Ctrl+K must record or append the killed line tail in the kill ring"
    );
    let before = model.active_doc().blocks.clone();
    model.active_doc_mut().blocks[cur.block]
        .text
        .drain(cur.offset..text_len);
    model.active_doc_mut().record_mutation(before);
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..text_len, 0);
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn selection_blocks_are_plain_cut_eligible(
    model: &ReferenceUiModel,
    sel: &std::ops::Range<DocPos>,
) -> bool {
    let blocks = &model.active_doc().blocks;
    if sel.start >= sel.end || sel.end.block >= blocks.len() {
        return false;
    }
    if !blocks[sel.start.block].is_text_editable() || !blocks[sel.end.block].is_text_editable() {
        return false;
    }
    ((sel.start.block + 1)..sel.end.block).all(|i| blocks[i].kind == BlockType::Text)
}

fn apply_selection_cut_to_model(
    model: &mut ReferenceUiModel,
    doc_id: usize,
    sel: &std::ops::Range<DocPos>,
) {
    if sel.start.block == sel.end.block {
        let uid = model.active_doc().blocks[sel.start.block].uid;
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
    } else {
        let removed_uids: Vec<u64> = model.active_doc().blocks[sel.start.block..=sel.end.block]
            .iter()
            .map(|b| b.uid)
            .collect();
        model
            .active_doc_mut()
            .replace_selection_no_newlines(sel.clone(), "");
        for uid in removed_uids {
            model.search.remove_ignores_for_uid(doc_id, uid);
        }
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_kill_region(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    let doc_id = model.active_doc_id();
    if model.settings.keymap_mode == KeymapMode::WordStar
        && app.shortcut_context().has_dismissable_overlay()
    {
        return;
    }
    let Some((tree_sel, sel)) = live_any_user_selection(app, model) else {
        return;
    };
    if !selection_blocks_are_plain_cut_eligible(model, &sel) {
        return;
    }
    let killed = model.active_doc().extract_range_text(sel.clone());
    app.set_active_cursor_and_mark(tree_sel.end, Some(tree_sel.start));
    match model.settings.keymap_mode {
        KeymapMode::Emacs => app.dispatch_editor_key_stroke(KeyStroke::ctrl('w')),
        KeymapMode::Cua => app.dispatch_editor_key_stroke(KeyStroke::ctrl('x')),
        KeymapMode::WordStar => {
            let _ = app.update(Message::WordStarSlot {
                slot: folio_ui::wordstar_grammar::WordStarSlot::SelCut,
                select: false,
                from_mouse: false,
            });
        }
    }
    assert_eq!(
        app.active_tab_kill_ring().first().map(String::as_str),
        Some(killed.as_str()),
        "KillRegion must push the killed selection (single or cross-block) onto the kill ring"
    );
    apply_selection_cut_to_model(model, doc_id, &sel);
}

fn execute_copy_region(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    if model.settings.keymap_mode == KeymapMode::WordStar
        && app.shortcut_context().has_dismissable_overlay()
    {
        return;
    }
    let Some((tree_sel, sel)) = live_any_user_selection(app, model) else {
        return;
    };
    if !selection_blocks_are_plain_cut_eligible(model, &sel) {
        return;
    }
    let copied = model.active_doc().extract_range_text(sel.clone());
    app.set_active_cursor_and_mark(tree_sel.end, Some(tree_sel.start));
    match model.settings.keymap_mode {
        KeymapMode::Emacs => app.dispatch_editor_key_stroke(KeyStroke::alt('w')),
        KeymapMode::Cua => app.dispatch_editor_key_stroke(KeyStroke::ctrl('c')),
        KeymapMode::WordStar => {
            let _ = app.update(Message::WordStarSlot {
                slot: folio_ui::wordstar_grammar::WordStarSlot::SelCopy,
                select: false,
                from_mouse: false,
            });
        }
    }
    assert_eq!(
        app.active_tab_kill_ring().first().map(String::as_str),
        Some(copied.as_str()),
        "CopyRegion must push the copied selection (single or cross-block) onto the kill ring"
    );
    model.active_doc_mut().break_undo_chain();
}

fn execute_yank(app: &mut FolioApp, model: &mut ReferenceUiModel, tree_cur: DocPos, cur: DocPos) {
    let doc_id = model.active_doc_id();
    if model.settings.keymap_mode == KeymapMode::WordStar
        && app.shortcut_context().has_dismissable_overlay()
    {
        return;
    }
    let Some(text) = app.active_tab_kill_ring().into_iter().next() else {
        return;
    };
    if text.contains('\n') {
        return;
    }
    app.set_active_cursor_and_mark(tree_cur, None);
    match model.settings.keymap_mode {
        KeymapMode::Emacs => app.dispatch_editor_key_stroke(KeyStroke::ctrl('y')),
        KeymapMode::Cua => app.dispatch_editor_key_stroke(KeyStroke::ctrl('v')),
        KeymapMode::WordStar => {
            let _ = app.update(Message::WordStarSlot {
                slot: folio_ui::wordstar_grammar::WordStarSlot::EditPaste,
                select: false,
                from_mouse: false,
            });
            let _ = app.update(Message::ContextPasteReady(None));
        }
    }
    let uid = model.active_doc().blocks[cur.block].uid;
    model
        .active_doc_mut()
        .type_in_block(cur.block, cur.offset, &text);
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, cur.offset..cur.offset, text.len());
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_yank_pop(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    tree_cur: DocPos,
    cur: DocPos,
) {
    if model.settings.keymap_mode != KeymapMode::Emacs {
        return;
    }
    let ring = app.active_tab_kill_ring();
    if ring.len() < 2 || ring.iter().any(|entry| entry.contains('\n')) {
        return;
    }
    let doc_id = model.active_doc_id();
    let before_blocks = app.inspect_ui_state().active_doc_blocks;
    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    let after_blocks = app.inspect_ui_state().active_doc_blocks;

    // Targeted YankPop safety property:
    // - Outside an active yank chain, Alt+Y opens the kill-ring picker without mutating any block.
    // - Inside an active yank chain, Alt+Y replaces only the yanked tail ending at `cur` with
    //   another entry from the kill ring.
    if app.is_kill_ring_picker_open() {
        assert_eq!(
            after_blocks, before_blocks,
            "Alt+Y outside an active yank chain must not mutate the document"
        );
        let _ = app.update(Message::CloseKillRingPicker);
        assert!(!app.is_kill_ring_picker_open());
        model.active_doc_mut().break_undo_chain();
        return;
    }

    let before_text = &before_blocks[tree_cur.block].1;
    let after_text = &after_blocks[tree_cur.block].1;
    if before_text == after_text || cur.offset > before_text.len() {
        model.active_doc_mut().break_undo_chain();
        return;
    }
    let suffix = &before_text[cur.offset..];
    let matched_pair = ring.iter().find_map(|old_entry| {
        let start = cur.offset.checked_sub(old_entry.len())?;
        if before_text.get(start..cur.offset)? != old_entry.as_str() {
            return None;
        }
        let head = &before_text[..start];
        ring.iter().find_map(|new_entry| {
            let matches_after = after_text.len() == head.len() + new_entry.len() + suffix.len()
                && after_text.starts_with(head)
                && after_text.ends_with(suffix)
                && &after_text[head.len()..head.len() + new_entry.len()] == new_entry.as_str();
            matches_after.then_some((start, cur.offset, new_entry.as_str()))
        })
    });
    let Some((start, end, inserted)) = matched_pair else {
        panic!(
            "Alt+Y in-place rotation must replace one kill-ring entry ending at {} with another from {ring:?} (before={before_text:?}, after={after_text:?})",
            cur.offset
        );
    };
    let uid = model.active_doc().blocks[cur.block].uid;
    model
        .active_doc_mut()
        .replace_single_block_range(cur.block, start..end, inserted);
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, start..end, inserted.len());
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
    let Some((tree_cur, _)) = app.active_tab_cursor_and_mark() else {
        return;
    };
    let Some(logical_b) = model.tree_to_logical_block_idx(tree_cur.block) else {
        return;
    };
    if !model.active_doc().blocks[logical_b].is_text_editable() {
        return;
    }
    let cur = DocPos::new(logical_b, tree_cur.offset);
    if !app.is_kill_ring_picker_open() {
        execute_emacs_chord(app, model, EmacsChord::BrowseKillRing);
    }
    assert!(app.is_kill_ring_picker_open());
    let q = queries[query_slot % queries.len()];
    let _ = app.update(Message::KillRingQueryChanged(q.to_owned()));

    let ring = app.active_tab_kill_ring();
    if accept && !ring.is_empty() {
        let idx = pick_slot % ring.len();
        let picked = ring[idx].clone();
        if !picked.contains('\n') {
            app.set_active_cursor_and_mark(tree_cur, None);
            let _ = app.update(Message::KillRingPick(idx));
            assert!(!app.is_kill_ring_picker_open());
            let doc_id = model.active_doc_id();
            let uid = model.active_doc().blocks[cur.block].uid;
            model
                .active_doc_mut()
                .type_in_block(cur.block, cur.offset, &picked);
            model.search.adjust_ignores_for_block_edit(
                doc_id,
                uid,
                cur.offset..cur.offset,
                picked.len(),
            );
            model.sync_search_after_context_change(model.search.focused_idx);
            return;
        }
    }
    let _ = app.update(Message::CloseKillRingPicker);
    assert!(!app.is_kill_ring_picker_open());
}

fn execute_unicode_picker(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    query_slot: usize,
    step_right: usize,
    accept: bool,
) {
    use folio_ui::{UnicodePickerAction, rank_unicode_entries};

    const QUERIES: &[&str] = &["fire", "em dash", "U+2192", "lambda"];
    let Some((tree_cur, _)) = app.active_tab_cursor_and_mark() else {
        return;
    };
    let Some(logical_b) = model.tree_to_logical_block_idx(tree_cur.block) else {
        return;
    };
    if !model.active_doc().blocks[logical_b].is_text_editable() {
        return;
    }
    let cur = DocPos::new(logical_b, tree_cur.offset);
    app.set_active_cursor_and_mark(tree_cur, None);

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    assert!(
        app.active_unicode_picker_snapshot().is_some(),
        "UnicodePickerAction::Open must open the Unicode picker overlay"
    );
    let query = QUERIES[query_slot % QUERIES.len()];
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::QueryChanged(
        query.to_owned(),
    )));
    for _ in 0..step_right {
        let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Step {
            dx: 1,
            dy: 0,
        }));
    }

    if accept {
        let matches = rank_unicode_entries(query, None, 160);
        let (_, sel, _) = app
            .active_unicode_picker_snapshot()
            .expect("picker must stay open before submit");
        let picked = matches
            .get(sel)
            .map(|m| m.glyph.clone())
            .expect("expected at least one match for curated query");
        let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Submit));
        assert!(
            app.active_unicode_picker_snapshot().is_none(),
            "UnicodePickerAction::Submit must close the picker"
        );
        let doc_id = model.active_doc_id();
        let uid = model.active_doc().blocks[cur.block].uid;
        model
            .active_doc_mut()
            .type_in_block(cur.block, cur.offset, &picked);
        model.search.adjust_ignores_for_block_edit(
            doc_id,
            uid,
            cur.offset..cur.offset,
            picked.len(),
        );
        model.sync_search_after_context_change(model.search.focused_idx);
    } else {
        let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Close));
        assert!(
            app.active_unicode_picker_snapshot().is_none(),
            "UnicodePickerAction::Close must dismiss the picker"
        );
    }
}

fn execute_context_menu_op(app: &mut FolioApp, model: &mut ReferenceUiModel, op: ContextOpKind) {
    let doc_id = model.active_doc_id();
    match op {
        ContextOpKind::SelectAll => {
            let _ = app.update(Message::ContextSelectAll);
            model.active_doc_mut().break_undo_chain();
        }
        ContextOpKind::Paste(snip_idx) => {
            let Some((tree_cur, _)) = app.active_tab_cursor_and_mark() else {
                return;
            };
            let Some(logical_b) = model.tree_to_logical_block_idx(tree_cur.block) else {
                return;
            };
            if !model.active_doc().blocks[logical_b].is_text_editable() {
                return;
            }
            let cur = DocPos::new(logical_b, tree_cur.offset);
            let text = TEXT_SNIPPETS[snip_idx % TEXT_SNIPPETS.len()];
            app.set_active_cursor_and_mark(tree_cur, None);
            let _ = app.update(Message::ContextPasteReady(Some(text.to_owned())));
            let uid = model.active_doc().blocks[cur.block].uid;
            model
                .active_doc_mut()
                .type_in_block(cur.block, cur.offset, text);
            model.search.adjust_ignores_for_block_edit(
                doc_id,
                uid,
                cur.offset..cur.offset,
                text.len(),
            );
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        ContextOpKind::Cut => {
            let Some((tree_sel, sel)) = live_any_user_selection(app, model) else {
                return;
            };
            if !selection_blocks_are_plain_cut_eligible(model, &sel) {
                return;
            }
            let killed = model.active_doc().extract_range_text(sel.clone());
            app.set_active_cursor_and_mark(tree_sel.end, Some(tree_sel.start));
            let _ = app.update(Message::ContextCut);
            assert_eq!(
                app.active_tab_kill_ring().first().map(String::as_str),
                Some(killed.as_str()),
                "ContextCut must push cut text (single or cross-block) onto the kill ring"
            );
            apply_selection_cut_to_model(model, doc_id, &sel);
        }
        ContextOpKind::Copy => {
            let Some((tree_sel, sel)) = live_any_user_selection(app, model) else {
                return;
            };
            if !selection_blocks_are_plain_cut_eligible(model, &sel) {
                return;
            }
            let copied = model.active_doc().extract_range_text(sel.clone());
            app.set_active_cursor_and_mark(tree_sel.end, Some(tree_sel.start));
            let _ = app.update(Message::ContextCopy);
            assert_eq!(
                app.active_tab_kill_ring().first().map(String::as_str),
                Some(copied.as_str()),
                "ContextCopy must push copied text (single or cross-block) onto the kill ring"
            );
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
    let tree_indices: Vec<usize> = indices
        .iter()
        .flat_map(|&i| model.logical_to_tree_block_span(i))
        .collect();
    app.select_blocks_in_active_pane(&tree_indices);
    let _ = app.update(Message::DeleteSelectedBlocks);
    let _ = model.active_doc_mut().delete_blocks(&indices);
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 3: Markdown Shortcuts & `raw_edit` Transitions
// =========================================================================

pub fn execute_markdown_and_raw_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    action: &UiAction,
) {
    match action {
        UiAction::TypeMarkdownPrefixShortcut {
            block_slot,
            shortcut_idx,
        } => execute_type_markdown_prefix_shortcut(
            app,
            model,
            sub_driver,
            (*block_slot, *shortcut_idx),
        ),
        UiAction::TriggerEnterBlockShortcut {
            block_slot,
            trigger_idx,
            via_keys,
        } => execute_trigger_enter_block_shortcut(
            app,
            model,
            sub_driver,
            (*block_slot, *trigger_idx, *via_keys),
        ),
        UiAction::ExitBlockNewline { block_slot } => {
            if app.active_autocomplete_snapshot().is_some() {
                return;
            }
            let user_len = model.active_doc().blocks.len();
            if user_len == 0 {
                return;
            }
            let b_idx = block_slot % user_len;
            if model.active_doc().blocks[b_idx].kind == BlockType::Transclusion {
                return;
            }
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::CTRL));
            let _ = model
                .active_doc_mut()
                .insert_block(b_idx, BlockType::Text, "");
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::RawEditLifecycle {
            block_slot,
            kind,
            edit_idx,
            commit,
        } => execute_raw_edit_lifecycle(
            app,
            model,
            RawEditParams {
                block_slot: *block_slot,
                kind: *kind,
                edit_idx: *edit_idx,
                commit: *commit,
            },
        ),
        _ => {}
    }
}

fn execute_type_markdown_prefix_shortcut(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    target: (usize, usize),
) {
    let (block_slot, shortcut_idx) = target;
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    if model.active_doc().blocks[b_idx].kind != BlockType::Text {
        return;
    }
    let (prefix, target_kind) = MD_PREFIX_SHORTCUTS[shortcut_idx % MD_PREFIX_SHORTCUTS.len()];
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);

    // Typing each character mutates `DocumentBuffer` in its own `SharedDocument::edit` transaction;
    // the final space inserts `' '` and converts the `Text` block into `target_kind` in one transaction.
    let doc_id = model.active_doc_id();
    let orig_uid = model.active_doc().blocks[b_idx].uid;
    let orig_ann = model.active_doc().blocks[b_idx].annotations.clone();
    let orig_text = model.active_doc().blocks[b_idx].text.clone();
    let sync_per_char = !model.search.pattern.is_empty();
    let mut running = orig_text.clone();

    for (i, ch) in prefix.char_indices() {
        let is_last = i + ch.len_utf8() == prefix.len();
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);

        let before = model.active_doc().blocks.clone();
        running.insert(i, ch);
        model.active_doc_mut().blocks[b_idx].text = running.clone();
        model.active_doc_mut().record_mutation(before);

        if is_last {
            let before_conv = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[b_idx] =
                ModelBlock::with_uid(orig_uid, target_kind, orig_text.clone())
                    .with_annotations(orig_ann.clone());
            model.active_doc_mut().record_mutation(before_conv);
            model.search.remove_ignores_for_uid(doc_id, orig_uid);
        } else {
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, orig_uid, i..i, ch.len_utf8());
        }

        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    }
    if !sync_per_char {
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn execute_trigger_enter_block_shortcut(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    target: (usize, usize, bool),
) {
    let (block_slot, trigger_idx, via_keys) = target;
    if app.active_autocomplete_snapshot().is_some() {
        return;
    }
    let pane_id = app.workspace.focused_pane;
    let user_len = model.active_doc().blocks.len().max(1);
    let after_idx = block_slot % user_len;
    let trigger_str = ENTER_TRIGGER_TEXTS[trigger_idx % ENTER_TRIGGER_TEXTS.len()];
    let tree_insert_at = model.logical_to_tree_gap_idx(after_idx + 1);
    let sync_per_char = !model.search.pattern.is_empty();

    let _ = app.update(Message::InsertBlockType(
        pane_id,
        tree_insert_at,
        BlockType::Text,
    ));
    model.record_block_type_usage(BlockType::Text);
    let new_idx = model
        .active_doc_mut()
        .insert_block(after_idx, BlockType::Text, "")
        .block;
    if sync_per_char {
        sub_driver.borrow_mut().settle_workers(app);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
    let tree_new_idx = model.logical_to_tree_block_idx(new_idx);
    if via_keys {
        // Typing `---` + Space converts immediately into a Divider even when smart dashes
        // rewrote `---` into an em-dash; other Enter triggers fire on Enter.
        app.set_active_cursor_and_mark(DocPos::new(tree_new_idx, 0), None);
        let typed_steps: Vec<&str> = if trigger_str == "---" {
            if model.settings.writing.smart_quotes {
                vec!["-", "\u{2013}", "\u{2014}"]
            } else {
                vec!["-", "--", "---"]
            }
        } else {
            (1..=trigger_str.len())
                .map(|n| &trigger_str[..n])
                .collect()
        };
        for (ch, text_step) in trigger_str.chars().zip(typed_steps) {
            app.dispatch_editor_key_stroke(KeyStroke::plain(ch));
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[new_idx].text = text_step.to_owned();
            model.active_doc_mut().record_mutation(before);
            if sync_per_char {
                sub_driver.borrow_mut().settle_workers(app);
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        let final_key = if trigger_str == "---" {
            Key::Space
        } else {
            Key::Enter
        };
        app.dispatch_editor_key_stroke(KeyStroke::new(final_key, Modifiers::NONE));
        if trigger_str == "---" {
            let final_space_step = if model.settings.writing.smart_quotes {
                "\u{2014} "
            } else {
                "--- "
            };
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[new_idx].text = final_space_step.to_owned();
            model.active_doc_mut().record_mutation(before);
            let _ = model
                .active_doc_mut()
                .convert_block_to_divider_with_next_text(new_idx);
        } else {
            let final_len = model.active_doc().blocks[new_idx].text.len();
            let _ = model.active_doc_mut().press_enter(new_idx, final_len);
        }
    } else {
        app.type_in_block_at(tree_new_idx, 0, trigger_str);
        model
            .active_doc_mut()
            .type_in_block(new_idx, 0, trigger_str);
        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        app.set_active_cursor_and_mark(DocPos::new(tree_new_idx, trigger_str.len()), None);
        app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
        let _ = model
            .active_doc_mut()
            .press_enter(new_idx, trigger_str.len());
    }
    if sync_per_char {
        sub_driver.borrow_mut().settle_workers(app);
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

struct RawEditParams {
    block_slot: usize,
    kind: RawEditKind,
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
        kind,
        edit_idx,
        commit,
    } = params;
    let user_len = model.active_doc().blocks.len().max(1);
    let after_idx = block_slot % user_len;
    let tree_insert_at = model.logical_to_tree_gap_idx(after_idx + 1);
    match kind {
        RawEditKind::Image => {
            app.insert_image_block_in_active_pane(
                tree_insert_at.saturating_sub(1),
                "Figure",
                "diagram.png",
            );
            let img_idx = model
                .active_doc_mut()
                .insert_block(after_idx, BlockType::Image, "![Figure](diagram.png)")
                .block;
            let tree_img_idx = model.logical_to_tree_block_idx(img_idx);
            let suffix = match edit_idx % 2 {
                0 => " One",
                _ => " Two",
            };
            app.edit_block_raw_transient(tree_img_idx, 8, suffix);
            let mut expected = "![Figure](diagram.png)".to_owned();
            expected.insert_str(8, suffix);
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[img_idx].text = expected;
            model.active_doc_mut().record_mutation(before);
            if commit {
                app.commit_active_transient_edit(tree_img_idx);
            }
        }
        RawEditKind::Video => {
            app.insert_video_block_in_active_pane(
                tree_insert_at.saturating_sub(1),
                "Reel",
                "clip.mp4",
            );
            let initial = "<video src=\"clip.mp4\" title=\"Reel\" controls></video>";
            let vid_idx = model
                .active_doc_mut()
                .insert_block(after_idx, BlockType::Video, initial)
                .block;
            let tree_vid_idx = model.logical_to_tree_block_idx(vid_idx);
            let suffix = match edit_idx % 2 {
                0 => " Cut",
                _ => " Take",
            };
            let insert_at = initial.find("\" controls").expect("title end");
            app.edit_block_raw_transient(tree_vid_idx, insert_at, suffix);
            let mut expected = initial.to_owned();
            expected.insert_str(insert_at, suffix);
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[vid_idx].text = expected;
            model.active_doc_mut().record_mutation(before);
            if commit {
                app.commit_active_transient_edit(tree_vid_idx);
            }
        }
        RawEditKind::Table => {
            let pane_id = app.workspace.focused_pane;
            let _ = app.update(Message::InsertBlockType(
                pane_id,
                tree_insert_at,
                BlockType::Table,
            ));
            model.record_block_type_usage(BlockType::Table);
            let default_table = "| Column 1 | Column 2 |\n|  |  |";
            let tbl_idx = model
                .active_doc_mut()
                .insert_block(after_idx, BlockType::Table, default_table)
                .block;
            let tree_tbl_idx = model.logical_to_tree_block_idx(tbl_idx);
            let cell_edit = match edit_idx % 2 {
                0 => "A",
                _ => "B",
            };
            app.edit_block_raw_transient(tree_tbl_idx, 10, cell_edit);
            let mut expected = default_table.to_owned();
            expected.insert_str(10, cell_edit);
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[tbl_idx].text = expected;
            model.active_doc_mut().record_mutation(before);
            if commit {
                app.commit_active_transient_edit(tree_tbl_idx);
            }
        }
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 4: Interactive Spellcheck & Word-Ghost
// =========================================================================

pub fn execute_spell_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    action: &UiAction,
) {
    if shared_spell_dict().is_empty() {
        return;
    }
    let doc_id = model.active_doc_id();
    match action {
        UiAction::ApplySpellSuggestion {
            issue_slot,
            suggestion_slot,
        } => {
            sub_driver.borrow_mut().settle_workers(app);
            let issues: Vec<_> = app
                .services
                .spell_cache
                .doc_issues()
                .iter()
                .filter(|i| i.kind == folio_spell::SpellIssueKind::Spelling)
                .map(|i| (i.block, i.raw_range.clone(), i.word.clone()))
                .collect();
            if issues.is_empty() {
                return;
            }
            let (block, raw_range, word) = issues[issue_slot % issues.len()].clone();
            if block >= model.active_doc().blocks.len() {
                return;
            }
            let suggestions = suggest_from_model(model, &word, 4);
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
            if let Some(logical_block) = model.tree_to_logical_block_idx(block)
                && let Some(uid) = model.active_doc_mut().replace_single_block_range(
                    logical_block,
                    raw_range.clone(),
                    &replacement,
                )
            {
                model.search.adjust_ignores_for_block_edit(
                    doc_id,
                    uid,
                    raw_range,
                    replacement.len(),
                );
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::AddWordToDictionary { issue_slot } => {
            sub_driver.borrow_mut().settle_workers(app);
            let issues: Vec<_> = app
                .services
                .spell_cache
                .doc_issues()
                .iter()
                .filter(|i| i.kind == folio_spell::SpellIssueKind::Spelling)
                .map(|i| i.word.clone())
                .collect();
            if issues.is_empty() {
                return;
            }
            let word = &issues[issue_slot % issues.len()];
            let _ = app.update(Message::AddWordToDictionary(word.clone()));
            model.add_personal_word(word);
        }
        UiAction::IgnoreWordInSession { issue_slot } => {
            sub_driver.borrow_mut().settle_workers(app);
            let issues: Vec<_> = app
                .services
                .spell_cache
                .doc_issues()
                .iter()
                .filter(|i| i.kind == folio_spell::SpellIssueKind::Spelling)
                .map(|i| i.word.clone())
                .collect();
            if issues.is_empty() {
                return;
            }
            let word = &issues[issue_slot % issues.len()];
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
            execute_autocorrect_focused(app, model, sub_driver);
        }
        UiAction::AutoCorrectAllIssues => {
            execute_autocorrect_all(app, model, sub_driver);
        }
        UiAction::TypePartialWordAndAcceptGhost {
            block_slot,
            prefix_idx,
        } => execute_type_and_accept_ghost(app, model, sub_driver, (*block_slot, *prefix_idx)),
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

fn execute_autocorrect_focused(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
) {
    sub_driver.borrow_mut().settle_workers(app);
    let live_issues = app.services.spell_cache.doc_issues();
    if live_issues.is_empty() {
        return;
    }
    let target_idx = app
        .focused_spelling_issue_idx()
        .filter(|&i| i < live_issues.len())
        .unwrap_or(0);
    let planned = live_issues
        .get(target_idx)
        .and_then(|issue| {
            let logical_b = model.tree_to_logical_block_idx(issue.block)?;
            let block = model.active_doc().blocks.get(logical_b)?;
            (block.text.get(issue.raw_range.clone()) == Some(issue.word.as_str()))
                .then(|| planned_spell_fix_from_model(model, issue))
                .flatten()
                .map(|repl| (logical_b, issue.raw_range.clone(), repl))
        })
        .into_iter()
        .collect::<Vec<_>>();
    let _ = app.update(Message::AutoCorrectFocusedIssue);
    apply_planned_autocorrect_to_model(model, &planned);
}

fn execute_autocorrect_all(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
) {
    sub_driver.borrow_mut().settle_workers(app);
    let live_issues = app.services.spell_cache.doc_issues();
    if live_issues.is_empty() {
        return;
    }
    let (_, expected_authors) = crate::oracles::expected_reconciled_blocks_and_authors(model);
    let planned: Vec<_> = live_issues
        .iter()
        .rev()
        .filter_map(|issue| {
            let logical_b = model.tree_to_logical_block_idx(issue.block)?;
            let block = model.active_doc().blocks.get(logical_b)?;
            (block.text.get(issue.raw_range.clone()) == Some(issue.word.as_str()))
                .then(|| planned_spell_fix_with_authors(model, &expected_authors, issue))
                .flatten()
                .map(|repl| (logical_b, issue.raw_range.clone(), repl))
        })
        .collect();
    let _ = app.update(Message::AutoCorrectAllIssues);
    if app.spell_fix_all_in_flight().is_some() {
        sub_driver.borrow_mut().settle_workers(app);
    }
    apply_planned_autocorrect_to_model(model, &planned);
}

fn suggest_from_model_with_authors(
    model: &ReferenceUiModel,
    cited_authors: &std::collections::HashSet<String>,
    word: &str,
    max_results: usize,
) -> Vec<String> {
    let ctx = folio_spell::CheckContext {
        personal: &model.personal_words,
        session_ignore: &model.session_ignored,
        cited_authors,
    };
    shared_spell_dict().suggest(word, max_results, &ctx)
}

fn suggest_from_model(
    model: &ReferenceUiModel,
    word: &str,
    max_results: usize,
) -> Vec<String> {
    let (_, expected_authors) = crate::oracles::expected_reconciled_blocks_and_authors(model);
    suggest_from_model_with_authors(model, &expected_authors, word, max_results)
}

fn planned_spell_fix_with_authors(
    model: &ReferenceUiModel,
    cited_authors: &std::collections::HashSet<String>,
    issue: &folio_spell::DocSpellIssue,
) -> Option<String> {
    match issue.kind {
        folio_spell::SpellIssueKind::ScriptLint(_) => issue.quick_fix.clone(),
        folio_spell::SpellIssueKind::Spelling => {
            suggest_from_model_with_authors(model, cited_authors, &issue.word, 1)
                .into_iter()
                .next()
        }
    }
}

fn planned_spell_fix_from_model(
    model: &ReferenceUiModel,
    issue: &folio_spell::DocSpellIssue,
) -> Option<String> {
    let (_, expected_authors) = crate::oracles::expected_reconciled_blocks_and_authors(model);
    planned_spell_fix_with_authors(model, &expected_authors, issue)
}

/// Applies predicted autocorrect edits forward onto `ReferenceUiModel` without reading back
/// production block text from `FolioApp` (non-tautological model transition).
fn apply_planned_autocorrect_to_model(
    model: &mut ReferenceUiModel,
    planned_edits: &[(usize, std::ops::Range<usize>, String)],
) {
    if planned_edits.is_empty() {
        return;
    }
    let doc_id = model.active_doc_id();
    let before = model.active_doc().blocks.clone();
    let mut changed = false;
    for (block_idx, range, repl) in planned_edits {
        let Some(blk) = model.active_doc_mut().blocks.get_mut(*block_idx) else {
            continue;
        };
        if range.start > range.end
            || range.end > blk.text.len()
            || !blk.text.is_char_boundary(range.start)
            || !blk.text.is_char_boundary(range.end)
        {
            continue;
        }
        let uid = blk.uid;
        blk.text.replace_range(range.clone(), repl);
        changed = true;
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, range.clone(), repl.len());
    }
    if changed {
        model.active_doc_mut().record_mutation(before);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn in_citation_or_link_url(prefix: &str) -> bool {
    let line = prefix.rsplit('\n').next().unwrap_or(prefix);
    if let Some(open_bracket) = line.rfind('[')
        && !line[open_bracket + 1..].contains(']')
        && line[open_bracket..].starts_with("[@")
    {
        return true;
    }
    if let Some(open_paren) = line.rfind('(')
        && !line[open_paren + 1..].contains(')')
        && open_paren > 0
        && line.as_bytes()[open_paren - 1] == b']'
        && let Some(label_open) = line[..open_paren - 1].rfind('[')
        && !line[label_open + 1..open_paren - 1].contains(']')
    {
        return true;
    }
    false
}

fn execute_type_and_accept_ghost(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    target: (usize, usize),
) {
    let (block_slot, prefix_idx) = target;
    if !model.settings.spellcheck_enabled || app.active_autocomplete_snapshot().is_some() {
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
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, end_off), None);
    let doc_id = model.active_doc_id();
    let uid = model.active_doc().blocks[b_idx].uid;
    let upper_script = model.active_doc().blocks[b_idx]
        .kind
        .script_kind()
        .is_some_and(folio_core::ScriptElementKind::is_uppercase);
    let sync_per_char = !model.search.pattern.is_empty();
    let mut off = end_off;
    for ch in prefix.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
        let mut s = [0u8; 4];
        let raw_piece = ch.encode_utf8(&mut s);
        let exempt = in_citation_or_link_url(&model.active_doc().blocks[b_idx].text[..off]);
        let owned = if upper_script && !exempt {
            raw_piece.to_uppercase()
        } else {
            raw_piece.to_owned()
        };
        model.active_doc_mut().type_in_block(b_idx, off, &owned);
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, off..off, owned.len());
        off += owned.len();
        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    }

    if let Some(ghost) = app.active_tab_word_ghost() {
        app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
        let logical_ghost_b = model.tree_to_logical_block_idx(ghost.block).unwrap_or(b_idx);
        model.active_doc_mut().replace_single_block_range(
            logical_ghost_b,
            ghost.word_raw_range.clone(),
            &ghost.replacement,
        );
        model.search.adjust_ignores_for_block_edit(
            doc_id,
            uid,
            ghost.word_raw_range.clone(),
            ghost.replacement.len(),
        );
        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
        }
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

// =========================================================================
// Action Group 5: Live Citations, `[@` Autocomplete & CitationEditor
// =========================================================================

pub fn execute_citation_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &std::cell::RefCell<crate::sub_driver::IcedSubscriptionDriver<'_>>,
    action: &UiAction,
) {
    match action {
        UiAction::SlashConvert {
            block_slot,
            query_idx,
            accept,
        } => execute_slash_convert(
            app,
            model,
            sub_driver,
            SlashConvertParams {
                block_slot: *block_slot,
                query_idx: *query_idx,
                accept: *accept,
            },
        ),
        UiAction::CtrlSlashConvert {
            block_slot,
            query_idx,
            accept,
        } => execute_ctrl_slash_convert(app, model, *block_slot, *query_idx, *accept),
        UiAction::CtrlNInsertBelow {
            block_slot,
            query_idx,
            accept,
        } => execute_ctrl_n_insert_below(app, model, *block_slot, *query_idx, *accept),
        UiAction::TriggerCitationAutocomplete {
            block_slot,
            query_idx,
            move_delta,
            accept,
        } => execute_citation_autocomplete(
            app,
            model,
            sub_driver,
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
            let Some((cur, _)) = app.active_tab_cursor_and_mark() else {
                return;
            };
            let Some(logical_block) = model.tree_to_logical_block_idx(cur.block) else {
                return;
            };
            if !model.active_doc().blocks[logical_block].is_text_editable() {
                return;
            }
            let key = keys[slot % keys.len()].clone();
            let insertion = format!("[@{key}]");
            app.set_active_cursor_and_mark(cur, None);
            let _ = app.update(Message::CiteBookmarkKey(key));
            let doc_id = model.active_doc_id();
            let uid = model.active_doc().blocks[logical_block].uid;
            model
                .active_doc_mut()
                .type_in_block(logical_block, cur.offset, &insertion);
            model.search.adjust_ignores_for_block_edit(
                doc_id,
                uid,
                cur.offset..cur.offset,
                insertion.len(),
            );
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
            model.sync_search_after_context_change(model.search.focused_idx);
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
            model.sync_search_after_context_change(model.search.focused_idx);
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
            model.sync_search_after_context_change(model.search.focused_idx);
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
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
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
    let sync_per_char = !model.search.pattern.is_empty();

    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, start_off), None);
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
        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    }

    if let Some((_sel, keys)) = app.active_autocomplete_snapshot() {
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
            assert!(
                app.active_autocomplete_snapshot().is_none(),
                "accepting citation autocomplete with Tab must close the popup"
            );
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
        } else {
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Escape, Modifiers::NONE));
            assert!(
                app.active_autocomplete_snapshot().is_none(),
                "dismissing citation autocomplete with Escape must close the popup"
            );
        }
    }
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
    assert!(
        app.is_citation_editor_open(),
        "OpenCitationEditor for a known cite_key must open the modal"
    );
    assert!(app.active_autocomplete_snapshot().is_none());

    let new_title = CITATION_EDIT_TITLES[title_slot % CITATION_EDIT_TITLES.len()];
    let new_authors_str = CITATION_EDIT_AUTHORS[author_slot % CITATION_EDIT_AUTHORS.len()];
    let _ = app.update(Message::EditorTitleChanged(new_title.to_owned()));
    let _ = app.update(Message::EditorAuthorsChanged(new_authors_str.to_owned()));

    if save {
        let _ = app.update(Message::SaveCitationEditor);
        assert!(!app.is_citation_editor_open());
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
    } else {
        let _ = app.update(Message::CloseCitationEditor);
        assert!(!app.is_citation_editor_open());
    }
}

/// Block kinds whose text supports inline Markdown and that `Turn into` can convert: the only
/// kinds where a leading `/query` may open the slash-command popup.
fn slash_source_kind(kind: BlockType) -> bool {
    matches!(
        kind,
        BlockType::Text
            | BlockType::Heading1
            | BlockType::Heading2
            | BlockType::Heading3
            | BlockType::Heading4
            | BlockType::Heading5
            | BlockType::Heading6
            | BlockType::BulletItem
            | BlockType::NumberedItem
            | BlockType::Quote
            | BlockType::CalloutNote
            | BlockType::CalloutTip
            | BlockType::CalloutImportant
            | BlockType::CalloutWarning
            | BlockType::CalloutCaution
            | BlockType::SceneHeading
            | BlockType::Action
            | BlockType::Character
            | BlockType::Parenthetical
            | BlockType::Dialogue
            | BlockType::Transition
            | BlockType::Shot
    )
}

/// Types `/query` at offset 0 of block `block_slot`, then accepts the popup with Enter (the block
/// takes the query's block type and the `/query` text disappears) or dismisses it with Escape
/// (the block keeps its type and the typed text stays).
struct SlashConvertParams {
    block_slot: usize,
    query_idx: usize,
    accept: bool,
}

fn execute_slash_convert(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &std::cell::RefCell<crate::sub_driver::IcedSubscriptionDriver<'_>>,
    params: SlashConvertParams,
) {
    let SlashConvertParams {
        block_slot,
        query_idx,
        accept,
    } = params;
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    let (query, expected, expected_key) = SLASH_QUERIES[query_idx % SLASH_QUERIES.len()];
    let block = &model.active_doc().blocks[b_idx];
    if !app.is_editor_focused()
        || !slash_source_kind(block.kind)
        || block.kind == expected
        || block.text.starts_with('/')
    {
        return;
    }
    let doc_id = model.active_doc_id();
    let uid = block.uid;
    let upper_script = block
        .kind
        .script_kind()
        .is_some_and(folio_core::ScriptElementKind::is_uppercase);
    let before_blocks = model.active_doc().blocks.clone();

    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);
    let sync_per_char = !model.search.pattern.is_empty();
    let mut off = 0;
    for ch in format!("/{query}").chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
        let mut s = [0u8; 4];
        let raw_piece = ch.encode_utf8(&mut s);
        let piece = if upper_script {
            raw_piece.to_uppercase()
        } else {
            raw_piece.to_owned()
        };
        model.active_doc_mut().type_in_block(b_idx, off, &piece);
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, off..off, piece.len());
        off += piece.len();
        if sync_per_char {
            sub_driver.borrow_mut().settle_workers(app);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    }

    let (selected, keys) = app
        .active_autocomplete_snapshot()
        .expect("typing /query at the start of a convertible block must open the popup");
    assert_eq!(selected, 0, "a fresh query selects its top candidate");
    assert_eq!(
        keys.first().map(String::as_str),
        Some(expected_key),
        "/{query} must rank {expected:?} first"
    );

    // Settle background search after typing `/{query}` so both app and model observe the same
    // deterministic intermediate match count before accepting or dismissing the slash popup.
    sub_driver.borrow_mut().settle_workers(app);
    model.sync_search_after_context_change(model.search.focused_idx);

    if accept {
        app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
        assert!(
            app.active_autocomplete_snapshot().is_none(),
            "accepting the slash popup with Enter must close it"
        );
        model
            .active_doc_mut()
            .replace_single_block_range(b_idx, 0..off, "");
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, 0..off, 0);
        model.record_block_type_usage(expected);
        model.active_doc_mut().convert_block(b_idx, expected);
        sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    } else {
        app.dispatch_editor_key_stroke(KeyStroke::new(Key::Escape, Modifiers::NONE));
        assert!(
            app.active_autocomplete_snapshot().is_none(),
            "dismissing the slash popup with Escape must close it"
        );
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

/// Opens the non-fullscreen `Ctrl+/` Turn-into picker on `block_slot`, filters by `SLASH_QUERIES`,
/// and either submits (converting the block while preserving `BlockId`) or dismisses with Escape.
fn execute_ctrl_slash_convert(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    query_idx: usize,
    accept: bool,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 || !app.is_editor_focused() {
        return;
    }
    let b_idx = block_slot % user_len;
    let (query, expected, _) = SLASH_QUERIES[query_idx % SLASH_QUERIES.len()];
    let block = &model.active_doc().blocks[b_idx];
    if !slash_source_kind(block.kind) {
        return;
    }
    let doc_id = model.active_doc_id();
    let before_blocks = model.active_doc().blocks.clone();
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);

    let _ = app.update(Message::OpenConvertPickerFocused);
    assert!(
        !app.is_editor_focused(),
        "OpenConvertPickerFocused must open the convert block picker and move focus to its search box"
    );
    let _ = app.update(Message::BlockPickerQueryChanged(query.to_owned()));
    if accept {
        let _ = app.update(Message::BlockPickerSubmit);
        assert!(
            app.is_editor_focused(),
            "submitting the Ctrl+/ convert picker must close it and refocus the editor"
        );
        model.record_block_type_usage(expected);
        model.active_doc_mut().convert_block(b_idx, expected);
        sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    } else {
        let _ = app.update(Message::DismissOverlay);
        assert!(
            app.is_editor_focused(),
            "dismissing the Ctrl+/ convert picker must refocus the editor"
        );
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

/// Opens the WordStar `Ctrl+N` Insert-below picker on `block_slot`, filters by `SLASH_QUERIES`,
/// and either submits (inserting and focusing the new block right below `block_slot` while
/// preserving every existing block's `BlockId`) or dismisses with Escape.
fn execute_ctrl_n_insert_below(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    query_idx: usize,
    accept: bool,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 || !app.is_editor_focused() {
        return;
    }
    let b_idx = block_slot % user_len;
    let block = &model.active_doc().blocks[b_idx];
    if block.kind == BlockType::Transclusion {
        return;
    }
    let (query, expected, _) = SLASH_QUERIES[query_idx % SLASH_QUERIES.len()];
    let doc_id = model.active_doc_id();
    let before_blocks = model.active_doc().blocks.clone();
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);

    let _ = app.update(Message::OpenInsertBelowPickerFocused);
    assert!(
        !app.is_editor_focused(),
        "OpenInsertBelowPickerFocused must open the insert block picker and move focus to its search box"
    );
    let _ = app.update(Message::BlockPickerQueryChanged(query.to_owned()));
    if accept {
        let _ = app.update(Message::BlockPickerSubmit);
        assert!(
            app.is_editor_focused(),
            "submitting the Ctrl+N insert-below picker must close it and refocus the editor"
        );
        let expected_cursor_block = tree_idx + 1;
        assert_eq!(
            app.active_tab_cursor_and_mark().map(|(c, _)| c),
            Some(DocPos::new(expected_cursor_block, 0)),
            "submitting Ctrl+N must place the cursor inside the newly inserted block right below block {tree_idx}"
        );
        model.record_block_type_usage(expected);
        model
            .active_doc_mut()
            .insert_block_at(b_idx + 1, expected, "");
        sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    } else {
        let _ = app.update(Message::DismissOverlay);
        assert!(
            app.is_editor_focused(),
            "dismissing the Ctrl+N insert-below picker must refocus the editor"
        );
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}
