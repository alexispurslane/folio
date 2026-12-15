use folio_core::{Block, BlockData, BlockSumTree, BlockType, DocPos, DocumentBuffer, HeightState};
use std::sync::Arc;
use std::time::Instant;

fn make_test_block(id: u64, text: &str, h: f32, measured: bool) -> Arc<Block> {
    let data = BlockData::text(text);
    let word_count = data.count_words();
    Arc::new(Block {
        id,
        data,
        word_count,
        height_state: if measured {
            HeightState::Measured(h)
        } else {
            HeightState::Estimated(h)
        },
        generation: id,
        omitted: false,
        transclusion_id: None,
    })
}

#[test]
fn block_sum_tree_maintains_exact_heights_visible_ranges_and_unmeasured_jumps() {
    let blocks = vec![
        make_test_block(1, "alpha", 30.0, true),
        make_test_block(2, "beta two", 50.0, false),
        make_test_block(3, "", 20.0, true),
        make_test_block(4, "delta four five", 80.0, false),
        make_test_block(5, "epsilon", 40.0, true),
    ];
    let mut tree = BlockSumTree::from_blocks(blocks);
    tree.check_invariants();

    assert!((tree.total_height() - 220.0).abs() < 1e-6);
    assert_eq!(tree.total_words(), 7);
    assert_eq!(tree.non_empty_blocks(), 4);
    assert_eq!(tree.unmeasured_count(), 2);

    assert!((tree.y_offset_of(0) - 0.0).abs() < 1e-6);
    assert!((tree.y_offset_of(2) - 80.0).abs() < 1e-6);
    assert!((tree.y_offset_of(4) - 180.0).abs() < 1e-6);
    assert!((tree.y_offset_of(5) - 220.0).abs() < 1e-6);

    assert_eq!(tree.block_at_y(0.0), 0);
    assert_eq!(tree.block_at_y(29.9), 0);
    assert_eq!(tree.block_at_y(30.0), 1);
    assert_eq!(tree.block_at_y(79.9), 1);
    assert_eq!(tree.block_at_y(80.0), 2);
    assert_eq!(tree.block_at_y(500.0), 4);

    assert_eq!(tree.visible_block_range(0.0, 75.0), 0..2);
    assert_eq!(tree.visible_block_range(35.0, 60.0), 1..3);
    assert_eq!(tree.visible_block_range(90.0, 120.0), 2..5);

    assert_eq!(tree.next_unmeasured_from(0), Some(1));
    assert_eq!(tree.next_unmeasured_from(2), Some(3));
    assert_eq!(tree.next_unmeasured_from(4), None);

    tree.update_at(1, |b| b.height_state = HeightState::Measured(10.0));
    tree.update_at(3, |b| b.height_state = HeightState::Measured(120.0));
    tree.check_invariants();
    assert!((tree.total_height() - 220.0).abs() < 1e-6);
    assert_eq!(tree.unmeasured_count(), 0);
    assert_eq!(tree.next_unmeasured_from(0), None);
}

#[test]
fn block_sum_tree_randomized_structural_stress_preserves_all_invariants() {
    let mut tree = BlockSumTree::from_blocks(
        (1..=120)
            .map(|i| {
                make_test_block(
                    i,
                    &format!("word{i} item"),
                    24.0 + (i % 7) as f32,
                    i % 3 == 0,
                )
            })
            .collect(),
    );
    let mut model: Vec<(u64, f32, bool)> = (1..=120)
        .map(|i| (i, 24.0 + (i % 7) as f32, i % 3 == 0))
        .collect();
    let mut next_id = 121u64;
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next_rand = || -> u64 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 16
    };

    for step in 0..400 {
        let op = next_rand() % 5;
        match op {
            0 => {
                // Insert
                let idx = (next_rand() as usize) % (model.len() + 1);
                let h = 18.0 + (next_rand() % 40) as f32;
                let measured = next_rand() % 2 == 0;
                let id = next_id;
                next_id += 1;
                tree.insert(idx, make_test_block(id, "new block", h, measured));
                model.insert(idx, (id, h, measured));
            }
            1 if model.len() > 4 => {
                // Remove
                let idx = (next_rand() as usize) % model.len();
                tree.remove(idx);
                model.remove(idx);
            }
            2 if model.len() > 2 => {
                // Move
                let from = (next_rand() as usize) % model.len();
                let to = (next_rand() as usize) % model.len();
                tree.move_block(from, to);
                let item = model.remove(from);
                model.insert(to, item);
            }
            3 if !model.is_empty() => {
                // Height measure update
                let idx = (next_rand() as usize) % model.len();
                let new_h = 20.0 + (next_rand() % 60) as f32;
                tree.update_at(idx, |b| b.height_state = HeightState::Measured(new_h));
                model[idx].1 = new_h;
                model[idx].2 = true;
            }
            _ if model.len() > 8 => {
                // Multi-block splice
                let start = (next_rand() as usize) % (model.len() - 4);
                let rm = 1 + ((next_rand() as usize) % 3);
                let ins_count = (next_rand() as usize) % 4;
                let mut ins_blocks = Vec::new();
                let mut ins_model = Vec::new();
                for _ in 0..ins_count {
                    let id = next_id;
                    next_id += 1;
                    let h = 25.0 + (next_rand() % 30) as f32;
                    ins_blocks.push(make_test_block(id, "spliced", h, false));
                    ins_model.push((id, h, false));
                }
                tree.splice(start..(start + rm), ins_blocks);
                model.splice(start..(start + rm), ins_model);
            }
            _ => {}
        }

        if step % 20 == 0 || step == 399 {
            tree.check_invariants();
            assert_eq!(tree.len(), model.len());
            let mut y = 0.0_f64;
            for (i, (id, h, measured)) in model.iter().enumerate() {
                let b = tree.get(i).expect("block exists");
                assert_eq!(b.id, *id);
                assert_eq!(b.height_state.is_measured(), *measured);
                assert!((tree.y_offset_of(i) - y).abs() < 1e-4);
                y += f64::from(*h);
            }
            let expected_unmeasured = model.iter().filter(|m| !m.2).count();
            assert_eq!(tree.unmeasured_count(), expected_unmeasured);
            let iter_ids: Vec<u64> = tree.iter_range(0..tree.len()).map(|b| b.id).collect();
            let model_ids: Vec<u64> = model.iter().map(|m| m.0).collect();
            assert_eq!(iter_ids, model_ids);
        }
    }
}

