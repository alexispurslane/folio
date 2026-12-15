//! Tier 1 (unit) + Level 2 (differential proptest) + 200k-word performance tests for
//! unified two-pass `EntityIndexWorker`, `SharedEntityIndexCache`, Aho-Corasick prose matching,
//! screenplay integration, and Semantic Rename (`fol-fkro`).

use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentIndexHub, DocumentMetadata, EditOrigin,
    EntityCategory, EntityEntry, EntityIndexSnapshot, EntityIndexWorker, EntityOccurrenceKind,
    ScriptElementKind, SharedDocument, SharedEntityIndexCache, canonical_character_name,
    compute_entity_index_uncached, find_entity_prose_mentions, parse_scene_heading,
    plan_entity_rename,
};
use proptest::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

fn assert_snapshots_equivalent(actual: &EntityIndexSnapshot, expected: &EntityIndexSnapshot) {
    assert_eq!(actual.doc_id, expected.doc_id);
    assert_eq!(actual.dictionary_fingerprint, expected.dictionary_fingerprint);
    assert_eq!(actual.entities, expected.entities);
    assert_eq!(actual.characters, expected.characters);
    assert_eq!(actual.locations, expected.locations);
}

#[test]
fn pure_prose_skips_worker_in_o1_and_switching_clears_stale_snapshot() {
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let prose = SharedDocument::new(
        1,
        DocumentBuffer::from_blocks(vec![
            BlockData::text("Just plain prose without any entities."),
            BlockData::text("Another ordinary paragraph."),
        ]),
        Arc::clone(&hub),
    );
    hub.activate_document(1, prose.snapshot(), 0..2);
    worker.wait_idle();
    cache.check_invariants();

    assert_eq!(cache.full_sweep_count(), 0);
    assert_eq!(cache.pass_b_sweep_count(), 0);
    assert_eq!(cache.incremental_patch_count(), 0);
    assert!(cache.snapshot().is_empty());

    // Switch to a document containing an entity tag.
    let tagged = SharedDocument::new(
        2,
        DocumentBuffer::from_blocks(vec![
            BlockData::text("Meet [[Captain Mara]] at dawn."),
            BlockData::text("Captain Mara boards the ship."),
        ]),
        Arc::clone(&hub),
    );
    hub.activate_document(2, tagged.snapshot(), 0..2);
    worker.wait_idle();
    cache.check_invariants();
    assert_eq!(cache.snapshot().entities.len(), 1);
    assert_eq!(cache.snapshot().entities[0].canonical_name, "Captain Mara");

    // Switching back to pure prose clears stale snapshot cleanly.
    hub.activate_document(1, prose.snapshot(), 0..2);
    worker.wait_idle();
    cache.check_invariants();
    assert!(cache.snapshot().is_empty());
    assert_eq!(cache.snapshot().doc_id, 1);
}

fn assert_mara_and_elara_stats(snap: &EntityIndexSnapshot) {
    let mara = snap.find_entity("Captain Mara").expect("Captain Mara");
    assert_eq!(mara.category, EntityCategory::Character);
    assert!(mara.is_explicit);
    assert_eq!(mara.declared_occurrences.len(), 2);
    assert!(matches!(
        mara.declared_occurrences[0].kind,
        EntityOccurrenceKind::EntityTag { .. }
    ));
    assert_eq!(mara.declared_occurrences[0].block_idx, 1);
    assert_eq!(mara.declared_occurrences[1].block_idx, 4);
    assert_eq!(
        mara.declared_occurrences[1].kind,
        EntityOccurrenceKind::ScriptCharacter
    );
    assert_eq!(mara.prose_hits.len(), 1);
    assert_eq!(mara.prose_hits[0].block_idx, 2);
    let mara_script = mara.script_character.as_ref().expect("script character stats");
    assert_eq!(mara_script.line_count, 1);
    assert_eq!(mara_script.word_count, 6);
    assert_eq!(mara_script.scene_count, 1);

    let elara = snap.find_entity("Elara").expect("Elara");
    assert_eq!(elara.category, EntityCategory::Character);
    assert!(!elara.is_explicit);
    assert_eq!(elara.declared_occurrences.len(), 1);
    assert_eq!(elara.declared_occurrences[0].block_idx, 1);
    assert_eq!(elara.prose_hits.len(), 1);
    assert_eq!(elara.prose_hits[0].block_idx, 5);
}

fn assert_diner_and_ace_stats(snap: &EntityIndexSnapshot) {
    let diner = snap.find_entity("Harbor Diner").expect("Harbor Diner");
    assert_eq!(diner.category, EntityCategory::Location);
    assert_eq!(diner.declared_occurrences.len(), 1);
    assert_eq!(diner.declared_occurrences[0].block_idx, 3);
    assert_eq!(
        diner.declared_occurrences[0].kind,
        EntityOccurrenceKind::ScriptSceneHeading
    );
    assert_eq!(diner.prose_hits.len(), 3);
    assert_eq!(diner.prose_hits[0].block_idx, 1);
    assert_eq!(diner.prose_hits[1].block_idx, 2);
    assert_eq!(diner.prose_hits[2].block_idx, 5);

    let ace = snap.find_entity("ACE").expect("ACE");
    assert_eq!(ace.category, EntityCategory::Term);
    assert!(ace.case_sensitive);
    assert_eq!(ace.prose_hits.len(), 1);
    assert_eq!(ace.prose_hits[0].block_idx, 2);
}

#[test]
fn two_pass_indexing_respects_categories_aliases_case_sensitivity_whole_words_and_no_double_counting() {
    let meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Captain Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["Mara".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: vec!["Harbor".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "ACE".into(),
                category: EntityCategory::Term,
                aliases: Vec::new(),
                case_sensitive: true,
            },
        ],
        ..DocumentMetadata::default()
    };

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta),
        BlockData::text("[[Captain Mara|the captain]] meets [[Elara]] at Harbor Diner."),
        BlockData::text("Marathon runners pass Mara near the Harbor while ACE beats ace."),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "CAPTAIN MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Elara is already inside Harbor Diner."),
    ]);

    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);
    let shared = SharedDocument::new(7, doc, Arc::clone(&hub));
    hub.activate_document(7, shared.snapshot(), 0..6);
    worker.wait_idle();
    cache.check_invariants();

    let snap = cache.snapshot();
    let oracle = compute_entity_index_uncached(7, &shared.snapshot());
    assert_snapshots_equivalent(&snap, &oracle);
    assert_eq!(snap.entities.len(), 4);
    assert_mara_and_elara_stats(&snap);
    assert_diner_and_ace_stats(&snap);
}

