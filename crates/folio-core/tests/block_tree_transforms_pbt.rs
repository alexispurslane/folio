//! Stateless property-based tests for all block-tree transformations in `folio-core`:
//! - `BlockSumTree` persistent B+ tree operations (`from_blocks`, `from_block_chunks`, `insert`,
//!   `remove`, `splice`, `split_at`, `concat`, `update_at`, `move_block`, `move_block_range`,
//!   `with_batch_heights`) and every summary/pruning query against an independent naive `Vec`.
//! - `DocumentBuffer` single-block, multi-block, and structural-editing block-tree transforms
//!   (`insert_block`, `delete_block`, `duplicate_block`, `convert_block_type`, `move_block`,
//!   `move_block_range`, `set_image_block`, `set_video_block`, `update_document_metadata`,
//!   `move_blocks`, `convert_blocks_type`, `duplicate_blocks`, `delete_blocks`,
//!   `replace_blocks_with_metadata`, `smart_enter`, `smart_backspace`, `smart_delete_forward`,
//!   `replace_range`, `apply_tree_writeback`) checked against an independent naive `Vec` oracle,
//!   `check_invariants()`, snapshot immutability, `composed_delta_since` soundness, durable
//!   `BlockId`/generation/height/annotation continuity, and lossless `undo()`/`redo()` unwinding.

use folio_core::{
    AnnotatedBlock, Block, BlockAnnotations, BlockComment, BlockData, BlockFlags, BlockSumTree,
    BlockType, CalloutKind, ComposedBlockDelta, DocPos, DocumentBuffer, DocumentMetadata,
    DocumentSnapshot, HeightState, MeasuredHeightEntry, ScriptElementKind, TreePatch,
    TreeWriteback,
};
use proptest::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Shared generators for blocks, annotations, and DocumentBuffers
// ---------------------------------------------------------------------------

fn arb_callout_kind() -> impl Strategy<Value = CalloutKind> {
    prop_oneof![
        Just(CalloutKind::Note),
        Just(CalloutKind::Tip),
        Just(CalloutKind::Important),
        Just(CalloutKind::Warning),
        Just(CalloutKind::Caution),
    ]
}

fn arb_script_kind() -> impl Strategy<Value = ScriptElementKind> {
    prop_oneof![
        Just(ScriptElementKind::SceneHeading),
        Just(ScriptElementKind::Action),
        Just(ScriptElementKind::Character),
        Just(ScriptElementKind::Dialogue),
        Just(ScriptElementKind::Parenthetical),
        Just(ScriptElementKind::Transition),
        Just(ScriptElementKind::Shot),
    ]
}

fn arb_block_type() -> impl Strategy<Value = BlockType> {
    prop_oneof![
        Just(BlockType::Text),
        Just(BlockType::Heading1),
        Just(BlockType::Heading2),
        Just(BlockType::Heading3),
        Just(BlockType::Heading4),
        Just(BlockType::Heading5),
        Just(BlockType::Heading6),
        Just(BlockType::BulletItem),
        Just(BlockType::NumberedItem),
        Just(BlockType::Quote),
        Just(BlockType::CalloutNote),
        Just(BlockType::CalloutTip),
        Just(BlockType::CalloutImportant),
        Just(BlockType::CalloutWarning),
        Just(BlockType::CalloutCaution),
        Just(BlockType::Code),
        Just(BlockType::Latex),
        Just(BlockType::Image),
        Just(BlockType::Video),
        Just(BlockType::Transclusion),
        Just(BlockType::Table),
        Just(BlockType::Divider),
        Just(BlockType::DocumentMetadata),
        Just(BlockType::BibliographyEntry),
        Just(BlockType::SceneHeading),
        Just(BlockType::Action),
        Just(BlockType::Character),
        Just(BlockType::Dialogue),
        Just(BlockType::Parenthetical),
        Just(BlockType::Transition),
        Just(BlockType::Shot),
    ]
}

fn arb_short_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("alpha".to_owned()),
        Just("one two three".to_owned()),
        Just("See [[Alice]] today".to_owned()),
        Just("日本語 🚀 café".to_owned()),
        Just("INT. LAB - DAY".to_owned()),
    ]
}

fn arb_non_meta_block_data() -> impl Strategy<Value = BlockData> {
    prop_oneof![
        4 => arb_short_text().prop_map(BlockData::text),
        3 => (1u8..=6u8, arb_short_text()).prop_map(|(lvl, t)| BlockData::heading(lvl, t)),
        2 => arb_short_text().prop_map(BlockData::bullet_item),
        2 => arb_short_text().prop_map(BlockData::numbered_item),
        2 => arb_short_text().prop_map(BlockData::quote),
        2 => (arb_callout_kind(), arb_short_text()).prop_map(|(k, t)| BlockData::callout(k, t)),
        2 => prop_oneof![
            Just(BlockData::code("rust", "fn main() {}\nlet x = 1;")),
            Just(BlockData::code("", "")),
        ],
        1 => prop_oneof![
            Just(BlockData::latex("a^2 + b^2 = c^2")),
            Just(BlockData::latex("")),
        ],
        1 => Just(BlockData::Image {
            alt: "Fig 1".to_owned(),
            path: "pic.png".to_owned(),
            raw_edit: None,
        }),
        1 => Just(BlockData::Video {
            caption: "Clip".to_owned(),
            path: "clip.mp4".to_owned(),
            raw_edit: None,
        }),
        1 => Just(BlockData::transclusion("notes/chapter.md")),
        1 => Just(BlockData::Table {
            headers: vec!["A".to_owned(), "B".to_owned()],
            rows: vec![vec!["1".to_owned(), "2".to_owned()]],
            raw_edit: None,
        }),
        1 => Just(BlockData::Divider),
        2 => (arb_script_kind(), arb_short_text(), any::<bool>()).prop_map(|(kind, t, dual)| {
            let mut b = BlockData::Script {
                kind,
                text: folio_core::BlockText::from(t),
                dual,
            };
            b.canonicalize();
            b
        }),
        1 => arb_short_text().prop_map(|t| BlockData::bibliography_entry("smith2020", t)),
    ]
}

fn arb_flags() -> impl Strategy<Value = BlockFlags> {
    prop_oneof![
        5 => Just(BlockFlags::EMPTY),
        2 => Just(BlockFlags::OMITTED),
        1 => Just(BlockFlags::CRITIQUE),
        1 => Just(BlockFlags::TODO),
        1 => Just(BlockFlags::from_bits(
            BlockFlags::OMITTED.bits() | BlockFlags::TODO.bits(),
        )),
    ]
}

fn arb_annotated_block() -> impl Strategy<Value = AnnotatedBlock> {
    (arb_non_meta_block_data(), arb_flags(), any::<bool>()).prop_map(
        |(mut data, flags, with_comment)| {
            data.canonicalize();
            let mut ann = BlockAnnotations::default();
            if !flags.is_empty() {
                ann.set_flag(flags);
                if with_comment {
                    ann.push_comment(BlockComment::new(flags, "margin note"));
                }
            }
            AnnotatedBlock::annotated(data, ann)
        },
    )
}

fn make_arc_block(
    id: u64,
    generation: u64,
    mut data: BlockData,
    height_state: HeightState,
    omitted: bool,
) -> Arc<Block> {
    data.canonicalize();
    let word_count = data.count_words();
    Arc::new(Block {
        id,
        data,
        word_count,
        height_state,
        generation,
        omitted,
        transclusion_id: None,
    })
}

fn arb_sum_tree_block(id: u64) -> impl Strategy<Value = Arc<Block>> {
    (
        prop_oneof![
            14 => arb_non_meta_block_data(),
            1 => Just(BlockData::DocumentMetadata(Box::default())),
        ],
        prop_oneof![
            Just(HeightState::Estimated(24.0)),
            Just(HeightState::Measured(42.5)),
            Just(HeightState::Measured(120.0)),
            Just(HeightState::Estimated(16.0)),
        ],
        any::<bool>(),
    )
        .prop_map(move |(data, hs, omitted)| make_arc_block(id, id * 10, data, hs, omitted))
}

fn arb_block_vec(max_len: usize) -> impl Strategy<Value = Vec<Arc<Block>>> {
    (0usize..=max_len).prop_flat_map(|n| {
        (0..n)
            .map(|i| arb_sum_tree_block((i + 1) as u64))
            .collect::<Vec<_>>()
    })
}

#[derive(Debug, Clone)]
struct DocInitSpec {
    with_meta: bool,
    with_bib_tail: bool,
    blocks: Vec<AnnotatedBlock>,
    measured_mask: Vec<bool>,
}

fn arb_doc_init(max_len: usize) -> impl Strategy<Value = DocInitSpec> {
    (
        any::<bool>(),
        prop_oneof![4 => Just(false), 1 => Just(true)],
        prop::collection::vec(arb_annotated_block(), 1..=max_len),
    )
        .prop_flat_map(|(with_meta, with_bib_tail, blocks)| {
            let n = blocks.len();
            (
                Just(with_meta),
                Just(with_bib_tail),
                Just(blocks),
                prop::collection::vec(any::<bool>(), n),
            )
        })
        .prop_map(|(with_meta, with_bib_tail, blocks, measured_mask)| DocInitSpec {
            with_meta,
            with_bib_tail,
            blocks,
            measured_mask,
        })
}

