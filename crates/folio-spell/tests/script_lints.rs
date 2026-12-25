use folio_core::{
    BlockData, DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin,
    ScriptElementKind, SharedDocument,
};
use folio_spell::{
    DocSpellIssue, ScriptLintKind, SharedSpellCache, SpellDictionary, SpellIssueKind, SpellWorker,
    compute_script_lints_uncached,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_idle(worker: &SpellWorker) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!worker.has_pending_work(), "spell worker did not settle");
}

fn script_dict() -> Arc<SpellDictionary> {
    Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
        ("she", 100),
        ("walks", 100),
        ("into", 100),
        ("the", 100),
        ("room", 100),
        ("softly", 100),
        ("quietly", 100),
        ("wait", 100),
        ("here", 100),
        ("on", 100),
        ("phone", 100),
        ("good", 100),
        ("morning", 100),
        ("doctor", 100),
    ]))
}

fn script_lints_only(issues: &[DocSpellIssue]) -> Vec<DocSpellIssue> {
    issues
        .iter()
        .filter(|it| matches!(it.kind, SpellIssueKind::ScriptLint(_)))
        .cloned()
        .collect()
}

fn assert_worker_matches_oracle(
    cache: &SharedSpellCache,
    worker: &SpellWorker,
    doc: &SharedDocument,
) {
    let snapshot = doc.snapshot();
    let expected = compute_script_lints_uncached(&snapshot);
    let actual_all = cache.doc_issues();
    let actual_lints = script_lints_only(&actual_all);
    assert_eq!(
        actual_lints, expected,
        "SpellWorker script lints diverged from compute_script_lints_uncached"
    );

    let dict_epoch = worker.dict_epoch();
    for block_idx in 0..snapshot.block_count() {
        let block = snapshot.block(block_idx);
        let raw = block.data.editable_text();
        let expected_block_issues: Vec<&DocSpellIssue> =
            actual_all.iter().filter(|it| it.block == block_idx).collect();

        for it in &expected_block_issues {
            assert_eq!(
                raw.get(it.raw_range.clone()),
                Some(it.word.as_str()),
                "issue word must match exact raw slice at block {block_idx}"
            );
        }

        let cached_spans = cache
            .block_spans(block.generation, dict_epoch)
            .expect("settled block must exist in SharedSpellCache");
        assert_eq!(
            cached_spans.len(),
            expected_block_issues.len(),
            "block_spans count diverged from doc_issues at block {block_idx}"
        );
        for (sp, issue) in cached_spans.iter().zip(expected_block_issues.iter()) {
            assert_eq!(sp.raw_range, issue.raw_range);
            assert_eq!(sp.word, issue.word);
            assert_eq!(sp.kind, issue.kind);
            assert_eq!(sp.quick_fix, issue.quick_fix);
        }
    }
}

#[test]
fn script_lint_kind_labels_and_descriptions_are_non_empty_and_distinct() {
    let all = [
        ScriptLintKind::EmptyCharacterCue,
        ScriptLintKind::OrphanParenthetical,
        ScriptLintKind::ConsecutiveSpaces,
        ScriptLintKind::SpeakerCasingDrift,
    ];
    let mut labels = std::collections::HashSet::new();
    let mut descs = std::collections::HashSet::new();
    for kind in all {
        assert!(!kind.label().is_empty());
        assert!(!kind.description().is_empty());
        assert!(labels.insert(kind.label()));
        assert!(descs.insert(kind.description()));
    }
    assert_eq!(SpellIssueKind::default(), SpellIssueKind::Spelling);
}