#[test]
fn semantic_rename_updates_cues_tags_preserving_display_opt_in_prose_and_metadata() {
    let meta = DocumentMetadata {
        entities: vec![EntityEntry {
            canonical_name: "Captain Mara".into(),
            category: EntityCategory::Character,
            aliases: vec!["Mara".into()],
            case_sensitive: false,
        }],
        ..DocumentMetadata::default()
    };
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta),
        BlockData::text("Meet [[Captain Mara]] and [[Captain Mara|the captain]]."),
        BlockData::text("Captain Mara looked across the water."),
        BlockData::text("Captain Mara stayed quiet here."),
        BlockData::script(ScriptElementKind::Character, "CAPTAIN MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Ready the sails."),
        BlockData::script(ScriptElementKind::Action, "CAPTAIN MARA steps forward."),
    ]);

    let snap = doc.snapshot();
    let mentions = find_entity_prose_mentions(&snap, "Captain Mara");
    let mention_blocks: Vec<usize> = mentions.iter().map(|m| m.block_idx).collect();
    // Blocks 2, 3, and 6 are prose/action mentions; block 1 tags and block 4 cue are declared!
    assert_eq!(mention_blocks, vec![2, 3, 6]);

    // Opt-in ONLY blocks 2 and 6 (leave block 3 untouched).
    let included: HashSet<usize> = [2, 6].into_iter().collect();
    let plan = plan_entity_rename(&snap, "Captain Mara", "Admiral Vane", &included);

    assert!(plan.metadata_updated.is_some());
    let updated_meta = plan.metadata_updated.as_ref().unwrap();
    assert_eq!(updated_meta.entities[0].canonical_name, "Admiral Vane");

    let _ = doc.apply_text_replacements(&plan.text_replacements, DocPos::ZERO);
    // EF4: [[Captain Mara]] -> [[Admiral Vane]], and [[Captain Mara|the captain]] -> [[Admiral Vane|the captain]].
    assert_eq!(
        doc.block_text(1),
        "Meet [[Admiral Vane]] and [[Admiral Vane|the captain]]."
    );
    assert_eq!(doc.block_text(2), "Admiral Vane looked across the water.");
    assert_eq!(
        doc.block_text(3),
        "Captain Mara stayed quiet here.",
        "unselected prose block must remain untouched"
    );
    assert_eq!(doc.block_text(4), "ADMIRAL VANE (V.O.)");
    assert_eq!(doc.block_text(6), "ADMIRAL VANE steps forward.");
}

#[test]
fn script_canonicalizers_and_on_published_ordering_remain_exact() {
    assert_eq!(
        canonical_character_name("  captain mara (v.o.) "),
        ("CAPTAIN MARA".into(), Some("(V.O.)".into()))
    );
    assert_eq!(
        parse_scene_heading("int. harbor diner - night"),
        ("INT.".into(), "HARBOR DINER".into(), Some("NIGHT".into()))
    );

    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    let observed_rev = Arc::new(AtomicU64::new(0));
    let cb_cache = Arc::clone(&cache);
    let cb_rev = Arc::clone(&observed_rev);
    worker.set_on_published(Arc::new(move |_doc_id, rev| {
        assert_eq!(cb_cache.snapshot().revision, rev);
        cb_rev.store(rev, Ordering::Release);
    }));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let shared = SharedDocument::new(
        9,
        DocumentBuffer::from_blocks(vec![BlockData::text("Hello [[Captain Mara]].")]),
        Arc::clone(&hub),
    );
    hub.activate_document(9, shared.snapshot(), 0..1);
    worker.wait_idle();
    assert!(observed_rev.load(Ordering::Acquire) >= 1);
}

#[test]
fn incremental_edit_with_unchanged_dictionary_avoids_pass_b_full_sweep() {
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

    let shared = SharedDocument::new(
        3,
        DocumentBuffer::from_blocks(vec![
            BlockData::text("[[Captain Mara]] leads the fleet."),
            BlockData::text("Ordinary line one."),
            BlockData::text("Ordinary line two."),
        ]),
        Arc::clone(&hub),
    );
    hub.activate_document(3, shared.snapshot(), 0..3);
    worker.wait_idle();
    let sweeps_before = cache.full_sweep_count();
    let pass_b_before = cache.pass_b_sweep_count();

    // Edit plain prose block 1 to mention "Captain Mara" — dictionary unchanged!
    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_text(DocPos::new(1, 0), "Captain Mara saw ");
    });
    worker.wait_idle();
    cache.check_invariants();

    assert_eq!(cache.full_sweep_count(), sweeps_before);
    assert_eq!(cache.pass_b_sweep_count(), pass_b_before);
    assert!(cache.incremental_patch_count() >= 1);
    let snap = cache.snapshot();
    assert_eq!(snap.entities[0].prose_hits.len(), 1);
    assert_eq!(snap.entities[0].prose_hits[0].block_idx, 1);

    // Undo removes the prose hit cleanly and still matches uncached oracle.
    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.undo();
    });
    worker.wait_idle();
    let oracle = compute_entity_index_uncached(3, &shared.snapshot());
    assert_snapshots_equivalent(&cache.snapshot(), &oracle);
}

#[test]
fn large_200k_word_document_meets_cold_sweep_and_incremental_edit_budget() {
    // 5,000 blocks x 40 words = 200,000 words with explicit entities and inline tags.
    let meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Captain Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["Mara".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: Vec::new(),
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };
    let mut blocks = Vec::with_capacity(6_501);
    blocks.push(BlockData::document_metadata(meta));
    let filler = "The quiet ocean wind drifts steadily across wooden docks while distant lanterns shimmer over dark coastal waves and seagulls circle slowly above empty boats waiting for morning light along the breakwater stone wall ";
    for i in 0..6_500 {
        if i % 250 == 0 {
            blocks.push(BlockData::text(format!(
                "[[Captain Mara]] meets at Harbor Diner. {filler}"
            )));
        } else if i % 10 == 0 {
            blocks.push(BlockData::text(format!("Mara walks onward. {filler}")));
        } else {
            blocks.push(BlockData::text(filler));
        }
    }

    let doc = DocumentBuffer::from_blocks(blocks);
    assert!(doc.total_words() >= 200_000);

    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);
    let shared = SharedDocument::new(42, doc, Arc::clone(&hub));

    let cold_start = Instant::now();
    hub.activate_document(42, shared.snapshot(), 0..50);
    worker.wait_idle();
    let cold_ms = cold_start.elapsed().as_millis();
    assert!(
        cold_ms < 2_500,
        "200k-word cold two-pass sweep took {cold_ms} ms (budget < 2500 ms in debug)"
    );

    let pass_b_before = cache.pass_b_sweep_count();
    let edit_start = Instant::now();
    shared.edit(EditOrigin::User, |d| {
        let _ = d.insert_text(DocPos::new(100, 0), "Captain Mara ");
    });
    worker.wait_idle();
    let edit_ms = edit_start.elapsed().as_millis();
    assert_eq!(cache.pass_b_sweep_count(), pass_b_before);
    assert!(
        edit_ms < 250,
        "200k-word incremental keystroke patch took {edit_ms} ms"
    );
}

