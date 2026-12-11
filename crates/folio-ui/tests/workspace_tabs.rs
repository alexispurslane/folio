use folio_ui::{DocId, DropZone, PaneEdgeSeams, SplitAxis, WorkspaceLayout};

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

#[test]
fn tonal_focus_recessed_seams_appear_only_between_adjacent_recessed_surfaces() {
    assert_eq!(
        PaneEdgeSeams::LEFT.with(PaneEdgeSeams::LEFT),
        PaneEdgeSeams::LEFT,
        "enabling an edge flag twice must remain idempotent"
    );
    let mut ws = WorkspaceLayout::new_with_tab(DocId(1), "a.md");
    let p0 = ws.focused_pane;

    // 1. Single pane is always active (`paper`), so no seam appears even with both sidebars open.
    let single = ws.leaf_recessed_seams(true, true);
    assert_eq!(single.get(&p0), Some(&PaneEdgeSeams::NONE));

    // 2. Two-pane vertical split: p0 (left) | p1 (right).
    let (p1, _) = ws
        .split_pane(p0, SplitAxis::Vertical, DocId(2), "b.md")
        .unwrap();
    ws.focused_pane = p0;
    let both_open = ws.leaf_recessed_seams(true, true);
    assert_eq!(both_open[&p0], PaneEdgeSeams::NONE);
    assert_eq!(both_open[&p1], PaneEdgeSeams::RIGHT);

    // Swap focus to p1 -> seam moves exclusively to p0's left edge against the left sidebar.
    ws.focused_pane = p1;
    let swapped = ws.leaf_recessed_seams(true, true);
    assert_eq!(swapped[&p0], PaneEdgeSeams::LEFT);
    assert_eq!(swapped[&p1], PaneEdgeSeams::NONE);

    // Sidebars closed -> zero seams in a 2-pane split (only paper meets paper_recessed).
    assert_eq!(ws.leaf_recessed_seams(false, false)[&p0], PaneEdgeSeams::NONE);
    assert_eq!(ws.leaf_recessed_seams(false, false)[&p1], PaneEdgeSeams::NONE);

    // 3. Mixed nested split: Vertical(Horizontal(p0 focused, p2 unfocused), p1 unfocused).
    // p2 touches BOTH the left sidebar and unfocused sibling p1; p0 touches neither as recessed;
    // p1 touches the right sidebar (and must not duplicate the p2|p1 seam on p1's left).
    let (p2, _) = ws
        .split_pane(p0, SplitAxis::Horizontal, DocId(3), "c.md")
        .unwrap();
    ws.focused_pane = p0;
    let nested_left_focus = ws.leaf_recessed_seams(true, true);
    assert_eq!(nested_left_focus[&p0], PaneEdgeSeams::NONE);
    assert_eq!(
        nested_left_focus[&p2],
        PaneEdgeSeams::LEFT.with(PaneEdgeSeams::RIGHT)
    );
    assert_eq!(nested_left_focus[&p1], PaneEdgeSeams::RIGHT);

    // 4. Focus p1 on the right -> left subtree Horizontal(p0, p2) is 100% recessed!
    // p0 and p2 meet horizontally so exactly one horizontal seam appears between them,
    // both touch the left sidebar, and neither draws a right seam against focused p1.
    ws.focused_pane = p1;
    let nested_right_focus = ws.leaf_recessed_seams(true, true);
    assert_eq!(nested_right_focus[&p1], PaneEdgeSeams::NONE);
    assert_eq!(nested_right_focus[&p0], PaneEdgeSeams::LEFT);
    assert_eq!(
        nested_right_focus[&p2],
        PaneEdgeSeams::LEFT.with(PaneEdgeSeams::TOP)
    );
}
