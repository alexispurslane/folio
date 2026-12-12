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