#[test]
fn atomic_compound_text_and_metadata_upsert_undoes_and_redoes_in_one_step() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Visit [[Harbor]] tonight."),
        BlockData::text("Harbor is quiet."),
    ]);
    let orig_block0_id = doc.block(0).id;
    let meta = DocumentMetadata {
        entities: vec![EntityEntry {
            canonical_name: "Harbor Diner".into(),
            category: EntityCategory::Location,
            aliases: vec!["Harbor".into()],
            case_sensitive: false,
        }],
        ..DocumentMetadata::default()
    };
    let out = doc.apply_text_replacements_and_upsert_metadata(
        &[(0, 8..14, "Harbor Diner".into())],
        Some(meta.clone()),
        DocPos::new(0, 14),
    );
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.document_metadata(), Some(&meta));
    assert_eq!(doc.block(1).id, orig_block0_id);
    assert_eq!(doc.block_text(1), "Visit [[Harbor Diner]] tonight.");
    assert_eq!(out.new_cursor, DocPos::new(1, 20));

    // One undo removes the auto-inserted metadata block AND restores original text in block 0!
    let undo_out = doc.undo().expect("undo compound");
    doc.check_invariants();
    assert!(!doc.has_metadata_block());
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).id, orig_block0_id);
    assert_eq!(doc.block_text(0), "Visit [[Harbor]] tonight.");
    assert_eq!(undo_out.new_cursor, DocPos::new(0, 14));

    // One redo restores both atomically!
    let redo_out = doc.redo().expect("redo compound");
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.document_metadata(), Some(&meta));
    assert_eq!(doc.block_text(1), "Visit [[Harbor Diner]] tonight.");
    assert_eq!(redo_out.new_cursor, DocPos::new(1, 20));
}

#[derive(Debug, Clone)]
enum EditOp {
    InsertText(usize, String),
    InsertTag(usize, String),
    InsertScriptChar(usize, String),
    InsertScriptDialogue(usize, String),
    InsertScene(usize, String),
    DeleteBlock(usize),
    SetEntities(Vec<EntityEntry>),
    Undo,
}

fn arb_name() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Captain Mara".to_owned()),
        Just("Harbor Diner".to_owned()),
        Just("Elara".to_owned()),
        Just("ACE".to_owned()),
        Just("Flux".to_owned()),
    ]
}

fn arb_op() -> impl Strategy<Value = EditOp> {
    prop_oneof![
        (0usize..8, arb_name()).prop_map(|(i, n)| EditOp::InsertText(i, format!("Saw {n} nearby."))),
        (0usize..8, arb_name()).prop_map(|(i, n)| EditOp::InsertTag(i, format!("Check [[{n}]] now."))),
        (0usize..8, arb_name()).prop_map(|(i, n)| EditOp::InsertScriptChar(i, n.to_uppercase())),
        (0usize..8, arb_name())
            .prop_map(|(i, n)| EditOp::InsertScriptDialogue(i, format!("Hello {n}."))),
        (0usize..8, arb_name())
            .prop_map(|(i, n)| EditOp::InsertScene(i, format!("INT. {} - DAY", n.to_uppercase()))),
        (0usize..8).prop_map(EditOp::DeleteBlock),
        prop::collection::vec(
            (
                arb_name(),
                prop_oneof![
                    Just(EntityCategory::Character),
                    Just(EntityCategory::Location),
                    Just(EntityCategory::Concept),
                    Just(EntityCategory::Term),
                ],
                any::<bool>(),
            )
                .prop_map(|(canonical_name, category, case_sensitive)| EntityEntry {
                    canonical_name,
                    category,
                    aliases: Vec::new(),
                    case_sensitive,
                }),
            0..3
        )
        .prop_map(EditOp::SetEntities),
        Just(EditOp::Undo),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn prop_incremental_entity_index_matches_uncached_oracle(
        ops in prop::collection::vec(arb_op(), 1..20)
    ) {
        let hub = DocumentIndexHub::new();
        let cache = Arc::new(SharedEntityIndexCache::new());
        let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
        hub.register(Arc::clone(&worker) as Arc<dyn folio_core::DocIndexSubscriber>);

        let shared = SharedDocument::new(
            100,
            DocumentBuffer::from_blocks(vec![BlockData::text("Start.")]),
            Arc::clone(&hub),
        );
        hub.activate_document(100, shared.snapshot(), 0..1);
        worker.wait_idle();

        for op in ops {
            shared.edit(EditOrigin::User, |doc| {
                let len = doc.block_count();
                match op {
                    EditOp::InsertText(idx, text) => {
                        let _ = doc.insert_block(idx.min(len), BlockData::text(text), DocPos::ZERO);
                    }
                    EditOp::InsertTag(idx, text) => {
                        let _ = doc.insert_block(idx.min(len), BlockData::text(text), DocPos::ZERO);
                    }
                    EditOp::InsertScriptChar(idx, text) => {
                        let _ = doc.insert_block(
                            idx.min(len),
                            BlockData::script(ScriptElementKind::Character, text),
                            DocPos::ZERO,
                        );
                    }
                    EditOp::InsertScriptDialogue(idx, text) => {
                        let _ = doc.insert_block(
                            idx.min(len),
                            BlockData::script(ScriptElementKind::Dialogue, text),
                            DocPos::ZERO,
                        );
                    }
                    EditOp::InsertScene(idx, text) => {
                        let _ = doc.insert_block(
                            idx.min(len),
                            BlockData::script(ScriptElementKind::SceneHeading, text),
                            DocPos::ZERO,
                        );
                    }
                    EditOp::DeleteBlock(idx) => {
                        if len > 1 {
                            let _ = doc.delete_block(idx % len, DocPos::ZERO);
                        }
                    }
                    EditOp::SetEntities(entities) => {
                        if let Some(meta_idx) = doc.metadata_block_index() {
                            let mut meta = doc.document_metadata().cloned().unwrap_or_default();
                            meta.entities = entities;
                            let _ = doc.update_document_metadata(meta_idx, meta, DocPos::ZERO);
                        } else {
                            let meta = DocumentMetadata {
                                entities,
                                ..DocumentMetadata::default()
                            };
                            let _ = doc.insert_block(
                                0,
                                BlockData::document_metadata(meta),
                                DocPos::ZERO,
                            );
                        }
                    }
                    EditOp::Undo => {
                        let _ = doc.undo();
                    }
                }
                doc.check_invariants();
            });
            worker.wait_idle();
            cache.check_invariants();
            let snap = shared.snapshot();
            let actual = cache.snapshot();
            let expected = compute_entity_index_uncached(100, &snap);
            assert_snapshots_equivalent(&actual, &expected);
        }
    }
}

fn build_entity_query_fixture_doc() -> DocumentBuffer {
    let meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Captain Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["MARA".into(), "The Captain".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "AI".into(),
                category: EntityCategory::Term,
                aliases: vec!["A.I.".into()],
                case_sensitive: true,
            },
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: vec!["The Diner".into()],
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };

    DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. HARBOR DINER - DAY"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT./EXT. HARBOR DINER - DUSK"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT./INT. HARBOR DINER - DAWN"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT/EXT HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT/INT HARBOR DINER - DAY"),
        BlockData::script(ScriptElementKind::SceneHeading, "I/E HARBOR DINER - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Check the A.I. telemetry."),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Already on it."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Good."),
        BlockData::text("Meet [[Captain Mara|The Boss]] while The Captain checks AI and ai."),
    ])
}