fn build_doc_from_spec(spec: &DocInitSpec) -> DocumentBuffer {
    let mut all = Vec::with_capacity(spec.blocks.len() + 4);
    if spec.with_meta {
        let meta = DocumentMetadata {
            title: "Doc Title".to_owned(),
            ..Default::default()
        };
        all.push(AnnotatedBlock::plain(BlockData::DocumentMetadata(Box::new(meta))));
    }
    for blk in &spec.blocks {
        if spec.with_bib_tail && matches!(blk.data, BlockData::BibliographyEntry { .. }) {
            all.push(AnnotatedBlock::annotated(
                BlockData::text("prose"),
                blk.annotations.clone(),
            ));
        } else {
            all.push(blk.clone());
        }
    }
    if spec.with_bib_tail {
        all.push(AnnotatedBlock::plain(BlockData::heading(2, "References")));
        all.push(AnnotatedBlock::plain(BlockData::bibliography_entry(
            "doe2024",
            "Doe (2024) Title.",
        )));
    }
    let mut buf = DocumentBuffer::from_annotated_blocks(all);
    let offset = usize::from(spec.with_meta);
    for (i, &measure) in spec.measured_mask.iter().enumerate() {
        let idx = offset + i;
        if measure && idx < buf.block_count() {
            let block_gen = buf.block(idx).generation;
            let _ = buf.apply_measured_height(idx, block_gen, 48.0 + (i as f32) * 3.0);
        }
    }
    buf.check_invariants();
    buf
}

// ---------------------------------------------------------------------------
// Independent naive-Vec oracle for BlockSumTree queries
// ---------------------------------------------------------------------------

fn assert_sum_tree_matches_vec(tree: &BlockSumTree, expected: &[Arc<Block>]) {
    tree.check_invariants();
    assert_eq!(tree.len(), expected.len());
    assert_eq!(tree.is_empty(), expected.is_empty());

    for (i, exp) in expected.iter().enumerate() {
        let got = tree.get(i).expect("in-bounds block");
        assert_eq!(got, exp.as_ref(), "block mismatch at {i}");
        assert_eq!(tree.get_arc(i).as_deref(), Some(exp.as_ref()));
    }
    assert!(tree.get(expected.len()).is_none());

    let collected: Vec<&Block> = tree.iter_range(0..expected.len()).collect();
    assert_eq!(collected.len(), expected.len());
    for (got, exp) in collected.iter().zip(expected.iter()) {
        assert_eq!(*got, exp.as_ref());
    }

    assert_sum_tree_aggregates_match_vec(tree, expected);
    assert_sum_tree_structural_queries_match_vec(tree, expected);
    assert_sum_tree_geometry_matches_vec(tree, expected);
}

fn assert_sum_tree_aggregates_match_vec(tree: &BlockSumTree, expected: &[Arc<Block>]) {
    let exp_height: f64 = expected.iter().map(|b| f64::from(b.height())).sum();
    let exp_words: usize = expected.iter().map(|b| b.word_count).sum();
    let exp_non_empty: usize = expected.iter().filter(|b| b.data.is_non_empty()).count();
    let exp_unmeasured: usize = expected
        .iter()
        .filter(|b| !b.height_state.is_measured())
        .count();
    let exp_meta_count: usize = expected
        .iter()
        .filter(|b| matches!(b.data, BlockData::DocumentMetadata(_)))
        .count();
    let exp_headings: usize = expected
        .iter()
        .filter(|b| matches!(b.data, BlockData::Heading { .. }))
        .count();
    let exp_scripts: usize = expected
        .iter()
        .filter(|b| matches!(b.data, BlockData::Script { .. }))
        .count();
    let exp_scenes: usize = expected
        .iter()
        .filter(|b| {
            matches!(
                b.data,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                }
            )
        })
        .count();
    let exp_entity_tags: u32 = expected
        .iter()
        .filter(|b| b.data.contains_entity_tag_start())
        .count() as u32;
    let exp_media: usize = expected
        .iter()
        .filter(|b| matches!(b.data, BlockData::Image { .. } | BlockData::Video { .. }))
        .count();
    let exp_omitted_h: f64 = expected
        .iter()
        .filter(|b| b.omitted)
        .map(|b| f64::from(b.height()))
        .sum();

    assert!((tree.total_height() - exp_height).abs() < 1e-3);
    assert_eq!(tree.total_words(), exp_words);
    assert_eq!(tree.non_empty_blocks(), exp_non_empty);
    assert_eq!(tree.unmeasured_count(), exp_unmeasured);
    assert_eq!(tree.metadata_block_count(), exp_meta_count);
    assert_eq!(tree.heading_count(), exp_headings);
    assert_eq!(tree.script_block_count(), exp_scripts);
    assert_eq!(tree.scene_heading_count(), exp_scenes);
    assert_eq!(tree.entity_tag_block_count(), exp_entity_tags);
    assert_eq!(tree.media_block_count(), exp_media);
    assert!((tree.omitted_height_px() - exp_omitted_h).abs() < 1e-3);
}

fn assert_sum_tree_structural_queries_match_vec(tree: &BlockSumTree, expected: &[Arc<Block>]) {
    let exp_meta_idx = expected
        .iter()
        .position(|b| matches!(b.data, BlockData::DocumentMetadata(_)));
    assert_eq!(tree.metadata_block_index(), exp_meta_idx);

    let exp_bibs: Vec<usize> = expected
        .iter()
        .enumerate()
        .filter_map(|(i, b)| matches!(b.data, BlockData::BibliographyEntry { .. }).then_some(i))
        .collect();
    assert_eq!(tree.bibliography_entry_indices(), exp_bibs);

    let exp_heading_locs: Vec<(usize, u64, u8)> = expected
        .iter()
        .enumerate()
        .filter_map(|(i, b)| match b.data {
            BlockData::Heading { level, .. } => Some((i, b.id, level.clamp(1, 6))),
            _ => None,
        })
        .collect();
    assert_eq!(tree.collect_heading_locs(), exp_heading_locs);

    let exp_landmarks: Vec<(usize, u64, u8)> = expected
        .iter()
        .enumerate()
        .filter_map(|(i, b)| match b.data {
            BlockData::Heading { level, .. } => Some((i, b.id, level.clamp(1, 6))),
            BlockData::Script {
                kind: ScriptElementKind::SceneHeading,
                ..
            } => Some((i, b.id, 7)),
            _ => None,
        })
        .collect();
    assert_eq!(tree.collect_outline_landmark_locs(), exp_landmarks);

    let scene_indices: Vec<usize> = expected
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            matches!(
                b.data,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                }
            )
            .then_some(i)
        })
        .collect();
    for (n, &idx) in scene_indices.iter().enumerate() {
        assert_eq!(tree.nth_scene_heading_index(n), Some(idx));
    }
    assert_eq!(tree.nth_scene_heading_index(scene_indices.len()), None);

    let probes = sample_probe_indices(expected.len());
    for p in probes {
        let exp_unm = (p..expected.len()).find(|&i| !expected[i].height_state.is_measured());
        assert_eq!(tree.next_unmeasured_from(p), exp_unm);

        let exp_prev_h = (0..p.min(expected.len())).rev().find_map(|i| match expected[i].data {
            BlockData::Heading { level, .. } => Some((i, level.clamp(1, 6))),
            _ => None,
        });
        assert_eq!(tree.prev_heading_before(p), exp_prev_h);

        let exp_next_s = ((p + 1)..expected.len()).find(|&i| {
            matches!(
                expected[i].data,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                }
            )
        });
        assert_eq!(tree.next_scene_heading_after(p), exp_next_s);

        let exp_prev_s = (0..p.min(expected.len())).rev().find(|&i| {
            matches!(
                expected[i].data,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                }
            )
        });
        assert_eq!(tree.prev_scene_heading_before(p), exp_prev_s);
    }
    for &(h_idx, _, lvl) in &exp_heading_locs {
        let exp_end = ((h_idx + 1)..expected.len())
            .find(|&i| matches!(expected[i].data, BlockData::Heading { level, .. } if level <= lvl))
            .unwrap_or(expected.len());
        assert_eq!(tree.section_end_index(h_idx, lvl), exp_end);
    }
}