#[test]
fn empty_document_has_one_empty_text_block_and_satisfies_invariants() {
    let doc = DocumentBuffer::from_markdown("");
    doc.check_invariants();

    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.total_words(), 0);
    assert_eq!(doc.non_empty_block_count(), 0);
    assert_eq!(doc.block(0).data, BlockData::text(""));
}

#[test]
fn parses_markdown_into_typed_blocks_and_round_trips_markdown_losslessly() {
    let md = "\
# Main Title

First paragraph with **bold** and $E = mc^2$.

## Details

- Bullet one
- Bullet two

1. First step
2. Second step

> A thoughtful quote

```rust
fn main() {
    println!(\"hi\");
}
```

$$\\int_0^1 x^2 dx$$

| Key | Val |
| --- | --- |
| A | 1 |

![Diagram](fig.png)

---";

    let doc = DocumentBuffer::from_markdown(md);
    doc.check_invariants();

    assert_eq!(doc.block(0).data.block_type(), BlockType::Heading1);
    assert_eq!(doc.block(1).data.block_type(), BlockType::Text);
    assert_eq!(doc.block(2).data.block_type(), BlockType::Heading2);
    assert_eq!(doc.block(3).data.block_type(), BlockType::BulletItem);
    assert_eq!(doc.block(4).data.block_type(), BlockType::BulletItem);
    assert_eq!(doc.block(5).data.block_type(), BlockType::NumberedItem);
    assert_eq!(doc.block(6).data.block_type(), BlockType::NumberedItem);
    assert_eq!(doc.numbered_ordinal(5), 1);
    assert_eq!(doc.numbered_ordinal(6), 2);
    assert_eq!(doc.block(7).data.block_type(), BlockType::Quote);
    assert_eq!(doc.block(8).data.block_type(), BlockType::Code);
    assert_eq!(doc.block(9).data.block_type(), BlockType::Latex);
    assert_eq!(doc.block(10).data.block_type(), BlockType::Table);
    assert_eq!(doc.block(11).data.block_type(), BlockType::Image);
    assert_eq!(doc.block(12).data.block_type(), BlockType::Divider);

    let mut with_empty = doc.clone();
    with_empty.insert_block(2, BlockType::Latex.default_data(), DocPos::ZERO);
    let md_out = with_empty.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&md_out);
    reloaded.check_invariants();
    assert_eq!(reloaded.block_count(), with_empty.block_count());
    assert_eq!(reloaded.block(2).data, BlockData::latex(""));
    for i in 0..with_empty.block_count() {
        assert_eq!(reloaded.block(i).data, with_empty.block(i).data);
    }
}

#[test]
fn editing_inside_one_block_preserves_other_block_generations_and_heights() {
    let mut doc = DocumentBuffer::from_markdown("Alpha one.\n\nBeta two.\n\nGamma three.");
    doc.check_invariants();

    let gen0 = doc.block(0).generation;
    let gen1 = doc.block(1).generation;
    let gen2 = doc.block(2).generation;

    assert!(doc.apply_measured_height(0, gen0, 42.0));
    assert!(doc.apply_measured_height(2, gen2, 64.0));

    let out = doc.insert_text(DocPos::new(1, 5), "very ");
    doc.check_invariants();

    assert_eq!(out.dirty_blocks, 1..2);
    assert_eq!(doc.block_text(1), "Beta very two.");
    assert_eq!(doc.total_words(), 7);
    assert_eq!(doc.block(0).generation, gen0);
    assert_eq!(doc.block(2).generation, gen2);
    assert_eq!(doc.block(0).height_state, HeightState::Measured(42.0));
    assert_eq!(doc.block(2).height_state, HeightState::Measured(64.0));
    assert!(doc.block(1).generation > gen1);
    assert!(!doc.block(1).height_state.is_measured());
}

#[test]
fn smart_enter_at_start_middle_and_end_guesses_next_block_type_cleanly() {
    let mut doc = DocumentBuffer::from_markdown("# Title");
    let out = doc.smart_enter(DocPos::new(0, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).data, BlockData::text(""));
    assert_eq!(doc.block(1).data, BlockData::heading(1, "Title"));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    let out2 = doc.smart_enter(DocPos::new(1, 5), None);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block(2).data, BlockData::text(""));
    assert_eq!(out2.new_cursor, DocPos::new(2, 0));

    let out3 = doc.smart_enter(out2.new_cursor, None);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 4);
    assert_eq!(out3.new_cursor, DocPos::new(3, 0));

    let mut list = DocumentBuffer::from_markdown("- Item one");
    let l1 = list.smart_enter(DocPos::new(0, 8), None);
    assert_eq!(list.block_count(), 2);
    assert_eq!(list.block(1).data, BlockData::bullet_item(""));
    assert_eq!(l1.new_cursor, DocPos::new(1, 0));

    let l2 = list.smart_enter(l1.new_cursor, None);
    assert_eq!(list.block_count(), 2);
    assert_eq!(list.block(1).data, BlockData::text(""));
    assert_eq!(l2.new_cursor, DocPos::new(1, 0));

    let mut code = DocumentBuffer::from_blocks(vec![BlockData::code("rust", "let a = 1;")]);
    let c1 = code.smart_enter(DocPos::new(0, 10), None);
    assert_eq!(code.block_count(), 1);
    assert_eq!(code.block_text(0), "let a = 1;\n");
    assert_eq!(c1.new_cursor, DocPos::new(0, 11));
    let c2 = code.exit_block_below(c1.new_cursor);
    assert_eq!(code.block_count(), 2);
    assert_eq!(code.block(1).data.block_type(), BlockType::Text);
    assert_eq!(c2.new_cursor, DocPos::new(1, 0));
}