#[test]
fn entity_snapshot_queries_and_script_prediction() {
    let doc = build_entity_query_fixture_doc();
    let snap = doc.snapshot();
    let idx = compute_entity_index_uncached(7, &snap);

    // 1. EntityStats::total_mentions + find_entity (canonical, alias, case-sensitive exact/miss).
    let mara = idx.find_entity("captain mara").expect("find by canonical");
    assert_eq!(idx.find_entity("The Captain").map(|e| e.canonical_name.as_str()), Some("Captain Mara"));
    assert_eq!(
        mara.total_mentions(),
        mara.declared_occurrences.len() + mara.prose_hits.len()
    );
    assert!(mara.declared_occurrences.len() >= 3 && !mara.prose_hits.is_empty());
    assert!(idx.find_entity("AI").is_some());
    assert!(idx.find_entity("A.I.").is_some());
    assert!(idx.find_entity("ai").is_none(), "case-sensitive AI must not match lowercase ai");
    assert!(idx.find_entity("Unknown").is_none());

    // 2. matching_blocks_for_entity includes Character + Dialogue + tag/prose blocks.
    let mara_blocks = idx.matching_blocks_for_entity("Captain Mara");
    for expected_b in [8usize, 10, 13, 14, 15] {
        assert!(mara_blocks.contains(&expected_b), "missing block {expected_b} in {mara_blocks:?}");
    }
    assert!(!mara_blocks.contains(&11));
    assert!(!mara_blocks.contains(&12));

    // 3. Location INT/EXT classification counts (5 INT./EXT.+I/E + 1 INT + 1 EXT = 6 int, 6 ext).
    let loc = idx
        .locations
        .iter()
        .find(|l| l.name == "HARBOR DINER")
        .expect("HARBOR DINER location");
    assert_eq!(loc.int_count, 6);
    assert_eq!(loc.ext_count, 6);

    // 4. predict_next_character alternates ELIAS before MARA after MARA -> ELIAS -> MARA.
    let predicted = idx.predict_next_character(15);
    assert_eq!(predicted.first().map(String::as_str), Some("ELIAS"));
    assert_eq!(predicted.get(1).map(String::as_str), Some("MARA"));
    assert_eq!(
        idx.predict_next_character(11),
        vec!["MARA".to_owned(), "ELIAS".to_owned()]
    );
}

#[test]
fn entity_focus_matcher_covers_turns_scenes_tags_prose_and_case_sensitivity() {
    use folio_core::{EntityFocusMatcher, speaker_turn_canonical_name};

    let doc = build_entity_query_fixture_doc();
    let snap = doc.snapshot();

    assert_eq!(speaker_turn_canonical_name(&snap, 8).as_deref(), Some("MARA"));
    assert_eq!(speaker_turn_canonical_name(&snap, 9).as_deref(), Some("MARA"));
    assert_eq!(speaker_turn_canonical_name(&snap, 10).as_deref(), Some("MARA"));
    assert_eq!(speaker_turn_canonical_name(&snap, 15), None);
    assert_eq!(speaker_turn_canonical_name(&snap, 99), None);

    let mara_focus = EntityFocusMatcher::from_snapshot(&snap, "Captain Mara");
    assert!(mara_focus.matches_block(&snap, 8));
    assert!(mara_focus.matches_block(&snap, 9));
    assert!(mara_focus.matches_block(&snap, 10));
    assert!(mara_focus.matches_block(&snap, 15));
    assert!(!mara_focus.matches_block(&snap, 11));
    assert!(!mara_focus.matches_block(&snap, 99));

    let diner_focus = EntityFocusMatcher::from_snapshot(&snap, "Harbor Diner");
    assert!(diner_focus.matches_block(&snap, 1));
    assert!(!diner_focus.matches_block(&snap, 12));

    let ai_focus = EntityFocusMatcher::from_snapshot(&snap, "AI");
    assert!(ai_focus.matches_block(&snap, 10), "matches A.I. alias in dialogue");
    assert!(ai_focus.matches_block(&snap, 15), "matches uppercase AI in prose");
    let lower_only = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(doc.document_metadata().unwrap().clone()),
        BlockData::text("only lowercase ai and [[ai]] here"),
    ]);
    let lower_snap = lower_only.snapshot();
    assert!(!ai_focus.matches_block(&lower_snap, 1));
}

