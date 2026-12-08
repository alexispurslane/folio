use folio_core::{
    CommandEffect, DocumentBuffer, EditorCommand, EditorSession, Key, KeyOutcome, KeyPrefix,
    KeyStroke, KeymapDispatcher, KeymapMode, Modifiers,
};

#[test]
fn emacs_dispatcher_maps_navigation_kill_ring_and_two_stage_ctrl_x_chords() {
    let mut km = KeymapDispatcher::new(KeymapMode::Emacs);

    assert_eq!(km.dispatch(KeyStroke::ctrl('a')), KeyOutcome::Command(EditorCommand::LineStart));
    assert_eq!(km.dispatch(KeyStroke::ctrl('e')), KeyOutcome::Command(EditorCommand::LineEnd));
    assert_eq!(km.dispatch(KeyStroke::ctrl('f')), KeyOutcome::Command(EditorCommand::ForwardChar));
    assert_eq!(km.dispatch(KeyStroke::ctrl('b')), KeyOutcome::Command(EditorCommand::BackwardChar));
    assert_eq!(km.dispatch(KeyStroke::ctrl('n')), KeyOutcome::Command(EditorCommand::NextLine));
    assert_eq!(km.dispatch(KeyStroke::ctrl('p')), KeyOutcome::Command(EditorCommand::PreviousLine));
    assert_eq!(km.dispatch(KeyStroke::ctrl('k')), KeyOutcome::Command(EditorCommand::KillLine));
    assert_eq!(km.dispatch(KeyStroke::ctrl('y')), KeyOutcome::Command(EditorCommand::Yank));
    assert_eq!(km.dispatch(KeyStroke::alt('y')), KeyOutcome::Command(EditorCommand::YankPop));
    assert_eq!(km.dispatch(KeyStroke::ctrl('w')), KeyOutcome::Command(EditorCommand::KillRegion));
    assert_eq!(km.dispatch(KeyStroke::alt('w')), KeyOutcome::Command(EditorCommand::CopyRegion));
    assert_eq!(km.dispatch(KeyStroke::ctrl('/')), KeyOutcome::Command(EditorCommand::Undo));
    assert_eq!(km.dispatch(KeyStroke::ctrl('s')), KeyOutcome::Command(EditorCommand::ISearchForward));
    assert_eq!(
        km.dispatch(KeyStroke::new(Key::Space, Modifiers::CTRL)),
        KeyOutcome::Command(EditorCommand::SetMark)
    );

    // Two-stage C-x C-s save chord.
    assert_eq!(km.dispatch(KeyStroke::ctrl('x')), KeyOutcome::PendingPrefix(KeyPrefix::CtrlX));
    assert_eq!(km.pending_prefix(), Some(KeyPrefix::CtrlX));
    assert_eq!(km.dispatch(KeyStroke::ctrl('s')), KeyOutcome::Command(EditorCommand::SaveFile));
    assert_eq!(km.pending_prefix(), None);

    // Two-stage C-x 3 split right chord.
    assert_eq!(km.dispatch(KeyStroke::ctrl('x')), KeyOutcome::PendingPrefix(KeyPrefix::CtrlX));
    assert_eq!(km.dispatch(KeyStroke::plain('3')), KeyOutcome::Command(EditorCommand::SplitPaneRight));

    // C-g cancels a pending C-x prefix cleanly.
    assert_eq!(km.dispatch(KeyStroke::ctrl('x')), KeyOutcome::PendingPrefix(KeyPrefix::CtrlX));
    assert_eq!(km.dispatch(KeyStroke::ctrl('g')), KeyOutcome::Command(EditorCommand::KeyboardQuit));
    assert_eq!(km.pending_prefix(), None);
}

#[test]
fn cua_mode_binds_ctrl_s_save_ctrl_z_undo_and_ctrl_c_copy() {
    let mut km = KeymapDispatcher::new(KeymapMode::Cua);

    assert_eq!(km.dispatch(KeyStroke::ctrl('s')), KeyOutcome::Command(EditorCommand::SaveFile));
    assert_eq!(km.dispatch(KeyStroke::ctrl('z')), KeyOutcome::Command(EditorCommand::Undo));
    assert_eq!(km.dispatch(KeyStroke::ctrl('y')), KeyOutcome::Command(EditorCommand::Redo));
    assert_eq!(km.dispatch(KeyStroke::ctrl('c')), KeyOutcome::Command(EditorCommand::CopyRegion));
    assert_eq!(km.dispatch(KeyStroke::ctrl('x')), KeyOutcome::Command(EditorCommand::KillRegion));
    assert_eq!(km.dispatch(KeyStroke::ctrl('v')), KeyOutcome::Command(EditorCommand::Yank));
    assert_eq!(km.dispatch(KeyStroke::ctrl('a')), KeyOutcome::Command(EditorCommand::MarkWholeBuffer));
    assert_eq!(km.dispatch(KeyStroke::ctrl('f')), KeyOutcome::Command(EditorCommand::ISearchForward));
}