#[test]
fn smart_backspace_downgrades_block_type_before_merging_and_prefix_shortcuts_convert() {
    let mut doc = DocumentBuffer::from_markdown("## Heading");
    let b1 = doc.smart_backspace(DocPos::new(0, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::text("Heading"));
    assert_eq!(b1.new_cursor, DocPos::new(0, 0));

    let mut p = DocumentBuffer::from_markdown("");
    let o = p.insert_text(DocPos::ZERO, "- ");
    let conv = p
        .try_markdown_prefix_shortcut(o.new_cursor)
        .expect("should convert bullet prefix");
    assert_eq!(p.block(0).data.block_type(), BlockType::BulletItem);
    assert_eq!(conv.new_cursor, DocPos::ZERO);
}

#[test]
fn move_block_reorders_and_lossless_emacs_undo_reverses_direction_cleanly() {
    let mut doc = DocumentBuffer::from_markdown("One\n\nTwo\n\nThree");
    let m = doc.move_block(2, 0, DocPos::new(2, 0));
    doc.check_invariants();
    assert_eq!(doc.block_text(0), "Three");
    assert_eq!(doc.block_text(1), "One");
    assert_eq!(doc.block_text(2), "Two");
    assert_eq!(m.new_cursor, DocPos::new(0, 0));

    let u1 = doc.undo().expect("undo move");
    doc.check_invariants();
    assert_eq!(doc.block_text(0), "One");
    assert_eq!(doc.block_text(2), "Three");
    assert_eq!(u1.new_cursor, DocPos::new(2, 0));

    doc.break_undo_chain();
    let u2 = doc.undo().expect("reverse undo");
    doc.check_invariants();
    assert_eq!(doc.block_text(0), "Three");
    assert_eq!(u2.new_cursor, DocPos::new(0, 0));
}

#[test]
fn sub_millisecond_enter_and_o1_snapshot_on_30000_blocks() {
    let blocks: Vec<BlockData> = (0..30_000)
        .map(|i| BlockData::text(format!("Paragraph number {i} with steady prose rhythm.")))
        .collect();
    let mut doc = DocumentBuffer::from_blocks(blocks);
    assert_eq!(doc.block_count(), 30_000);

    // Measure O(1) multithreaded snapshot (1000 snapshots should take microseconds total!).
    let t_snap = Instant::now();
    let mut snap = doc.snapshot();
    for _ in 0..999 {
        snap = doc.snapshot();
    }
    let avg_snap_us = t_snap.elapsed().as_secs_f64() * 1_000_000.0 / 1000.0;
    assert_eq!(snap.block_count(), 30_000);

    // Measure structural smart_enter in the middle of 30,000 blocks while `snap` is still live!
    let t_enter = Instant::now();
    let out = doc.smart_enter(DocPos::new(15_000, 12), None);
    let enter_ms = t_enter.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(doc.block_count(), 30_001);
    assert_eq!(out.new_cursor, DocPos::new(15_001, 0));
    // Old snapshot remains untouched at 30,000 blocks.
    assert_eq!(snap.block_count(), 30_000);

    // Measure move_block across 30,000 blocks.
    let t_move = Instant::now();
    doc.move_block(25_000, 100, DocPos::new(25_000, 0));
    let move_ms = t_move.elapsed().as_secs_f64() * 1000.0;

    // Measure height update while snapshot is held (no text cloning, O(log B)).
    let blk_gen = doc.block(15_000).generation;
    let t_h = Instant::now();
    assert!(doc.apply_measured_height(15_000, blk_gen, 48.0));
    let height_us = t_h.elapsed().as_secs_f64() * 1_000_000.0;

    println!(
        "[30k-block SumTree] snap={avg_snap_us:.2}us enter={enter_ms:.3}ms move={move_ms:.3}ms measure={height_us:.1}us"
    );

    let enter_budget = if cfg!(debug_assertions) { 5.0 } else { 1.0 };
    assert!(
        avg_snap_us < 50.0,
        "O(1) snapshot took {avg_snap_us:.2}us (budget < 50us)"
    );
    assert!(
        enter_ms < enter_budget,
        "30k-block Enter took {enter_ms:.3}ms (budget < {enter_budget}ms)"
    );
    assert!(
        move_ms < enter_budget,
        "30k-block move_block took {move_ms:.3}ms (budget < {enter_budget}ms)"
    );
}

#[test]
fn sub_millisecond_keystrokes_and_exact_word_counts_inside_1mb_single_block() {
    // Build a 1 MB single code block (~160,000 words).
    let line = "let value_alpha = compute_beta(gamma, delta) + epsilon;\n";
    let mut big_code = String::with_capacity(1_100_000);
    while big_code.len() < 1_048_576 {
        big_code.push_str(line);
    }
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::code("rust", &big_code)]);
    let live_snap = doc.snapshot();

    let mid = 524_288;
    let t0 = Instant::now();
    let mut cur = DocPos::new(0, mid);
    for ch in ["a", "b", " ", "c", "d", " ", "x", "y", "z", " "] {
        cur = doc.insert_text(cur, ch).new_cursor;
    }
    let avg_key_ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;

    // Height update while 1 MB snapshot is live must not copy the 1 MB rope text bytes.
    let blk_gen = doc.block(0).generation;
    let t_h = Instant::now();
    assert!(doc.apply_measured_height(0, blk_gen, 42000.0));
    let height_us = t_h.elapsed().as_secs_f64() * 1_000_000.0;
    assert_eq!(live_snap.block(0).data.editable_len(), big_code.len());

    // Exact incremental word count must match full rope word count down to the exact word!
    doc.check_invariants();

    println!(
        "[1MB single-block Rope] avg_keystroke={avg_key_ms:.3}ms measure_with_live_snap={height_us:.1}us"
    );

    let key_budget = if cfg!(debug_assertions) { 3.0 } else { 1.0 };
    assert!(
        avg_key_ms < key_budget,
        "1MB block keystroke took {avg_key_ms:.3}ms (budget < {key_budget}ms)"
    );
    assert!(
        height_us < 500.0,
        "height update with live 1MB snapshot took {height_us:.1}us (budget < 500us)"
    );
}

