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
    assert_eq!(
        parse_scene_heading("INT."),
        ("INT.".into(), String::new(), None)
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
    assert!(!snap.is_empty());
    assert!(Arc::ptr_eq(worker.cache(), &cache));
    assert_eq!(snap.doc_id, 42);
    assert!(snap.revision >= 1);
    assert_eq!(cache.revision(), snap.revision);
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
            "Elias opens the door. ELIAS nods. Eliasian art hangs nearby. Preelias waits.",
        ),
        BlockData::script(ScriptElementKind::Character, "ELIAS (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Elias was never here."),
        BlockData::script(ScriptElementKind::Action, "Later, Elias leaves."),
        BlockData::script(ScriptElementKind::Character, "Elias (CONT'D)"),
        BlockData::script(ScriptElementKind::Dialogue, "Goodbye."),
    ]);

    let snap = doc.snapshot();
    let mentions = find_action_character_mentions(&snap, "ELIAS");
    // Block 1 has "Elias" and "ELIAS" (NOT "Eliasian" or "Preelias"); Block 4 has "Elias".
    assert_eq!(mentions.len(), 3);
    assert_eq!(mentions[0].block_idx, 1);
    assert_eq!(mentions[1].block_idx, 1);
    assert_eq!(mentions[2].block_idx, 4);
    assert_eq!(
        mentions[0].snippet,
        "Elias opens the door. ELIAS nods. Eliasia..."
    );
    assert_eq!(mentions[2].snippet, "Later, Elias leaves.");

    // Empty old_canonical must produce an empty plan even when action blocks are included.
    let mut included = HashSet::new();
    included.insert(1usize);
    assert!(plan_character_rename(&snap, "   ", "JONAH", &included).is_empty());

    let plan = plan_character_rename(&snap, "ELIAS", "JONAH", &included);
    assert!(!plan.is_empty());

    let outcome = doc.apply_text_replacements(&plan, DocPos::ZERO);
    assert!(outcome.version > snap.version);
    doc.check_invariants();

    assert_eq!(
        doc.block(1).data.editable_text(),
        "Jonah opens the door. JONAH nods. Eliasian art hangs nearby. Preelias waits."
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
        "Elias opens the door. ELIAS nods. Eliasian art hangs nearby. Preelias waits."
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
    assert_eq!(cache.revision(), 0, "pure prose fast path must not wake worker");
    assert!(cache.snapshot().is_empty());
    assert_eq!(cache.snapshot().doc_id, 1);

    let prose_oracle = compute_script_index_uncached(77, &shared.snapshot());
    assert!(prose_oracle.is_empty());
    assert_eq!(prose_oracle.doc_id, 77);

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
    assert!(!cache.snapshot().is_empty());
    assert_eq!(cache.snapshot().characters.len(), 1);
    assert_eq!(cache.snapshot().locations.len(), 1);
    let rev_after_script = cache.revision();
    assert!(rev_after_script >= 1);

    // Re-activating the same unchanged document must not republish or bump revision.
    hub.activate_document(1, shared.snapshot(), 0..5);
    worker.wait_idle();
    assert_eq!(cache.revision(), rev_after_script);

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
    let rev_when_empty = cache.revision();
    assert!(rev_when_empty > rev_after_script);

    // Switching to another pure prose doc updates doc_id via fast path while preserving revision.
    let prose2 = DocumentBuffer::from_markdown("Another prose essay.");
    hub.activate_document(2, prose2.snapshot(), 0..1);
    worker.wait_idle();
    assert!(cache.snapshot().is_empty());
    assert_eq!(cache.snapshot().doc_id, 2);
    assert_eq!(cache.snapshot().revision, rev_when_empty);
    assert_eq!(cache.revision(), rev_when_empty);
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

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 32),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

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