fn assert_sum_tree_geometry_matches_vec(tree: &BlockSumTree, expected: &[Arc<Block>]) {
    let probes = sample_probe_indices(expected.len());
    for &p in &probes {
        let exp_y: f64 = expected
            .iter()
            .take(p)
            .map(|b| f64::from(b.height()))
            .sum();
        assert!((tree.y_offset_of(p) - exp_y).abs() < 1e-3);

        let exp_omit_before: f64 = expected
            .iter()
            .take(p)
            .filter(|b| b.omitted)
            .map(|b| f64::from(b.height()))
            .sum();
        assert!((tree.omitted_height_before(p) - exp_omit_before).abs() < 1e-3);

        if p < expected.len() {
            let mid_y = exp_y + f64::from(expected[p].height()) * 0.5;
            assert_eq!(tree.block_at_y(mid_y), p);
            let sub: Vec<&Block> = tree.iter_range(p..expected.len()).collect();
            assert_eq!(sub.len(), expected.len() - p);
            assert_eq!(sub[0].id, expected[p].id);
        }
    }
    if expected.len() >= 2 {
        let a = expected.len() / 4;
        let b = (expected.len() * 3) / 4;
        let exp_non_omit: f64 = expected[a..b]
            .iter()
            .filter(|blk| !blk.omitted)
            .map(|blk| f64::from(blk.height()))
            .sum();
        assert!((tree.non_omitted_height_between(a, b) - exp_non_omit).abs() < 1e-3);

        let vis_top = tree.y_offset_of(a);
        let vis_h = (tree.y_offset_of(b) - vis_top).max(1.0);
        let vis = tree.visible_block_range(vis_top, vis_h);
        assert!(vis.start <= a && vis.end >= b.min(expected.len()));
    }
}

fn sample_probe_indices(n: usize) -> Vec<usize> {
    let mut pts = vec![0, n / 2, n];
    if n > 0 {
        pts.push(1.min(n));
        pts.push(n - 1);
    }
    if n > 10 {
        pts.push(n / 3);
        pts.push((n * 2) / 3);
    }
    pts.sort_unstable();
    pts.dedup();
    pts
}

// ---------------------------------------------------------------------------
// DocumentBuffer state snapshot + delta + undo/redo oracle helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct DocBlockState {
    id: u64,
    data: BlockData,
    annotations: BlockAnnotations,
    omitted: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct FullBlockMeta {
    id: u64,
    generation: u64,
    height_state: HeightState,
    data: BlockData,
    annotations: BlockAnnotations,
    omitted: bool,
}

fn normalize_transient_raw_edit(mut data: BlockData) -> BlockData {
    let raw_text = match &data {
        BlockData::Table {
            raw_edit: Some(raw),
            ..
        }
        | BlockData::Image {
            raw_edit: Some(raw),
            ..
        }
        | BlockData::Video {
            raw_edit: Some(raw),
            ..
        } => Some(raw.to_string()),
        _ => None,
    };
    if let Some(raw_text) = raw_text {
        let mut probe = data.clone();
        match &mut probe {
            BlockData::Table { raw_edit, .. }
            | BlockData::Image { raw_edit, .. }
            | BlockData::Video { raw_edit, .. } => *raw_edit = None,
            _ => {}
        }
        if probe.editable_text() == raw_text {
            data = probe;
        }
    }
    data
}

fn capture_doc_state(buf: &DocumentBuffer) -> Vec<DocBlockState> {
    (0..buf.block_count())
        .map(|i| {
            let b = buf.block(i);
            DocBlockState {
                id: b.id,
                data: normalize_transient_raw_edit(b.data.clone()),
                annotations: buf.block_annotations_or_empty(b.id).clone(),
                omitted: b.omitted,
            }
        })
        .collect()
}

fn capture_snapshot_state(snap: &DocumentSnapshot) -> Vec<DocBlockState> {
    (0..snap.block_count())
        .map(|i| {
            let b = snap.block(i);
            DocBlockState {
                id: b.id,
                data: normalize_transient_raw_edit(b.data.clone()),
                annotations: snap.block_annotations_or_empty(b.id).clone(),
                omitted: b.omitted,
            }
        })
        .collect()
}

fn capture_full_meta(buf: &DocumentBuffer) -> Vec<FullBlockMeta> {
    (0..buf.block_count())
        .map(|i| {
            let b = buf.block(i);
            FullBlockMeta {
                id: b.id,
                generation: b.generation,
                height_state: b.height_state,
                data: b.data.clone(),
                annotations: buf.block_annotations_or_empty(b.id).clone(),
                omitted: b.omitted,
            }
        })
        .collect()
}

fn assert_delta_sound(before: &DocumentSnapshot, after: &DocumentSnapshot) {
    let composed = after
        .composed_delta_since(before.version())
        .expect("single/short sequence delta must stay retained");
    match composed {
        None => {
            assert_eq!(before.version(), after.version());
            assert_eq!(capture_snapshot_state(before), capture_snapshot_state(after));
        }
        Some(delta) => assert_composed_delta_matches_snapshots(before, after, delta),
    }
}

fn assert_composed_delta_matches_snapshots(
    before: &DocumentSnapshot,
    after: &DocumentSnapshot,
    delta: ComposedBlockDelta,
) {
    assert_eq!(
        after.block_count() as isize - before.block_count() as isize,
        delta.block_shift(),
        "delta block_shift must match actual length change"
    );
    assert!(delta.start_block <= before.block_count());
    assert!(delta.old_end() <= before.block_count());
    assert!(delta.new_end() <= after.block_count());

    for i in 0..delta.start_block {
        let a = before.block(i);
        let b = after.block(i);
        assert_eq!(a.id, b.id, "prefix id changed at {i}");
        assert_eq!(a.data, b.data, "prefix data changed at {i}");
        assert_eq!(a.generation, b.generation, "prefix generation changed at {i}");
        assert_eq!(
            before.block_annotations_or_empty(a.id),
            after.block_annotations_or_empty(b.id),
            "prefix annotations changed at {i}"
        );
    }
    let shift = delta.block_shift();
    for old_i in delta.old_end()..before.block_count() {
        let new_i = (old_i as isize + shift) as usize;
        let a = before.block(old_i);
        let b = after.block(new_i);
        assert_eq!(a.id, b.id, "suffix id changed at {old_i} -> {new_i}");
        assert_eq!(a.data, b.data, "suffix data changed at {old_i} -> {new_i}");
        assert_eq!(
            a.generation, b.generation,
            "suffix generation changed at {old_i} -> {new_i}"
        );
        assert_eq!(
            before.block_annotations_or_empty(a.id),
            after.block_annotations_or_empty(b.id),
            "suffix annotations changed at {old_i} -> {new_i}"
        );
    }
}

fn assert_one_step_undo_redo_roundtrip(
    buf: &mut DocumentBuffer,
    before_snap: &DocumentSnapshot,
    before_state: &[DocBlockState],
    after_state: &[DocBlockState],
    expected_mutated: bool,
) {
    buf.check_invariants();
    assert_eq!(
        capture_snapshot_state(before_snap),
        before_state,
        "prior DocumentSnapshot must remain immutable after mutation"
    );
    let after_snap = buf.snapshot();
    assert_delta_sound(before_snap, &after_snap);

    if !expected_mutated {
        assert_eq!(buf.version(), before_snap.version(), "no-op must not bump version");
        assert_eq!(buf.undo_log_len(), 0, "no-op must not push an undo record");
        return;
    }

    assert!(buf.version() > before_snap.version(), "mutating op must bump version");
    assert_eq!(buf.undo_log_len(), 1, "atomic op must push exactly 1 undo record");
    let undo_out = buf.undo().expect("undo must succeed after mutating op");
    let _ = undo_out;
    buf.check_invariants();
    assert_eq!(
        capture_doc_state(buf),
        before_state,
        "1-step undo must restore exact ids, data, annotations, and omitted flags"
    );
    let redo_out = buf.redo().expect("redo must succeed after undo");
    let _ = redo_out;
    buf.check_invariants();
    assert_eq!(
        capture_doc_state(buf),
        after_state,
        "1-step redo must restore exact post-op ids, data, annotations, and omitted flags"
    );
}

// ---------------------------------------------------------------------------
// Property 1: BlockSumTree operations and queries vs naive Vec
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum SumTreeOp {
    Insert { idx: usize },
    Remove { idx: usize },
    Splice { start: usize, len: usize, add_count: usize },
    SplitConcat { idx: usize },
    MoveBlock { from: usize, to: usize },
    MoveBlockRange { from_start: usize, len: usize, to_start: usize },
    UpdateAt { idx: usize, toggle_omitted: bool, new_height: f32 },
    BatchHeights { indices: Vec<usize>, stale_first: bool, include_invalid: bool },
}

fn arb_sum_tree_op() -> impl Strategy<Value = SumTreeOp> {
    prop_oneof![
        2 => (0usize..=100).prop_map(|idx| SumTreeOp::Insert { idx }),
        2 => (0usize..=100).prop_map(|idx| SumTreeOp::Remove { idx }),
        2 => (0usize..=100, 0usize..=20, 0usize..=20).prop_map(|(start, len, add_count)| {
            SumTreeOp::Splice {
                start,
                len,
                add_count,
            }
        }),
        2 => (0usize..=100).prop_map(|idx| SumTreeOp::SplitConcat { idx }),
        2 => (0usize..=100, 0usize..=100).prop_map(|(from, to)| SumTreeOp::MoveBlock { from, to }),
        2 => (0usize..=100, 0usize..=25, 0usize..=100).prop_map(|(from_start, len, to_start)| {
            SumTreeOp::MoveBlockRange {
                from_start,
                len,
                to_start,
            }
        }),
        2 => (0usize..=100, any::<bool>(), 10.0f32..200.0f32).prop_map(
            |(idx, toggle_omitted, new_height)| SumTreeOp::UpdateAt {
                idx,
                toggle_omitted,
                new_height,
            },
        ),
        2 => (
            prop::collection::vec(0usize..=100, 0..=12),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(indices, stale_first, include_invalid)| SumTreeOp::BatchHeights {
                indices,
                stale_first,
                include_invalid,
            }),
    ]
}

