use folio_core::{
    CommandEffect, DocPos, DocumentBuffer, EditorSession, Key, KeyOutcome, KeyStroke,
    KeymapDispatcher, KeymapMode, Modifiers, word_range_at,
};
use proptest::prelude::*;

fn run_key(
    keymap: &mut KeymapDispatcher,
    session: &mut EditorSession,
    doc: &mut DocumentBuffer,
    stroke: KeyStroke,
) -> Option<CommandEffect> {
    match keymap.dispatch(stroke) {
        KeyOutcome::Command(cmd) => Some(session.execute(doc, cmd)),
        KeyOutcome::InsertText(s) => {
            session.insert_text(doc, &s);
            None
        }
        KeyOutcome::PendingPrefix(_) | KeyOutcome::Unhandled => None,
    }
}

#[test]
fn emacs_motion_and_shift_selection_flow_across_spaces_and_blocks() {
    let mut doc = DocumentBuffer::from_markdown("Alpha beta\n\nGamma delta");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);

    // Shift+Right selects across letters AND through the space into "beta".
    for _ in 0..7 {
        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowRight, Modifiers::SHIFT),
        );
    }
    let sel = session.selection().expect("active shift selection");
    assert_eq!(doc.extract_range_text(sel), "Alpha b");

    // Unshifted ArrowRight collapses transient shift selection to its end.
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowRight, Modifiers::NONE),
    );
    assert!(session.selection().is_none());
    assert_eq!(session.cursor, DocPos::new(0, 7));

    // Emacs `C-Space` sets persistent mark that extends across blocks with `C-n` / `C-e`.
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::Space, Modifiers::CTRL),
    );
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('n'));
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('e'));
    let cross_sel = session.selection().expect("cross-block selection");
    assert_eq!(cross_sel.start.block, 0);
    assert_eq!(cross_sel.end.block, 1);
    assert_eq!(doc.extract_range_text(cross_sel), "eta\n\nGamma delta");
    session.check_invariants(&doc);
}

#[test]
fn emacs_kill_ring_push_pop_rotate_yank_pop_and_fuzzy_search_work_across_blocks() {
    let mut doc = DocumentBuffer::from_markdown("One\n\nTwo\n\nThree");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);

    // Kill "One", move past empty block, kill "Two".
    let eff = run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('k'));
    assert_eq!(eff, Some(CommandEffect::CopiedToClipboard("One".into())));

    // Break consecutive kill with a motion.
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('n'));
    let eff2 = run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('k'));
    assert_eq!(eff2, Some(CommandEffect::CopiedToClipboard("Two".into())));

    assert_eq!(session.kill_ring.len(), 2);
    assert_eq!(session.kill_ring.current(), Some("Two"));

    // Yank inserts "Two", then M-y rotates in place to "One".
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('y'));
    assert_eq!(doc.block_text(1), "Two");
    run_key(&mut km, &mut session, &mut doc, KeyStroke::alt('y'));
    assert_eq!(doc.block_text(1), "One");

    // Fuzzy search finds "Two" cleanly.
    let hits = session.kill_ring.fuzzy_search("tw");
    assert_eq!(hits.first().map(|h| h.text.as_str()), Some("Two"));
    session.check_invariants(&doc);
}

#[test]
fn emacs_lossless_undo_never_destroys_branching_history() {
    let mut doc = DocumentBuffer::from_markdown("Base");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);

    session.cursor = DocPos::new(0, 4);
    session.insert_text(&mut doc, " A");
    session.insert_text(&mut doc, " B");
    assert_eq!(doc.block_text(0), "Base A B");

    // Undo twice -> "Base".
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('/'));
    assert_eq!(doc.block_text(0), "Base A");
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('/'));
    assert_eq!(doc.block_text(0), "Base");

    // Branch with new edit " C" instead of discarding "A B".
    session.insert_text(&mut doc, " C");
    assert_eq!(doc.block_text(0), "Base C");

    // Continuous undo walks back through "Base", then through the inverted "A B" history!
    let mut saw_a_b = false;
    for _ in 0..8 {
        run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('/'));
        if doc.block_text(0) == "Base A B" {
            saw_a_b = true;
            break;
        }
    }
    assert!(
        saw_a_b,
        "lossless Emacs undo must reach prior branch 'Base A B'"
    );
    session.check_invariants(&doc);
}