#[test]
fn script_index_edge_cases_cover_empty_checks_intros_walk_bound_snippets_mixed_case_bulk_and_drop() {
    // 1. is_empty returns false when only facts (Dialogue), only characters, or only locations exist.
    let dialogue_only = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Orphan line.",
    )]);
    assert!(!compute_script_index_uncached(1, &dialogue_only.snapshot()).is_empty());

    let char_only = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Character,
        "MARA",
    )]);
    assert!(!compute_script_index_uncached(1, &char_only.snapshot()).is_empty());

    // 2. All INT/EXT hybrid intros increment both int_count and ext_count.
    let hybrid_intros = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "EXT./INT. HALLWAY - DAY"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT/EXT. PORCH - DAY"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT/INT. ALLEY - NIGHT"),
        BlockData::script(ScriptElementKind::SceneHeading, "I/E. DOORWAY - DUSK"),
    ]);
    let hybrid_snap = compute_script_index_uncached(1, &hybrid_intros.snapshot());
    assert_eq!(hybrid_snap.locations.len(), 4);
    for loc in &hybrid_snap.locations {
        assert_eq!(
            (loc.int_count, loc.ext_count),
            (1, 1),
            "hybrid intro for {} must count as both INT and EXT",
            loc.name
        );
    }

    // 3. predict_next_character walk bound is strictly 64 facts back inside one scene.
    let mut blocks_64 = vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ONE - DAY"),
        BlockData::script(ScriptElementKind::Character, "BETA"),
    ];
    for _ in 0..70 {
        blocks_64.push(BlockData::script(ScriptElementKind::Dialogue, "Beta line."));
    }
    blocks_64.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. TWO - DAY",
    ));
    blocks_64.push(BlockData::script(ScriptElementKind::Character, "ALPHA"));
    for _ in 0..63 {
        blocks_64.push(BlockData::script(ScriptElementKind::Dialogue, "Beat."));
    }
    let doc_64 = DocumentBuffer::from_blocks(blocks_64.clone());
    let snap_64 = compute_script_index_uncached(1, &doc_64.snapshot());
    assert_eq!(
        snap_64.predict_next_character(doc_64.block_count())[0],
        "ALPHA",
        "64th fact back must still be found inside scene"
    );

    blocks_64.push(BlockData::script(ScriptElementKind::Dialogue, "One more."));
    let doc_65 = DocumentBuffer::from_blocks(blocks_64);
    let snap_65 = compute_script_index_uncached(1, &doc_65.snapshot());
    assert_eq!(
        snap_65.predict_next_character(doc_65.block_count())[0],
        "BETA",
        "65th fact back must exceed MAX_SCENE_SPEAKER_WALK_FACTS and fall back to frequency"
    );

    // 4. build_action_snippet exact boundary at WINDOW_CHARS (36) for prefix & suffix.
    let p36 = "a".repeat(36);
    let s36 = "b".repeat(36);
    let p40 = format!("1234{}", "a".repeat(36));
    let s40 = format!("{}6789", "b".repeat(36));
    let snippet_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, format!("{p36} MARA {s36}")),
        BlockData::script(ScriptElementKind::Action, format!("{p40} MARA {s40}")),
    ]);
    let sn_mentions = find_action_character_mentions(&snippet_doc.snapshot(), "MARA");
    assert_eq!(sn_mentions.len(), 2);
    // Prefix length is 37 ("aaa...a "), suffix is 37 (" bbb...b") -> both trim to 36 chars + ellipses.
    assert!(sn_mentions[0].snippet.starts_with("..."));
    assert!(sn_mentions[0].snippet.ends_with("..."));
    // Exact 36-char boundary with punctuation (no trailing space): no ellipses on exact fit.
    let exact_36_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        format!("{},MARA,{}", "a".repeat(35), "b".repeat(35)),
    )]);
    let exact_mentions = find_action_character_mentions(&exact_36_doc.snapshot(), "MARA");
    assert_eq!(exact_mentions.len(), 1);
    assert_eq!(
        exact_mentions[0].snippet,
        format!("{},MARA,{}", "a".repeat(35), "b".repeat(35))
    );
    // 40-char prefix and suffix must slice at len - 36 and +36.
    assert_eq!(
        sn_mentions[1].snippet,
        format!("...{} MARA {}...", "a".repeat(35), "b".repeat(35))
    );

    // 5. Mixed-case replacement name ("McCoy") adapts uppercase multi-letter matches to uppercase,
    // keeps mixed-case matches and single-letter uppercase matches in mixed case.
    let mixed_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Elias waves. ELIAS runs. Q sits."),
    ]);
    let mut inc = HashSet::new();
    inc.insert(0usize);
    let mut mixed_buf = mixed_doc.clone();
    let plan_elias = plan_character_rename(&mixed_buf.snapshot(), "ELIAS", "McCoy", &inc);
    let _ = mixed_buf.apply_text_replacements(&plan_elias, DocPos::ZERO);
    assert_eq!(
        mixed_buf.block(0).data.editable_text(),
        "McCoy waves. MCCOY runs. Q sits."
    );
    let plan_q = plan_character_rename(&mixed_buf.snapshot(), "Q", "McCoy", &inc);
    let _ = mixed_buf.apply_text_replacements(&plan_q, DocPos::ZERO);
    assert_eq!(
        mixed_buf.block(0).data.editable_text(),
        "McCoy waves. MCCOY runs. McCoy sits."
    );
}

#[test]
fn script_index_bulk_edit_triggers_full_sweep_and_drop_joins_worker_thread() {
    // 1. Bulk edit (> 256 dirty blocks in a single composed delta) falls back to full sweep.
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedScriptIndexCache::new());
    let worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);
    let mut initial_bulk = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for _ in 0..260 {
        initial_bulk.push(BlockData::script(ScriptElementKind::Dialogue, "Bulk line."));
    }
    let shared = SharedDocument::new(
        50,
        DocumentBuffer::from_blocks(initial_bulk),
        Arc::clone(&hub),
    );
    hub.activate_document(50, shared.snapshot(), 0..20);
    worker.wait_idle();
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 0);

    let all_dialogue: Vec<usize> = (1..=260).collect();
    shared.edit(EditOrigin::User, |doc| {
        doc.convert_blocks_type(&all_dialogue, folio_core::BlockType::Action, DocPos::ZERO);
    });
    worker.wait_idle();
    assert_eq!(
        cache.full_sweep_count(),
        2,
        "edits touching >256 blocks must trigger a full sweep rather than incremental patch"
    );
    assert_eq!(cache.incremental_patch_count(), 0);

    // 2. Dropping ScriptIndexWorker joins the background thread synchronously.
    for _ in 0..12 {
        let drop_hub = DocumentIndexHub::new();
        let drop_cache = Arc::new(SharedScriptIndexCache::new());
        let drop_worker = Arc::new(ScriptIndexWorker::spawn(Arc::clone(&drop_cache)));
        drop_hub.register(Arc::clone(&drop_worker) as Arc<dyn folio_core::DocIndexSubscriber>);
        let large_doc = DocumentBuffer::from_blocks(
            (0..200)
                .map(|_| BlockData::script(ScriptElementKind::Dialogue, "Drop sync."))
                .collect(),
        );
        drop_hub.activate_document(7, large_doc.snapshot(), 0..20);
        drop(drop_hub);
        drop(drop_worker);
        assert_eq!(
            Arc::strong_count(&drop_cache),
            1,
            "ScriptIndexWorker::drop must join worker thread before returning"
        );
    }
}