fn apply_sum_tree_op_and_oracle(
    tree: &mut BlockSumTree,
    expected: &mut Vec<Arc<Block>>,
    op: &SumTreeOp,
    next_id: &mut u64,
) {
    let before_tree = tree.clone();
    let before_vec = expected.clone();
    let before_pin = before_tree.root_pin();

    match op {
        SumTreeOp::Insert { idx } => {
            let pos = (*idx).min(expected.len());
            let id = *next_id;
            *next_id += 1;
            let blk = make_arc_block(
                id,
                id * 10,
                BlockData::heading(((id % 6) + 1) as u8, format!("H {id}")),
                HeightState::Estimated(32.0),
                id.is_multiple_of(3),
            );
            tree.insert(pos, Arc::clone(&blk));
            expected.insert(pos, blk);
        }
        SumTreeOp::Remove { idx } => {
            let got = tree.remove(*idx);
            let exp = if *idx < expected.len() {
                Some(expected.remove(*idx))
            } else {
                None
            };
            assert_eq!(got.as_deref(), exp.as_deref());
        }
        SumTreeOp::Splice {
            start,
            len,
            add_count,
        } => {
            let n = expected.len();
            let s = (*start).min(n);
            let e = (s + *len).min(n);
            let mut added = Vec::with_capacity(*add_count);
            for k in 0..*add_count {
                let id = *next_id;
                *next_id += 1;
                let data = if k % 3 == 0 {
                    BlockData::script(ScriptElementKind::SceneHeading, format!("INT. S{id}"))
                } else if k % 3 == 1 {
                    BlockData::bibliography_entry("key", format!("Ref {id}"))
                } else {
                    BlockData::text(format!("See [[Tag{id}]] now"))
                };
                added.push(make_arc_block(
                    id,
                    id * 10,
                    data,
                    HeightState::Estimated(28.0 + (k as f32)),
                    k % 2 == 0,
                ));
            }
            tree.splice(s..e, added.clone());
            expected.splice(s..e, added);
        }
        SumTreeOp::SplitConcat { idx } => {
            let pos = (*idx).min(expected.len());
            let (left, right) = tree.split_at(pos);
            assert_sum_tree_matches_vec(&left, &expected[..pos]);
            assert_sum_tree_matches_vec(&right, &expected[pos..]);
            *tree = BlockSumTree::concat(left, right);
        }
        SumTreeOp::MoveBlock { from, to } => {
            tree.move_block(*from, *to);
            let n = expected.len();
            if *from < n && n > 1 {
                let target = (*to).min(n - 1);
                if *from != target {
                    let item = expected.remove(*from);
                    expected.insert(target, item);
                }
            }
        }
        SumTreeOp::MoveBlockRange {
            from_start,
            len,
            to_start,
        } => {
            tree.move_block_range(*from_start, *len, *to_start);
            let n = expected.len();
            if *len > 0 && *from_start < n && *from_start + *len <= n && n > *len {
                let target = (*to_start).min(n - *len);
                if *from_start != target {
                    let moved: Vec<Arc<Block>> =
                        expected.drain(*from_start..(*from_start + *len)).collect();
                    expected.splice(target..target, moved);
                }
            }
        }
        SumTreeOp::UpdateAt {
            idx,
            toggle_omitted,
            new_height,
        } => {
            let res = tree.update_at(*idx, |b| {
                if *toggle_omitted {
                    b.omitted = !b.omitted;
                }
                b.height_state = HeightState::Measured(*new_height);
                b.id
            });
            if *idx < expected.len() {
                let mut cloned = (*expected[*idx]).clone();
                if *toggle_omitted {
                    cloned.omitted = !cloned.omitted;
                }
                cloned.height_state = HeightState::Measured(*new_height);
                assert_eq!(res, Some(cloned.id));
                expected[*idx] = Arc::new(cloned);
            } else {
                assert!(res.is_none());
            }
        }
        SumTreeOp::BatchHeights {
            indices,
            stale_first,
            include_invalid,
        } => {
            apply_batch_heights_op(tree, expected, indices, *stale_first, *include_invalid);
        }
    }

    assert_sum_tree_matches_vec(tree, expected);
    assert_sum_tree_matches_vec(&before_tree, &before_vec);
    assert!(before_tree.matches_root_pin(&before_pin));
}

