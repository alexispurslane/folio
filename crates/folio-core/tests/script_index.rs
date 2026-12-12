//! Tier 1 (unit) + Level 2 (differential proptest) + performance tests for `ScriptIndexWorker`,
//! `SharedScriptIndexCache`, pure canonicalizers, next-speaker prediction, and semantic
//! character renaming.

use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, ScriptElementKind,
    ScriptIndexSnapshot, ScriptIndexWorker, SharedDocument, SharedScriptIndexCache,
    canonical_character_name, compute_script_index_uncached, find_action_character_mentions,
    parse_scene_heading, plan_character_rename,
};
use proptest::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[test]
fn canonical_character_name_strips_extensions_trims_and_uppercases() {
    assert_eq!(
        canonical_character_name("MARA"),
        ("MARA".into(), None)
    );
    assert_eq!(
        canonical_character_name("  mara  "),
        ("MARA".into(), None)
    );
    assert_eq!(
        canonical_character_name("MARA (V.O.)"),
        ("MARA".into(), Some("(V.O.)".into()))
    );
    assert_eq!(
        canonical_character_name("Mara (CONT'D)"),
        ("MARA".into(), Some("(CONT'D)".into()))
    );
    assert_eq!(
        canonical_character_name("  Dr.  Elias (O.S.) (CONT'D) "),
        ("DR. ELIAS".into(), Some("(O.S.) (CONT'D)".into()))
    );
    assert_eq!(
        canonical_character_name("JONAH (PRE-LAP)"),
        ("JONAH".into(), Some("(PRE-LAP)".into()))
    );
    assert_eq!(canonical_character_name("   "), (String::new(), None));
}

#[test]
fn parse_scene_heading_extracts_intro_location_and_time_of_day() {
    assert_eq!(
        parse_scene_heading("INT. COFFEE SHOP - DAY"),
        ("INT.".into(), "COFFEE SHOP".into(), Some("DAY".into()))
    );
    assert_eq!(
        parse_scene_heading("ext. rainy street - night"),
        ("EXT.".into(), "RAINY STREET".into(), Some("NIGHT".into()))
    );
    assert_eq!(
        parse_scene_heading("INT./EXT. SEDAN – CONTINUOUS"),
        ("INT./EXT.".into(), "SEDAN".into(), Some("CONTINUOUS".into()))
    );
    assert_eq!(
        parse_scene_heading("I/E. BACK PORCH — DUSK"),
        ("I/E.".into(), "BACK PORCH".into(), Some("DUSK".into()))
    );
    assert_eq!(
        parse_scene_heading("INT. CHECK-IN DESK - MORNING"),
        ("INT.".into(), "CHECK-IN DESK".into(), Some("MORNING".into()))
    );
    assert_eq!(
        parse_scene_heading("EXT. HARBOR"),
        ("EXT.".into(), "HARBOR".into(), None)
    );
    assert_eq!(
        parse_scene_heading("FLASHBACK - ROOFTOP"),
        (String::new(), "FLASHBACK".into(), Some("ROOFTOP".into()))
    );
}

fn build_multi_scene_script() -> DocumentBuffer {
    DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY"), // 0
        BlockData::script(ScriptElementKind::Action, "Rain taps the glass."),  // 1
        BlockData::script(ScriptElementKind::Character, "ELENA"),              // 2
        BlockData::script(ScriptElementKind::Dialogue, "Table for two."),      // 3 (3 words)
        BlockData::script(ScriptElementKind::Character, "MARA"),               // 4
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),      // 5
        BlockData::script(ScriptElementKind::Dialogue, "We must go now."),     // 6 (4 words)
        BlockData::script(ScriptElementKind::Character, "JONAH (O.S.)"),       // 7
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),               // 8 (1 word)
        BlockData::script(ScriptElementKind::Action, "Silence."),              // 9
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. CAFE - NIGHT"), // 10
        BlockData::script(ScriptElementKind::Character, "Mara (CONT'D)"),      // 11
        BlockData::script(ScriptElementKind::Dialogue, "Too late."),           // 12 (2 words)
        BlockData::script(ScriptElementKind::SceneHeading, "INT./EXT. SEDAN - NIGHT"), // 13
        BlockData::script(ScriptElementKind::Character, "JONAH"),              // 14
        BlockData::script(ScriptElementKind::Dialogue, "Drive faster now."),   // 15 (3 words)
    ])
}