#[test]
fn empty_character_cue_flags_unfollowed_character_and_accepts_parenthetical_or_dialogue() {
    let doc = DocumentBuffer::from_blocks(vec![
        // 0: followed by Dialogue -> valid
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        // 2: followed by Parenthetical -> valid
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        // 5: followed by Action -> EmptyCharacterCue
        BlockData::script(ScriptElementKind::Character, "JONAH"),
        BlockData::script(ScriptElementKind::Action, "He walks into the room."),
        // 7: empty Character followed by Text -> EmptyCharacterCue with 0..0
        BlockData::script(ScriptElementKind::Character, ""),
        BlockData::text("Prose note."),
        // 9: Character at end of document -> EmptyCharacterCue
        BlockData::script(ScriptElementKind::Character, "KIRA"),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![
            DocSpellIssue::script_lint(
                5,
                0..5,
                "JONAH".into(),
                ScriptLintKind::EmptyCharacterCue,
                None,
            ),
            DocSpellIssue::script_lint(
                7,
                0..0,
                String::new(),
                ScriptLintKind::EmptyCharacterCue,
                None,
            ),
            DocSpellIssue::script_lint(
                9,
                0..4,
                "KIRA".into(),
                ScriptLintKind::EmptyCharacterCue,
                None,
            ),
        ]
    );
}

#[test]
fn orphan_parenthetical_flags_invalid_predecessors_and_accepts_character_dialogue_parenthetical() {
    let doc = DocumentBuffer::from_blocks(vec![
        // 0: at start of document -> OrphanParenthetical
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        // 1: preceded by SceneHeading -> OrphanParenthetical
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        // 3: preceded by Action -> OrphanParenthetical
        BlockData::script(ScriptElementKind::Action, "She walks."),
        BlockData::script(ScriptElementKind::Parenthetical, "(beat)"),
        // 5: preceded by prose Text -> OrphanParenthetical
        BlockData::text("Prose note."),
        BlockData::script(ScriptElementKind::Parenthetical, "(aside)"),
        // 7..10: valid Character -> Parenthetical -> Parenthetical -> Dialogue -> Parenthetical
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Parenthetical, "(then)"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![
            DocSpellIssue::script_lint(
                0,
                0..9,
                "(quietly)".into(),
                ScriptLintKind::OrphanParenthetical,
                None,
            ),
            DocSpellIssue::script_lint(
                2,
                0..8,
                "(softly)".into(),
                ScriptLintKind::OrphanParenthetical,
                None,
            ),
            DocSpellIssue::script_lint(
                4,
                0..6,
                "(beat)".into(),
                ScriptLintKind::OrphanParenthetical,
                None,
            ),
            DocSpellIssue::script_lint(
                6,
                0..7,
                "(aside)".into(),
                ScriptLintKind::OrphanParenthetical,
                None,
            ),
        ]
    );
}

#[test]
fn consecutive_spaces_flags_every_run_across_all_script_kinds_with_single_space_quick_fix() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT.  CAFE -   DAY"),
        BlockData::script(ScriptElementKind::Action, "She  walks into  the room."),
        BlockData::script(ScriptElementKind::Character, "DR  MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(very  softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello   world."),
        BlockData::script(ScriptElementKind::Transition, "CUT  TO:"),
        BlockData::script(ScriptElementKind::Shot, "CLOSE  ON  DOOR"),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![
            DocSpellIssue::script_lint(
                0,
                4..6,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                0,
                12..15,
                "   ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                1,
                3..5,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                1,
                15..17,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                2,
                2..4,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                3,
                5..7,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                4,
                5..8,
                "   ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                5,
                3..5,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                6,
                5..7,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::script_lint(
                6,
                9..11,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
        ]
    );
}

#[test]
fn speaker_casing_drift_flags_edge_whitespace_lowercase_and_punctuation_drift() {
    let doc = DocumentBuffer::from_blocks(vec![
        // 0: trailing whitespace
        BlockData::script(ScriptElementKind::Character, "MARA "),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        // 2: leading whitespace
        BlockData::script(ScriptElementKind::Character, " MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        // 4: mixed/lowercase speaker
        BlockData::script(ScriptElementKind::Character, "Mara"),
        BlockData::script(ScriptElementKind::Dialogue, "Here."),
        // 6: valid uppercase with standard extension and lowercase inside extension
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, "MARA (on phone)"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        // 10..21: punctuation drift where "DR. MARA" appears four times (majority) vs three "DR MARA" variants
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Good morning."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA (O.S.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Here."),
        BlockData::script(ScriptElementKind::Character, "DR MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, "DR MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        BlockData::script(ScriptElementKind::Character, "DR MARA (V.O.) "),
        BlockData::script(ScriptElementKind::Dialogue, "Here."),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![
            DocSpellIssue::script_lint(
                0,
                0..5,
                "MARA ".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("MARA".into()),
            ),
            DocSpellIssue::script_lint(
                2,
                0..5,
                " MARA".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("MARA".into()),
            ),
            DocSpellIssue::script_lint(
                4,
                0..4,
                "Mara".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("MARA".into()),
            ),
            DocSpellIssue::script_lint(
                18,
                0..7,
                "DR MARA".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("DR. MARA".into()),
            ),
            DocSpellIssue::script_lint(
                20,
                0..7,
                "DR MARA".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("DR. MARA".into()),
            ),
            DocSpellIssue::script_lint(
                22,
                0..15,
                "DR MARA (V.O.) ".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("DR. MARA (V.O.)".into()),
            ),
        ]
    );
}

#[test]
fn speaker_casing_drift_tie_prefers_earlier_variant() {
    let doc = DocumentBuffer::from_blocks(vec![
        // Tie (1x vs 1x): earlier "DR. MARA" wins over later "DR MARA".
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Good morning."),
        BlockData::script(ScriptElementKind::Character, "DR MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![DocSpellIssue::script_lint(
            2,
            0..7,
            "DR MARA".into(),
            ScriptLintKind::SpeakerCasingDrift,
            Some("DR. MARA".into()),
        )]
    );
}

#[test]
fn speaker_casing_drift_majority_frequency_beats_earlier_variant() {
    let doc = DocumentBuffer::from_blocks(vec![
        // "DR MARA" appears first once, but "DR. MARA" appears twice -> "DR. MARA" is canonical.
        BlockData::script(ScriptElementKind::Character, "DR MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Here."),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![DocSpellIssue::script_lint(
            0,
            0..7,
            "DR MARA".into(),
            ScriptLintKind::SpeakerCasingDrift,
            Some("DR. MARA".into()),
        )]
    );
}

#[test]
fn pure_prose_document_emits_zero_script_lints_while_keeping_spelling_checks() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "MARA"),
        BlockData::text("hello  world   (quietly)"),
        BlockData::text("(softly) zzzbadword"),
    ]);
    assert_eq!(doc_buf.script_block_count(), 0);
    assert!(compute_script_lints_uncached(&doc_buf.snapshot()).is_empty());

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(1, doc_buf, Arc::clone(&hub));
    hub.activate_document(1, shared.snapshot(), 0..3);
    wait_idle(&worker);

    let issues = cache.doc_issues();
    assert_eq!(issues.len(), 1);
    assert_eq!(
        issues[0],
        DocSpellIssue::spelling(2, 9..19, "zzzbadword".into())
    );
}

#[test]
fn mixed_document_only_lints_screenplay_blocks_never_prose_blocks() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("hello  world"),
        BlockData::script(ScriptElementKind::Action, "She  walks."),
        BlockData::heading(2, "MARA "),
    ]);

    let lints = compute_script_lints_uncached(&doc.snapshot());
    assert_eq!(
        lints,
        vec![DocSpellIssue::script_lint(
            1,
            3..5,
            "  ".into(),
            ScriptLintKind::ConsecutiveSpaces,
            Some(" ".into()),
        )]
    );
}

