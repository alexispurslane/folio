use folio_core::{BlockHeightTree, DocumentBuffer, HeightState};
use std::time::Instant;

#[test]
fn height_tree_computes_exact_prefix_sums_and_handles_point_updates() {
    let mut tree = BlockHeightTree::from_heights(vec![20.0, 35.5, 14.5, 50.0, 10.0]);
    tree.check_invariants();

    assert!((tree.total_height() - 130.0).abs() < 1e-6);
    assert!((tree.y_offset_of(0) - 0.0).abs() < 1e-6);
    assert!((tree.y_offset_of(1) - 20.0).abs() < 1e-6);
    assert!((tree.y_offset_of(3) - 70.0).abs() < 1e-6);
    assert!((tree.y_offset_of(5) - 130.0).abs() < 1e-6);

    tree.set_height(1, 100.0);
    tree.check_invariants();

    assert!((tree.height_of(1) - 100.0).abs() < 1e-6);
    assert!((tree.y_offset_of(2) - 120.0).abs() < 1e-6);
    assert!((tree.total_height() - 194.5).abs() < 1e-6);
}

#[test]
fn height_tree_finds_blocks_and_visible_ranges_at_arbitrary_scroll_offsets() {
    // Blocks at y: [0..20), [20..50), [50..60), [60..160), [160..200)
    let tree = BlockHeightTree::from_heights(vec![20.0, 30.0, 10.0, 100.0, 40.0]);

    assert_eq!(tree.block_at_y(-5.0), 0);
    assert_eq!(tree.block_at_y(0.0), 0);
    assert_eq!(tree.block_at_y(19.9), 0);
    assert_eq!(tree.block_at_y(20.0), 1);
    assert_eq!(tree.block_at_y(50.0), 2);
    assert_eq!(tree.block_at_y(59.9), 2);
    assert_eq!(tree.block_at_y(60.0), 3);
    assert_eq!(tree.block_at_y(199.0), 4);
    assert_eq!(tree.block_at_y(999.0), 4);

    assert_eq!(tree.visible_block_range(0.0, 25.0), 0..2);
    assert_eq!(tree.visible_block_range(25.0, 30.0), 1..3);
    assert_eq!(tree.visible_block_range(70.0, 50.0), 3..4);
    assert_eq!(tree.visible_block_range(150.0, 80.0), 3..5);
}

#[test]
fn empty_document_has_one_empty_block_and_satisfies_invariants() {
    let doc = DocumentBuffer::from_markdown("");
    doc.check_invariants();

    assert_eq!(doc.len_bytes(), 0);
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.total_words(), 0);
    assert_eq!(doc.slice_block(0), "");
    assert_eq!(doc.block_at_byte(0), 0);
}

#[test]
fn splits_paragraphs_at_blank_lines_while_keeping_fenced_code_and_display_math_intact() {
    let md = "\
---
title: Essay
---

First paragraph with two lines
that belong together.

```rust
fn a() {}

fn b() {}
```

$$
a + b

= c
$$

Closing paragraph.";

    let doc = DocumentBuffer::from_markdown(md);
    doc.check_invariants();

    // Expected 5 blocks: frontmatter, first paragraph, fenced code block (contains blank line),
    // display math block (contains blank line), closing paragraph.
    assert_eq!(doc.block_count(), 5);
    assert!(doc.slice_block(0).starts_with("---\ntitle: Essay"));
    assert!(doc.slice_block(1).starts_with("First paragraph"));
    assert!(doc.slice_block(2).contains("fn a()") && doc.slice_block(2).contains("fn b()"));
    assert!(doc.slice_block(3).starts_with("$$") && doc.slice_block(3).contains("= c"));
    assert!(doc.slice_block(4).starts_with("Closing paragraph."));
}