#[test]
fn emacs_isearch_and_word_range_at_work_across_blocks() {
    let mut doc = DocumentBuffer::from_markdown("First alpha\n\nSecond beta alpha");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);

    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('s'));
    for ch in "beta".chars() {
        session.isearch_push_char(&doc, ch);
    }
    assert_eq!(session.cursor.block, 1);
    assert_eq!(
        session
            .isearch
            .as_ref()
            .and_then(|s| s.matched_range.clone()),
        Some(DocPos::new(1, 7)..DocPos::new(1, 11))
    );

    assert_eq!(word_range_at("hello world", 1), 0..5);
    assert_eq!(word_range_at("hello world", 8), 6..11);
}

#[test]
fn cua_mode_supports_copy_paste_undo_redo_and_shift_word_select() {
    let mut doc = DocumentBuffer::from_markdown("Hello brave world");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);

    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowRight, Modifiers::CTRL | Modifiers::SHIFT),
    );
    let sel = session.selection().expect("ctrl+shift+right selects word");
    assert_eq!(doc.extract_range_text(sel), "Hello");

    let eff = run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('x'));
    assert_eq!(eff, Some(CommandEffect::CopiedToClipboard("Hello".into())));
    assert_eq!(doc.block_text(0), " brave world");

    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('z'));
    assert_eq!(doc.block_text(0), "Hello brave world");
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('y'));
    assert_eq!(doc.block_text(0), " brave world");
    session.check_invariants(&doc);
}

fn selected_text(session: &EditorSession, doc: &DocumentBuffer) -> Option<String> {
    session.selection().map(|sel| doc.extract_range_text(sel))
}

#[test]
fn emacs_ctrl_shift_and_meta_shift_motions_extend_a_transient_selection() {
    // Given an Emacs-mode session at the start of a two-block document
    let mut doc = DocumentBuffer::from_markdown("Alpha beta gamma\n\nSecond block");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);
    let cs = |c: char| KeyStroke::new(Key::Char(c), Modifiers::CTRL | Modifiers::SHIFT);
    let ms = |c: char| KeyStroke::new(Key::Char(c), Modifiers::ALT | Modifiers::SHIFT);

    // When C-S-f moves forward three times, Then the moved-over text is selected
    for _ in 0..3 {
        run_key(&mut km, &mut session, &mut doc, cs('f'));
    }
    assert_eq!(selected_text(&session, &doc).as_deref(), Some("Alp"));

    // C-S-b shrinks the same selection from the moving end
    run_key(&mut km, &mut session, &mut doc, cs('b'));
    assert_eq!(selected_text(&session, &doc).as_deref(), Some("Al"));

    // C-S-e extends to the end of the line, C-S-a back to its start (empty selection)
    run_key(&mut km, &mut session, &mut doc, cs('e'));
    assert_eq!(
        selected_text(&session, &doc).as_deref(),
        Some("Alpha beta gamma")
    );
    run_key(&mut km, &mut session, &mut doc, cs('a'));
    assert_eq!(session.cursor, DocPos::new(0, 0));
    assert!(session.selection().is_none());

    // M-S-f extends by words, M-S-b retracts by words
    run_key(&mut km, &mut session, &mut doc, ms('f'));
    run_key(&mut km, &mut session, &mut doc, ms('f'));
    assert_eq!(selected_text(&session, &doc).as_deref(), Some("Alpha beta"));
    run_key(&mut km, &mut session, &mut doc, ms('b'));
    assert_eq!(selected_text(&session, &doc).as_deref(), Some("Alpha "));

    // C-S-n extends the selection into the next block
    run_key(&mut km, &mut session, &mut doc, cs('n'));
    assert_eq!(session.cursor.block, 1);
    assert_eq!(session.mark, Some(DocPos::new(0, 0)));
    // C-S-p brings the moving end back into the first block, keeping the anchor
    run_key(&mut km, &mut session, &mut doc, cs('p'));
    assert_eq!(session.cursor.block, 0);
    assert_eq!(session.mark, Some(DocPos::new(0, 0)));

    // The selection is transient: an unshifted motion collapses it
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('f'));
    assert!(session.selection().is_none());
    session.check_invariants(&doc);
}