#[test]
fn spell_worker_merges_spelling_and_script_lints_sorted_and_deduplicates_casing_overlap() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        // Block 0: "Mara" triggers SpeakerCasingDrift (0..4); should NOT also duplicate a Spelling span on 0..4.
        BlockData::script(ScriptElementKind::Character, "Mara"),
        // Block 1: both ConsecutiveSpaces (3..5) and misspelled "walkd" (5..10).
        BlockData::script(ScriptElementKind::Dialogue, "She  walkd."),
    ]);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(2, doc_buf, Arc::clone(&hub));
    hub.activate_document(2, shared.snapshot(), 0..2);
    wait_idle(&worker);

    let issues = cache.doc_issues();
    assert_eq!(
        *issues,
        vec![
            DocSpellIssue::script_lint(
                0,
                0..4,
                "Mara".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("MARA".into()),
            ),
            DocSpellIssue::script_lint(
                1,
                3..5,
                "  ".into(),
                ScriptLintKind::ConsecutiveSpaces,
                Some(" ".into()),
            ),
            DocSpellIssue::spelling(1, 5..10, "walkd".into()),
        ]
    );
    assert_worker_matches_oracle(&cache, &worker, &shared);
}

#[test]
fn spell_worker_incremental_edits_match_uncached_oracle_across_all_lint_transitions() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Action, "She walks into the room."),
        BlockData::script(ScriptElementKind::Character, "DR. MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Good morning."),
        BlockData::script(ScriptElementKind::Character, "DR MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
    ]);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(3, doc_buf, Arc::clone(&hub));
    hub.activate_document(3, shared.snapshot(), 0..8);
    wait_idle(&worker);

    // Initial state: block 1 EmptyCharacterCue, block 6 SpeakerCasingDrift ("DR MARA" -> "DR. MARA").
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert_eq!(
        script_lints_only(&cache.doc_issues()),
        vec![
            DocSpellIssue::script_lint(
                1,
                0..4,
                "MARA".into(),
                ScriptLintKind::EmptyCharacterCue,
                None,
            ),
            DocSpellIssue::script_lint(
                6,
                0..7,
                "DR MARA".into(),
                ScriptLintKind::SpeakerCasingDrift,
                Some("DR. MARA".into()),
            ),
        ]
    );

    // Edit 1: Insert Dialogue right below block 1 ("MARA") -> clears EmptyCharacterCue on untouched block 1!
    let patches_before = cache.incremental_patch_count();
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_block(
            2,
            BlockData::script(ScriptElementKind::Dialogue, "Wait."),
            DocPos::new(1, 0),
        );
    });
    wait_idle(&worker);
    assert!(
        cache.incremental_patch_count() > patches_before,
        "inserting Dialogue below Character must use incremental patch"
    );
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert!(
        !cache
            .doc_issues()
            .iter()
            .any(|it| it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue)),
        "EmptyCharacterCue must clear after adding Dialogue below Character"
    );

    // Edit 2: Delete Character block 4 ("DR. MARA") above Parenthetical "(softly)" -> raises OrphanParenthetical
    // AND clears SpeakerCasingDrift on "DR MARA" (now the only DR MARA in the document!).
    shared.edit(EditOrigin::User, |doc| {
        doc.delete_block(4, DocPos::new(4, 0));
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert_eq!(
        script_lints_only(&cache.doc_issues()),
        vec![DocSpellIssue::script_lint(
            4,
            0..8,
            "(softly)".into(),
            ScriptLintKind::OrphanParenthetical,
            None,
        )]
    );

    // Edit 3: Insert two "DR. MARA" cues at the end -> earlier untouched "DR MARA" (block 6)
    // must dynamically gain SpeakerCasingDrift -> "DR. MARA".
    shared.edit(EditOrigin::User, |doc| {
        let n = doc.block_count();
        doc.insert_block(
            n,
            BlockData::script(ScriptElementKind::Character, "DR. MARA"),
            DocPos::new(0, 0),
        );
        doc.insert_block(
            n + 1,
            BlockData::script(ScriptElementKind::Dialogue, "Here."),
            DocPos::new(0, 0),
        );
        doc.insert_block(
            n + 2,
            BlockData::script(ScriptElementKind::Character, "DR. MARA"),
            DocPos::new(0, 0),
        );
        doc.insert_block(
            n + 3,
            BlockData::script(ScriptElementKind::Dialogue, "Wait."),
            DocPos::new(0, 0),
        );
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert!(cache.doc_issues().iter().any(|it| {
        it.block == 6
            && it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift)
            && it.quick_fix.as_deref() == Some("DR. MARA")
    }));

    // Edit 4: Fix "DR MARA" -> "DR. MARA" at block 6 -> clears SpeakerCasingDrift!
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(6, 2), ".");
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert!(
        !cache
            .doc_issues()
            .iter()
            .any(|it| it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift)),
        "fixing DR MARA -> DR. MARA must clear SpeakerCasingDrift"
    );

    // Edit 5: Disable spellcheck -> clears all script lints and overlay.
    worker.set_enabled(false);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());
}