#[test]
fn editing_inside_one_paragraph_marks_only_that_block_dirty_and_preserves_other_generations() {
    let md = "Alpha one.\n\nBeta two.\n\nGamma three.";
    let mut doc = DocumentBuffer::from_markdown(md);
    doc.check_invariants();

    let gen0_before = doc.blocks()[0].generation;
    let gen1_before = doc.blocks()[1].generation;
    let gen2_before = doc.blocks()[2].generation;

    // Measure block 0 and block 2 so we verify they stay Measured after editing block 1.
    assert!(doc.apply_measured_height(0, gen0_before, 42.0));
    assert!(doc.apply_measured_height(2, gen2_before, 64.0));

    let beta_offset = md.find("two").unwrap();
    let outcome = doc.insert(beta_offset, "very ");
    doc.check_invariants();

    assert_eq!(outcome.dirty_blocks, 1..2);
    assert_eq!(outcome.new_cursor, beta_offset + "very ".len());
    assert_eq!(doc.text(), "Alpha one.\n\nBeta very two.\n\nGamma three.");
    assert_eq!(doc.total_words(), 7);

    // Block 0 and block 2 were untouched: same generation and still Measured.
    assert_eq!(doc.blocks()[0].generation, gen0_before);
    assert_eq!(doc.blocks()[2].generation, gen2_before);
    assert_eq!(doc.blocks()[0].height_state, HeightState::Measured(42.0));
    assert_eq!(doc.blocks()[2].height_state, HeightState::Measured(64.0));

    // Block 1 bumped its generation and invalidated its measured height.
    assert!(doc.blocks()[1].generation > gen1_before);
    assert!(!doc.blocks()[1].height_state.is_measured());

    // A stale background measurement for block 1's old generation is rejected cleanly.
    assert!(!doc.apply_measured_height(1, gen1_before, 99.0));
    // A measurement matching the new generation succeeds.
    let gen1_after = doc.blocks()[1].generation;
    assert!(doc.apply_measured_height(1, gen1_after, 55.0));
    assert_eq!(doc.blocks()[1].height_state, HeightState::Measured(55.0));
}

#[test]
fn inserting_blank_line_splits_paragraph_and_deleting_it_merges_paragraphs() {
    let mut doc = DocumentBuffer::from_markdown("Hello world");
    assert_eq!(doc.block_count(), 1);

    let split_at = "Hello".len();
    doc.replace_range(split_at..split_at + 1, "\n\n", split_at);
    doc.check_invariants();

    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.slice_block(0).trim(), "Hello");
    assert_eq!(doc.slice_block(1).trim(), "world");

    // Delete the blank line to merge back into one block.
    doc.replace_range(split_at..split_at + 2, " ", split_at + 2);
    doc.check_invariants();

    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.text(), "Hello world");
}

#[test]
fn undo_and_redo_restore_exact_text_cursor_and_invariants_including_utf8_characters() {
    let mut doc = DocumentBuffer::from_markdown("Café ");
    let end = doc.len_bytes();

    doc.insert(end, "naïve — fi");
    assert_eq!(doc.text(), "Café naïve — fi");
    doc.check_invariants();

    let after_first = doc.len_bytes();
    doc.insert(after_first, "\n\nSecond paragraph.");
    assert_eq!(doc.block_count(), 2);
    doc.check_invariants();

    let u1 = doc.undo().expect("first undo");
    assert_eq!(doc.text(), "Café naïve — fi");
    assert_eq!(doc.block_count(), 1);
    assert_eq!(u1.new_cursor, after_first);
    doc.check_invariants();

    let u2 = doc.undo().expect("second undo");
    assert_eq!(doc.text(), "Café ");
    assert_eq!(u2.new_cursor, end);
    doc.check_invariants();

    assert!(doc.undo().is_none());

    let r1 = doc.redo().expect("first redo");
    assert_eq!(doc.text(), "Café naïve — fi");
    assert_eq!(r1.new_cursor, after_first);
    doc.check_invariants();

    // Emacs lossless undo model: a new edit after undo never destroys earlier states.
    // Continuing to undo past the new branch walks back through the inverse edits to recover them.
    doc.insert(doc.len_bytes(), "!");
    assert_eq!(doc.text(), "Café naïve — fi!");
    doc.check_invariants();

    // Undo "!" -> back to "Café naïve — fi".
    doc.undo().expect("undo '!'");
    assert_eq!(doc.text(), "Café naïve — fi");
    // Next undo undoes the prior undo of "naïve — fi", walking back cleanly without data loss.
    doc.undo().expect("undo prior undo step 1");
    assert_eq!(doc.text(), "Café ");
    // Next undo recovers the "Second paragraph." branch that would have been lost in linear redo!
    // (Trace: log has [+naïve, +Second, -Second, -naïve, +naïve_redo, +!]; walking backward from +!
    // undoes +!, then undoes +naïve_redo -> "Café ", then undoes -naïve -> "Café naïve — fi",
    // then undoes -Second -> "Café naïve — fi\n\nSecond paragraph."!)
    doc.undo().expect("recover 'Café naïve — fi' from lossless log");
    assert_eq!(doc.text(), "Café naïve — fi");
    doc.undo().expect("recover 'Second paragraph.' branch from lossless log");
    assert_eq!(doc.text(), "Café naïve — fi\n\nSecond paragraph.");
    doc.check_invariants();
}