#[test]
fn backspace_at_start_of_non_empty_code_and_latex_downgrades_instead_of_merging() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "HeadingAbove"),
        BlockData::code("rust", "let x = 1;\nlet y = 2;"),
        BlockData::latex("\\frac{a}{b}"),
        BlockData::text("after"),
    ]);

    // Backspace at offset 0 of non-empty Code downgrades to Text lines without touching H1 above.
    let o1 = doc.smart_backspace(DocPos::new(1, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::heading(1, "HeadingAbove"));
    assert_eq!(doc.block(1).data, BlockData::text("let x = 1;"));
    assert_eq!(doc.block(2).data, BlockData::text("let y = 2;"));
    assert_eq!(o1.new_cursor, DocPos::new(1, 0));

    // Backspace at offset 0 of non-empty Text right below LaTeX stays safely in the Text block.
    let latex_idx = 3;
    let text_idx = 4;
    let o2 = doc.smart_backspace(DocPos::new(text_idx, 0), None);
    assert_eq!(o2.new_cursor, DocPos::new(text_idx, 0));
    assert_eq!(doc.block(latex_idx).data, BlockData::latex("\\frac{a}{b}"));
    assert_eq!(doc.block(text_idx).data, BlockData::text("after"));

    // Backspace at offset 0 of non-empty LaTeX downgrades it to Text cleanly.
    let o3 = doc.smart_backspace(DocPos::new(latex_idx, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block(latex_idx).data, BlockData::text("\\frac{a}{b}"));
    assert_eq!(o3.new_cursor, DocPos::new(latex_idx, 0));
}

#[test]
fn atomic_multi_block_convert_duplicate_move_delete_and_no_height_bounce_on_edit() {
    let mut doc = DocumentBuffer::from_markdown("One\n\nTwo\n\nThree\n\nFour");

    // Editing a block preserves its prior measured height as the initial estimate (no bounce).
    let g0 = doc.block(0).generation;
    assert!(doc.apply_measured_height(0, g0, 142.5));
    doc.insert_text(DocPos::new(0, 3), "!");
    assert!(
        (doc.block(0).height() - 142.5).abs() < 0.01,
        "height must stay 142.5 until remeasured, got {}",
        doc.block(0).height()
    );

    // Non-contiguous convert (blocks 0 and 2 -> BulletItem) in one undoable step.
    doc.convert_blocks_type(&[2, 0], BlockType::BulletItem, DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block(0).data.block_type(), BlockType::BulletItem);
    assert_eq!(doc.block(1).data.block_type(), BlockType::Text);
    assert_eq!(doc.block(2).data.block_type(), BlockType::BulletItem);
    assert_eq!(doc.block(3).data.block_type(), BlockType::Text);

    // Single undo restores both converted blocks atomically.
    doc.undo().expect("undo multi-convert");
    doc.check_invariants();
    assert_eq!(doc.block(0).data.block_type(), BlockType::Text);
    assert_eq!(doc.block(2).data.block_type(), BlockType::Text);

    // Multi-block move (move blocks 0 and 2 to the end gap = 4).
    doc.move_blocks(&[0, 2], 4, DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_text(0), "Two");
    assert_eq!(doc.block_text(1), "Four");
    assert_eq!(doc.block_text(2), "One!");
    assert_eq!(doc.block_text(3), "Three");

    // Multi-block duplicate (blocks 0 and 1).
    doc.duplicate_blocks(&[0, 1], DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 6);
    assert_eq!(doc.block_text(2), "Two");
    assert_eq!(doc.block_text(3), "Four");

    // Multi-block delete (blocks 0, 2, 4).
    doc.delete_blocks(&[0, 2, 4], DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block_text(0), "Four");
    assert_eq!(doc.block_text(1), "Four");
    assert_eq!(doc.block_text(2), "Three");

    // Image block update preserves single undo step.
    doc.set_image_block(0, "/tmp/photo.png".into(), "Photo".into(), DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block(0).data.block_type(), BlockType::Image);
    doc.undo().expect("undo image update");
    assert_eq!(doc.block_text(0), "Four");
}

#[test]
fn move_block_clears_pending_redo_stack_after_undo() {
    let mut doc = DocumentBuffer::from_markdown("First\n\nSecond\n\nThird");
    doc.insert_text(DocPos::new(0, 5), " edited");
    doc.undo().expect("undo insert");
    assert_eq!(doc.block_text(0), "First");

    // Reordering starts a fresh edit branch, so CUA redo must not replay the superseded edit.
    doc.move_block(0, 2, DocPos::ZERO);
    assert!(doc.redo().is_none(), "move_block must clear redo_indices");
    assert_eq!(doc.block_text(0), "Second");
    assert_eq!(doc.block_text(2), "First");
}

#[test]
fn move_block_range_reorders_heading_subtrees_preserving_ids_heights_and_atomic_undo() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Alpha"),
        BlockData::text("Alpha body"),
        BlockData::heading(2, "Alpha sub"),
        BlockData::text("Alpha sub body"),
        BlockData::heading(1, "Beta"),
        BlockData::text("Beta body"),
    ]);
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 30.0 + (i as f32) * 5.0);
    }
    let orig_ids: Vec<u64> = (0..doc.block_count()).map(|i| doc.block(i).id).collect();
    let orig_heights: Vec<f32> = (0..doc.block_count())
        .map(|i| doc.block(i).height())
        .collect();

    // No-op drop inside own subtree leaves version and order untouched.
    let v0 = doc.version();
    let noop = doc.move_block_range(0..4, 2, DocPos::ZERO);
    assert_eq!(noop.version, v0);
    assert!(noop.dirty_blocks.is_empty());

    // Drag Alpha section (blocks 0..4) past Beta section (gap = 6).
    let out = doc.move_block_range(0..4, 6, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(out.new_cursor, DocPos::new(2, 0));
    let texts: Vec<String> = (0..doc.block_count())
        .map(|i| doc.block_text(i).into_owned())
        .collect();
    assert_eq!(
        texts,
        vec![
            "Beta",
            "Beta body",
            "Alpha",
            "Alpha body",
            "Alpha sub",
            "Alpha sub body"
        ]
    );
    let moved_ids: Vec<u64> = (0..doc.block_count()).map(|i| doc.block(i).id).collect();
    assert_eq!(
        moved_ids,
        vec![
            orig_ids[4],
            orig_ids[5],
            orig_ids[0],
            orig_ids[1],
            orig_ids[2],
            orig_ids[3]
        ],
        "moving a heading subtree must preserve every block ID for collapsed section state"
    );
    let moved_heights: Vec<f32> = (0..doc.block_count())
        .map(|i| doc.block(i).height())
        .collect();
    assert_eq!(
        moved_heights,
        vec![
            orig_heights[4],
            orig_heights[5],
            orig_heights[0],
            orig_heights[1],
            orig_heights[2],
            orig_heights[3]
        ],
        "moving a heading subtree must preserve measured heights with zero relayout bounce"
    );

    // One atomic undo restores exact order and IDs, and redo reapplies cleanly.
    doc.undo().expect("undo section move");
    doc.check_invariants();
    let undone_ids: Vec<u64> = (0..doc.block_count()).map(|i| doc.block(i).id).collect();
    assert_eq!(undone_ids, orig_ids);

    doc.redo().expect("redo section move");
    doc.check_invariants();
    let redone_ids: Vec<u64> = (0..doc.block_count()).map(|i| doc.block(i).id).collect();
    assert_eq!(redone_ids, moved_ids);
}