#[test]
fn removing_last_script_block_clears_overlay_and_returns_to_prose_fast_path() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        BlockData::text("hello  world"),
        BlockData::script(ScriptElementKind::Action, "She  walks."),
    ]);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(4, doc_buf, Arc::clone(&hub));
    hub.activate_document(4, shared.snapshot(), 0..2);
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert_eq!(cache.doc_issues().len(), 1);

    shared.edit(EditOrigin::User, |doc| {
        doc.delete_block(1, DocPos::new(1, 0));
    });
    wait_idle(&worker);
    assert_eq!(shared.snapshot().script_block_count(), 0);
    assert!(cache.doc_issues().is_empty());
    assert_worker_matches_oracle(&cache, &worker, &shared);
}

#[test]
fn incremental_script_patch_updates_plus_one_neighbor_same_lint_new_gen_and_dict_epoch() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "She  walks."),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
    ]);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(5, doc_buf, Arc::clone(&hub));
    hub.activate_document(5, shared.snapshot(), 0..4);
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);

    // Edit 1: Edit block 1 ("She  walks." -> "She  walks here.") keeping the exact same
    // ConsecutiveSpaces range (3..5) on a brand-new block.generation -> overlay must track it!
    let patches_before = cache.incremental_patch_count();
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(1, 10), " here");
    });
    wait_idle(&worker);
    assert!(cache.incremental_patch_count() > patches_before);
    assert_worker_matches_oracle(&cache, &worker, &shared);

    // Edit 2: Insert Action at block 2 (right above Parenthetical "(softly)") without touching
    // any Character block -> incremental patch must raise OrphanParenthetical on the +1 neighbor!
    let patches_before_insert = cache.incremental_patch_count();
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_block(
            2,
            BlockData::script(ScriptElementKind::Action, "She walks."),
            DocPos::new(1, 0),
        );
    });
    wait_idle(&worker);
    assert!(cache.incremental_patch_count() > patches_before_insert);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert!(cache.doc_issues().iter().any(|it| {
        it.block == 3
            && it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::OrphanParenthetical)
    }));

    // Edit 3: Bump dict_epoch via session_ignore -> overlay must refresh for the new epoch!
    let mut ignore = std::collections::HashSet::new();
    ignore.insert("walks".into());
    worker.set_session_ignore(Arc::new(ignore));
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
}