#[test]
fn emacs_ctrl_shift_motions_extend_an_explicit_mark_without_dropping_it() {
    // Given an explicit C-SPC mark
    let mut doc = DocumentBuffer::from_markdown("Alpha beta");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);
    session.cursor = DocPos::new(0, 6);
    run_key(&mut km, &mut session, &mut doc, KeyStroke::new(Key::Space, Modifiers::CTRL));
    // When the user extends with C-S-e
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::Char('e'), Modifiers::CTRL | Modifiers::SHIFT),
    );
    // Then the region runs from the explicit mark to the line end
    assert_eq!(selected_text(&session, &doc).as_deref(), Some("beta"));
    session.check_invariants(&doc);
}

#[test]
fn pure_cua_mode_removes_emacs_chords_and_binds_standard_cua_navigation_and_formatting() {
    use folio_core::InlineFormatKind;

    let mut doc = DocumentBuffer::from_markdown("Alpha beta gamma\n\nSecond block");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let cs = |c: char| KeyStroke::new(Key::Char(c), Modifiers::CTRL | Modifiers::SHIFT);

    // Pure CUA formatting shortcuts.
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('b')),
        KeyOutcome::Command(folio_core::EditorCommand::ToggleInlineFormat(
            InlineFormatKind::Bold
        ))
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('i')),
        KeyOutcome::Command(folio_core::EditorCommand::ToggleInlineFormat(
            InlineFormatKind::Italic
        ))
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('u')),
        KeyOutcome::Command(folio_core::EditorCommand::ToggleInlineFormat(
            InlineFormatKind::Underline
        ))
    );
    assert_eq!(
        km.dispatch(cs('x')),
        KeyOutcome::Command(folio_core::EditorCommand::ToggleInlineFormat(
            InlineFormatKind::Strikethrough
        ))
    );

    // Pure CUA Find, Select All, Command Palette, Close Tab, Link.
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('f')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenFindPanel)
    );
    assert_eq!(
        km.dispatch(cs('f')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenFindPanel)
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('a')),
        KeyOutcome::Command(folio_core::EditorCommand::MarkWholeBuffer)
    );
    assert_eq!(
        km.dispatch(cs('p')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenCommandPalette)
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('w')),
        KeyOutcome::Command(folio_core::EditorCommand::CloseTab)
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('k')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor)
    );
    assert_eq!(
        km.dispatch(cs('k')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor)
    );

    // Emacs control and Alt motions are not active in pure CUA mode.
    for stroke in [
        KeyStroke::ctrl('e'),
        cs('e'),
        KeyStroke::ctrl('n'),
        cs('n'),
        KeyStroke::ctrl('p'),
        KeyStroke::ctrl('d'),
        KeyStroke::ctrl('g'),
        KeyStroke::alt('f'),
        KeyStroke::alt('b'),
        KeyStroke::alt('d'),
        KeyStroke::new(Key::Char('f'), Modifiers::ALT | Modifiers::SHIFT),
        KeyStroke::new(Key::Char('b'), Modifiers::ALT | Modifiers::SHIFT),
    ] {
        assert_eq!(
            km.dispatch(stroke),
            KeyOutcome::Unhandled,
            "Emacs chord {stroke:?} must not trigger in pure CUA mode"
        );
    }

    // Standard CUA Ctrl+A selects the whole buffer.
    session.cursor = DocPos::new(0, 6);
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('a'));
    let sel = session.selection().expect("Ctrl+A must select all in CUA");
    assert_eq!(doc.extract_range_text(sel), "Alpha beta gamma\n\nSecond block");
    session.check_invariants(&doc);
}

#[test]
fn emacs_c_c_w_toggles_the_workbench_and_ctrl_shift_a_selects_to_line_start() {
    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('c')),
        KeyOutcome::PendingPrefix(folio_core::KeyPrefix::CtrlC)
    );
    assert_eq!(
        em.dispatch(KeyStroke::plain('w')),
        KeyOutcome::Command(folio_core::EditorCommand::ToggleWorkbench)
    );
    assert_eq!(
        em.dispatch(KeyStroke::new(Key::Char('B'), Modifiers::CTRL | Modifiers::SHIFT)),
        KeyOutcome::Command(folio_core::EditorCommand::SelectBackwardChar)
    );
    assert_eq!(
        em.dispatch(KeyStroke::new(Key::Char('A'), Modifiers::CTRL | Modifiers::SHIFT)),
        KeyOutcome::Command(folio_core::EditorCommand::SelectLineStart)
    );
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('w')),
        KeyOutcome::Command(folio_core::EditorCommand::KillRegion)
    );
    // Emacs mode does not bind Ctrl+I or Ctrl+U to inline formatting.
    assert_eq!(em.dispatch(KeyStroke::ctrl('i')), KeyOutcome::Unhandled);
    assert_eq!(em.dispatch(KeyStroke::ctrl('u')), KeyOutcome::Unhandled);
}