#[test]
fn entity_rename_covers_locations_long_snippets_case_adaptation_and_metadata_upsert() {
    use folio_core::{find_entity_prose_mentions, plan_entity_rename, upsert_entity_in_metadata};
    use std::collections::HashSet;

    let mut meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: vec!["The Diner".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Mara".into(),
                category: EntityCategory::Character,
                aliases: vec![],
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };

    let long_prose = format!(
        "{} MARA meets Mara and mara inside {} at dusk.",
        "Leading narrative context well over thirty six characters before the hit",
        "Trailing narrative context well over thirty six characters after the hit"
    );
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::script(ScriptElementKind::SceneHeading, "  INT. HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::text("Visit [[Harbor Diner|The Spot]] and [[Mara|Boss]]."),
        BlockData::text(long_prose),
    ]);
    let snap = doc.snapshot();

    // Long prose mentions carry leading and trailing ellipsis truncation.
    assert!(find_entity_prose_mentions(&snap, "   ").is_empty());
    let mara_mentions = find_entity_prose_mentions(&snap, "Mara");
    assert_eq!(mara_mentions.len(), 3);
    assert!(mara_mentions[0].snippet.starts_with("..."));
    assert!(mara_mentions[0].snippet.ends_with("..."));

    // Rename Location updates SceneHeading location byte range, [[Target|Custom]] target only, and metadata.
    let loc_plan = plan_entity_rename(&snap, "Harbor Diner", "Bayside Cafe", &HashSet::new());
    let _ = doc.apply_text_replacements_and_upsert_metadata(
        &loc_plan.text_replacements,
        loc_plan.metadata_updated,
        DocPos::ZERO,
    );
    assert_eq!(doc.block_text(1), "  INT. BAYSIDE CAFE - NIGHT");
    assert_eq!(doc.block_text(3), "Visit [[Bayside Cafe|The Spot]] and [[Mara|Boss]].");
    assert_eq!(doc.document_metadata().unwrap().entities[0].canonical_name, "Bayside Cafe");

    // Rename Character with opt-in prose adapts ALL-CAPS, TitleCase, and mixed-case new names.
    let snap2 = doc.snapshot();
    let mut prose_set = HashSet::new();
    prose_set.insert(4usize);
    let char_plan = plan_entity_rename(&snap2, "Mara", "Dr. Elena", &prose_set);
    let _ = doc.apply_text_replacements_and_upsert_metadata(
        &char_plan.text_replacements,
        char_plan.metadata_updated,
        DocPos::ZERO,
    );
    assert_eq!(doc.block_text(2), "DR. ELENA (V.O.)");
    assert_eq!(doc.block_text(3), "Visit [[Bayside Cafe|The Spot]] and [[Dr. Elena|Boss]].");
    assert!(doc.block_text(4).contains("DR. ELENA meets Dr. Elena and Dr. Elena"));

    // upsert_entity_in_metadata trims, strips self-alias, deduplicates, and handles no-op updates.
    assert!(!upsert_entity_in_metadata(
        &mut meta,
        None,
        EntityEntry {
            canonical_name: "   ".into(),
            category: EntityCategory::Term,
            aliases: vec![],
            case_sensitive: false,
        }
    ));
    assert!(upsert_entity_in_metadata(
        &mut meta,
        Some("Mara"),
        EntityEntry {
            canonical_name: " Elena ".into(),
            category: EntityCategory::Character,
            aliases: vec![" Elena ".into(), " ".into(), "Capt".into()],
            case_sensitive: true,
        }
    ));
    let elena = meta
        .entities
        .iter()
        .find(|e| e.canonical_name == "Elena")
        .unwrap()
        .clone();
    assert_eq!(elena.aliases, vec!["Capt"]);
    assert!(elena.case_sensitive);
    // Identical re-upsert returns false.
    assert!(!upsert_entity_in_metadata(&mut meta, Some("Elena"), elena));
    // New entity insert returns true.
    assert!(upsert_entity_in_metadata(
        &mut meta,
        None,
        EntityEntry {
            canonical_name: "Solstice".into(),
            category: EntityCategory::Concept,
            aliases: vec![],
            case_sensitive: false,
        }
    ));
}

#[test]
fn shared_entity_cache_revision_and_sweep_counters_increment() {
    use folio_core::DocIndexSubscriber;
    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        55,
        DocumentBuffer::from_markdown("Meet [[Captain Mara]] in town."),
        Arc::clone(&hub),
    );
    let rev0 = cache.revision();
    let sweeps0 = cache.full_sweep_count();
    let pass_b0 = cache.pass_b_sweep_count();
    hub.activate_document(55, shared.snapshot(), 0..1);
    worker.wait_idle();
    cache.check_invariants();
    assert!(cache.revision() > rev0);
    assert!(cache.full_sweep_count() > sweeps0);
    assert!(cache.pass_b_sweep_count() > pass_b0);
    assert_eq!(worker.cache().snapshot().doc_id, 55);
    assert!(!worker.has_pending_work());
}

#[test]
fn entity_index_mutation_hardening_registry_scenes_buckets_and_boundaries() {
    use folio_core::{EntityFocusMatcher, parse_scene_heading, speaker_turn_canonical_name};

    // 1. parse_scene_heading exact prefix length (`INT.`) and speaker_turn at block 0.
    assert_eq!(parse_scene_heading("INT."), ("INT.".into(), String::new(), None));
    let lead_dialogue = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Orphan opening line.",
    )]);
    assert_eq!(speaker_turn_canonical_name(&lead_dialogue.snapshot(), 0), None);

    // 2. Registry spacing separation, case-sensitive vs insensitive aliases, shared fold-key buckets,
    //    non-ASCII case variants, non-word prefix boundary, code block exclusion, adjacent tag end,
    //    and multi-scene CharacterStats::scene_count.
    let meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Captain Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["Mara".into(), "The Captain".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "AI".into(),
                category: EntityCategory::Term,
                aliases: vec!["A.I.".into(), "Ai".into()],
                case_sensitive: true,
            },
            EntityEntry {
                canonical_name: "ai".into(),
                category: EntityCategory::Concept,
                aliases: vec![],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Élodie".into(),
                category: EntityCategory::Character,
                aliases: vec!["über".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "#42".into(),
                category: EntityCategory::Term,
                aliases: vec![],
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. DOCK - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "First line."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second line same scene."),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. PIER - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second scene."),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. DECK - DUSK"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Third scene."),
        BlockData::text(
            "Tags [[the captain]] and [[a.i.]] and [[CaptainMara]] plus [[X]]Mara at end.",
        ),
        BlockData::text("Variants: AI, Ai, ai, élodie, ÜBER, unit#42, and Mara"),
        BlockData::code("rust", "let x = \"Mara\";"),
        BlockData::text("Only tag [[captain mara|The Boss]] here."),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. - NIGHT"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. OTHER PLACE - NIGHT"),
        BlockData::text("Unrelated tag [[Nobody]] here."),
        BlockData::text("Only The Captain stands watch."),
        BlockData::text("Only A.I. responds."),
    ]);
    let snap = doc.snapshot();
    let idx = compute_entity_index_uncached(1, &snap);

    // Spacing separation: `CaptainMara` must stay distinct from `Captain Mara`.
    assert!(idx.find_entity("CaptainMara").is_some());
    assert_ne!(
        idx.find_entity("CaptainMara").unwrap().canonical_name,
        "Captain Mara"
    );
    // `[[the captain]]` resolves to `Captain Mara` (not implicit); `[[a.i.]]` is distinct from `AI`.
    assert!(idx.find_entity("the captain").unwrap().canonical_name == "Captain Mara");
    assert!(idx.entities.iter().any(|e| e.canonical_name == "a.i."));
    // `scene_count` counts 3 distinct scenes (not 4 cues).
    let mara = idx.find_entity("Captain Mara").unwrap();
    assert_eq!(mara.script_character.as_ref().unwrap().scene_count, 3);
    // Shared fold-key buckets match `AI` and `Ai` on exact-case entity, `ai` on lowercase entity.
    let ai_cs = idx.find_entity("AI").unwrap();
    assert_eq!(ai_cs.prose_hits.len(), 3, "AI, Ai, and A.I. must match case-sensitive AI");
    let ai_ci = idx.entities.iter().find(|e| e.canonical_name == "ai").unwrap();
    assert_eq!(ai_ci.prose_hits.len(), 1, "lowercase ai must match case-insensitive ai entity");
    // Non-ASCII case variants (`élodie`, `ÉLODIE`) and non-word prefix (`unit#42`).
    let elodie = idx.find_entity("Élodie").unwrap();
    assert_eq!(elodie.prose_hits.len(), 2);
    let hash42 = idx.find_entity("#42").unwrap();
    assert_eq!(hash42.prose_hits.len(), 1);
    // Code block excluded; `[[X]]Mara` adjacent to tag end included.
    assert!(mara.prose_hits.iter().all(|h| h.block_idx != 14));
    assert!(mara.prose_hits.iter().any(|h| h.block_idx == 12));
    assert!(mara.prose_hits.iter().any(|h| h.block_idx == 13));

    // 3. EntityFocusMatcher lookup via lowercase alias/canonical, tag-only block, empty/other scene.
    let by_alias = EntityFocusMatcher::from_snapshot(&snap, "the captain");
    assert!(by_alias.matches_block(&snap, 15), "tag-only block must match via matches_name");
    assert!(by_alias.matches_block(&snap, 13), "alias lookup must enrich with Mara prose");
    assert!(!by_alias.matches_block(&snap, 18), "unrelated tag must not match");
    let by_lower = EntityFocusMatcher::from_snapshot(&snap, "captain mara");
    assert!(by_lower.matches_block(&snap, 15));
    assert!(by_lower.matches_block(&snap, 19), "lowercase canonical lookup must enrich with alias");
    let cs_miss = EntityFocusMatcher::from_snapshot(&snap, "ai");
    assert!(!cs_miss.matches_block(&snap, 20), "lowercase ai must not match case-sensitive AI alias");
    let dock_focus = EntityFocusMatcher::from_snapshot(&snap, "Dock");
    assert!(dock_focus.matches_block(&snap, 1));
    assert!(!dock_focus.matches_block(&snap, 16), "empty location scene must not match");
    assert!(!dock_focus.matches_block(&snap, 17), "other location scene must not match");
}