#[test]
fn script_lints_run_even_with_empty_dictionary_and_handle_unicode_speaker_names() {
    let doc_buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "José"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
    ]);

    let empty_dict = Arc::new(SpellDictionary::empty());
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(empty_dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(6, doc_buf, Arc::clone(&hub));
    hub.activate_document(6, shared.snapshot(), 0..2);
    wait_idle(&worker);

    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert_eq!(
        *cache.doc_issues(),
        vec![DocSpellIssue::script_lint(
            0,
            0..5,
            "José".into(),
            ScriptLintKind::SpeakerCasingDrift,
            Some("JOSÉ".into()),
        )]
    );
}

#[test]
fn script_lints_merge_overlap_sort_rank_incremental_bounds_and_leading_punct_key() {
    // 1. Leading punctuation + space in speaker key must not insert leading space into key.
    let punct_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        BlockData::script(ScriptElementKind::Character, ". MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Wait."),
    ]);
    let punct_lints = compute_script_lints_uncached(&punct_doc.snapshot());
    assert_eq!(
        punct_lints,
        vec![DocSpellIssue::script_lint(
            2,
            0..6,
            ". MARA".into(),
            ScriptLintKind::SpeakerCasingDrift,
            Some("MARA".into()),
        )]
    );

    // 2. Merge & overlap rules + sort_rank tie-breaking + dedup_by + incremental Character/Parenthetical bounds.
    let doc_buf = DocumentBuffer::from_blocks(vec![
        // 0: Parenthetical at index 0 -> OrphanParenthetical
        BlockData::script(ScriptElementKind::Parenthetical, "(start)"),
        // 1: SpeakerCasingDrift (0..10) strictly overlaps Spelling("Zzzbad", 4..10) -> Spelling shadowed
        BlockData::script(ScriptElementKind::Character, "Dr. Zzzbad"),
        BlockData::script(ScriptElementKind::Dialogue, "Hello."),
        // 3: SpeakerCasingDrift (0..4) does NOT overlap Spelling("zzzbad", 6..12) -> Spelling kept
        BlockData::script(ScriptElementKind::Character, "Mara (zzzbad)"),
        // 4: Two adjacent Spelling spans (0..6, 7..12) before ConsecutiveSpaces (12..14) + second ConsecutiveSpaces
        BlockData::script(ScriptElementKind::Dialogue, "zzzbad walkd  hello  world."),
        // 5: EmptyCharacterCue (0..15, NOT SpeakerCasingDrift) with Spelling("zzzbad", 8..14) -> Spelling kept!
        BlockData::script(ScriptElementKind::Character, "ZZZBAD (zzzbad)"),
        BlockData::script(ScriptElementKind::Action, "She walks."),
        // 7: Character with "  " at EOF -> EmptyCharacterCue (rank 1) MUST sort before ConsecutiveSpaces (rank 4)
        BlockData::script(ScriptElementKind::Character, "  "),
    ]);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(7, doc_buf, Arc::clone(&hub));
    hub.activate_document(7, shared.snapshot(), 0..8);
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);

    let issues = cache.doc_issues();
    // Block 1: only SpeakerCasingDrift (Zzzbad spelling shadowed by partial overlap).
    let b1: Vec<_> = issues.iter().filter(|it| it.block == 1).collect();
    assert_eq!(b1.len(), 1);
    assert_eq!(
        b1[0].kind,
        SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift)
    );
    // Block 3: both SpeakerCasingDrift(0..4) and Spelling("zzzbad", 6..12).
    let b3: Vec<_> = issues.iter().filter(|it| it.block == 3).collect();
    assert_eq!(b3.len(), 2);
    assert_eq!(
        b3[0].kind,
        SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift)
    );
    assert_eq!(b3[1].kind, SpellIssueKind::Spelling);
    assert_eq!(b3[1].word, "zzzbad");
    // Block 4: sorted strictly ascending (Spelling 0..6, Spelling 7..12, Spaces 12..14, Spaces 19..21).
    let b4: Vec<_> = issues.iter().filter(|it| it.block == 4).collect();
    assert_eq!(b4.len(), 4);
    assert_eq!(b4[0].raw_range, 0..6);
    assert_eq!(b4[1].raw_range, 7..12);
    assert_eq!(b4[2].raw_range, 12..14);
    assert_eq!(b4[3].raw_range, 19..21);
    // Block 5: EmptyCharacterCue (0..15) does NOT shadow Spelling("zzzbad", 8..14).
    let b5: Vec<_> = issues.iter().filter(|it| it.block == 5).collect();
    assert!(b5.iter().any(|it| it.kind == SpellIssueKind::Spelling && it.word == "zzzbad"));
    assert!(
        b5.iter()
            .any(|it| it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue))
    );
    // Block 7 ("  " at EOF): EmptyCharacterCue (rank 1) strictly before ConsecutiveSpaces (rank 4), both kept!
    let b7: Vec<_> = issues.iter().filter(|it| it.block == 7).collect();
    assert_eq!(b7.len(), 2);
    assert_eq!(
        b7[0].kind,
        SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue)
    );
    assert_eq!(
        b7[1].kind,
        SpellIssueKind::ScriptLint(ScriptLintKind::ConsecutiveSpaces)
    );

    // Incremental edits:
    // A. Edit Parenthetical at block 0 -> hits eval_script_lints_range with block_idx == 0.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 1), "soft ");
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);

    // B. Delete Dialogue at block 2 (leaving Character "Dr. Zzzbad" at block 1 unfollowed) ->
    // incremental patch MUST run the Character arm in eval_script_lints_range and raise EmptyCharacterCue.
    shared.edit(EditOrigin::User, |doc| {
        doc.delete_block(2, DocPos::new(2, 0));
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
    assert!(cache.doc_issues().iter().any(|it| {
        it.block == 1
            && it.kind == SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue)
    }));

    // C. Edit trailing Action block 5 -> neighbor Character at EOF (block 6) evaluated at block_idx + 1 == total.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(5, 0), "Now ");
    });
    wait_idle(&worker);
    assert_worker_matches_oracle(&cache, &worker, &shared);
}