#[test]
fn sum_tree_heading_queries_resolve_sections_and_ancestors_in_log_time() {
    let mut blocks = Vec::new();
    blocks.push(BlockData::heading(1, "Part One"));
    for i in 0..40 {
        blocks.push(BlockData::text(format!("Intro paragraph {i}")));
    }
    blocks.push(BlockData::heading(2, "Section 1.1"));
    for i in 0..35 {
        blocks.push(BlockData::text(format!("Sec 1.1 paragraph {i}")));
    }
    blocks.push(BlockData::heading(3, "Sub 1.1.a"));
    for i in 0..25 {
        blocks.push(BlockData::text(format!("Sub paragraph {i}")));
    }
    blocks.push(BlockData::heading(2, "Section 1.2"));
    blocks.push(BlockData::text("Sec 1.2 body"));
    blocks.push(BlockData::heading(1, "Part Two"));
    blocks.push(BlockData::text("Part Two body"));

    let doc = DocumentBuffer::from_blocks(blocks);
    doc.check_invariants();
    assert_eq!(doc.heading_count(), 5);
    assert_eq!(doc.section_end_index(0, 1), 105);
    assert_eq!(doc.section_end_index(41, 2), 103);
    assert_eq!(doc.section_end_index(77, 3), 103);
    assert_eq!(doc.section_end_index(103, 2), 105);
    assert_eq!(doc.section_end_index(105, 1), doc.block_count());

    assert_eq!(doc.prev_heading_before(0), None);
    assert_eq!(doc.prev_heading_before(40), Some((0, 1)));
    assert_eq!(doc.prev_heading_before(76), Some((41, 2)));
    assert_eq!(doc.prev_heading_before(100), Some((77, 3)));
    assert_eq!(doc.prev_heading_before(104), Some((103, 2)));
    assert_eq!(doc.prev_heading_before(106), Some((105, 1)));

    let locs = doc.collect_heading_locs();
    let indices: Vec<(usize, u8)> = locs.into_iter().map(|(i, _, l)| (i, l)).collect();
    assert_eq!(indices, vec![(0, 1), (41, 2), (77, 3), (103, 2), (105, 1)]);
}

#[test]
fn block_text_uses_compact_storage_below_threshold_and_promotes_seamlessly_to_rope() {
    use folio_core::{BLOCK_TEXT_ROPE_THRESHOLD, BlockText};

    let short = BlockText::from("Hello café world\nSecond line");
    assert!(short.is_compact(), "short prose must use compact Arc<str>");
    assert_eq!(short.len_bytes(), "Hello café world\nSecond line".len());
    assert_eq!(short.len_lines(), 2);
    assert_eq!(BlockText::from("").len_lines(), 1);
    assert_eq!(BlockText::from("a\n").len_lines(), 2);

    // Grow across BLOCK_TEXT_ROPE_THRESHOLD via incremental edits and verify promotion + exact words.
    let mut growing = BlockText::from("alpha beta ");
    assert!(growing.is_compact());
    let chunk = "gamma delta epsilon zeta eta theta ";
    let mut expected_str = String::from("alpha beta ");
    let mut expected_words = 2isize;
    while growing.len_bytes() <= BLOCK_TEXT_ROPE_THRESHOLD + 200 {
        let pos = growing.len_bytes();
        let (removed, delta) = growing.replace_range_incremental(pos..pos, chunk);
        assert!(removed.is_empty());
        expected_str.push_str(chunk);
        expected_words += delta;
        assert_eq!(growing.as_cow().as_ref(), expected_str.as_str());
        assert_eq!(growing.count_words() as isize, expected_words);
    }
    assert!(
        !growing.is_compact(),
        "block exceeding BLOCK_TEXT_ROPE_THRESHOLD must promote to persistent Rope"
    );

    // Content equality holds even across compact vs Rope representations.
    let big_via_from = BlockText::from(expected_str.as_str());
    assert_eq!(growing, big_via_from);

    // Split and concat preserve exact text across UTF-8 multibyte boundaries.
    let multi = BlockText::from("αβγ δεζ");
    let (left, right) = multi.split_at_byte(4); // mid-char boundary floors safely
    let rejoined = BlockText::concat(&left, &right);
    assert_eq!(rejoined, multi);

    // Serde round-trip emits a plain string.
    let json = serde_json::to_string(&short).expect("serialize BlockText");
    assert_eq!(json, "\"Hello café world\\nSecond line\"");
    let roundtrip: BlockText = serde_json::from_str(&json).expect("deserialize BlockText");
    assert_eq!(roundtrip, short);
}

