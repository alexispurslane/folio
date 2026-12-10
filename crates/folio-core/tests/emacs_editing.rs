use folio_core::{
    CommandEffect, DocPos, DocumentBuffer, EditorSession, Key, KeyOutcome, KeyStroke,
    KeymapDispatcher, KeymapMode, Modifiers, word_range_at,
};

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

#[test]
fn cua_mode_supports_emacs_basic_line_motion_and_killing() {
    let mut doc = DocumentBuffer::from_markdown("Alpha beta\n\nGamma delta");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);

    // Ctrl+E jumps to end of block; Ctrl+A returns to start of block (not Select All).
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('e'));
    assert_eq!(session.cursor, DocPos::new(0, 10));
    assert!(session.selection().is_none());

    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('a'));
    assert_eq!(session.cursor, DocPos::new(0, 0));
    assert!(session.selection().is_none());

    // Ctrl+F / Ctrl+B move forward and backward by one character.
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('f'));
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('f'));
    assert_eq!(session.cursor, DocPos::new(0, 2));
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('b'));
    assert_eq!(session.cursor, DocPos::new(0, 1));

    // Ctrl+N / Ctrl+P move between lines/blocks.
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('n'));
    assert_eq!(session.cursor.block, 1);
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('p'));
    assert_eq!(session.cursor.block, 0);

    // Ctrl+D deletes forward character; Ctrl+K kills to end of line.
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('a'));
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('d'));
    assert_eq!(doc.block_text(0), "lpha beta");

    run_key(&mut km, &mut session, &mut doc, KeyStroke::alt('f'));
    let eff = run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('k'));
    assert_eq!(eff, Some(CommandEffect::CopiedToClipboard(" beta".into())));
    assert_eq!(doc.block_text(0), "lpha");

    // Ctrl+Z still undoes and Ctrl+V still pastes.
    run_key(&mut km, &mut session, &mut doc, KeyStroke::ctrl('z'));
    assert_eq!(doc.block_text(0), "lpha beta");
    session.check_invariants(&doc);
}

#[test]
fn cua_mode_binds_ctrl_shift_a_to_select_all_and_ctrl_shift_f_to_find() {
    let mut doc = DocumentBuffer::from_markdown("First alpha\n\nSecond beta");
    let mut session = EditorSession::new();
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);

    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    run_key(
        &mut km,
        &mut session,
        &mut doc,
        KeyStroke::new(Key::Char('a'), ctrl_shift),
    );
    let sel = session
        .selection()
        .expect("Ctrl+Shift+A selects entire buffer");
    assert_eq!(doc.extract_range_text(sel), "First alpha\n\nSecond beta");

    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Char('f'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::OpenFindPanel),
        "Ctrl+Shift+F opens the Find panel in Hybrid CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('f')),
        KeyOutcome::Command(folio_core::EditorCommand::ForwardChar),
        "Ctrl+F stays Emacs forward-char in Hybrid CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::ctrl('h')),
        KeyOutcome::Command(folio_core::EditorCommand::OpenReplacePanel),
        "Ctrl+H opens Find & Replace in Hybrid CUA"
    );
    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Char('h'), ctrl_shift)),
        KeyOutcome::Command(folio_core::EditorCommand::OpenReplacePanel),
        "Ctrl+Shift+H opens Find & Replace in Hybrid CUA"
    );

    // Emacs mode keeps C-s/C-r inline I-search and binds Alt+% to Find & Replace.
    let mut em = KeymapDispatcher::new(KeymapMode::Emacs);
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
        KeyOutcome::Command(folio_core::EditorCommand::KillLine),
        "Ctrl+K must stay KillLine in CUA mode"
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
        KeyOutcome::Command(folio_core::EditorCommand::PreviousLine),
        "Ctrl+Shift+P must stay PreviousLine in Emacs mode"
    );
}