#[test]
fn breaking_undo_chain_reverses_undo_direction_like_emacs_ctrl_g() {
    let mut doc = DocumentBuffer::from_markdown("start");
    doc.insert(5, " middle");
    doc.insert(12, " end");
    assert_eq!(doc.text(), "start middle end");

    doc.undo().expect("undo end");
    assert_eq!(doc.text(), "start middle");

    // Breaking the undo chain (Emacs C-g / cursor move) makes the next undo reverse direction.
    doc.break_undo_chain();
    doc.undo().expect("reverse undo restores end");
    assert_eq!(doc.text(), "start middle end");
    doc.check_invariants();
}

#[test]
fn snapshot_is_isolated_from_later_edits() {
    let mut doc = DocumentBuffer::from_markdown("Original text.\n\nSecond block.");
    let snap = doc.snapshot();
    let v0 = snap.version;

    doc.insert(0, "Edited ");
    assert!(doc.version() > v0);
    assert_eq!(snap.version, v0);
    assert_eq!(snap.rope.to_string(), "Original text.\n\nSecond block.");
    assert_eq!(snap.blocks.len(), 2);
}

#[test]
fn handles_200000_word_document_open_edit_and_viewport_query_within_latency_budgets() {
    // 2,500 paragraphs x 80 words = 200,000 words (~1.3 MB of UTF-8 prose).
    let sentence = "Typography shapes how a reader moves through a long essay without noticing the craft behind the page. ";
    let mut para = String::with_capacity(600);
    for _ in 0..5 {
        para.push_str(sentence);
    }
    para.push_str("\n\n");

    let mut huge = String::with_capacity(para.len() * 2500);
    for _ in 0..2500 {
        huge.push_str(&para);
    }

    let t_open = Instant::now();
    let mut doc = DocumentBuffer::from_markdown(&huge);
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    assert!(doc.total_words() >= 200_000, "words = {}", doc.total_words());
    assert_eq!(doc.block_count(), 2501); // 2500 paragraphs + trailing empty after final \n\n
    let open_budget_ms = if cfg!(debug_assertions) { 120.0 } else { 16.0 };
    assert!(
        open_ms < open_budget_ms,
        "opening 200,000 words took {open_ms:.2} ms (budget < {open_budget_ms:.1} ms)"
    );

    // Edit in the middle of paragraph 1250 (around word 100,000).
    let mid_byte = doc.blocks()[1250].byte_range.start + 20;
    let t_edit = Instant::now();
    let outcome = doc.insert(mid_byte, "X");
    let edit_ms = t_edit.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(outcome.dirty_blocks, 1250..1251);
    assert!(
        edit_ms < 2.0,
        "keystroke edit in 200,000-word buffer took {edit_ms:.3} ms (budget < 2.0 ms)"
    );

    // O(1) snapshot clone for background worker.
    let t_snap = Instant::now();
    let _snap = doc.snapshot();
    let snap_us = t_snap.elapsed().as_secs_f64() * 1_000_000.0;
    assert!(snap_us < 1000.0, "snapshot took {snap_us:.1} us");

    // Viewport query in the middle of the 200,000-word document.
    let mid_y = doc.total_height() * 0.5;
    let t_vis = Instant::now();
    let vis = doc.visible_blocks(mid_y, 900.0);
    let vis_us = t_vis.elapsed().as_secs_f64() * 1_000_000.0;

    assert!(!vis.is_empty());
    assert!(vis.len() < 40, "visible range too wide: {vis:?}");
    assert!(vis_us < 200.0, "visible_blocks took {vis_us:.1} us");

    doc.check_invariants();
}