#[test]
fn link_and_kill_line_shortcuts_follow_pure_cua_and_emacs_modes() {
    let mut cua = KeymapDispatcher::new(KeymapMode::Cua);
    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
    let ctrl_shift_k = KeyStroke::new(Key::Char('K'), Modifiers::CTRL | Modifiers::SHIFT);

    assert_eq!(
        cua.dispatch(ctrl_shift_k),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor)
    );
    assert_eq!(
        cua.dispatch(KeyStroke::ctrl('k')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor),
        "Ctrl+K opens link editor in pure CUA mode"
    );
    assert_eq!(
        em.dispatch(ctrl_shift_k),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor)
    );
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('k')),
        KeyOutcome::Command(folio_core::EditorCommand::KillLine),
        "Ctrl+K stays KillLine in pure Emacs mode"
    );
}

#[test]
fn pure_cua_and_emacs_find_replace_and_select_all_bindings_stay_distinct() {
    let mut doc = DocumentBuffer::from_markdown("First alpha\n\nSecond beta");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;

    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('a'));
    let sel = session.selection().expect("Ctrl+A selects entire buffer in CUA");
    assert_eq!(doc.extract_range_text(sel), "First alpha\n\nSecond beta");

    assert_eq!(
        km.dispatch(KeyStroke::ctrl('f')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenFindPanel),
        "Ctrl+F opens the Find panel in CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Char('f'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::OpenFindPanel),
        "Ctrl+Shift+F also opens the Find panel in CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('h')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenReplacePanel),
        "Ctrl+H opens Find & Replace in CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Char('h'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::OpenReplacePanel),
        "Ctrl+Shift+H opens Find & Replace in CUA"
    );

    // Emacs mode keeps C-s/C-r inline I-search, Ctrl+F forward-char, and Alt+% Find & Replace.
    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('f')),
        KeyOutcome::Command(folio_core::EditorCommand::ForwardChar)
    );
    assert_eq!(
        em.dispatch(KeyStroke::alt('%')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenReplacePanel)
    );
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('s')),
        KeyOutcome::Command(folio_core::EditorCommand::ISearchForward)
    );
    session.check_invariants(&doc);
}

#[test]
fn keymap_mode_defaults_to_cua() {
    assert_eq!(KeymapMode::default(), KeymapMode::Cua);
}

#[test]
fn cua_binds_ctrl_shift_s_to_save_as_and_ctrl_t_to_new_tab() {
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Char('s'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::SaveFileAs)
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('t')),
        KeyOutcome::Command(folio_core::EditorCommand::NewTab)
    );
    // Emacs mode keeps Ctrl+X Ctrl+W as SaveFileAs.
    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('x')),
        KeyOutcome::PendingPrefix(folio_core::KeyPrefix::CtrlX)
    );
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('w')),
        KeyOutcome::Command(folio_core::EditorCommand::SaveFileAs)
    );
}