#[test]
fn entity_index_mutation_hardening_rename_snippets_and_category_guards() {
    use folio_core::rename_entity_in_metadata;
    use std::collections::HashSet;

    // Rename boundaries: snippet exact 36-char window, hit at block end, empty char cue,
    // lowercase target case adaptation, blank args, category guards, case-sensitive metadata rename.
    let prefix35 = "a".repeat(35);
    let suffix35 = "b".repeat(35);
    let prefix50 = format!("{}12345678901234567890123456789012345", "Z".repeat(15));
    let suffix50 = format!("12345678901234567890123456789012345{}", "W".repeat(15));
    let mut rdoc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(DocumentMetadata {
            entities: vec![
                EntityEntry {
                    canonical_name: "Mara".into(),
                    category: EntityCategory::Character,
                    aliases: vec![],
                    case_sensitive: false,
                },
                EntityEntry {
                    canonical_name: "Harbor".into(),
                    category: EntityCategory::Location,
                    aliases: vec![],
                    case_sensitive: false,
                },
                EntityEntry {
                    canonical_name: "AI".into(),
                    category: EntityCategory::Term,
                    aliases: vec![],
                    case_sensitive: true,
                },
            ],
            ..DocumentMetadata::default()
        }),
        BlockData::text(format!("{prefix35} Mara {suffix35}")),
        BlockData::text(format!("{prefix50} Mara {suffix50}")),
        BlockData::text("Ends right on Mara"),
        BlockData::script(ScriptElementKind::Character, "(V.O.)"),
        BlockData::script(ScriptElementKind::Character, "HARBOR"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. MARA - NIGHT"),
        BlockData::text("Keep [[Other]] and rename [[AI]] only."),
    ]);
    let rsnap = rdoc.snapshot();
    let mentions = folio_core::find_entity_prose_mentions(&rsnap, "Mara");
    assert_eq!(mentions.len(), 3);
    assert!(!mentions[0].snippet.starts_with("..."));
    assert!(!mentions[0].snippet.ends_with("..."));
    assert_eq!(
        mentions[1].snippet,
        "...12345678901234567890123456789012345 Mara 12345678901234567890123456789012345..."
    );
    assert_eq!(mentions[2].block_idx, 3);

    // Blank old/new return empty plan.
    assert!(
        folio_core::plan_entity_rename(&rsnap, "   ", "Elena", &HashSet::new())
            .text_replacements
            .is_empty()
    );
    assert!(
        folio_core::plan_entity_rename(&rsnap, "Mara", "   ", &HashSet::new())
            .text_replacements
            .is_empty()
    );
    // Category guards: Location `Harbor` does not rewrite Character `HARBOR`; Character `Mara`
    // does not rewrite SceneHeading `INT. MARA - NIGHT`.
    let harbor_plan = folio_core::plan_entity_rename(&rsnap, "Harbor", "Pier", &HashSet::new());
    assert!(harbor_plan.text_replacements.iter().all(|(b, _, _)| *b != 5));
    let mut end_prose = HashSet::new();
    end_prose.insert(3usize);
    let mara_lower_plan = folio_core::plan_entity_rename(&rsnap, "Mara", "elias", &end_prose);
    assert!(mara_lower_plan.text_replacements.iter().all(|(b, _, _)| *b != 6));
    let _ = rdoc.apply_text_replacements(&mara_lower_plan.text_replacements, DocPos::ZERO);
    assert_eq!(rdoc.block_text(3), "Ends right on Elias");

    // Empty character name before `(` must yield no replacement.
    assert!(
        folio_core::plan_entity_rename(&rsnap, "(V.O.)", "Elena", &HashSet::new())
            .text_replacements
            .is_empty()
    );
    // Case-sensitive tag & metadata rename.
    let ai_plan = folio_core::plan_entity_rename(&rsnap, "AI", "ML", &HashSet::new());
    assert_eq!(ai_plan.text_replacements.len(), 1);
    assert_eq!(ai_plan.text_replacements[0].0, 7);
    let _ = rdoc.apply_text_replacements(&ai_plan.text_replacements, DocPos::ZERO);
    assert_eq!(rdoc.block_text(7), "Keep [[Other]] and rename [[ML]] only.");
    let mut meta_copy = rsnap.document_metadata().unwrap().clone();
    assert!(!rename_entity_in_metadata(&mut meta_copy, "ai", "ML"));
    assert!(rename_entity_in_metadata(&mut meta_copy, "AI", "ML"));
    assert!(meta_copy.entities.iter().any(|e| e.canonical_name == "ML"));
    assert!(meta_copy.entities.iter().any(|e| e.canonical_name == "Mara"));
}