#[test]
fn parallel_to_markdown_matches_sequential_across_split_numbered_lists_and_all_block_types() {
    let mut blocks = Vec::with_capacity(6_000);
    for g in 0..100usize {
        blocks.push(BlockData::heading(
            (g % 6 + 1) as u8,
            format!("Heading {g}"),
        ));
        blocks.push(BlockData::text(format!(
            "Body paragraph {g} with **bold** text."
        )));
        blocks.push(BlockData::quote(format!(
            "Quote {g} line 1\nQuote {g} line 2"
        )));
        blocks.push(BlockData::bullet_item(format!("Bullet {g}")));
        blocks.push(BlockData::code(
            "rust",
            if g % 5 == 0 {
                ""
            } else {
                "let a = 1;\nlet b = 2;"
            },
        ));
        blocks.push(BlockData::latex(if g % 2 == 0 {
            "x^2 + y^2"
        } else {
            "a\n+\nb"
        }));
        blocks.push(BlockData::Image {
            alt: format!("Pic {g}"),
            path: format!("img_{}.png", g % 4),
            raw_edit: None,
        });
        blocks.push(BlockData::Table {
            headers: vec!["A".into(), "B".into()],
            rows: vec![vec![format!("{g}"), "ok".into()]],
            raw_edit: None,
        });
        blocks.push(BlockData::Divider);
        // 51 contiguous numbered items so chunk splits hit mid-list ordinals!
        for n in 0..51 {
            blocks.push(BlockData::numbered_item(format!("Step {g}.{n}")));
        }
    }
    let doc = DocumentBuffer::from_blocks(blocks);
    let par_md = doc.to_markdown();
    let seq_md = doc.to_markdown_sequential();
    assert_eq!(
        par_md, seq_md,
        "parallel to_markdown must match sequential output byte-for-byte across numbered lists"
    );

    // Canonical Markdown export/import round-trips identically.
    let small = DocumentBuffer::from_markdown("# Title\n\nHello.\n\n1. One\n2. Two\n");
    let exported = small.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&exported);
    assert_eq!(reloaded.to_markdown(), exported);
}

#[test]
fn regression_convert_blocks_type_skips_singleton_metadata_without_spurious_edit() {
    use folio_core::{BlockType, DocumentMetadata};

    let meta = DocumentMetadata {
        title: "Keep Me".to_owned(),
        ..Default::default()
    };
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(meta)),
        BlockData::text("Untouched middle"),
        BlockData::text("Convert me"),
    ]);
    let v0 = doc.version();
    let meta_gen0 = doc.block(0).generation;
    let mid_gen0 = doc.block(1).generation;

    // Converting only DocumentMetadata must be a clean no-op (no version bump, no undo entry).
    let out_noop = doc.convert_blocks_type(&[0], BlockType::Heading1, DocPos::ZERO);
    assert_eq!(out_noop.version, v0);
    assert_eq!(out_noop.dirty_blocks, 0..0);
    assert_eq!(doc.undo_log_len(), 0);
    assert_eq!(doc.block(0).generation, meta_gen0);

    // Converting [0, 2] must leave metadata (0) and intervening block (1) completely untouched.
    let out_mixed = doc.convert_blocks_type(&[0, 2], BlockType::Heading2, DocPos::ZERO);
    assert_eq!(out_mixed.dirty_blocks, 2..3);
    assert_eq!(doc.block(0).generation, meta_gen0);
    assert_eq!(doc.block(1).generation, mid_gen0);
    assert!(matches!(doc.block(2).data, BlockData::Heading { level: 2, .. }));
    doc.check_invariants();
}

#[test]
fn regression_editing_latex_block_into_bare_fence_via_delete_or_batch_replace_preserves_invariants() {
    // 1. Single-block deletion turning "$a$" into bare "$$" line via replace_range.
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::latex("x\n$a$\ny"),
        BlockData::text("Following prose must stay separate."),
    ]);
    doc.check_invariants();
    doc.replace_range(DocPos::new(0, 3)..DocPos::new(0, 4), "", DocPos::new(0, 4));
    doc.check_invariants();
    let md = doc.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(reloaded.block_count(), 2);
    assert_eq!(
        reloaded.block(1).data,
        BlockData::text("Following prose must stay separate.")
    );
    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::latex("x\n$a$\ny"));
    assert!(doc.redo().is_some());
    doc.check_invariants();

    // 2. Batch Find & Replace turning multiple "$a$" / "$b$" lines into bare "$$" lines.
    let mut batch_doc = DocumentBuffer::from_blocks(vec![
        BlockData::latex("x\n$a$\n$b$\ny"),
        BlockData::text("Trailing paragraph."),
    ]);
    batch_doc.check_invariants();
    batch_doc.apply_text_replacements(
        &[(0, 7..8, String::new()), (0, 3..4, String::new())],
        DocPos::ZERO,
    );
    batch_doc.check_invariants();
    let batch_md = batch_doc.to_markdown();
    let batch_reloaded = DocumentBuffer::from_markdown(&batch_md);
    batch_reloaded.check_invariants();
    assert_eq!(batch_reloaded.block_count(), 2);
    assert_eq!(
        batch_reloaded.block(1).data,
        BlockData::text("Trailing paragraph.")
    );
    assert!(batch_doc.undo().is_some());
    batch_doc.check_invariants();
    assert_eq!(batch_doc.block(0).data, BlockData::latex("x\n$a$\n$b$\ny"));
    assert!(batch_doc.redo().is_some());
    batch_doc.check_invariants();
}