#[test]
fn script_index_worker_aggregates_cast_and_locations() {
    let doc = build_multi_scene_script();
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedScriptIndexCache::new());
    let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    hub.activate_document(42, doc.snapshot(), 0..16);
    worker.wait_idle();

    let snap = cache.snapshot();
    assert_eq!(snap.doc_id, 42);
    assert!(snap.revision >= 1);
    assert_eq!(cache.full_sweep_count(), 1);

    let names: Vec<&str> = snap
        .characters
        .iter()
        .map(|c| c.canonical_name.as_str())
        .collect();
    assert_eq!(names, vec!["ELENA", "JONAH", "MARA"]);

    let mara = &snap.characters[2];
    assert_eq!(
        (
            mara.line_count,
            mara.word_count,
            mara.scene_count,
            mara.first_block_idx,
            mara.last_block_idx,
        ),
        (2, 6, 2, 4, 12)
    );
    assert_eq!(mara.character_block_indices, vec![4, 11]);

    let jonah = &snap.characters[1];
    assert_eq!(
        (jonah.line_count, jonah.word_count, jonah.scene_count),
        (2, 4, 2)
    );
    assert_eq!(jonah.character_block_indices, vec![7, 14]);

    assert_eq!(snap.locations.len(), 2);
    assert_eq!(
        (
            snap.locations[0].name.as_str(),
            snap.locations[0].int_count,
            snap.locations[0].ext_count,
        ),
        ("CAFE", 1, 1)
    );
    assert_eq!(snap.locations[0].scene_indices, vec![0, 10]);
    assert_eq!(
        (
            snap.locations[1].name.as_str(),
            snap.locations[1].int_count,
            snap.locations[1].ext_count,
        ),
        ("SEDAN", 1, 1)
    );
    assert_eq!(snap.locations[1].scene_indices, vec![13]);
}

#[test]
fn script_index_predict_next_character_ranks_alternating_speaker_first() {
    let doc = build_multi_scene_script();
    let snap = compute_script_index_uncached(42, &doc.snapshot());

    // After ELENA -> MARA -> JONAH in scene 1: alternating speaker MARA ranks FIRST,
    // then most recent speaker JONAH, then earlier scene speaker ELENA.
    assert_eq!(
        snap.predict_next_character(9),
        vec!["MARA".to_owned(), "JONAH".to_owned(), "ELENA".to_owned()]
    );

    // Immediately after SceneHeading at block 10 (before Mara speaks in scene 2):
    // zero speakers in current scene yet -> falls back to cast sorted by frequency/name.
    let after_new_scene = snap.predict_next_character(11);
    assert_eq!(
        after_new_scene,
        vec!["JONAH".to_owned(), "MARA".to_owned(), "ELENA".to_owned()]
    );
}

