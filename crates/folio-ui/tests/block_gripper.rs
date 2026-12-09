use folio_core::BlockType;
use folio_ui::{VisibleBlockRect, resolve_gripper_target};
use std::collections::BTreeSet;

fn rect(block_idx: usize, block_type: BlockType, y: f32) -> VisibleBlockRect {
    VisibleBlockRect {
        block_idx,
        block_type,
        x: 120.0,
        y,
        width: 680.0,
        height: 44.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: y + 2.0,
    }
}

#[test]
fn shows_gripper_at_top_selected_block_when_hovering_any_block_in_multi_selection() {
    let visible = vec![
        rect(0, BlockType::Heading1, 48.0),
        rect(1, BlockType::Text, 100.0),
        rect(2, BlockType::Text, 152.0),
        rect(3, BlockType::Text, 204.0),
        rect(4, BlockType::Text, 256.0),
    ];
    let selected = BTreeSet::from([1, 2, 3]);

    // Hovering the bottom or middle selected block anchors the gripper on the top selected block (1).
    let (target_from_bottom, sel_b) =
        resolve_gripper_target(visible[3], &visible, &selected, false).expect("gripper visible");
    assert_eq!(target_from_bottom.block_idx, 1);
    assert!(sel_b);

    let (target_from_mid, sel_m) =
        resolve_gripper_target(visible[2], &visible, &selected, false).expect("gripper visible");
    assert_eq!(target_from_mid.block_idx, 1);
    assert!(sel_m);

    // Hovering an unselected block outside the multi-selection shows that block's own gripper.
    let (target_outside, sel_o) =
        resolve_gripper_target(visible[4], &visible, &selected, false).expect("gripper visible");
    assert_eq!(target_outside.block_idx, 4);
    assert!(!sel_o);
}

#[test]
fn shows_gripper_at_top_visible_selected_block_when_first_selected_scrolled_above_viewport() {
    let mut offscreen_top = rect(1, BlockType::Text, -60.0);
    offscreen_top.grip_y = -58.0;
    let visible = vec![
        offscreen_top,
        rect(2, BlockType::Text, 24.0),
        rect(3, BlockType::Text, 76.0),
    ];
    let selected = BTreeSet::from([1, 2, 3]);

    let (target, is_sel) =
        resolve_gripper_target(visible[2], &visible, &selected, false).expect("gripper visible");
    assert_eq!(
        target.block_idx, 2,
        "must anchor on top-most reachable visible selected block when block 1 is scrolled off-screen"
    );
    assert!(is_sel);
}

#[test]
fn pins_gripper_on_top_selected_block_across_non_contiguous_selection_unless_shift_held() {
    let visible = vec![
        rect(1, BlockType::Text, 100.0),
        rect(2, BlockType::Text, 152.0),
        rect(3, BlockType::Text, 204.0),
    ];
    let selected = BTreeSet::from([1, 3]);

    // Without Shift, hovering block 2 while moving up from 3 toward 1 keeps gripper anchored on 1.
    let (target, is_sel) =
        resolve_gripper_target(visible[1], &visible, &selected, false).expect("gripper visible");
    assert_eq!(target.block_idx, 1);
    assert!(is_sel);

    // With Shift held, hovering block 2 targets block 2 itself so Shift-click can toggle it in.
    let (shift_target, shift_sel) =
        resolve_gripper_target(visible[1], &visible, &selected, true).expect("gripper visible");
    assert_eq!(shift_target.block_idx, 2);
    assert!(!shift_sel);

    // With Shift held on selected block 3, gripper targets block 3 so Shift-click can deselect it.
    let (shift_sel_target, shift_is_sel) =
        resolve_gripper_target(visible[2], &visible, &selected, true).expect("gripper visible");
    assert_eq!(shift_sel_target.block_idx, 3);
    assert!(shift_is_sel);
}

#[test]
fn hides_gripper_for_bibliography_entries_and_supports_single_selection_normally() {
    let visible = vec![
        rect(0, BlockType::Text, 48.0),
        rect(1, BlockType::BibliographyEntry, 100.0),
    ];
    let single_sel = BTreeSet::from([0]);

    let (t0, sel0) =
        resolve_gripper_target(visible[0], &visible, &single_sel, false).expect("gripper visible");
    assert_eq!(t0.block_idx, 0);
    assert!(sel0);

    assert!(resolve_gripper_target(visible[1], &visible, &BTreeSet::new(), false).is_none());
}