#[test]
fn regression_vertical_tab_ascii_word_count_stays_in_sync_across_edits_and_promotion() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("a\x0bb")]);
    doc.check_invariants();
    assert_eq!(doc.total_words(), 2);

    // Deleting "b" (bytes 2..3) must decrement total_words from 2 to 1 without invariant drift.
    doc.replace_range(DocPos::new(0, 2)..DocPos::new(0, 3), "", DocPos::new(0, 3));
    doc.check_invariants();
    assert_eq!(doc.total_words(), 1);

    // Inserting non-ASCII "é" after vertical tab must keep word count exact across ASCII -> Unicode.
    let mut doc2 = DocumentBuffer::from_blocks(vec![BlockData::text("a\x0bb")]);
    doc2.replace_range(DocPos::new(0, 3)..DocPos::new(0, 3), "é", DocPos::new(0, 3));
    doc2.check_invariants();
    assert_eq!(doc2.total_words(), 2);
}

proptest::proptest! {
    #[test]
    fn pbt_vertical_tab_and_whitespace_edits_preserve_word_count_invariants(
        seed in "[a-z \\t\\r\\n\\x0b\\x0c]{0,24}",
        ins in "[a-z é\\t\\x0b]{0,8}",
        cut_a in 0usize..24,
        cut_b in 0usize..24,
    ) {
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(seed)]);
        doc.check_invariants();
        let len = doc.block_text_len(0);
        let lo = cut_a.min(cut_b).min(len);
        let hi = cut_a.max(cut_b).min(len);
        doc.replace_range(DocPos::new(0, lo)..DocPos::new(0, hi), &ins, DocPos::new(0, lo));
        doc.check_invariants();
    }
}

#[test]
fn regression_reconcile_bibliography_rebases_undo_log_preventing_corruption_and_duplicate_ids() {
    use folio_core::reconcile_bibliography;

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("See [@a]."),
        BlockData::heading(2, "References"),
        BlockData::BibliographyEntry {
            cite_key: "a".into(),
            text: "Author A. 2020.".into(),
        },
    ]);
    // Insert Block 3 ("Postscript") after the bibliography, then delete "[@a]" in Block 0.
    doc.insert_block(3, BlockData::text("Postscript"), DocPos::new(0, 0));
    doc.replace_range(DocPos::new(0, 4)..DocPos::new(0, 8), "", DocPos::new(0, 8));
    // Removing the bibliography shifts "Postscript" from index 3 to index 1.
    assert!(reconcile_bibliography(&mut doc, "References", &[]));
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(1).data, BlockData::text("Postscript"));
    doc.check_invariants();

    // Undo twice (restoring "[@a]", then removing "Postscript") and Redo twice:
    // must never duplicate BlockIds or leave stale blocks behind.
    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::text("See [@a]."));
    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block_count(), 1);
    assert!(doc.redo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(1).data, BlockData::text("Postscript"));
    assert!(doc.redo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::text("See ."));

    // Editing blocks after a bibliography and removing the bibliography must still undo the
    // right shifted block without corrupting neighbors.
    let mut doc2 = DocumentBuffer::from_blocks(vec![
        BlockData::text("See [@a]."),
        BlockData::heading(2, "References"),
        BlockData::BibliographyEntry {
            cite_key: "a".into(),
            text: "Author A. 2020.".into(),
        },
        BlockData::text("After one."),
        BlockData::text("After two."),
    ]);
    doc2.replace_range(DocPos::new(3, 0)..DocPos::new(3, 5), "Edited", DocPos::new(3, 0));
    assert!(reconcile_bibliography(&mut doc2, "References", &[]));
    assert_eq!(doc2.block(1).data, BlockData::text("Edited one."));
    assert_eq!(doc2.block(2).data, BlockData::text("After two."));
    assert!(doc2.undo().is_some());
    doc2.check_invariants();
    assert_eq!(doc2.block(1).data, BlockData::text("After one."));
    assert_eq!(doc2.block(2).data, BlockData::text("After two."));

    // Pure insertion at `start == idx` (old_len == 0, new_len == 2): user block at index 1 must
    // shift to index 3 when a 2-block derived section is inserted at index 1.
    let mut doc3 = DocumentBuffer::from_blocks(vec![
        BlockData::text("Lead."),
        BlockData::text("Original tail."),
    ]);
    doc3.replace_range(DocPos::new(1, 0)..DocPos::new(1, 8), "Changed", DocPos::new(1, 0));
    doc3.replace_blocks_without_undo(
        1,
        0,
        &[
            BlockData::heading(2, "References"),
            BlockData::BibliographyEntry {
                cite_key: "a".into(),
                text: "Author A.".into(),
            },
        ],
    );
    assert_eq!(doc3.block(3).data, BlockData::text("Changed tail."));
    assert!(doc3.undo().is_some());
    doc3.check_invariants();
    assert_eq!(doc3.block(3).data, BlockData::text("Original tail."));

    // Partial shrink over an edited block strictly inside `start..start+old_len` clamps its
    // recorded index to `start + (idx - start).min(new_len)` instead of jumping outside the span.
    let mut doc4 = DocumentBuffer::from_blocks(vec![
        BlockData::text("Zero."),
        BlockData::text("One."),
        BlockData::text("Two."),
        BlockData::text("Three."),
        BlockData::text("Four."),
    ]);
    doc4.replace_range(DocPos::new(2, 0)..DocPos::new(2, 3), "TwoEdit", DocPos::new(2, 0));
    doc4.replace_blocks_without_undo(
        1,
        3,
        &[BlockData::text("One."), BlockData::text("TwoEdit.")],
    );
    let undo_out = doc4.undo().expect("undo clamped inside shrunk derived span");
    doc4.check_invariants();
    assert_eq!(undo_out.new_cursor.block, 2);
    assert_eq!(doc4.block(2).data, BlockData::text("Two."));
}