#[test]
fn entity_index_predict_next_character_exact_boundary_and_64_fact_cap() {
    // 1. predict_next_character at a Character block excludes the block itself (`<` vs `<=`).
    let doc = build_entity_query_fixture_doc();
    let idx = compute_entity_index_uncached(1, &doc.snapshot());
    assert_eq!(
        idx.predict_next_character(13),
        vec!["MARA".to_owned(), "ELIAS".to_owned()]
    );

    // 2. MAX_SCENE_SPEAKER_WALK_FACTS = 64 boundary.
    let mut blocks = vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Character, "CAROL"),
    ];
    for _ in 0..5 {
        blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Busy."));
    }
    blocks.push(BlockData::script(ScriptElementKind::SceneHeading, "EXT. ROOF - NIGHT"));
    blocks.push(BlockData::script(ScriptElementKind::Character, "ALICE")); // fact #64 from end when 63 facts follow
    blocks.push(BlockData::script(ScriptElementKind::Character, "BOB"));
    for _ in 0..62 {
        blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Tick."));
    }
    let idx64 = compute_entity_index_uncached(2, &DocumentBuffer::from_blocks(blocks.clone()).snapshot());
    // 64 facts before `blocks.len()` => ALICE is the 64th walked fact and MUST be found.
    assert_eq!(
        idx64.predict_next_character(blocks.len()),
        vec!["ALICE".to_owned(), "BOB".to_owned(), "CAROL".to_owned()]
    );
    // One more dialogue makes ALICE the 65th fact => excluded by 64-fact cap; CAROL (5 lines) ranks ahead.
    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Tick 63."));
    let idx65 = compute_entity_index_uncached(3, &DocumentBuffer::from_blocks(blocks.clone()).snapshot());
    assert_eq!(
        idx65.predict_next_character(blocks.len()),
        vec!["BOB".to_owned(), "CAROL".to_owned(), "ALICE".to_owned()]
    );
}

#[test]
fn entity_worker_buffer_switch_bulk_edit_noop_fingerprint_and_pending_fast_path() {
    use folio_core::DocIndexSubscriber;
    use std::sync::Barrier;

    let cache = Arc::new(SharedEntityIndexCache::new());
    let worker = Arc::new(EntityIndexWorker::spawn(Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // 1. Action-only script has empty dictionary -> Pass B skips sweep (`pass_b_sweep_count == 0`).
    let action_only = SharedDocument::new(
        1,
        DocumentBuffer::from_blocks(vec![BlockData::script(ScriptElementKind::Action, "Rain falls.")]),
        Arc::clone(&hub),
    );
    hub.activate_document(1, action_only.snapshot(), 0..1);
    worker.wait_idle();
    assert_eq!(cache.pass_b_sweep_count(), 0);

    // 2. Same doc_id replaced with a fresh buffer at the same version (0) must full-sweep.
    let buf_zero_a = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Meet [[Alpha]] here."),
        Arc::clone(&hub),
    );
    hub.activate_document(2, buf_zero_a.snapshot(), 0..1);
    worker.wait_idle();
    assert!(cache.snapshot().find_entity("Alpha").is_some());

    let buf_a = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Meet [[A]] here."),
        Arc::clone(&hub),
    );
    hub.activate_document(2, buf_a.snapshot(), 0..1);
    worker.wait_idle();
    assert!(cache.snapshot().find_entity("A").is_some());
    assert!(cache.snapshot().find_entity("Alpha").is_none());

    // Duplicate event at unchanged version takes `Some(None)` zero-sweep path.
    let full_before = cache.full_sweep_count();
    let pass_b_before = cache.pass_b_sweep_count();
    hub.activate_document(2, buf_a.snapshot(), 0..1);
    worker.wait_idle();
    assert_eq!(cache.full_sweep_count(), full_before);
    assert_eq!(cache.pass_b_sweep_count(), pass_b_before);

    // Dictionary-changing edit (`A` -> `E`, exercises fnv1a_byte `^=` vs `|=` on `0x41` vs `0x45`
    // and fnv1a_str) triggers Pass B sweep without incrementing `incremental_patch_count`.
    let inc_before = cache.incremental_patch_count();
    let pb_before = cache.pass_b_sweep_count();
    buf_a.edit(EditOrigin::User, |buf| {
        let len = buf.block_text(0).len();
        let _ = buf.apply_text_replacements(
            &[(0, 0..len, "Meet [[E]] and E here.".into())],
            DocPos::ZERO,
        );
    });
    worker.wait_idle();
    assert!(cache.pass_b_sweep_count() > pb_before);
    assert_eq!(cache.incremental_patch_count(), inc_before);
    assert_eq!(cache.snapshot().find_entity("E").unwrap().prose_hits.len(), 1);

    // Fresh buffer with same doc_id=2 and version=0 must overwrite stale `E` with `Beta`.
    let buf_b = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Meet [[Beta]] here."),
        Arc::clone(&hub),
    );
    hub.activate_document(2, buf_b.snapshot(), 0..1);
    worker.wait_idle();
    assert!(cache.snapshot().find_entity("Beta").is_some());
    assert!(cache.snapshot().find_entity("E").is_none());

    // 3. Bulk edit > 256 blocks forces full Pass A & Pass B sweep (not incremental).
    let full_pre_bulk = cache.full_sweep_count();
    let pb_pre_bulk = cache.pass_b_sweep_count();
    buf_b.edit(EditOrigin::User, |buf| {
        let extra: Vec<BlockData> = (0..260).map(|_| BlockData::text("Beta walks.")).collect();
        buf.replace_blocks_without_undo(1, 0, &extra);
    });
    worker.wait_idle();
    assert!(cache.full_sweep_count() > full_pre_bulk);
    assert!(cache.pass_b_sweep_count() > pb_pre_bulk);

    // 4. Plain-prose fast-path increments `revision` and notifies `on_published` when switching
    //    empty `doc_id` while idle, while keeping revision unchanged on same-doc edits.
    let fast_notified: Arc<std::sync::Mutex<Vec<(u64, u64)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let fn_cb = Arc::clone(&fast_notified);
    worker.set_on_published(Arc::new(move |doc_id, rev| {
        fn_cb.lock().expect("fast notify lock").push((doc_id, rev));
    }));
    let plain1 = SharedDocument::new(10, DocumentBuffer::from_markdown("Plain one."), Arc::clone(&hub));
    hub.activate_document(10, plain1.snapshot(), 0..1);
    worker.wait_idle();
    let empty_rev = cache.snapshot().revision;
    assert!(empty_rev > 0);
    fast_notified.lock().expect("fast notify lock").clear();
    let plain2 = SharedDocument::new(11, DocumentBuffer::from_markdown("Plain two."), Arc::clone(&hub));
    hub.activate_document(11, plain2.snapshot(), 0..1);
    worker.wait_idle();
    assert_eq!(cache.snapshot().doc_id, 11);
    assert!(
        cache.snapshot().revision > empty_rev,
        "switching to a different plain-prose doc_id must bump revision"
    );
    assert_eq!(
        *fast_notified.lock().expect("fast notify lock"),
        vec![(11, cache.snapshot().revision)]
    );
    // Same-doc plain prose edit keeps fast path zero-notification.
    let same_doc_rev = cache.snapshot().revision;
    plain2.edit(EditOrigin::User, |buf| {
        let _ = buf.replace_range(DocPos::new(0, 0)..DocPos::new(0, 5), "Still", DocPos::ZERO);
    });
    worker.wait_idle();
    assert_eq!(cache.snapshot().revision, same_doc_rev);

    // 5. Deterministic `has_pending_work()` == true check via `on_published` barrier, plus
    //    ensuring plain-prose fast path does NOT bypass pending work.
    let enter_barrier = Arc::new(Barrier::new(2));
    let release_barrier = Arc::new(Barrier::new(2));
    let eb = Arc::clone(&enter_barrier);
    let rb = Arc::clone(&release_barrier);
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let armed_cb = Arc::clone(&armed);
    worker.set_on_published(Arc::new(move |_doc_id, _rev| {
        if armed_cb.swap(false, std::sync::atomic::Ordering::AcqRel) {
            eb.wait();
            rb.wait();
        }
    }));
    hub.activate_document(2, buf_b.snapshot(), 0..1);
    enter_barrier.wait();
    // Worker finished `store_snapshot` + `notify_published`, but has NOT reached `mark_completed`.
    assert!(worker.has_pending_work());
    // Switching to plain-prose doc 12 while work is pending must queue instead of taking fast path.
    let plain3 = SharedDocument::new(12, DocumentBuffer::from_markdown("Plain three."), Arc::clone(&hub));
    hub.activate_document(12, plain3.snapshot(), 0..1);
    release_barrier.wait();
    worker.wait_idle();
    assert!(!worker.has_pending_work());
    assert_eq!(cache.snapshot().doc_id, 12);
    assert!(cache.snapshot().is_empty());
}