#[test]
fn script_lints_skip_materialized_transcluded_blocks_in_full_sweep_and_incremental_patch() {
    let parent_buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::transclusion("child_script.md"),
        BlockData::script(ScriptElementKind::Parenthetical, "(whispering)"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Clean parent line."),
    ]);
    let tid = *parent_buf.transclusions().keys().next().expect("slot id");

    // Child contains Dialogue with double spaces, lowercase speaker cue voting against "MARA",
    // and trailing Dialogue that would hide parent block 2's OrphanParenthetical if leaked.
    let child_buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Dialogue, "Transcluded  double  space."),
        BlockData::script(ScriptElementKind::Character, "Mara"),
        BlockData::script(ScriptElementKind::Character, "Mara"),
        BlockData::script(ScriptElementKind::Dialogue, "Child closing line."),
    ]);
    let exp =
        folio_core::resolve_transclusion_snapshot("child_script.md", &child_buf.snapshot(), 512);

    let dict = script_dict();
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(8, parent_buf, Arc::clone(&hub));
    hub.activate_document(8, shared.snapshot(), 0..5);
    wait_idle(&worker);

    // 1. Incremental DerivedTransclusion writeback splicing 4 script blocks into `tid`.
    let wb = folio_core::build_transclusion_writeback(
        8,
        &shared.snapshot(),
        (tid, "child_script.md".into()),
        exp,
        false,
    )
    .expect("transclusion writeback");
    assert!(shared.apply_writeback(wb).changed);
    wait_idle(&worker);

    let snap = shared.snapshot();
    let uncached = compute_script_lints_uncached(&snap);
    assert!(
        uncached
            .iter()
            .all(|issue| snap.block(issue.block).transclusion_id.is_none()),
        "compute_script_lints_uncached must skip materialized transcluded blocks, got {uncached:?}"
    );
    // Parent block 0 ("MARA" before transclusion) is EmptyCharacterCue; parent block 5
    // ("(whispering)" after 4-block transclusion at 1..5) is OrphanParenthetical; parent block 6
    // ("MARA") must NOT suffer SpeakerCasingDrift from transcluded "Mara" cues.
    assert_eq!(
        uncached,
        vec![
            DocSpellIssue::script_lint(
                0,
                0..4,
                "MARA".into(),
                ScriptLintKind::EmptyCharacterCue,
                None,
            ),
            DocSpellIssue::script_lint(
                5,
                0..12,
                "(whispering)".into(),
                ScriptLintKind::OrphanParenthetical,
                None,
            ),
        ]
    );
    assert_worker_matches_oracle(&cache, &worker, &shared);

    // 2. Cold full sweep on a fresh worker must produce the exact same parent-only issues.
    let cold_cache = Arc::new(SharedSpellCache::new());
    let cold_worker = Arc::new(SpellWorker::spawn(script_dict(), Arc::clone(&cold_cache)));
    let cold_hub = DocumentIndexHub::new();
    cold_hub.register(Arc::clone(&cold_worker) as Arc<dyn DocIndexSubscriber>);
    cold_hub.activate_document(8, shared.snapshot(), 0..8);
    wait_idle(&cold_worker);
    assert_eq!(*cold_cache.doc_issues(), *cache.doc_issues());
}