fn apply_batch_heights_op(
    tree: &mut BlockSumTree,
    expected: &mut [Arc<Block>],
    indices: &[usize],
    stale_first: bool,
    include_invalid: bool,
) {
    let mut entries = Vec::new();
    for (k, &raw_idx) in indices.iter().enumerate() {
        let idx = if expected.is_empty() {
            0
        } else {
            raw_idx % (expected.len() + 2)
        };
        let generation = expected
            .get(idx)
            .map_or(999, |b| if stale_first && k == 0 { b.generation + 1 } else { b.generation });
        entries.push(MeasuredHeightEntry {
            block_idx: idx,
            generation,
            height_px: 30.0 + (k as f32) * 5.0,
        });
    }
    if include_invalid {
        entries.push(MeasuredHeightEntry {
            block_idx: 0,
            generation: expected.first().map_or(0, |b| b.generation),
            height_px: f32::NAN,
        });
        entries.push(MeasuredHeightEntry {
            block_idx: 0,
            generation: expected.first().map_or(0, |b| b.generation),
            height_px: -5.0,
        });
    }

    // Naive reference model matching `normalize_height_entries` + generation check
    let mut last_by_idx: std::collections::BTreeMap<usize, MeasuredHeightEntry> =
        std::collections::BTreeMap::new();
    for &e in &entries {
        if e.block_idx < expected.len() && e.height_px.is_finite() && e.height_px >= 0.0 {
            last_by_idx.insert(e.block_idx, e);
        }
    }
    let mut exp_applied = 0usize;
    for (idx, e) in last_by_idx {
        let cur = &expected[idx];
        if cur.generation == e.generation
            && (!cur.height_state.is_measured() || (cur.height() - e.height_px).abs() >= 0.01)
        {
            let mut next = (**cur).clone();
            next.height_state = HeightState::Measured(e.height_px);
            expected[idx] = Arc::new(next);
            exp_applied += 1;
        }
    }

    match tree.with_batch_heights(&entries) {
        Some((next_tree, applied)) => {
            assert_eq!(applied, exp_applied);
            if expected.len() > 40 && applied == 1 {
                assert!(
                    tree.count_shared_nodes_with(&next_tree) >= 1,
                    "persistent path-copy must share untouched subtrees"
                );
            }
            *tree = next_tree;
        }
        None => {
            assert_eq!(exp_applied, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Property 2: Single-block DocumentBuffer transforms
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum SingleBlockTransform {
    Insert { idx: usize, data: BlockData },
    InsertMetadata,
    Delete { idx: usize },
    Duplicate { idx: usize },
    Convert { idx: usize, target: BlockType },
    Move { from: usize, to: usize },
    MoveRange { start: usize, end: usize, target_gap: usize },
    SetImage { idx: usize },
    SetVideo { idx: usize },
    UpdateMeta { idx: usize, title: String },
}

fn arb_single_block_transform() -> impl Strategy<Value = SingleBlockTransform> {
    prop_oneof![
        2 => (0usize..=55, arb_non_meta_block_data())
            .prop_map(|(idx, data)| SingleBlockTransform::Insert { idx, data }),
        1 => Just(SingleBlockTransform::InsertMetadata),
        2 => (0usize..=55).prop_map(|idx| SingleBlockTransform::Delete { idx }),
        2 => (0usize..=55).prop_map(|idx| SingleBlockTransform::Duplicate { idx }),
        3 => (0usize..=55, arb_block_type())
            .prop_map(|(idx, target)| SingleBlockTransform::Convert { idx, target }),
        3 => (0usize..=55, 0usize..=55)
            .prop_map(|(from, to)| SingleBlockTransform::Move { from, to }),
        3 => (0usize..=55, 0usize..=55, 0usize..=55).prop_map(|(a, b, target_gap)| {
            SingleBlockTransform::MoveRange {
                start: a.min(b),
                end: a.max(b),
                target_gap,
            }
        }),
        1 => (0usize..=55).prop_map(|idx| SingleBlockTransform::SetImage { idx }),
        1 => (0usize..=55).prop_map(|idx| SingleBlockTransform::SetVideo { idx }),
        1 => (0usize..=5, prop_oneof![Just("Doc Title".to_owned()), Just("Updated".to_owned())])
            .prop_map(|(idx, title)| SingleBlockTransform::UpdateMeta { idx, title }),
    ]
}

fn check_single_delete(
    buf: &mut DocumentBuffer,
    idx: usize,
    cursor: DocPos,
    before_state: &[DocBlockState],
) -> bool {
    let len = before_state.len();
    let _ = buf.delete_block(idx, cursor);
    if idx >= len {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    if len == 1 {
        assert_eq!(buf.block_count(), 1);
        assert_eq!(buf.block(0).data, BlockData::text(""));
        assert_ne!(buf.block(0).id, before_state[0].id);
        return true;
    }
    let mut exp = before_state.to_vec();
    exp.remove(idx);
    assert_eq!(capture_doc_state(buf), exp);
    true
}

fn check_single_move(
    buf: &mut DocumentBuffer,
    move_pair: (usize, usize),
    cursor: DocPos,
    before_meta: &[FullBlockMeta],
    has_meta: bool,
) -> bool {
    let (from, to) = move_pair;
    let len = before_meta.len();
    let _ = buf.move_block(from, to, cursor);
    if from >= len || len <= 1 || (has_meta && from == 0) {
        assert_eq!(capture_full_meta(buf), before_meta);
        return false;
    }
    let target = to.clamp(usize::from(has_meta), len - 1);
    if from == target {
        assert_eq!(capture_full_meta(buf), before_meta);
        return false;
    }
    let mut exp = before_meta.to_vec();
    let moved = exp.remove(from);
    exp.insert(target, moved);
    assert_eq!(capture_full_meta(buf), exp);
    true
}

fn check_single_move_range(
    buf: &mut DocumentBuffer,
    range: (usize, usize, usize),
    cursor: DocPos,
    before_meta: &[FullBlockMeta],
    has_meta: bool,
) -> bool {
    let (start, end, target_gap) = range;
    let len = before_meta.len();
    let _ = buf.move_block_range(start..end, target_gap, cursor);
    let s = start.min(len);
    let e = end.min(len).max(s);
    let span = e - s;
    let gap = target_gap.clamp(usize::from(has_meta), len);
    if span == 0 || (has_meta && s == 0) || (gap >= s && gap <= e) {
        assert_eq!(capture_full_meta(buf), before_meta);
        return false;
    }
    let to_start = if gap > e { gap - span } else { gap };
    let mut exp = before_meta.to_vec();
    let moved: Vec<FullBlockMeta> = exp.drain(s..e).collect();
    exp.splice(to_start..to_start, moved);
    assert_eq!(capture_full_meta(buf), exp);
    true
}

fn check_single_replace_data(
    buf: &mut DocumentBuffer,
    idx: usize,
    new_data: BlockData,
    before_state: &[DocBlockState],
) -> bool {
    if idx >= before_state.len() {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    let mut exp = before_state.to_vec();
    exp[idx].data = new_data;
    assert_eq!(capture_doc_state(buf), exp);
    true
}

fn check_single_duplicate(
    buf: &mut DocumentBuffer,
    idx: usize,
    cursor: DocPos,
    before_state: &[DocBlockState],
) -> bool {
    let len = before_state.len();
    let _ = buf.duplicate_block(idx, cursor);
    if idx >= len
        || matches!(
            before_state[idx].data,
            BlockData::DocumentMetadata(_) | BlockData::Transclusion { .. }
        )
    {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    let after = capture_doc_state(buf);
    assert_eq!(after.len(), len + 1);
    assert_eq!(after[..=idx], before_state[..=idx]);
    assert_eq!(after[idx + 1].data, before_state[idx].data);
    assert_ne!(after[idx + 1].id, before_state[idx].id);
    assert!(after[idx + 1].annotations.is_empty());
    assert_eq!(after[(idx + 2)..], before_state[(idx + 1)..]);
    true
}

fn check_single_insert_metadata(
    buf: &mut DocumentBuffer,
    cursor: DocPos,
    before_state: &[DocBlockState],
    has_meta: bool,
) -> bool {
    let len = before_state.len();
    let meta = DocumentMetadata {
        title: "Inserted Meta".to_owned(),
        ..Default::default()
    };
    let _ = buf.insert_block(len, BlockData::DocumentMetadata(Box::new(meta.clone())), cursor);
    if has_meta {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    let after = capture_doc_state(buf);
    assert_eq!(after.len(), len + 1);
    assert_eq!(after[0].data, BlockData::DocumentMetadata(Box::new(meta)));
    assert_eq!(after[1..], before_state[..]);
    true
}

fn run_single_block_transform_check(buf: &mut DocumentBuffer, op: &SingleBlockTransform) {
    let before_snap = buf.snapshot();
    let before_state = capture_doc_state(buf);
    let before_meta = capture_full_meta(buf);
    let len = before_state.len();
    let has_meta = before_state
        .first()
        .is_some_and(|b| matches!(b.data, BlockData::DocumentMetadata(_)));
    let cursor = DocPos::new(len / 2, 0);

    let expected_mutated = match op {
        SingleBlockTransform::Insert { idx, data } => {
            let _ = buf.insert_block(*idx, data.clone(), cursor);
            let mut canonical = data.clone();
            canonical.canonicalize();
            let ins_pos = (*idx).clamp(usize::from(has_meta), len);
            let after = capture_doc_state(buf);
            assert_eq!(after.len(), len + 1);
            assert_eq!(after[ins_pos].data, canonical);
            assert_eq!(after[..ins_pos], before_state[..ins_pos]);
            assert_eq!(after[(ins_pos + 1)..], before_state[ins_pos..]);
            true
        }
        SingleBlockTransform::InsertMetadata => {
            check_single_insert_metadata(buf, cursor, &before_state, has_meta)
        }
        SingleBlockTransform::Delete { idx } => check_single_delete(buf, *idx, cursor, &before_state),
        SingleBlockTransform::Duplicate { idx } => {
            check_single_duplicate(buf, *idx, cursor, &before_state)
        }
        SingleBlockTransform::Convert { idx, target } => {
            let _ = buf.convert_block_type(*idx, *target, cursor);
            if *idx >= len
                || *target == BlockType::DocumentMetadata
                || matches!(
                    before_state[*idx].data,
                    BlockData::DocumentMetadata(_) | BlockData::Transclusion { .. }
                )
            {
                assert_eq!(capture_doc_state(buf), before_state);
                false
            } else {
                let mut converted = before_state[*idx].data.converted_to(*target);
                converted.canonicalize();
                check_single_replace_data(buf, *idx, converted, &before_state)
            }
        }
        SingleBlockTransform::Move { from, to } => {
            check_single_move(buf, (*from, *to), cursor, &before_meta, has_meta)
        }
        SingleBlockTransform::MoveRange {
            start,
            end,
            target_gap,
        } => check_single_move_range(buf, (*start, *end, *target_gap), cursor, &before_meta, has_meta),
        SingleBlockTransform::SetImage { idx } => {
            let _ = buf.set_image_block(*idx, "new.png".to_owned(), "Alt".to_owned(), cursor);
            check_single_replace_data(
                buf,
                *idx,
                BlockData::Image {
                    alt: "Alt".to_owned(),
                    path: "new.png".to_owned(),
                    raw_edit: None,
                },
                &before_state,
            )
        }
        SingleBlockTransform::SetVideo { idx } => {
            let _ = buf.set_video_block(*idx, "new.mp4".to_owned(), "Cap".to_owned(), cursor);
            check_single_replace_data(
                buf,
                *idx,
                BlockData::Video {
                    caption: "Cap".to_owned(),
                    path: "new.mp4".to_owned(),
                    raw_edit: None,
                },
                &before_state,
            )
        }
        SingleBlockTransform::UpdateMeta { idx, title } => {
            let next = DocumentMetadata {
                title: title.clone(),
                ..Default::default()
            };
            let changed = buf.update_document_metadata(*idx, next.clone(), cursor);
            let exp_changed = *idx < len
                && matches!(&before_state[*idx].data, BlockData::DocumentMetadata(cur) if **cur != next);
            assert_eq!(changed, exp_changed);
            if exp_changed {
                check_single_replace_data(
                    buf,
                    *idx,
                    BlockData::DocumentMetadata(Box::new(next)),
                    &before_state,
                )
            } else {
                assert_eq!(capture_doc_state(buf), before_state);
                false
            }
        }
    };

    let after_state = capture_doc_state(buf);
    assert_one_step_undo_redo_roundtrip(
        buf,
        &before_snap,
        &before_state,
        &after_state,
        expected_mutated,
    );
}

// ---------------------------------------------------------------------------
// Property 3: Multi-block DocumentBuffer transforms
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum MultiBlockTransform {
    MoveBlocks { indices: Vec<usize>, target_gap: usize },
    ConvertBlocks { indices: Vec<usize>, target: BlockType },
    DuplicateBlocks { indices: Vec<usize> },
    DeleteBlocks { indices: Vec<usize> },
    ReplaceWithMetadata { indices: Vec<usize> },
}

fn arb_multi_block_transform() -> impl Strategy<Value = MultiBlockTransform> {
    let arb_indices = prop_oneof![
        3 => prop::collection::vec(0usize..=50, 0..=10),
        2 => Just(vec![0]),
        2 => (1usize..=45).prop_map(|k| vec![0, k]),
    ];
    prop_oneof![
        3 => (arb_indices.clone(), 0usize..=55)
            .prop_map(|(indices, target_gap)| MultiBlockTransform::MoveBlocks { indices, target_gap }),
        3 => (arb_indices.clone(), arb_block_type())
            .prop_map(|(indices, target)| MultiBlockTransform::ConvertBlocks { indices, target }),
        2 => arb_indices.clone().prop_map(|indices| MultiBlockTransform::DuplicateBlocks { indices }),
        3 => arb_indices.clone().prop_map(|indices| MultiBlockTransform::DeleteBlocks { indices }),
        2 => arb_indices.prop_map(|indices| MultiBlockTransform::ReplaceWithMetadata { indices }),
    ]
}

fn normalize_indices(indices: &[usize], len: usize) -> Vec<usize> {
    let mut sorted: Vec<usize> = indices.iter().copied().filter(|&i| i < len).collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
}

fn naive_managed_bib_tail_start(state: &[DocBlockState]) -> usize {
    let mut end = state.len();
    while end > 0 && matches!(state[end - 1].data, BlockData::BibliographyEntry { .. }) {
        end -= 1;
    }
    if end < state.len()
        && end > 0
        && matches!(&state[end - 1].data, BlockData::Heading { level: 2, text } if text.as_cow().trim().eq_ignore_ascii_case("references") || text.as_cow().trim().eq_ignore_ascii_case("bibliography"))
    {
        end -= 1;
    }
    end
}

fn check_multi_move_blocks(
    buf: &mut DocumentBuffer,
    indices: &[usize],
    target_gap: usize,
    before_meta: &[FullBlockMeta],
    has_meta: bool,
) -> bool {
    let len = before_meta.len();
    let cursor = DocPos::new(len / 2, 0);
    let _ = buf.move_blocks(indices, target_gap, cursor);
    let mut sorted = normalize_indices(indices, len);
    if has_meta {
        sorted.retain(|&i| i != 0);
    }
    if sorted.is_empty() || len <= 1 {
        assert_eq!(capture_full_meta(buf), before_meta);
        return false;
    }
    let gap = target_gap.clamp(usize::from(has_meta), len);
    let sel: HashSet<usize> = sorted.iter().copied().collect();
    let mut exp = Vec::with_capacity(len);
    for (i, item) in before_meta.iter().enumerate() {
        if i < gap && !sel.contains(&i) {
            exp.push(item.clone());
        }
    }
    for &i in &sorted {
        exp.push(before_meta[i].clone());
    }
    for (i, item) in before_meta.iter().enumerate() {
        if i >= gap && !sel.contains(&i) {
            exp.push(item.clone());
        }
    }
    assert_eq!(capture_full_meta(buf), exp);
    exp != before_meta
}

fn check_multi_convert_blocks(
    buf: &mut DocumentBuffer,
    indices: &[usize],
    target: BlockType,
    before_meta: &[FullBlockMeta],
    has_meta: bool,
) -> bool {
    let len = before_meta.len();
    let cursor = DocPos::new(len / 2, 0);
    let _ = buf.convert_blocks_type(indices, target, cursor);
    let mut sorted = normalize_indices(indices, len);
    if has_meta {
        sorted.retain(|&i| i != 0);
    }
    sorted.retain(|&i| !matches!(before_meta[i].data, BlockData::Transclusion { .. }));
    if sorted.is_empty() || target == BlockType::DocumentMetadata {
        assert_eq!(capture_full_meta(buf), before_meta);
        return false;
    }
    let first = sorted[0];
    let last = sorted[sorted.len() - 1];
    let sel: HashSet<usize> = sorted.into_iter().collect();
    let after_meta = capture_full_meta(buf);
    assert_eq!(after_meta.len(), len);
    for (i, before) in before_meta.iter().enumerate() {
        if i < first || i > last {
            assert_eq!(
                &after_meta[i], before,
                "block {i} outside converted span must keep exact generation and height_state"
            );
        } else if sel.contains(&i) {
            let mut c = before.data.converted_to(target);
            c.canonicalize();
            assert_eq!(after_meta[i].id, before.id);
            assert_eq!(after_meta[i].data, c);
            assert_eq!(after_meta[i].annotations, before.annotations);
            assert_eq!(after_meta[i].omitted, before.omitted);
        } else {
            assert_eq!(after_meta[i].id, before.id);
            assert_eq!(after_meta[i].data, before.data);
            assert_eq!(after_meta[i].annotations, before.annotations);
            assert_eq!(after_meta[i].omitted, before.omitted);
        }
    }
    true
}

fn check_multi_duplicate_blocks(
    buf: &mut DocumentBuffer,
    indices: &[usize],
    before_state: &[DocBlockState],
) -> bool {
    let len = before_state.len();
    let cursor = DocPos::new(len / 2, 0);
    let _ = buf.duplicate_blocks(indices, cursor);
    let sorted = normalize_indices(indices, len);
    let copies: Vec<BlockData> = sorted
        .iter()
        .filter_map(|&i| {
            let d = &before_state[i].data;
            (!matches!(
                d,
                BlockData::DocumentMetadata(_)
                    | BlockData::Transclusion { .. }
                    | BlockData::BibliographyEntry { .. }
            ))
            .then(|| d.clone())
        })
        .collect();
    if sorted.is_empty() || copies.is_empty() {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    let insert_at = sorted[sorted.len() - 1] + 1;
    let after = capture_doc_state(buf);
    assert_eq!(after.len(), len + copies.len());
    assert_eq!(after[..insert_at], before_state[..insert_at]);
    let old_ids: HashSet<u64> = before_state.iter().map(|b| b.id).collect();
    for (k, exp_data) in copies.iter().enumerate() {
        let dup = &after[insert_at + k];
        assert_eq!(&dup.data, exp_data);
        assert!(!old_ids.contains(&dup.id));
        assert!(dup.annotations.is_empty());
    }
    assert_eq!(after[(insert_at + copies.len())..], before_state[insert_at..]);
    true
}

fn check_multi_delete_blocks(
    buf: &mut DocumentBuffer,
    indices: &[usize],
    before_state: &[DocBlockState],
) -> bool {
    let len = before_state.len();
    let cursor = DocPos::new(len / 2, 0);
    let _ = buf.delete_blocks(indices, cursor);
    let mut sorted = normalize_indices(indices, len);
    sorted.retain(|&i| !matches!(before_state[i].data, BlockData::BibliographyEntry { .. }));
    if sorted.is_empty() {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    if sorted.len() >= len {
        let after = capture_doc_state(buf);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].data, BlockData::text(""));
        assert!(after[0].annotations.is_empty());
        return true;
    }
    let sel: HashSet<usize> = sorted.iter().copied().collect();
    let user_end = naive_managed_bib_tail_start(before_state);
    let leaves_no_user = user_end > 0 && (0..user_end).all(|i| sel.contains(&i));
    let kept_old: Vec<DocBlockState> = before_state
        .iter()
        .enumerate()
        .filter(|(i, _)| !sel.contains(i))
        .map(|(_, b)| b.clone())
        .collect();
    let after = capture_doc_state(buf);
    if leaves_no_user {
        assert_eq!(after.len(), kept_old.len() + 1);
        assert_eq!(after[0].data, BlockData::text(""));
        assert_eq!(after[1..], kept_old[..]);
    } else {
        assert_eq!(after, kept_old);
    }
    true
}

fn check_multi_replace_with_metadata(
    buf: &mut DocumentBuffer,
    indices: &[usize],
    before_state: &[DocBlockState],
    has_meta: bool,
) -> bool {
    let len = before_state.len();
    let cursor = DocPos::new(len / 2, 0);
    let _ = buf.replace_blocks_with_metadata(indices, cursor);
    let sorted = normalize_indices(indices, len);
    if sorted.is_empty() || has_meta {
        assert_eq!(capture_doc_state(buf), before_state);
        return false;
    }
    let sel: HashSet<usize> = sorted.into_iter().collect();
    let kept: Vec<DocBlockState> = before_state
        .iter()
        .enumerate()
        .filter(|(i, _)| !sel.contains(i))
        .map(|(_, b)| b.clone())
        .collect();
    let after = capture_doc_state(buf);
    assert_eq!(after.len(), kept.len() + 1);
    assert_eq!(after[0].data, BlockData::DocumentMetadata(Box::default()));
    assert_eq!(after[1..], kept[..]);
    true
}

fn run_multi_block_transform_check(buf: &mut DocumentBuffer, op: &MultiBlockTransform) {
    let before_snap = buf.snapshot();
    let before_state = capture_doc_state(buf);
    let before_meta = capture_full_meta(buf);
    let has_meta = before_state
        .first()
        .is_some_and(|b| matches!(b.data, BlockData::DocumentMetadata(_)));

    let expected_mutated = match op {
        MultiBlockTransform::MoveBlocks {
            indices,
            target_gap,
        } => check_multi_move_blocks(buf, indices, *target_gap, &before_meta, has_meta),
        MultiBlockTransform::ConvertBlocks { indices, target } => {
            check_multi_convert_blocks(buf, indices, *target, &before_meta, has_meta)
        }
        MultiBlockTransform::DuplicateBlocks { indices } => {
            check_multi_duplicate_blocks(buf, indices, &before_state)
        }
        MultiBlockTransform::DeleteBlocks { indices } => {
            check_multi_delete_blocks(buf, indices, &before_state)
        }
        MultiBlockTransform::ReplaceWithMetadata { indices } => {
            check_multi_replace_with_metadata(buf, indices, &before_state, has_meta)
        }
    };

    let after_state = capture_doc_state(buf);
    assert_one_step_undo_redo_roundtrip(
        buf,
        &before_snap,
        &before_state,
        &after_state,
        expected_mutated,
    );
}

// ---------------------------------------------------------------------------
// Property 4 & 5: Structural editing transforms & multi-step sequences
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum StructuralEditOp {
    SmartEnter { block_idx: usize, at_end: bool, at_start: bool },
    SmartBackspace { block_idx: usize, offset_zero: bool },
    SmartDeleteForward { block_idx: usize, at_end: bool },
    CrossBlockReplace { a_idx: usize, b_idx: usize, text: String },
    ToggleOmitted { block_idx: usize },
    Single(SingleBlockTransform),
    Multi(MultiBlockTransform),
}

fn arb_structural_edit_op() -> impl Strategy<Value = StructuralEditOp> {
    prop_oneof![
        3 => (0usize..=45, any::<bool>(), any::<bool>()).prop_map(
            |(block_idx, at_end, at_start)| StructuralEditOp::SmartEnter {
                block_idx,
                at_end,
                at_start,
            },
        ),
        3 => (0usize..=45, any::<bool>()).prop_map(|(block_idx, offset_zero)| {
            StructuralEditOp::SmartBackspace {
                block_idx,
                offset_zero,
            }
        }),
        2 => (0usize..=45, any::<bool>()).prop_map(|(block_idx, at_end)| {
            StructuralEditOp::SmartDeleteForward { block_idx, at_end }
        }),
        3 => (
            0usize..=45,
            0usize..=45,
            prop_oneof![
                Just(String::new()),
                Just("inline".to_owned()),
                Just("first\nsecond\nthird".to_owned()),
                Just("# Heading\n\nBody".to_owned()),
            ],
        )
            .prop_map(|(a_idx, b_idx, text)| StructuralEditOp::CrossBlockReplace {
                a_idx,
                b_idx,
                text,
            }),
        1 => (0usize..=45).prop_map(|block_idx| StructuralEditOp::ToggleOmitted { block_idx }),
        3 => arb_single_block_transform().prop_map(StructuralEditOp::Single),
        3 => arb_multi_block_transform().prop_map(StructuralEditOp::Multi),
    ]
}

fn pick_pos(buf: &DocumentBuffer, raw_idx: usize, at_start: bool, at_end: bool) -> DocPos {
    let b = raw_idx % buf.block_count();
    let len = buf.block_text_len(b);
    let off = if at_start {
        0
    } else if at_end {
        len
    } else {
        buf.block(b).data.floor_char_boundary(len / 2)
    };
    DocPos::new(b, off)
}

fn apply_structural_edit_op(buf: &mut DocumentBuffer, op: &StructuralEditOp) {
    match op {
        StructuralEditOp::SmartEnter {
            block_idx,
            at_end,
            at_start,
        } => {
            let pos = pick_pos(buf, *block_idx, *at_start, *at_end);
            let _ = buf.smart_enter(pos, None);
        }
        StructuralEditOp::SmartBackspace {
            block_idx,
            offset_zero,
        } => {
            let pos = pick_pos(buf, *block_idx, *offset_zero, !*offset_zero);
            let _ = buf.smart_backspace(pos, None);
        }
        StructuralEditOp::SmartDeleteForward { block_idx, at_end } => {
            let pos = pick_pos(buf, *block_idx, !*at_end, *at_end);
            let _ = buf.smart_delete_forward(pos, None);
        }
        StructuralEditOp::CrossBlockReplace { a_idx, b_idx, text } => {
            let p1 = pick_pos(buf, *a_idx, false, false);
            let p2 = pick_pos(buf, *b_idx, false, true);
            let (s, e) = if p1 <= p2 { (p1, p2) } else { (p2, p1) };
            let _ = buf.replace_range(s..e, text, s);
        }
        StructuralEditOp::ToggleOmitted { block_idx } => {
            let b = *block_idx % buf.block_count();
            let _ = buf.toggle_block_flag(b, BlockFlags::OMITTED, DocPos::new(b, 0));
        }
        StructuralEditOp::Single(s) => apply_single_without_oracle(buf, s),
        StructuralEditOp::Multi(m) => apply_multi_without_oracle(buf, m),
    }
}

fn apply_single_without_oracle(buf: &mut DocumentBuffer, op: &SingleBlockTransform) {
    let cursor = DocPos::new(buf.block_count() / 2, 0);
    match op {
        SingleBlockTransform::Insert { idx, data } => {
            let _ = buf.insert_block(*idx, data.clone(), cursor);
        }
        SingleBlockTransform::InsertMetadata => {
            let _ = buf.insert_block(0, BlockData::DocumentMetadata(Box::default()), cursor);
        }
        SingleBlockTransform::Delete { idx } => {
            let _ = buf.delete_block(*idx, cursor);
        }
        SingleBlockTransform::Duplicate { idx } => {
            let _ = buf.duplicate_block(*idx, cursor);
        }
        SingleBlockTransform::Convert { idx, target } => {
            let _ = buf.convert_block_type(*idx, *target, cursor);
        }
        SingleBlockTransform::Move { from, to } => {
            let _ = buf.move_block(*from, *to, cursor);
        }
        SingleBlockTransform::MoveRange {
            start,
            end,
            target_gap,
        } => {
            let _ = buf.move_block_range(*start..*end, *target_gap, cursor);
        }
        SingleBlockTransform::SetImage { idx } => {
            let _ = buf.set_image_block(*idx, "a.png".to_owned(), "A".to_owned(), cursor);
        }
        SingleBlockTransform::SetVideo { idx } => {
            let _ = buf.set_video_block(*idx, "a.mp4".to_owned(), "V".to_owned(), cursor);
        }
        SingleBlockTransform::UpdateMeta { idx, title } => {
            let next = DocumentMetadata {
                title: title.clone(),
                ..Default::default()
            };
            let _ = buf.update_document_metadata(*idx, next, cursor);
        }
    }
}

fn apply_multi_without_oracle(buf: &mut DocumentBuffer, op: &MultiBlockTransform) {
    let cursor = DocPos::new(buf.block_count() / 2, 0);
    match op {
        MultiBlockTransform::MoveBlocks {
            indices,
            target_gap,
        } => {
            let _ = buf.move_blocks(indices, *target_gap, cursor);
        }
        MultiBlockTransform::ConvertBlocks { indices, target } => {
            let _ = buf.convert_blocks_type(indices, *target, cursor);
        }
        MultiBlockTransform::DuplicateBlocks { indices } => {
            let _ = buf.duplicate_blocks(indices, cursor);
        }
        MultiBlockTransform::DeleteBlocks { indices } => {
            let _ = buf.delete_blocks(indices, cursor);
        }
        MultiBlockTransform::ReplaceWithMetadata { indices } => {
            let _ = buf.replace_blocks_with_metadata(indices, cursor);
        }
    }
}

// ---------------------------------------------------------------------------
// Proptest entry points
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_sum_tree_structural_ops_and_all_queries_match_naive_vec(
        initial in arb_block_vec(80),
        chunk_cuts in prop::collection::vec(0usize..=80, 1..=6),
        ops in prop::collection::vec(arb_sum_tree_op(), 1..=10),
    ) {
        let mut expected = initial.clone();
        let mut tree = BlockSumTree::from_blocks(initial.clone());
        assert_sum_tree_matches_vec(&tree, &expected);

        // Differential check for parallel `from_block_chunks` with arbitrary small/empty chunks
        let mut cuts: Vec<usize> = chunk_cuts.into_iter().map(|c| c.min(expected.len())).collect();
        cuts.sort_unstable();
        let mut chunks = Vec::new();
        let mut prev = 0usize;
        for c in cuts {
            chunks.push(expected[prev..c].to_vec());
            prev = c;
        }
        chunks.push(expected[prev..].to_vec());
        let chunked_tree = BlockSumTree::from_block_chunks(chunks);
        assert_sum_tree_matches_vec(&chunked_tree, &expected);

        let mut next_id = (expected.len() as u64) + 100;
        for op in &ops {
            apply_sum_tree_op_and_oracle(&mut tree, &mut expected, op, &mut next_id);
        }
    }

    #[test]
    fn pbt_document_single_block_transforms_match_naive_vec_and_undo_redo(
        init in arb_doc_init(45),
        op in arb_single_block_transform(),
    ) {
        let mut buf = build_doc_from_spec(&init);
        run_single_block_transform_check(&mut buf, &op);
    }

    #[test]
    fn pbt_document_multi_block_transforms_match_naive_vec_and_undo_redo(
        init in arb_doc_init(45),
        op in arb_multi_block_transform(),
    ) {
        let mut buf = build_doc_from_spec(&init);
        run_multi_block_transform_check(&mut buf, &op);
    }

    #[test]
    fn pbt_document_structural_editing_transforms_preserve_invariants_deltas_and_undo_redo(
        init in arb_doc_init(40),
        op in arb_structural_edit_op(),
    ) {
        let mut buf = build_doc_from_spec(&init);
        let before_snap = buf.snapshot();
        let before_state = capture_doc_state(&buf);
        apply_structural_edit_op(&mut buf, &op);
        buf.check_invariants();
        let after_snap = buf.snapshot();
        let after_state = capture_doc_state(&buf);
        assert_eq!(capture_snapshot_state(&before_snap), before_state);
        assert_delta_sound(&before_snap, &after_snap);

        let mutated = buf.version() != before_snap.version();
        if mutated {
            let steps = buf.undo_log_len();
            assert!(steps >= 1);
            for _ in 0..steps {
                assert!(buf.undo().is_some());
                buf.check_invariants();
            }
            assert_eq!(capture_doc_state(&buf), before_state);
            for _ in 0..steps {
                assert!(buf.redo().is_some());
                buf.check_invariants();
            }
            assert_eq!(capture_doc_state(&buf), after_state);
        } else {
            assert_eq!(after_state, before_state);
        }
    }

    #[test]
    fn pbt_document_mixed_transform_sequences_unwind_and_replay_losslessly(
        init in arb_doc_init(42),
        ops in prop::collection::vec(arb_structural_edit_op(), 3..=9),
    ) {
        let mut buf = build_doc_from_spec(&init);
        let initial_snap = buf.snapshot();
        let mut checkpoints: Vec<(Vec<DocBlockState>, usize)> =
            vec![(capture_doc_state(&buf), 0)];

        for op in &ops {
            let prev_snap = buf.snapshot();
            let prev_undo_len = buf.undo_log_len();
            apply_structural_edit_op(&mut buf, op);
            buf.check_invariants();
            assert_delta_sound(&prev_snap, &buf.snapshot());

            // Exercise off-thread TreeWriteback height rebase across concurrent tree transforms
            let entries: Vec<MeasuredHeightEntry> = (0..prev_snap.block_count())
                .step_by(3)
                .map(|idx| MeasuredHeightEntry {
                    block_idx: idx,
                    generation: prev_snap.block(idx).generation,
                    height_px: 55.0 + (idx as f32),
                })
                .collect();
            let candidate_tree = prev_snap.tree().with_batch_heights(&entries).map(|(t, _)| t);
            let wb = TreeWriteback {
                doc_id: 1,
                base_buffer_id: prev_snap.buffer_id(),
                base_version: prev_snap.version(),
                base_root: prev_snap.root_pin(),
                candidate_tree,
                candidate_next_id: prev_snap.next_id(),
                candidate_delta: None,
                patch: TreePatch::SetHeights { entries },
            };
            let ver_before_wb = buf.version();
            let _ = buf.apply_tree_writeback(wb);
            assert_eq!(
                buf.version(),
                ver_before_wb,
                "DerivedLayout height writeback must never bump content version"
            );
            buf.check_invariants();

            let added_undo_steps = buf.undo_log_len() - prev_undo_len;
            if added_undo_steps > 0 {
                checkpoints.push((capture_doc_state(&buf), added_undo_steps));
            }
        }

        // Whole-sequence composed delta from initial snapshot to final snapshot must remain sound
        assert_delta_sound(&initial_snap, &buf.snapshot());

        // Unwind every recorded checkpoint via undo() back to initial state
        let mut step_counts = Vec::new();
        for window in checkpoints.windows(2).rev() {
            let (prev_state, _) = &window[0];
            let (_, steps) = &window[1];
            step_counts.push(*steps);
            for _ in 0..*steps {
                assert!(buf.undo().is_some());
                buf.check_invariants();
            }
            assert_eq!(&capture_doc_state(&buf), prev_state);
        }

        // Replay every checkpoint via redo() back to final state
        for (idx, steps) in step_counts.into_iter().rev().enumerate() {
            for _ in 0..steps {
                assert!(buf.redo().is_some());
                buf.check_invariants();
            }
            assert_eq!(&capture_doc_state(&buf), &checkpoints[idx + 1].0);
        }
    }

    #[test]
    fn pbt_sum_tree_multi_level_height_ge_2_split_concat_splice_and_moves(
        base_len in 800usize..=1050,
        split_idx in 0usize..=1050,
        move_from in 0usize..=1050,
        move_len in 1usize..=80,
        move_to in 0usize..=1050,
        splice_start in 0usize..=1050,
        splice_del in 0usize..=60,
        splice_ins in 0usize..=40,
    ) {
        let mut expected: Vec<Arc<Block>> = (0..base_len)
            .map(|i| {
                let id = (i + 1) as u64;
                let data = match i % 5 {
                    0 => BlockData::heading(((i % 6) + 1) as u8, format!("H{i}")),
                    1 => BlockData::script(ScriptElementKind::SceneHeading, format!("INT. S{i}")),
                    2 => BlockData::bibliography_entry("k", format!("Bib {i}")),
                    3 => BlockData::text(format!("Body [[E{i}]] {i}")),
                    _ => BlockData::text(format!("Plain {i}")),
                };
                make_arc_block(
                    id,
                    id * 10,
                    data,
                    if i % 4 == 0 {
                        HeightState::Measured(36.0)
                    } else {
                        HeightState::Estimated(24.0)
                    },
                    i % 7 == 0,
                )
            })
            .collect();
        let mut tree = BlockSumTree::from_blocks(expected.clone());
        let mut next_id = (base_len as u64) + 100;

        // 1. Deep split (height 2 vs height 0/1) + concat round-trip
        let s_idx = split_idx.min(expected.len());
        let (left, right) = tree.split_at(s_idx);
        left.check_invariants();
        right.check_invariants();
        assert_eq!(left.len(), s_idx);
        assert_eq!(right.len(), expected.len() - s_idx);
        tree = BlockSumTree::concat(left, right);
        assert_sum_tree_matches_vec(&tree, &expected);

        // 2. Single-block insert at extreme ends (forces height 2 + height 0 push_left / push_right)
        for &pos in &[0usize, expected.len()] {
            let id = next_id;
            next_id += 1;
            let blk = make_arc_block(
                id,
                id * 10,
                BlockData::text(format!("Edge {id}")),
                HeightState::Estimated(24.0),
                false,
            );
            tree.insert(pos, Arc::clone(&blk));
            expected.insert(pos, blk);
        }
        assert_sum_tree_matches_vec(&tree, &expected);

        // 3. Cross-subtree range move across height-2 internal nodes
        let n = expected.len();
        let from = move_from % n;
        let len = move_len.min(n - from);
        let to = move_to % n;
        apply_sum_tree_op_and_oracle(
            &mut tree,
            &mut expected,
            &SumTreeOp::MoveBlockRange {
                from_start: from,
                len,
                to_start: to,
            },
            &mut next_id,
        );

        // 4. Multi-leaf splice across height-2 tree
        let s_start = splice_start % expected.len();
        apply_sum_tree_op_and_oracle(
            &mut tree,
            &mut expected,
            &SumTreeOp::Splice {
                start: s_start,
                len: splice_del,
                add_count: splice_ins,
            },
            &mut next_id,
        );
    }
}

#[test]
fn f15_document_buffer_and_snapshot_track_media_block_count_across_edits_and_undo() {
    let mut doc = DocumentBuffer::from_markdown("# Essay\n\nPure prose paragraph.\n");
    assert_eq!(doc.media_block_count(), 0);
    assert_eq!(doc.snapshot().media_block_count(), 0);

    // Insert an image block and a video block.
    let _ = doc.insert_block(
        1,
        BlockData::Image {
            alt: "Fig 1".into(),
            path: "fig1.png".into(),
            raw_edit: None,
        },
        DocPos::new(1, 0),
    );
    let snap_one = doc.snapshot();
    assert_eq!(doc.media_block_count(), 1);
    assert_eq!(snap_one.media_block_count(), 1);

    let _ = doc.insert_block(
        2,
        BlockData::Video {
            caption: "Demo".into(),
            path: "demo.mp4".into(),
            raw_edit: None,
        },
        DocPos::new(2, 0),
    );
    assert_eq!(doc.media_block_count(), 2);
    assert_eq!(doc.snapshot().media_block_count(), 2);
    assert_eq!(snap_one.media_block_count(), 1);
    doc.check_invariants();

    // Convert image block to Text -> count drops to 1; delete video -> drops to 0.
    let _ = doc.convert_block_type(1, BlockType::Text, DocPos::new(1, 0));
    assert_eq!(doc.media_block_count(), 1);
    let _ = doc.delete_block(2, DocPos::new(2, 0));
    assert_eq!(doc.media_block_count(), 0);
    doc.check_invariants();

    // Undo restores video (1) and image (2).
    assert!(doc.undo().is_some());
    assert_eq!(doc.media_block_count(), 1);
    assert!(doc.undo().is_some());
    assert_eq!(doc.media_block_count(), 2);
    doc.check_invariants();
}