#[test]
fn semantic_character_rename_updates_cues_preserving_extensions_and_opt_in_action_only() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. OFFICE - DAY"),
        BlockData::script(
            ScriptElementKind::Action,
            "Elias opens the door. ELIAS nods. Eliasian art hangs nearby.",
        ),
        BlockData::script(ScriptElementKind::Character, "ELIAS (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Elias was never here."),
        BlockData::script(ScriptElementKind::Action, "Later, Elias leaves."),
        BlockData::script(ScriptElementKind::Character, "Elias (CONT'D)"),
        BlockData::script(ScriptElementKind::Dialogue, "Goodbye."),
    ]);

    let snap = doc.snapshot();
    let mentions = find_action_character_mentions(&snap, "ELIAS");
    // Block 1 has "Elias" and "ELIAS" (NOT "Eliasian"); Block 4 has "Elias".
    assert_eq!(mentions.len(), 3);
    assert_eq!(mentions[0].block_idx, 1);
    assert_eq!(mentions[1].block_idx, 1);
    assert_eq!(mentions[2].block_idx, 4);
    assert!(!mentions[0].snippet.is_empty());

    // Opt in ONLY block 1, excluding block 4 (protects homonyms like MAY/BILL in excluded action blocks).
    let mut included = HashSet::new();
    included.insert(1usize);

    let plan = plan_character_rename(&snap, "ELIAS", "JONAH", &included);
    assert!(!plan.is_empty());

    let outcome = doc.apply_text_replacements(&plan, DocPos::ZERO);
    assert!(outcome.version > snap.version);
    doc.check_invariants();

    assert_eq!(
        doc.block(1).data.editable_text(),
        "Jonah opens the door. JONAH nods. Eliasian art hangs nearby."
    );
    assert_eq!(doc.block(2).data.editable_text(), "JONAH (V.O.)");
    // Dialogue must NEVER be touched by semantic character rename.
    assert_eq!(doc.block(3).data.editable_text(), "Elias was never here.");
    // Excluded action block 4 must remain untouched.
    assert_eq!(doc.block(4).data.editable_text(), "Later, Elias leaves.");
    assert_eq!(doc.block(5).data.editable_text(), "JONAH (CONT'D)");

    // Single atomic undo restores everything cleanly.
    doc.undo().expect("single undo restores rename");
    assert_eq!(doc.block(2).data.editable_text(), "ELIAS (V.O.)");
    assert_eq!(
        doc.block(1).data.editable_text(),
        "Elias opens the door. ELIAS nods. Eliasian art hangs nearby."
    );
}

#[test]
fn prose_documents_skip_worker_with_zero_sweeps_and_script_to_prose_clears_snapshot() {
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedScriptIndexCache::new());
    let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("# Essay\n\nJust ordinary prose paragraphs here."),
        Arc::clone(&hub),
    );
    hub.activate_document(1, shared.snapshot(), 0..2);

    for i in 0..10 {
        shared.edit(EditOrigin::User, |doc| {
            let end = doc.block_text_len(1);
            doc.insert_text(DocPos::new(1, end), &format!(" word{i}"));
        });
    }
    worker.wait_idle();

    assert_eq!(
        cache.full_sweep_count(),
        0,
        "prose-only documents must never run a full ScriptIndexWorker sweep"
    );
    assert_eq!(cache.incremental_patch_count(), 0);
    assert!(cache.snapshot().is_empty());

    // Now promote into a screenplay and confirm it indexes, then remove all script blocks.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_block(
            2,
            BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
            DocPos::ZERO,
        );
        doc.insert_block(
            3,
            BlockData::script(ScriptElementKind::Character, "MARA"),
            DocPos::ZERO,
        );
        doc.insert_block(
            4,
            BlockData::script(ScriptElementKind::Dialogue, "Working."),
            DocPos::ZERO,
        );
    });
    worker.wait_idle();
    assert_eq!(cache.snapshot().characters.len(), 1);
    assert_eq!(cache.snapshot().locations.len(), 1);

    // Delete all script blocks -> snapshot transitions cleanly back to empty.
    shared.edit(EditOrigin::User, |doc| {
        doc.delete_blocks(&[2, 3, 4], DocPos::ZERO);
    });
    worker.wait_idle();
    assert!(
        cache.snapshot().is_empty(),
        "transitioning from script to 0 script blocks must publish an empty snapshot"
    );
    assert_eq!(cache.snapshot().doc_id, 1);
}

#[test]
fn on_published_fires_strictly_after_cache_store_and_before_completed_seq() {
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedScriptIndexCache::new());
    let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64)>();
    let saw_pending_during_cb = Arc::new(AtomicBool::new(false));
    let saw_stored_snap_during_cb = Arc::new(AtomicBool::new(false));
    let cache_cb = Arc::clone(&cache);
    let worker_cb = Arc::clone(&worker);
    let pending_cb = Arc::clone(&saw_pending_during_cb);
    let stored_cb = Arc::clone(&saw_stored_snap_during_cb);

    worker.set_on_published(Arc::new(move |doc_id, rev| {
        let snap = cache_cb.snapshot();
        if snap.doc_id == doc_id && snap.revision == rev && !snap.characters.is_empty() {
            stored_cb.store(true, Ordering::Release);
        }
        if worker_cb.has_pending_work() {
            pending_cb.store(true, Ordering::Release);
        }
        let _ = tx.send((doc_id, rev));
    }));

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Rolling."),
    ]);
    hub.activate_document(99, doc.snapshot(), 0..3);

    let (pub_doc_id, pub_rev) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_published must fire promptly");
    worker.wait_idle();

    assert_eq!(pub_doc_id, 99);
    assert!(pub_rev >= 1);
    assert!(
        saw_stored_snap_during_cb.load(Ordering::Acquire),
        "cache snapshot must already be stored before on_published fires"
    );
    assert!(
        saw_pending_during_cb.load(Ordering::Acquire),
        "completed_seq must advance strictly AFTER on_published finishes"
    );
    assert!(!worker.has_pending_work());
}