#[test]
fn regression_aliased_script_stats_merge_deterministically_and_non_ascii_title_case_matches() {
    let meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "Alice".into(),
                category: EntityCategory::Character,
                aliases: vec!["Ali".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: vec!["The Diner".into()],
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - DAY"),
        BlockData::script(ScriptElementKind::Character, "ALICE"),
        BlockData::script(ScriptElementKind::Dialogue, "One two three."),
        BlockData::script(ScriptElementKind::Character, "ALI"),
        BlockData::script(ScriptElementKind::Dialogue, "Four five six seven."),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. THE DINER - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "ALI"),
        BlockData::script(ScriptElementKind::Dialogue, "Eight nine ten eleven twelve."),
        BlockData::script(ScriptElementKind::Character, "ÉLÈNE"),
        BlockData::script(ScriptElementKind::Dialogue, "Bonjour."),
        BlockData::text("Élène arrived with élène and ÉLÈNE."),
    ]);
    let snap = doc.snapshot();

    for run in 0..20 {
        let idx = compute_entity_index_uncached(1, &snap);
        let alice = idx.find_entity("Alice").expect("Alice entity");
        let ch = alice
            .script_character
            .as_ref()
            .expect("merged character stats");
        assert_eq!(ch.line_count, 3, "run {run}: line_count must sum ALICE + ALI");
        assert_eq!(ch.word_count, 12, "run {run}: word_count must sum ALICE + ALI");
        assert_eq!(
            ch.scene_count, 2,
            "run {run}: ALICE and ALI in scene 1 count once, plus scene 2"
        );
        assert_eq!(ch.first_block_idx, 2);
        assert_eq!(ch.last_block_idx, 8);
        assert_eq!(ch.character_block_indices, vec![2, 4, 7]);

        let diner = idx.find_entity("Harbor Diner").expect("Harbor Diner entity");
        let loc = diner
            .script_location
            .as_ref()
            .expect("merged location stats");
        assert_eq!(loc.int_count, 1, "run {run}: INT count must merge aliases");
        assert_eq!(loc.ext_count, 1, "run {run}: EXT count must merge aliases");
        assert_eq!(loc.scene_indices, vec![1, 6]);

        let elene = idx.find_entity("ÉLÈNE").expect("ÉLÈNE entity");
        assert_eq!(
            elene.prose_hits.len(),
            3,
            "run {run}: Title Case 'Élène', lowercase 'élène', and uppercase 'ÉLÈNE' must all match"
        );
    }
}

#[test]
fn regression_entity_prose_matcher_and_rename_protect_non_prose_and_validate_inputs() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Meet [[Alice]] here."),
        BlockData::text(
            "Alice checks `alice`, $alice$, [@alice], [^alice], ![alice](https://alice.com/a.png), <https://alice.com>, https://alice.com/page, and [Meet Alice](https://alice.com/bio).",
        ),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. [[HARBOR DINER]] - DAY"),
    ]);
    let snap = doc.snapshot();

    // Prose mentions must skip code, math, citations, footnotes, images, and link URLs, while
    // matching plain prose and visible link labels.
    let mentions = find_entity_prose_mentions(&snap, "Alice");
    let block1_text = doc.block_text(1);
    let matched_slices: Vec<&str> = mentions
        .iter()
        .map(|m| &block1_text[m.range.clone()])
        .collect();
    assert_eq!(mentions.len(), 2, "only plain prose and link label should match: {mentions:?}");
    assert_eq!(matched_slices, vec!["Alice", "Alice"]);
    assert_eq!(mentions[0].range, 0..5);

    // Semantic rename with prose block opted in must leave URLs, math, code, citations untouched.
    let mut included = HashSet::new();
    included.insert(1);
    let plan = plan_entity_rename(&snap, "Alice", "Clara", &included);
    let _ = doc.apply_text_replacements(&plan.text_replacements, DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_text(0), "Meet [[Clara]] here.");
    assert_eq!(
        doc.block_text(1),
        "Clara checks `alice`, $alice$, [@alice], [^alice], ![alice](https://alice.com/a.png), <https://alice.com>, https://alice.com/page, and [Meet Clara](https://alice.com/bio)."
    );

    // Invalid new_name containing entity tag syntax or line breaks must be rejected cleanly.
    let snap2 = doc.snapshot();
    for bad in ["Bad|Name", "Bad[Name", "Bad]Name", "Bad\nName", "Bad\rName"] {
        let bad_plan = plan_entity_rename(&snap2, "Clara", bad, &included);
        assert!(
            bad_plan.text_replacements.is_empty() && bad_plan.metadata_updated.is_none(),
            "new_name {bad:?} must be rejected"
        );
    }

    // Overlapping SceneHeading location + [[HARBOR DINER]] tag ranges must produce non-overlapping
    // replacements that apply without corruption.
    let mut overlap_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. [[HARBOR DINER]] - DAY"),
    ]);
    let overlap_snap = overlap_doc.snapshot();
    let overlap_plan =
        plan_entity_rename(&overlap_snap, "HARBOR DINER", "BAYSIDE CAFE", &HashSet::new());
    for pair in overlap_plan.text_replacements.windows(2) {
        if pair[0].0 == pair[1].0 {
            assert!(
                pair[1].1.end <= pair[0].1.start,
                "replacements must be strictly non-overlapping: {:?}",
                overlap_plan.text_replacements
            );
        }
    }
    let _ = overlap_doc.apply_text_replacements(&overlap_plan.text_replacements, DocPos::ZERO);
    overlap_doc.check_invariants();
}