#[test]
fn command_palette_binds_ctrl_shift_p_in_cua_and_alt_x_in_emacs() {
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;

    let mut cua = KeymapDispatcher::new(KeymapMode::Cua);
    assert_eq!(
        cua.dispatch(KeyStroke::new(Key::Char('p'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::OpenCommandPalette),
        "Ctrl+Shift+P must open the Command Palette in CUA mode"
    );
    assert_eq!(
        cua.dispatch(KeyStroke::ctrl('k')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenLinkEditor),
        "Ctrl+K must open the link editor in CUA mode"
    );
    assert_eq!(
        cua.dispatch(KeyStroke::alt('x')),
        KeyOutcome::Unhandled,
        "Alt+X must not trigger Emacs M-x in CUA mode"
    );

    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
    assert_eq!(
        em.dispatch(KeyStroke::alt('x')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenCommandPalette),
        "Alt+X (M-x) must open the Command Palette in Emacs mode"
    );
    assert_eq!(
        em.dispatch(KeyStroke::ctrl('k')),
        KeyOutcome::Command(folio_core::EditorCommand::KillLine),
        "Ctrl+K must stay KillLine in Emacs mode"
    );
    assert_eq!(
        em.dispatch(KeyStroke::new(Key::Char('p'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::SelectPreviousLine),
        "Ctrl+Shift+P must be shift-select previous-line (not the palette) in Emacs mode"
    );
}

#[test]
fn ctrl_shift_down_selects_rest_of_block_then_extends_across_subsequent_blocks() {
    let mut doc = DocumentBuffer::from_markdown(
        "Alpha beta gamma.\n\nSecond paragraph here.\n\nThird block!",
    );
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;

    session.cursor = DocPos::new(0, 6);
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    let sel = session
        .selection()
        .expect("Ctrl+Shift+Down selects rest of current block");
    assert_eq!(sel, DocPos::new(0, 6)..DocPos::new(0, 17));
    assert_eq!(doc.extract_range_text(sel), "beta gamma.");
    assert!(session.mark_from_shift);

    // Repeating Ctrl+Shift+Down from end of block 0 extends through all of block 1.
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    let sel2 = session
        .selection()
        .expect("second Ctrl+Shift+Down extends through next block");
    assert_eq!(sel2, DocPos::new(0, 6)..DocPos::new(1, 22));
    assert_eq!(
        doc.extract_range_text(sel2),
        "beta gamma.\n\nSecond paragraph here."
    );

    // Repeating through the last block stops cleanly at doc.end_pos().
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    assert_eq!(session.cursor, doc.end_pos());
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    assert_eq!(session.cursor, doc.end_pos());

    // Cutting the selection removes it and Ctrl+Z restores everything cleanly.
    let eff = run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('x'));
    assert_eq!(
        eff,
        Some(CommandEffect::CopiedToClipboard(
            "beta gamma.\n\nSecond paragraph here.\n\nThird block!".into()
        ))
    );
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.block_text(0), "Alpha ");

    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('z'));
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block_text(0), "Alpha beta gamma.");
    session.check_invariants(&doc);
}

#[test]
fn ctrl_shift_down_selects_full_multiline_block_and_ctrl_shift_up_selects_to_block_start() {
    let mut doc = DocumentBuffer::from_markdown("```rust\nlet a = 1;\nlet b = 2;\nlet c = 3;\n```");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;

    session.cursor = DocPos::new(0, 4);
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    let sel = session
        .selection()
        .expect("Ctrl+Shift+Down spans newlines to end of block");
    assert_eq!(sel.start, DocPos::new(0, 4));
    assert_eq!(sel.end, DocPos::new(0, doc.block_text_len(0)));

    // Unshifted ArrowLeft collapses shift selection to its start.
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowLeft, Modifiers::NONE),
    );
    assert!(session.selection().is_none());
    assert_eq!(session.cursor, DocPos::new(0, 4));

    // Ctrl+Shift+Up selects back to the beginning of the block.
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowUp, ctrl_shift),
    );
    let up_sel = session
        .selection()
        .expect("Ctrl+Shift+Up selects to start of block");
    assert_eq!(up_sel, DocPos::new(0, 0)..DocPos::new(0, 4));
    assert_eq!(doc.extract_range_text(up_sel), "let ");
    session.check_invariants(&doc);
}

#[test]
fn ctrl_down_and_ctrl_up_navigate_blocks_in_both_cua_and_emacs_modes() {
    let mut doc = DocumentBuffer::from_markdown("One\n\nTwo\n\nThree");
    let mut session = EditorSession::new();

    for mode in [KeymapMode::Cua, KeymapMode::Emacs] {
        let mut km = KeymapDispatcher::new(mode);
        session.cursor = DocPos::new(0, 1);
        session.clear_selection();

        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowDown, Modifiers::CTRL),
        );
        assert_eq!(session.cursor, DocPos::new(0, 3));
        assert!(session.selection().is_none());

        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowDown, Modifiers::CTRL),
        );
        assert_eq!(session.cursor, DocPos::new(1, 3));

        // Shift+Ctrl+Up reverses to start of block 1, then start of block 0.
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowUp, ctrl_shift),
        );
        assert_eq!(session.selection(), Some(DocPos::new(1, 0)..DocPos::new(1, 3)));
        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowUp, ctrl_shift),
        );
        assert_eq!(session.selection(), Some(DocPos::new(0, 0)..DocPos::new(1, 3)));

        // Unshifted Ctrl+Up clears shift selection and stays at DocPos::ZERO.
        run_key(
            &mut km,
            &mut session,
            &mut doc,
            KeyStroke::new(Key::ArrowUp, Modifiers::CTRL),
        );
        assert_eq!(session.cursor, DocPos::ZERO);
        assert!(session.selection().is_none());
        session.check_invariants(&doc);
    }

    // CUA also accepts Meta+Shift+Down for macOS consistency.
    let mut cua = KeymapDispatcher::new(KeymapMode::Cua);
    session.cursor = DocPos::new(0, 1);
    run_key(
        &mut cua,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, Modifiers::META | Modifiers::SHIFT),
    );
    assert_eq!(session.selection(), Some(DocPos::new(0, 1)..DocPos::new(0, 3)));
}