fn assert_snapshots_equivalent(actual: &ScriptIndexSnapshot, expected: &ScriptIndexSnapshot) {
    assert_eq!(actual.doc_id, expected.doc_id);
    assert_eq!(actual.characters, expected.characters);
    assert_eq!(actual.locations, expected.locations);
}

#[derive(Debug, Clone)]
enum ScriptEditOp {
    InsertBlock {
        idx_mod: usize,
        kind: ScriptElementKind,
        text: String,
    },
    DeleteBlock {
        idx_mod: usize,
    },
    ReplaceBlockText {
        idx_mod: usize,
        text: String,
    },
    ConvertBlock {
        idx_mod: usize,
        kind: ScriptElementKind,
    },
}

fn arb_script_kind() -> impl Strategy<Value = ScriptElementKind> {
    prop_oneof![
        Just(ScriptElementKind::SceneHeading),
        Just(ScriptElementKind::Action),
        Just(ScriptElementKind::Character),
        Just(ScriptElementKind::Parenthetical),
        Just(ScriptElementKind::Dialogue),
        Just(ScriptElementKind::Transition),
        Just(ScriptElementKind::Shot),
    ]
}

fn arb_script_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("INT. CAFE - DAY".to_owned()),
        Just("EXT. ROOFTOP - NIGHT".to_owned()),
        Just("INT./EXT. CAR - CONTINUOUS".to_owned()),
        Just("MARA".to_owned()),
        Just("MARA (V.O.)".to_owned()),
        Just("JONAH (CONT'D)".to_owned()),
        Just("ELENA".to_owned()),
        Just("Short line here.".to_owned()),
        Just("Another spoken sentence with five words.".to_owned()),
        Just("(quietly)".to_owned()),
        Just("CUT TO:".to_owned()),
    ]
}