#[test]
fn emacs_motion_navigates_utf8_chars_words_lines_and_buffer_bounds() {
    let mut doc = DocumentBuffer::from_markdown("Café world\nsecond line\nthird");
    let mut ed = EditorSession::new();

    // Forward across multibyte 'é'.
    for _ in 0..4 {
        ed.execute(&mut doc, EditorCommand::ForwardChar);
    }
    assert_eq!(&doc.text()[..ed.cursor], "Café");

    // Forward word skips space and lands after "world".
    ed.execute(&mut doc, EditorCommand::ForwardWord);
    assert_eq!(&doc.text()[..ed.cursor], "Café world");

    // NextLine moves to line 2, LineStart moves to "second", LineEnd moves to end of line 2.
    ed.execute(&mut doc, EditorCommand::NextLine);
    ed.execute(&mut doc, EditorCommand::LineStart);
    assert!(doc.text()[ed.cursor..].starts_with("second line"));
    ed.execute(&mut doc, EditorCommand::LineEnd);
    assert!(doc.text()[ed.cursor..].starts_with("\nthird"));

    // BufferEnd and BufferStart.
    ed.execute(&mut doc, EditorCommand::BufferEnd);
    assert_eq!(ed.cursor, doc.len_bytes());
    ed.execute(&mut doc, EditorCommand::BufferStart);
    assert_eq!(ed.cursor, 0);

    ed.check_invariants(&doc);
}

#[test]
fn consecutive_ctrl_k_appends_to_kill_ring_and_yank_pop_cycles_previous_kills() {
    let mut doc = DocumentBuffer::from_markdown("alpha\nbeta\ngamma");
    let mut ed = EditorSession::new();

    // Kill "alpha" then consecutive C-k kills "\n" and appends to the same kill-ring entry.
    ed.execute(&mut doc, EditorCommand::KillLine);
    assert_eq!(doc.text(), "\nbeta\ngamma");
    ed.execute(&mut doc, EditorCommand::KillLine);
    assert_eq!(doc.text(), "beta\ngamma");
    assert_eq!(ed.kill_ring.len(), 1);
    assert_eq!(ed.kill_ring.current(), Some("alpha\n"));

    // Break consecutive kill sequence with ForwardWord, then kill "gamma" after moving.
    ed.execute(&mut doc, EditorCommand::NextLine);
    ed.execute(&mut doc, EditorCommand::LineStart);
    ed.execute(&mut doc, EditorCommand::KillLine);
    assert_eq!(doc.text(), "beta\n");
    assert_eq!(ed.kill_ring.len(), 2);
    assert_eq!(ed.kill_ring.current(), Some("gamma"));

    // Yank inserts "gamma", then M-y (YankPop) replaces "gamma" with "alpha\n".
    ed.execute(&mut doc, EditorCommand::Yank);
    assert_eq!(doc.text(), "beta\ngamma");
    ed.execute(&mut doc, EditorCommand::YankPop);
    assert_eq!(doc.text(), "beta\nalpha\n");

    ed.check_invariants(&doc);
}

#[test]
fn transient_mark_kill_region_copy_region_and_ctrl_g_work_together() {
    let mut doc = DocumentBuffer::from_markdown("hello beautiful world");
    let mut ed = EditorSession::new();

    // Mark "hello " and copy with M-w (does not delete text, deactivates mark).
    ed.execute(&mut doc, EditorCommand::SetMark);
    ed.execute(&mut doc, EditorCommand::ForwardWord);
    ed.execute(&mut doc, EditorCommand::ForwardChar);
    assert_eq!(ed.selection(), Some(0..6));

    let eff = ed.execute(&mut doc, EditorCommand::CopyRegion);
    assert_eq!(eff, CommandEffect::CopiedToClipboard("hello ".to_string()));
    assert_eq!(ed.mark, None);
    assert_eq!(doc.text(), "hello beautiful world");

    // Mark "beautiful " and kill with C-w.
    ed.execute(&mut doc, EditorCommand::SetMark);
    ed.execute(&mut doc, EditorCommand::ForwardWord);
    ed.execute(&mut doc, EditorCommand::ForwardChar);
    ed.execute(&mut doc, EditorCommand::KillRegion);
    assert_eq!(doc.text(), "hello world");

    // C-g clears an active mark.
    ed.execute(&mut doc, EditorCommand::SetMark);
    assert!(ed.mark.is_some());
    ed.execute(&mut doc, EditorCommand::KeyboardQuit);
    assert_eq!(ed.mark, None);

    ed.check_invariants(&doc);
}