#[test]
fn ctrl_shift_down_advances_cleanly_past_empty_blocks() {
    let mut doc = DocumentBuffer::from_markdown("First");
    let _ = doc.insert_block(
        1,
        folio_core::BlockData::Text {
            text: folio_core::BlockText::from(""),
        },
        DocPos::ZERO,
    );
    let _ = doc.insert_block(
        2,
        folio_core::BlockData::Text {
            text: folio_core::BlockText::from("Last"),
        },
        DocPos::ZERO,
    );
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;

    session.cursor = DocPos::new(1, 0);
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowDown, ctrl_shift),
    );
    assert_eq!(session.cursor, DocPos::new(2, 4));
    assert_eq!(session.selection(), Some(DocPos::new(1, 0)..DocPos::new(2, 4)));

    session.clear_selection();
    session.cursor = DocPos::new(1, 0);
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::ArrowUp, ctrl_shift),
    );
    assert_eq!(session.cursor, DocPos::new(0, 0));
    assert_eq!(session.selection(), Some(DocPos::new(0, 0)..DocPos::new(1, 0)));
    session.check_invariants(&doc);
}

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 64),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]
    #[test]
    fn prop_ctrl_shift_block_motion_preserves_utf8_invariants_and_exact_endpoints(
        blocks in proptest::collection::vec("[a-zA-Z0-9 é—日本語\n]{0,30}", 1..8),
        start_block_raw in 0usize..8,
        start_char_raw in 0usize..40,
        down in any::<bool>(),
    ) {
        let mut doc = DocumentBuffer::from_markdown("");
        for (idx, text) in blocks.iter().enumerate() {
            if idx == 0 {
                let _ = doc.replace_range(DocPos::ZERO..doc.end_pos(), text, DocPos::ZERO);
            } else {
                let _ = doc.insert_block(
                    idx,
                    folio_core::BlockData::Text {
                        text: folio_core::BlockText::from(text.as_str()),
                    },
                    DocPos::ZERO,
                );
            }
        }
        let b = start_block_raw % doc.block_count();
        let txt = doc.block_text(b);
        let char_count = txt.chars().count();
        let char_idx = start_char_raw % (char_count + 1);
        let offset = txt
            .char_indices()
            .nth(char_idx)
            .map_or(txt.len(), |(byte_idx, _)| byte_idx);
        let start = DocPos::new(b, offset);

        let mut session = EditorSession::new();
        session.cursor = start;
        let mut km = KeymapDispatcher::new(KeymapMode::Cua);
        let stroke = KeyStroke::new(
            if down { Key::ArrowDown } else { Key::ArrowUp },
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        run_key(&mut km, &mut session, &mut doc, stroke);
        session.check_invariants(&doc);

        let expected = if down {
            if start.offset < doc.block_text_len(start.block) {
                DocPos::new(start.block, doc.block_text_len(start.block))
            } else if start.block + 1 < doc.block_count() {
                let next = start.block + 1;
                DocPos::new(next, doc.block_text_len(next))
            } else {
                start
            }
        } else if start.offset > 0 {
            DocPos::new(start.block, 0)
        } else if start.block > 0 {
            DocPos::new(start.block - 1, 0)
        } else {
            DocPos::ZERO
        };

        prop_assert_eq!(session.cursor, expected);
        if expected == start {
            prop_assert_eq!(session.selection(), None);
        } else if down {
            prop_assert_eq!(session.selection(), Some(start..expected));
        } else {
            prop_assert_eq!(session.selection(), Some(expected..start));
        }
    }
}
