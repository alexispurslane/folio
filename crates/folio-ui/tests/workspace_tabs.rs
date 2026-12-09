use folio_ui::{DocId, DropZone, SplitAxis, WorkspaceLayout};

#[test]
fn reorders_tabs_inside_a_pane_top_bar_via_tab_slot_drop() {
    let mut ws = WorkspaceLayout::new_with_tab(DocId(1), "a.md");
    let p0 = ws.focused_pane;
    ws.open_tab_in_pane(p0, DocId(2), "b.md");
    ws.open_tab_in_pane(p0, DocId(3), "c.md");
    ws.check_invariants();

    // Drag "c.md" (index 2) to slot 0 inside the same pane top bar.
    assert!(ws.drop_tab(p0, 2, p0, DropZone::TabSlot(0)));
    ws.check_invariants();

    let titles: Vec<&str> = ws
        .tabs_of(p0)
        .unwrap()
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(titles, vec!["c.md", "a.md", "b.md"]);
    assert_eq!(ws.active_tab_of(p0).unwrap().title, "c.md");
}

#[test]
fn drags_tab_onto_pane_edge_zone_to_split_and_moves_tab_across_pane_top_bars() {
    let mut ws = WorkspaceLayout::new_with_tab(DocId(1), "essay.md");
    let p0 = ws.focused_pane;
    ws.open_tab_in_pane(p0, DocId(2), "notes.md");
    ws.check_invariants();

    // Drop "notes.md" onto the Right zone of its own pane -> creates a second pane on the right!
    assert!(ws.drop_tab(p0, 1, p0, DropZone::Right));
    ws.check_invariants();

    let panes = ws.pane_ids();
    assert_eq!(panes.len(), 2);
    let p_right = panes.into_iter().find(|&id| id != p0).unwrap();
    assert_eq!(ws.tabs_of(p0).unwrap().len(), 1);
    assert_eq!(ws.tabs_of(p0).unwrap()[0].title, "essay.md");
    assert_eq!(ws.tabs_of(p_right).unwrap().len(), 1);
    assert_eq!(ws.tabs_of(p_right).unwrap()[0].title, "notes.md");

    // Drag "notes.md" back from p_right's top bar onto p0's top bar -> p_right collapses cleanly!
    assert!(ws.drop_tab(p_right, 0, p0, DropZone::TabSlot(0)));
    ws.check_invariants();

    assert_eq!(ws.pane_ids(), vec![p0]);
    let titles: Vec<&str> = ws
        .tabs_of(p0)
        .unwrap()
        .iter()
        .map(|t| t.title.as_str())
        .collect();
    assert_eq!(titles, vec!["notes.md", "essay.md"]);
}

#[test]
fn emacs_pane_split_focus_and_close_preserve_invariants() {
    let mut ws = WorkspaceLayout::new_with_tab(DocId(1), "draft.md");
    let p0 = ws.focused_pane;

    // C-x 3 (split right), C-x 2 (split below).
    let (p1, _) = ws
        .split_pane(p0, SplitAxis::Vertical, DocId(1), "draft.md")
        .unwrap();
    let (p2, _) = ws
        .split_pane(p1, SplitAxis::Horizontal, DocId(2), "outline.md")
        .unwrap();
    ws.check_invariants();
    assert_eq!(ws.pane_ids().len(), 3);

    // C-x o cycles focus across all panes.
    ws.focused_pane = p0;
    assert_eq!(ws.focus_next_pane(), p1);
    assert_eq!(ws.focus_next_pane(), p2);
    assert_eq!(ws.focus_next_pane(), p0);

    // C-x 0 closes a pane cleanly; C-x 1 keeps only the focused pane.
    assert!(ws.close_pane(p1));
    ws.check_invariants();
    assert_eq!(ws.pane_ids().len(), 2);

    ws.keep_only_pane(p2);
    ws.check_invariants();
    assert_eq!(ws.pane_ids(), vec![p2]);

    // Closing the final tab of the final root pane is refused so the workspace is never empty.
    assert!(ws.close_tab(p2, 0).is_none());
    ws.check_invariants();
}