#[test]
fn incremental_search_finds_next_match_and_ctrl_g_restores_origin() {
    let mut doc = DocumentBuffer::from_markdown("one two three two four");
    let mut ed = EditorSession::new();
    ed.cursor = 0;

    ed.execute(&mut doc, EditorCommand::ISearchForward);
    ed.isearch_push_char(&doc, 't');
    ed.isearch_push_char(&doc, 'w');
    ed.isearch_push_char(&doc, 'o');
    assert_eq!(ed.isearch.as_ref().unwrap().matched_range, Some(4..7));
    assert_eq!(ed.cursor, 7);

    // Pressing C-s again advances to the second "two".
    ed.execute(&mut doc, EditorCommand::ISearchForward);
    assert_eq!(ed.isearch.as_ref().unwrap().matched_range, Some(14..17));
    assert_eq!(ed.cursor, 17);

    // Pressing C-g cancels incremental search and restores the starting cursor (0).
    ed.execute(&mut doc, EditorCommand::KeyboardQuit);
    assert!(ed.isearch.is_none());
    assert_eq!(ed.cursor, 0);

    ed.check_invariants(&doc);
}

#[test]
fn kill_ring_supports_push_pop_bidirectional_rotate_and_fuzzy_search() {
    let mut doc = DocumentBuffer::from_markdown("alpha\nbeta typography\ngamma citations");
    let mut ed = EditorSession::new();

    // Kill three distinct lines into the ring (breaking consecutive kills between them).
    ed.execute(&mut doc, EditorCommand::KillLine);
    ed.execute(&mut doc, EditorCommand::ForwardChar);
    ed.execute(&mut doc, EditorCommand::KillLine);
    ed.execute(&mut doc, EditorCommand::ForwardChar);
    ed.execute(&mut doc, EditorCommand::KillLine);

    assert_eq!(ed.kill_ring.len(), 3);
    assert_eq!(ed.kill_ring.current(), Some("gamma citations"));

    // Bidirectional rotation: forward (+1) and backward (-1).
    assert_eq!(ed.kill_ring.rotate(1), Some("beta typography"));
    assert_eq!(ed.kill_ring.rotate(1), Some("alpha"));
    assert_eq!(ed.kill_ring.rotate(-1), Some("beta typography"));
    assert_eq!(ed.kill_ring.rotate(-1), Some("gamma citations"));

    // Fuzzy search finds "beta typography" cleanly even with a subsequence query.
    let hits = ed.kill_ring.fuzzy_search("btyp");
    assert!(!hits.is_empty());
    assert_eq!(hits[0].text, "beta typography");

    // Yanking a fuzzy-search pick inserts it and promotes it to the front of the kill ring.
    let pick_idx = hits[0].index;
    ed.yank_from_kill_ring(&mut doc, pick_idx);
    assert!(doc.text().contains("beta typography"));
    assert_eq!(ed.kill_ring.current(), Some("beta typography"));

    // Pop removes the front entry and exposes the next entry.
    assert_eq!(ed.kill_ring.pop().as_deref(), Some("beta typography"));
    assert_eq!(ed.kill_ring.len(), 2);

    // M-y when not immediately after a yank signals BrowseKillRing (consult-yank-pop style).
    ed.execute(&mut doc, EditorCommand::ForwardChar);
    let eff = ed.execute(&mut doc, EditorCommand::YankPop);
    assert_eq!(eff, CommandEffect::AppAction(EditorCommand::BrowseKillRing));

    // C-g breaks the undo chain in DocumentBuffer so C-/ reverses direction like Emacs.
    let mut d2 = DocumentBuffer::from_markdown("first");
    let mut e2 = EditorSession::new();
    e2.cursor = 5;
    e2.insert_text(&mut d2, " second");
    e2.execute(&mut d2, EditorCommand::Undo);
    assert_eq!(d2.text(), "first");
    e2.execute(&mut d2, EditorCommand::KeyboardQuit);
    e2.execute(&mut d2, EditorCommand::Undo);
    assert_eq!(d2.text(), "first second");
}