#[test]
fn regression_commit_transient_edit_records_version_delta_and_preserves_undo_integrity() {
    // 1. Video transient edit committed into Text must bump version and emit delta for workers.
    let mut vdoc = DocumentBuffer::from_blocks(vec![BlockData::Video {
        caption: "Clip".into(),
        path: "clip.mp4".into(),
        raw_edit: None,
    }]);
    let vlen = vdoc.block_text_len(0);
    vdoc.replace_range(
        DocPos::ZERO..DocPos::new(0, vlen),
        "<video src=\"\" controls></video>",
        DocPos::ZERO,
    );
    let ver_before_commit = vdoc.version();
    vdoc.commit_transient_edit(0);
    vdoc.check_invariants();
    assert!(
        vdoc.version() > ver_before_commit,
        "commit_transient_edit must increment DocumentBuffer::version so workers rescan"
    );
    let delta = vdoc
        .snapshot()
        .composed_delta_since(ver_before_commit)
        .expect("recent delta available")
        .expect("commit_transient_edit must record non-empty BlockDelta");
    assert_eq!(delta.start_block, 0);
    assert!(vdoc.undo().is_some());
    vdoc.check_invariants();
    assert!(matches!(vdoc.block(0).data, BlockData::Video { ref path, .. } if path == "clip.mp4"));

    // 2. Table transient edit trimmed on commit must undo cleanly without corrupting pipes.
    let mut tdoc = DocumentBuffer::from_blocks(vec![BlockData::Table {
        headers: vec!["A".into(), "B".into()],
        rows: vec![vec!["1".into(), "2".into()]],
        raw_edit: None,
    }]);
    let before_table = tdoc.block(0).data.clone();
    tdoc.replace_range(DocPos::new(0, 2)..DocPos::new(0, 2), "   x", DocPos::new(0, 2));
    tdoc.commit_transient_edit(0);
    tdoc.check_invariants();
    assert!(tdoc.undo().is_some());
    tdoc.check_invariants();
    assert_eq!(tdoc.block(0).data, before_table);

    // 3. Image promoted to Video on commit must undo cleanly back to Image and redo back to Video.
    let mut idoc = DocumentBuffer::from_blocks(vec![BlockData::Image {
        alt: "pic".into(),
        path: "a.png".into(),
        raw_edit: None,
    }]);
    let ilen = idoc.block_text_len(0);
    idoc.replace_range(
        DocPos::new(0, ilen - 4)..DocPos::new(0, ilen - 1),
        "mp4",
        DocPos::new(0, ilen - 1),
    );
    idoc.commit_transient_edit(0);
    idoc.check_invariants();
    assert!(matches!(idoc.block(0).data, BlockData::Video { ref path, .. } if path == "a.mp4"));
    assert!(idoc.undo().is_some());
    idoc.check_invariants();
    assert_eq!(
        idoc.block(0).data,
        BlockData::Image {
            alt: "pic".into(),
            path: "a.png".into(),
            raw_edit: None,
        }
    );
    assert!(idoc.redo().is_some());
    idoc.check_invariants();
    assert!(matches!(idoc.block(0).data, BlockData::Video { ref path, .. } if path == "a.mp4"));
}

#[test]
fn regression_cross_block_replace_starting_at_document_metadata_preserves_replacement() {
    use folio_core::DocumentMetadata;

    let meta = DocumentMetadata {
        title: "Keep Me".into(),
        author: "Ada".into(),
        ..DocumentMetadata::default()
    };

    // 1. Single-line replacement across DocumentMetadata + prose preserves block 0 and writes "World".
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::text("Hello"),
    ]);
    let meta_id = doc.block(0).id;
    let out = doc.replace_range(DocPos::ZERO..DocPos::new(1, 5), "World", DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).id, meta_id);
    assert_eq!(doc.document_metadata(), Some(&meta));
    assert_eq!(doc.block(1).data, BlockData::text("World"));
    assert_eq!(out.new_cursor, DocPos::new(1, 5));

    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert_eq!(doc.block(0).id, meta_id);
    assert_eq!(doc.block(1).data, BlockData::text("Hello"));

    // 2. Multi-line paste across DocumentMetadata + multiple prose blocks keeps block 0 and both lines.
    let mut doc2 = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::text("First"),
        BlockData::text("Second"),
    ]);
    let out2 = doc2.replace_range(
        DocPos::ZERO..DocPos::new(2, 6),
        "Line 1\nLine 2",
        DocPos::ZERO,
    );
    doc2.check_invariants();
    assert_eq!(doc2.block_count(), 3);
    assert_eq!(doc2.document_metadata(), Some(&meta));
    assert_eq!(doc2.block(1).data, BlockData::text("Line 1"));
    assert_eq!(doc2.block(2).data, BlockData::text("Line 2"));
    assert_eq!(out2.new_cursor, DocPos::new(2, 6));

    // 3. Partial tail preservation when selection ends mid-block.
    let mut doc3 = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::text("Hello"),
    ]);
    let out3 = doc3.replace_range(DocPos::ZERO..DocPos::new(1, 2), "X", DocPos::ZERO);
    doc3.check_invariants();
    assert_eq!(doc3.document_metadata(), Some(&meta));
    assert_eq!(doc3.block(1).data, BlockData::text("Xllo"));
    assert_eq!(out3.new_cursor, DocPos::new(1, 1));
}