fn arb_edit_op() -> impl Strategy<Value = ScriptEditOp> {
    prop_oneof![
        (0usize..32, arb_script_kind(), arb_script_text()).prop_map(|(idx_mod, kind, text)| {
            ScriptEditOp::InsertBlock {
                idx_mod,
                kind,
                text,
            }
        }),
        (0usize..32).prop_map(|idx_mod| ScriptEditOp::DeleteBlock { idx_mod }),
        (0usize..32, arb_script_text())
            .prop_map(|(idx_mod, text)| ScriptEditOp::ReplaceBlockText { idx_mod, text }),
        (0usize..32, arb_script_kind())
            .prop_map(|(idx_mod, kind)| ScriptEditOp::ConvertBlock { idx_mod, kind }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn proptest_incremental_script_index_matches_uncached_oracle(
        ops in prop::collection::vec(arb_edit_op(), 5..25)
    ) {
        let initial = DocumentBuffer::from_blocks(vec![
            BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY"),
            BlockData::script(ScriptElementKind::Character, "MARA"),
            BlockData::script(ScriptElementKind::Dialogue, "Hello there."),
            BlockData::script(ScriptElementKind::Character, "JONAH"),
            BlockData::script(ScriptElementKind::Dialogue, "General."),
        ]);
        let hub = DocumentIndexHub::new();
        let cache = Arc::new(SharedScriptIndexCache::new());
        let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
        hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

        let shared = SharedDocument::new(7, initial, Arc::clone(&hub));
        hub.activate_document(7, shared.snapshot(), 0..5);
        worker.wait_idle();

        let oracle0 = compute_script_index_uncached(7, &shared.snapshot());
        assert_snapshots_equivalent(&cache.snapshot(), &oracle0);

        for op in ops {
            shared.edit(EditOrigin::User, |doc| {
                let len = doc.block_count();
                match op {
                    ScriptEditOp::InsertBlock { idx_mod, kind, text } => {
                        let at = idx_mod % (len + 1);
                        doc.insert_block(at, BlockData::script(kind, text), DocPos::ZERO);
                    }
                    ScriptEditOp::DeleteBlock { idx_mod } => {
                        if len > 1 {
                            let at = idx_mod % len;
                            doc.delete_blocks(&[at], DocPos::ZERO);
                        }
                    }
                    ScriptEditOp::ReplaceBlockText { idx_mod, text } => {
                        let at = idx_mod % len;
                        let end = doc.block_text_len(at);
                        doc.replace_range(
                            DocPos::new(at, 0)..DocPos::new(at, end),
                            &text,
                            DocPos::new(at, 0),
                        );
                    }
                    ScriptEditOp::ConvertBlock { idx_mod, kind } => {
                        let at = idx_mod % len;
                        doc.convert_block_type(at, kind.block_type(), DocPos::new(at, 0));
                    }
                }
            });
            worker.wait_idle();

            let snap = shared.snapshot();
            let oracle = compute_script_index_uncached(7, &snap);
            let actual = cache.snapshot();
            assert_snapshots_equivalent(&actual, &oracle);
            for probe in [0, snap.block_count() / 2, snap.block_count()] {
                assert_eq!(
                    actual.predict_next_character(probe),
                    oracle.predict_next_character(probe),
                    "predict_next_character mismatch at probe {probe}"
                );
            }
        }
        cache.check_invariants();
    }
}

#[test]
fn script_index_large_script_cold_sweep_and_incremental_patch_stay_within_budget() {
    let mut blocks = Vec::with_capacity(5_000);
    let speakers = ["MARA", "JONAH", "ELENA", "VICTOR", "SORA"];
    let locs = ["CAFE", "ROOFTOP", "SUBWAY", "ARCHIVE", "HARBOR"];
    for scene in 0..500 {
        let intro = if scene % 2 == 0 { "INT." } else { "EXT." };
        let loc = locs[scene % locs.len()];
        blocks.push(BlockData::script(
            ScriptElementKind::SceneHeading,
            format!("{intro} {loc} {scene} - DAY"),
        ));
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            "Shadows stretch across the concrete floor while distant sirens echo down the empty avenue toward the river.",
        ));
        for turn in 0..4 {
            let sp = speakers[(scene + turn) % speakers.len()];
            blocks.push(BlockData::script(ScriptElementKind::Character, sp));
            blocks.push(BlockData::script(
                ScriptElementKind::Dialogue,
                "We cannot afford another delay tonight because every signal along the harbor corridor has already shifted frequency and the watchtower knows we arrived before midnight with the sealed manifests and the backup cipher keys stored inside the brass case beneath the north stairwell where the courier left them yesterday evening.",
            ));
        }
    }
    assert_eq!(blocks.len(), 5_000);

    let doc = DocumentBuffer::from_blocks(blocks);
    assert!(doc.summary().total_words >= 100_000);

    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedScriptIndexCache::new());
    let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let shared = SharedDocument::new(100, doc, Arc::clone(&hub));

    let t_cold = Instant::now();
    hub.activate_document(100, shared.snapshot(), 0..40);
    worker.wait_idle();
    let cold_elapsed = t_cold.elapsed();

    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.snapshot().characters.len(), 5);
    assert_eq!(cache.snapshot().locations.len(), 500);

    let t_inc = Instant::now();
    shared.edit(EditOrigin::User, |d| {
        let end = d.block_text_len(3);
        d.insert_text(DocPos::new(3, end), " immediately.");
    });
    worker.wait_idle();
    let inc_elapsed = t_inc.elapsed();

    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 1);
    let oracle = compute_script_index_uncached(100, &shared.snapshot());
    assert_snapshots_equivalent(&cache.snapshot(), &oracle);

    // Verify generous CI-safe ceilings while staying far faster in practice.
    assert!(
        cold_elapsed < Duration::from_secs(2),
        "cold sweep took too long: {cold_elapsed:?}"
    );
    assert!(
        inc_elapsed < Duration::from_millis(250),
        "incremental patch took too long: {inc_elapsed:?}"
    );
}
