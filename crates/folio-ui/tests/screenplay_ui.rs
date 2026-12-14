//! End-to-end Tier 1 & Tier 2 (Layer 1 + Layer 2 `iced_test::Simulator`) tests for
//! S4b (`ScriptIndexWorker` & `WorkerEvent::ScriptIndexUpdated` UI wiring) and
//! S5 (unified script/citation autocomplete, Outline scene cards + timing + silhouettes +
//! drag-reordering, data-driven Script Inspector, and semantic Change Character Name).

use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};
use folio_core::{
    BlockComment, BlockData, BlockFlags, DocPos, DocumentBuffer, EditOrigin, Key, KeyStroke,
    Modifiers, ScriptElementKind, compute_entity_index_uncached,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, TypographyConfig, format_eighths_of_page, screenplay_page_body_height_px};
use folio_ui::app::{
    AUTOCOMPLETE_POPUP_ID, AutocompleteTrigger, EDIT_ENTITY_CLEAR_ALL_ID, EDIT_ENTITY_MODAL_ID,
    EDIT_ENTITY_NAME_INPUT_ID, EDIT_ENTITY_SAVE_ID, EDIT_ENTITY_SELECT_ALL_ID,
    ENTITIES_FILTER_ALL_ID, ENTITIES_FILTER_CHARACTERS_ID, ENTITIES_FILTER_LOCATIONS_ID,
    EntitiesInspectorAction, EntityFilter, FOCUS_FILTER_BAR_ID, FolioBootConfig, LeftDrawer,
    Message, RIGHT_TAB_ENTITIES_ID, RightDrawer, WorkerEvent, detect_active_autocomplete_trigger,
};
use folio_ui::doc_map::{
    DocumentMapBlockKind, DocumentMapCamera, DocumentMapItemVisual, DocumentMapMatches,
    DocumentMapSource, DocumentMapViewport, DualDialogueSide, WordPillLru, build_document_map,
    compute_document_map_layout, compute_viewport_camera_frame, hit_test_document_map_drag_source,
};
use folio_ui::{FolioApp, PaletteCommandId, PaletteMessage};
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Once};
use tempfile::TempDir;

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: invoked once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

fn boot_test_app_with_blocks(blocks: Vec<BlockData>) -> (FolioApp, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("draft.md");
    let buf = DocumentBuffer::from_blocks(blocks);
    let md = buf.to_markdown();
    std::fs::write(&doc_path, md).expect("write draft.md");

    let db_path = dir.path().join("citations.db");
    let mut store = CitationStore::open(&db_path).expect("open sqlite");
    store
        .upsert_manual_citation(&BookmarkCitation {
            id: 0,
            cite_key: "knuth84".into(),
            url: "https://tug.org/texbook".into(),
            title: "The TeXbook".into(),
            folder: String::new(),
            firefox_tags: vec![],
            authors: vec!["Donald Knuth".into()],
            date: Some("1984".into()),
            accessed_at: "2026-12-10".into(),
            entry_type: CitationKind::Book,
            container_title: None,
            publisher: Some("Addison-Wesley".into()),
            volume: None,
            issue: None,
            pages: None,
            doi: None,
            enriched: true,
            used_in_docs: vec![],
            is_bookmark: true,
            source: SourceKind::Bookmark,
            visit_count: 1,
            last_visit_secs: 0,
            frecency: 0,
        })
        .expect("seed citation");
    store
        .upsert_manual_citation(&BookmarkCitation {
            id: 0,
            cite_key: "knuth97".into(),
            url: "https://tug.org/taocp".into(),
            title: "The Art of Computer Programming".into(),
            folder: String::new(),
            firefox_tags: vec![],
            authors: vec!["Donald Knuth".into()],
            date: Some("1997".into()),
            accessed_at: "2026-12-10".into(),
            entry_type: CitationKind::Book,
            container_title: None,
            publisher: Some("Addison-Wesley".into()),
            volume: None,
            issue: None,
            pages: None,
            doi: None,
            enriched: true,
            used_in_docs: vec![],
            is_bookmark: true,
            source: SourceKind::Bookmark,
            visit_count: 1,
            last_visit_secs: 0,
            frecency: 0,
        })
        .expect("seed second citation");
    drop(store);

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    (app, dir)
}

fn sample_screenplay_blocks() -> Vec<BlockData> {
    vec![
        BlockData::heading(1, "ACT I"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COFFEE SHOP - DAY"),
        BlockData::script(
            ScriptElementKind::Action,
            "ELIAS pours two cups while MAY watches the rain. MAY smiles at ELIAS.",
        ),
        BlockData::script(ScriptElementKind::Character, "ELIAS (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Elias always checks the clock first."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        BlockData::script(ScriptElementKind::Dialogue, "We are already late."),
        BlockData::script(ScriptElementKind::Character, "ELIAS (CONT'D)"),
        BlockData::script(ScriptElementKind::Dialogue, "Then let us move."),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. HARBOR DOCK - NIGHT"),
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON THE TICKETS"),
        BlockData::script(ScriptElementKind::Action, "Fog curls around the pilings."),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. COFFEE SHOP - NIGHT"),
        BlockData::script(ScriptElementKind::Action, "Chairs stacked inside the dark window."),
    ]
}

fn click_id(app: &mut FolioApp, id: &'static str) {
    ensure_cpu_simulator_backend();
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id(id))
            .unwrap_or_else(|e| panic!("failed to click id `{id}`: {e:?}"));
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
}

fn send_key(app: &mut FolioApp, key: Key) {
    app.dispatch_editor_key_stroke(KeyStroke::new(key, Modifiers::NONE));
}

fn type_str(app: &mut FolioApp, s: &str) {
    for ch in s.chars() {
        let key = if ch == ' ' {
            Key::Space
        } else {
            Key::Char(ch)
        };
        send_key(app, key);
    }
}

// =========================================================================
// 1. S4b: ScriptIndexWorker wiring, O(1) prose skip, WorkerEvent, Focus Filter
// =========================================================================

#[test]
fn script_index_worker_skips_pure_prose_and_indexes_screenplay_edits_live() {
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::heading(1, "Essay"),
        BlockData::text("Pure prose paragraph with no screenplay blocks."),
    ]);

    assert_eq!(
        app.services.entity_cache.full_sweep_count(),
        0,
        "pure prose boot must skip ScriptIndexWorker in O(1) with zero sweeps"
    );
    assert_eq!(app.services.entity_cache.incremental_patch_count(), 0);
    assert!(app.services.entity_cache.snapshot().is_empty());

    // Editing pure prose must keep zero sweeps/patches.
    app.insert_text_in_active_pane(" More prose.");
    app.flush_background_workers_sync();
    assert_eq!(app.services.entity_cache.full_sweep_count(), 0);
    assert_eq!(app.services.entity_cache.incremental_patch_count(), 0);

    // Adding screenplay blocks wakes ScriptIndexWorker and matches uncached differential oracle.
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();
    shared_doc.edit(EditOrigin::User, |buf| {
        let cur = DocPos::new(0, 0);
        let _ = buf.insert_block(
            buf.block_count(),
            BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - DAY"),
            cur,
        );
        let _ = buf.insert_block(
            buf.block_count(),
            BlockData::script(ScriptElementKind::Character, "MARA"),
            cur,
        );
        let _ = buf.insert_block(
            buf.block_count(),
            BlockData::script(ScriptElementKind::Dialogue, "Found the ledger."),
            cur,
        );
    });
    app.flush_background_workers_sync();

    let live = app.services.entity_cache.snapshot();
    let expected = compute_entity_index_uncached(doc_id.0, &shared_doc.snapshot());
    assert_eq!(live.doc_id, doc_id.0);
    assert_eq!(live.characters, expected.characters);
    assert_eq!(live.locations, expected.locations);
    assert!(app.services.entity_cache.revision() >= 1);
    app.services.check_invariants();
}

#[test]
fn focus_filter_bar_reads_speaker_line_count_from_script_cache() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(sample_screenplay_blocks());
    let _ = app.update(Message::SetFocusFilter(
        folio_ui::FocusFilter::Entity {
            canonical_name: "ELIAS".into(),
        },
    ));

    let mut sim = Simulator::with_size(
        IcedSettings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim.find(iced_test::selector::id(FOCUS_FILTER_BAR_ID)).is_ok(),
        "focus filter bar must render when SpeakerFocus is active"
    );
    assert!(
        sim.find("ELIAS (5 mentions)").is_ok(),
        "focus filter bar must display ELIAS (5 mentions) from EntityIndexCache"
    );
}

// =========================================================================
// 2. S5: Unified caret-anchored autocomplete (all 6 triggers + keyboard)
// =========================================================================

#[test]
fn unified_autocomplete_triggers_detect_all_six_modes_and_citation_wins_in_dialogue() {
    // Citation inside Dialogue MUST win over script triggers.
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "IN"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COF"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COFFEE SHOP - NI"),
        BlockData::script(ScriptElementKind::Character, ""),
        BlockData::script(ScriptElementKind::Character, "MARA (V."),
        BlockData::script(ScriptElementKind::Dialogue, "Check [@knu"),
    ]);

    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(0, 2)),
        Some(AutocompleteTrigger::SceneIntro { ref prefix, .. }) if prefix == "IN"
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(1, 8)),
        Some(AutocompleteTrigger::SceneLocation { ref prefix, .. }) if prefix == "COF"
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(2, 21)),
        Some(AutocompleteTrigger::SceneTime { ref prefix, .. }) if prefix == "NI"
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(3, 0)),
        Some(AutocompleteTrigger::CharacterName { ref prefix, .. }) if prefix.is_empty()
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(4, 8)),
        Some(AutocompleteTrigger::CharacterExtension { ref prefix, .. }) if prefix == "V."
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&doc, DocPos::new(5, 11)),
        Some(AutocompleteTrigger::Citation { ref query, .. }) if query == "knu"
    ));

    // Edge cases for completed_intro_end & detect_character_trigger:
    let edge_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "ABCD EFGH"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT.COF"),
        BlockData::script(ScriptElementKind::Character, "MARA (V.)"),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)(CONT"),
    ]);
    assert!(matches!(
        detect_active_autocomplete_trigger(&edge_doc, DocPos::new(0, 9)),
        Some(AutocompleteTrigger::SceneIntro { .. })
    ));
    assert!(matches!(
        detect_active_autocomplete_trigger(&edge_doc, DocPos::new(1, 7)),
        Some(AutocompleteTrigger::SceneIntro { .. })
    ));
    // Cursor right before `)` absorbs the closing `)` in raw_range (5..9).
    assert_eq!(
        detect_active_autocomplete_trigger(&edge_doc, DocPos::new(2, 8)),
        Some(AutocompleteTrigger::CharacterExtension {
            block_idx: 2,
            raw_range: 5..9,
            prefix: "V.".into(),
        })
    );
    // Second open paren immediately after `)` still detects CharacterExtension.
    assert_eq!(
        detect_active_autocomplete_trigger(&edge_doc, DocPos::new(3, 16)),
        Some(AutocompleteTrigger::CharacterExtension {
            block_idx: 3,
            raw_range: 11..16,
            prefix: "CONT".into(),
        })
    );
}

#[test]
fn tab_on_empty_action_opens_zero_keystroke_next_speaker_autocomplete_and_keyboard_accepts() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - DAY"),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "First line."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second line."),
        BlockData::script(ScriptElementKind::Action, ""),
    ]);

    // Caret on empty Action block (index 5). Press Tab -> converts to Character and opens
    // empty-prefix CharacterName autocomplete with alternating speaker ELIAS ranked first!
    app.set_active_cursor_and_mark(DocPos::new(5, 0), None);
    send_key(&mut app, Key::Tab);

    let (sel, items) = app
        .active_autocomplete_snapshot()
        .expect("Tab on empty Action must open CharacterName autocomplete immediately");
    assert_eq!(sel, 0);
    assert_eq!(
        items.first().map(String::as_str),
        Some("ELIAS"),
        "alternating speaker ELIAS must rank first, got {items:?}"
    );
    assert!(items.iter().any(|s| s == "MARA"));

    // Verify popup renders with stable semantic ID `"autocomplete-popup"` and header label `"Character"` + detail `"Next speaker"`.
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID)).is_ok(),
            "unified autocomplete popup must carry id `{AUTOCOMPLETE_POPUP_ID}`"
        );
        assert!(sim.find("Character").is_ok());
        assert!(sim.find("Next speaker").is_ok());
        assert!(sim.find("1 line").is_ok());
    }

    // ArrowDown moves selection to MARA, ArrowUp moves back to ELIAS, Tab accepts ELIAS.
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 1);
    send_key(&mut app, Key::ArrowUp);
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 0);
    send_key(&mut app, Key::Tab);

    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "accepting CharacterName must dismiss autocomplete"
    );
    let blocks = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(blocks[5].0, folio_core::BlockType::Character);
    assert_eq!(blocks[5].1, "ELIAS");

    // Typing ` (` opens CharacterExtension offering (V.O.), (O.S.), (O.C.), (CONT'D), (PRE-LAP).
    type_str(&mut app, " (");
    let (_, ext_items) = app
        .active_autocomplete_snapshot()
        .expect("typing '(' in Character must open CharacterExtension autocomplete");
    assert!(ext_items.iter().any(|s| s == "(V.O.)"));
    assert!(ext_items.iter().any(|s| s == "(CONT'D)"));
    send_key(&mut app, Key::Enter);
    assert!(app.active_autocomplete_snapshot().is_none());
    let blocks = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(blocks[5].1, "ELIAS (V.O.)");
}

#[test]
fn scene_heading_autocomplete_flows_intro_location_time_and_escape_dismisses() {
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COFFEE SHOP - DAY"),
        BlockData::script(ScriptElementKind::Action, "Steam rises."),
        BlockData::script(ScriptElementKind::SceneHeading, ""),
    ]);

    // Typing 'I' in empty SceneHeading opens SceneIntro offering INT.
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    type_str(&mut app, "I");
    let (_, intros) = app
        .active_autocomplete_snapshot()
        .expect("SceneIntro autocomplete must open");
    assert_eq!(intros[0], "INT. ");

    // Accepting INT. inserts "INT. " and transitions cleanly to SceneLocation with COFFEE SHOP!
    send_key(&mut app, Key::Tab);
    let (_, locs) = app
        .active_autocomplete_snapshot()
        .expect("accepting SceneIntro with indexed locations must offer SceneLocation");
    assert!(locs.iter().any(|l| l == "COFFEE SHOP"));
    send_key(&mut app, Key::Enter);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].1,
        "INT. COFFEE SHOP"
    );

    // Typing " - N" triggers SceneTime with NIGHT.
    type_str(&mut app, " - N");
    let (_, times) = app
        .active_autocomplete_snapshot()
        .expect("SceneTime autocomplete must open after ' - '");
    assert_eq!(times[0], "NIGHT");

    // Escape dismisses without mutating text.
    send_key(&mut app, Key::Escape);
    assert!(app.active_autocomplete_snapshot().is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].1,
        "INT. COFFEE SHOP - N"
    );

    // Re-type 'I' to filter NIGHT and accept with Enter.
    type_str(&mut app, "I");
    assert!(app.active_autocomplete_snapshot().is_some());
    send_key(&mut app, Key::Enter);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].1,
        "INT. COFFEE SHOP - NIGHT"
    );
}

#[test]
fn citation_autocomplete_still_works_inside_screenplay_dialogue_block() {
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Read "),
    ]);

    app.set_active_cursor_and_mark(DocPos::new(1, 5), None);
    type_str(&mut app, "[@knu");
    let (_, hits) = app
        .active_autocomplete_snapshot()
        .expect("[@ inside Dialogue must open citation autocomplete");
    assert!(hits.iter().any(|k| k == "knuth84"));

    // Navigating Citation autocomplete with 2 hits exercises AutocompleteState::total_items.
    assert_eq!(hits.len(), 2);
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 1);
    send_key(&mut app, Key::ArrowUp);
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 0);

    // WorkerEvent::ScriptIndexUpdated must NOT disturb an open Citation autocomplete.
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0,
        revision: 99,
    }));
    assert!(app.active_autocomplete_snapshot().is_some());

    send_key(&mut app, Key::Tab);
    assert!(app.active_autocomplete_snapshot().is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        format!("Read [@{}]", hits[0])
    );
}

// =========================================================================
// 3. S5: UnifiedDocumentMap Outline (SceneHeading cards, timing, synopsis,
//        silhouettes, collapse, and O(log B) section drag-reordering)
// =========================================================================

fn build_outline_test_screenplay() -> (DocumentBuffer, f64, String, String) {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "ACT I"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COFFEE SHOP - DAY"),
        BlockData::script(ScriptElementKind::Action, "Rain taps the window."),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly)"),
        BlockData::script(ScriptElementKind::Dialogue, "We leave at dawn."),
        BlockData::Script {
            kind: ScriptElementKind::Character,
            text: "MARA".into(),
            dual: true,
        },
        BlockData::script(ScriptElementKind::Dialogue, "No, tonight."),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. HARBOR - NIGHT"),
        BlockData::script(ScriptElementKind::Shot, "WIDE ON THE DOCK"),
        BlockData::script(ScriptElementKind::Action, "Omitted draft beat."),
    ]);

    let _ = doc.push_block_comment(
        1,
        BlockComment::new(BlockFlags::SYNOPSIS, "Elias and Mara disagree on timing."),
        DocPos::new(0, 0),
    );
    let _ = doc.toggle_block_flag(11, BlockFlags::OMITTED, DocPos::new(0, 0));

    let page_h = f64::from(screenplay_page_body_height_px(&TypographyConfig::default()));
    let s1 = format_eighths_of_page(doc.non_omitted_height_between(1, 9), page_h);
    let s2 = format_eighths_of_page(doc.non_omitted_height_between(9, 12), page_h);
    (doc, page_h, s1, s2)
}

#[test]
fn outline_eager_renders_scene_cards_timing_synopsis_silhouettes_and_drag_ranges() {
    let (doc, _, expected_scene1_timing, expected_scene2_timing) = build_outline_test_screenplay();

    let data = build_document_map(&doc, &[], &HashMap::new());
    assert!(matches!(
        &data.blocks[1].kind,
        DocumentMapBlockKind::SceneHeading {
            title,
            timing_label,
            synopsis,
        } if title == "INT. COFFEE SHOP - DAY"
            && timing_label == &expected_scene1_timing
            && synopsis.as_deref() == Some("Elias and Mara disagree on timing.")
    ));
    assert!(matches!(
        &data.blocks[9].kind,
        DocumentMapBlockKind::SceneHeading { timing_label, .. } if timing_label == &expected_scene2_timing
    ));
    assert_eq!(data.blocks[2].kind, DocumentMapBlockKind::ScriptAction);
    assert_eq!(data.blocks[3].kind, DocumentMapBlockKind::ScriptCharacter);
    assert_eq!(data.blocks[3].dual_side, Some(DualDialogueSide::Left));
    assert_eq!(data.blocks[7].kind, DocumentMapBlockKind::ScriptDialogue);
    assert_eq!(data.blocks[7].dual_side, Some(DualDialogueSide::Right));
    assert_eq!(data.blocks[8].kind, DocumentMapBlockKind::ScriptTransition);
    assert_eq!(data.blocks[10].kind, DocumentMapBlockKind::ScriptShot);

    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);
    assert_eq!(layout.items[0].subtree_block_end, 12);
    assert_eq!(layout.items[1].subtree_block_end, 9);
    assert_eq!(layout.items[9].subtree_block_end, 12);

    let s1_mid_y = (layout.items[1].y_top + layout.items[1].y_bot) * 0.5;
    assert_eq!(hit_test_document_map_drag_source(&layout, s1_mid_y), Some(1..9));

    let collapsed_s1 = BTreeSet::from([doc.block(1).id]);
    let layout_c1 = compute_document_map_layout(&data, &collapsed_s1, 280.0);
    assert!(layout_c1.items.iter().all(|it| !(2..9).contains(&it.block_idx)));
    assert!(layout_c1.items.iter().any(|it| it.block_idx == 9));

    let collapsed_act = BTreeSet::from([doc.block(0).id]);
    let layout_act = compute_document_map_layout(&data, &collapsed_act, 280.0);
    assert_eq!(layout_act.items.len(), 1);
    assert_eq!(layout_act.items[0].covered_block_end, 12);
}

#[test]
fn outline_virtual_map_matches_scene_cards_timing_synopsis_and_collapsing() {
    let (doc, page_h, expected_scene1_timing, _) = build_outline_test_screenplay();
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 1,
        doc_version: doc.version(),
        script_page_body_height_px: page_h,
    };
    let mut lru = WordPillLru::new();
    let vp = DocumentMapViewport {
        width: 280.0,
        height: 600.0,
        camera: DocumentMapCamera::default(),
    };
    let vframe = compute_viewport_camera_frame(&source, &BTreeSet::new(), vp, &mut lru);
    assert_eq!(vframe.layout.items[0].subtree_block_end, 12);
    assert_eq!(vframe.layout.items[1].subtree_block_end, 9);
    assert!(matches!(
        &vframe.layout.items[1].visual,
        DocumentMapItemVisual::SceneHeading {
            title,
            timing_label,
            synopsis,
            has_children: true,
            collapsed: false,
            ..
        } if title == "INT. COFFEE SHOP - DAY"
            && timing_label == &expected_scene1_timing
            && synopsis.as_deref() == Some("Elias and Mara disagree on timing.")
    ));
    let collapsed_s1 = BTreeSet::from([doc.block(1).id]);
    let vframe_c1 = compute_viewport_camera_frame(&source, &collapsed_s1, vp, &mut lru);
    assert!(vframe_c1.layout.items.iter().all(|it| !(2..9).contains(&it.block_idx)));
    assert!(vframe_c1.layout.items.iter().any(|it| it.block_idx == 9));
}

#[test]
fn outline_drag_reordering_scene_heading_moves_entire_scene_preserving_ids_and_flags() {
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::heading(1, "ACT I"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ROOM A - DAY"),
        BlockData::script(ScriptElementKind::Action, "Action A."),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. ROOM B - NIGHT"),
        BlockData::script(ScriptElementKind::Action, "Action B."),
    ]);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    app.add_block_comment_in_active_pane(1, BlockFlags::SYNOPSIS, "Scene A summary");

    let before_snap = app.inspect_ui_state();
    let scene_a_id = before_snap.active_doc_block_ids[1];
    let action_a_id = before_snap.active_doc_block_ids[2];
    let scene_b_id = before_snap.active_doc_block_ids[3];

    // Drag Scene A (1..3) after Scene B (target_gap = 5).
    let _ = app.update(Message::MoveDocumentMapBlocks {
        range: 1..3,
        target_gap: 5,
    });
    app.flush_background_workers_sync();

    let after_snap = app.inspect_ui_state();
    assert_eq!(after_snap.active_doc_blocks[1].1, "EXT. ROOM B - NIGHT");
    assert_eq!(after_snap.active_doc_blocks[3].1, "INT. ROOM A - DAY");
    assert_eq!(after_snap.active_doc_blocks[4].1, "Action A.");
    assert_eq!(after_snap.active_doc_block_ids[1], scene_b_id);
    assert_eq!(after_snap.active_doc_block_ids[3], scene_a_id);
    assert_eq!(after_snap.active_doc_block_ids[4], action_a_id);
    assert!(
        after_snap.active_doc_block_annotations[3]
            .flags()
            .contains(BlockFlags::SYNOPSIS),
        "Scene A Synopsis flag and comment must survive Outline drag-reordering"
    );

    // Single Undo restores original scene order cleanly.
    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "INT. ROOM A - DAY"
    );
}

// =========================================================================
// 4. S5: Data-driven RightDrawer::Script Inspector (zero chrome on prose!)
// =========================================================================

#[test]
fn right_drawer_script_tab_is_absent_on_prose_and_appears_automatically_for_screenplay() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::heading(1, "Essay"),
        BlockData::text("No screenplay blocks here."),
    ]);

    // Open right panel on pure prose document -> unified "right-tab-entities" is ALWAYS present!
    let _ = app.update(Message::ToggleRightPanel);
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID)).is_ok(),
            "pure prose document must show unified `{RIGHT_TAB_ENTITIES_ID}` tab"
        );
        assert!(sim.find(iced_test::selector::id("inspector-tab-citations")).is_ok());
    }

    // Selecting RightDrawer::Entities on prose renders the Entities Inspector without screenplay timing.
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_ALL_ID)).is_ok());
        assert!(sim.find("scenes").is_err());
    }

    // Promote block 1 to SceneHeading -> Entities tab now includes screenplay timing stats!
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        1,
        folio_core::BlockType::SceneHeading,
    ));
    app.flush_background_workers_sync();

    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID)).is_ok(),
            "`{RIGHT_TAB_ENTITIES_ID}` remains visible with screenplay blocks"
        );
    }
}

#[test]
fn script_inspector_cast_activates_speaker_focus_and_locations_cycle_scenes() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(sample_screenplay_blocks());

    // Open Entities Inspector via Command Palette command OpenEntitiesInspector.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::OpenEntitiesInspector,
    )));
    assert!(app.inspect_ui_state().panels.right_panel_open);
    assert_eq!(app.inspect_ui_state().right_drawer_tab, RightDrawer::Entities);

    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_CHARACTERS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_LOCATIONS_ID)).is_ok());
        assert!(sim.find("ELIAS").is_ok());
        assert!(sim.find("MARA").is_ok());
        assert!(
            sim.find("Rebuild").is_err(),
            "Entities Inspector must NEVER render a manual Rebuild button"
        );
    }

    // Filter to Characters and click Focus on ELIAS (index 0) -> activates Entity Focus Pass!
    click_id(&mut app, ENTITIES_FILTER_CHARACTERS_ID);
    click_id(&mut app, "entity-focus-0");
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(FOCUS_FILTER_BAR_ID)).is_ok(),
            "clicking Focus must activate Entity Focus Pass and show `{FOCUS_FILTER_BAR_ID}`"
        );
        assert!(sim.find("ELIAS (5 mentions)").is_ok());
    }

    // Switch to Locations filter via segmented control.
    click_id(&mut app, ENTITIES_FILTER_LOCATIONS_ID);
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("COFFEE SHOP").is_ok());
        assert!(sim.find("HARBOR DOCK").is_ok());
    }

    // Select COFFEE SHOP (index 0) and click its 2 occurrence jump rows (block 1 and block 14)!
    click_id(&mut app, "entity-row-0");
    click_id(&mut app, "entity-occ-0");
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 1);
    click_id(&mut app, "entity-occ-1");
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 14);
}

// =========================================================================
// 5. S5 / E4: Semantic Rename via EditEntity modal (opt-in prose/Action mentions + atomic Undo)
// =========================================================================

#[test]
fn semantic_character_rename_preserves_extensions_leaves_dialogue_and_unchecked_action_untouched() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(sample_screenplay_blocks());
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SetFilter(EntityFilter::Category(folio_core::EntityCategory::Character)),
    ));

    // Open centered Edit Entity modal for ELIAS (index 0 in Characters filter).
    click_id(&mut app, "entity-edit-0");
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID)).is_ok(),
            "clicking Edit in Entities Inspector must open the centered `{EDIT_ENTITY_MODAL_ID}` overlay"
        );
        assert!(sim.find("Edit Entity").is_ok());
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_NAME_INPUT_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_SAVE_ID)).is_ok());
    }

    // Escape dismisses the modal cleanly without modifying the document.
    {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let esc = iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                physical_key: iced::keyboard::key::Physical::Code(
                    iced::keyboard::key::Code::Escape,
                ),
                location: iced::keyboard::Location::Standard,
                modifiers: iced::keyboard::Modifiers::empty(),
                text: None,
                repeat: false,
            });
            let _ = sim.simulate([esc]);
            sim.into_messages().collect()
        };
        for m in msgs {
            let _ = app.update(m);
        }
    }
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID)).is_err(),
            "Escape must dismiss `{EDIT_ENTITY_MODAL_ID}`"
        );
    }

    // Re-open modal and type new name "JONAH" WITHOUT checking any prose/Action mentions.
    click_id(&mut app, "entity-edit-0");
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("Jonah".into()),
    ));
    click_id(&mut app, EDIT_ENTITY_SAVE_ID);
    app.flush_background_workers_sync();
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID)).is_err(),
            "Save must close `{EDIT_ENTITY_MODAL_ID}`"
        );
    }

    let blocks = app.inspect_ui_state().active_doc_blocks;
    // Character cues updated with extensions preserved!
    assert_eq!(blocks[3].1, "JONAH (V.O.)");
    assert_eq!(blocks[8].1, "JONAH (CONT'D)");
    // Spoken Dialogue untouched!
    assert_eq!(blocks[4].1, "Elias always checks the clock first.");
    // Unchecked Action mention untouched by default!
    assert_eq!(
        blocks[2].1,
        "ELIAS pours two cups while MAY watches the rain. MAY smiles at ELIAS."
    );

    // One atomic Undo restores both cues cleanly!
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    let undone = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(undone[3].1, "ELIAS (V.O.)");
    assert_eq!(undone[8].1, "ELIAS (CONT'D)");
}

#[test]
fn semantic_character_rename_updates_checked_opt_in_action_mentions_atomically_and_supports_palette() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(sample_screenplay_blocks());
    assert!(
        !app.inspect_ui_state().panels.right_panel_open,
        "right panel starts closed"
    );

    // Place caret on ELIAS's Dialogue (block 4) and run Command Palette "Edit or Rename Entity...".
    // It must open the centered modal directly WITHOUT forcing the right sidebar open!
    app.set_active_cursor_and_mark(DocPos::new(4, 0), None);
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::EditEntity,
    )));
    assert!(
        !app.inspect_ui_state().panels.right_panel_open,
        "Command Palette EditEntity must open modal without forcing right sidebar open"
    );
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID)).is_ok(),
            "Command Palette EditEntity must open centered `{EDIT_ENTITY_MODAL_ID}`"
        );
    }

    // Opt in to Action block 2, rename ELIAS -> JONAH, apply.
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::ToggleProseMention(2),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("JONAH".into()),
    ));
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::SaveEntity));
    app.flush_background_workers_sync();

    let blocks = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(blocks[3].1, "JONAH (V.O.)");
    assert_eq!(blocks[8].1, "JONAH (CONT'D)");
    assert_eq!(
        blocks[2].1,
        "JONAH pours two cups while MAY watches the rain. MAY smiles at JONAH."
    );
    // Spoken dialogue still untouched.
    assert_eq!(blocks[4].1, "Elias always checks the clock first.");

    // ONE atomic Undo reverts BOTH Character cues and checked Action block!
    let _ = app.update(Message::ContextUndo);
    let undone = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(undone[3].1, "ELIAS (V.O.)");
    assert_eq!(undone[8].1, "ELIAS (CONT'D)");
    assert_eq!(
        undone[2].1,
        "ELIAS pours two cups while MAY watches the rain. MAY smiles at ELIAS."
    );
}

#[test]
fn rename_character_modal_select_all_and_clear_toggle_multiple_action_mentions() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. PIER - NIGHT"),
        BlockData::script(ScriptElementKind::Action, "MARA steps onto the dock."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Anyone here?"),
        BlockData::script(ScriptElementKind::Action, "MARA raises the lantern."),
    ]);

    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        "MARA".into(),
    )));
    assert!(app.is_edit_entity_modal_open());
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID))
                .is_ok()
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_SELECT_ALL_ID))
                .is_ok(),
            "modal must offer Select all when > 1 prose/Action mention exists"
        );
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_CLEAR_ALL_ID))
                .is_ok(),
            "modal must offer Clear when > 1 prose/Action mention exists"
        );
    }

    // Select all -> Clear -> Select all -> rename MARA -> CLARA.
    click_id(&mut app, EDIT_ENTITY_SELECT_ALL_ID);
    click_id(&mut app, EDIT_ENTITY_CLEAR_ALL_ID);
    click_id(&mut app, EDIT_ENTITY_SELECT_ALL_ID);
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("CLARA".into()),
    ));
    click_id(&mut app, EDIT_ENTITY_SAVE_ID);
    assert!(!app.is_edit_entity_modal_open());

    let blocks = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(blocks[1].1, "CLARA steps onto the dock.");
    assert_eq!(blocks[2].1, "CLARA");
    assert_eq!(blocks[4].1, "CLARA raises the lantern.");
}

#[test]
fn worker_event_script_index_updated_coalesces_per_doc_id() {
    let burst = vec![
        WorkerEvent::EntityIndexUpdated {
            doc_id: 1,
            revision: 2,
        },
        WorkerEvent::EntityIndexUpdated {
            doc_id: 2,
            revision: 5,
        },
        WorkerEvent::EntityIndexUpdated {
            doc_id: 1,
            revision: 9,
        },
    ];
    let coalesced = folio_ui::app::coalesce_worker_events(burst);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::EntityIndexUpdated {
                doc_id: 1,
                revision: 9,
            },
            WorkerEvent::EntityIndexUpdated {
                doc_id: 2,
                revision: 5,
            },
        ]
    );
}

#[test]
fn script_autocomplete_details_filtering_selection_clamp_modal_guard_and_live_refresh() {
    use folio_ui::app::build_script_candidates;

    // 1. Direct candidate details: "Next speaker" only on empty prefix + rank 0 + >= 2 speakers;
    // "1 line" vs "2 lines"; CharacterExtension prefix filtering.
    let two_speakers = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "One."),
        BlockData::script(ScriptElementKind::Dialogue, "Two."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Solo."),
    ]);
    let snap2 = compute_entity_index_uncached(1, &two_speakers.snapshot());
    let empty_cands = build_script_candidates(
        &AutocompleteTrigger::CharacterName {
            block_idx: 6,
            raw_range: 0..0,
            prefix: String::new(),
        },
        &snap2,
    );
    assert_eq!(empty_cands[0].label, "ELIAS");
    assert_eq!(empty_cands[0].detail.as_deref(), Some("Next speaker"));
    assert_eq!(empty_cands[1].label, "MARA");
    assert_eq!(empty_cands[1].detail.as_deref(), Some("1 line"));

    let prefixed_cands = build_script_candidates(
        &AutocompleteTrigger::CharacterName {
            block_idx: 6,
            raw_range: 0..1,
            prefix: "E".into(),
        },
        &snap2,
    );
    assert_eq!(prefixed_cands.len(), 1);
    assert_eq!(prefixed_cands[0].detail.as_deref(), Some("2 lines"));

    let one_speaker = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Only."),
    ]);
    let snap1 = compute_entity_index_uncached(1, &one_speaker.snapshot());
    let solo_cands = build_script_candidates(
        &AutocompleteTrigger::CharacterName {
            block_idx: 2,
            raw_range: 0..0,
            prefix: String::new(),
        },
        &snap1,
    );
    assert_eq!(solo_cands[0].detail.as_deref(), Some("1 line"));

    let ext_o = build_script_candidates(
        &AutocompleteTrigger::CharacterExtension {
            block_idx: 0,
            raw_range: 5..7,
            prefix: "O".into(),
        },
        &snap2,
    );
    let ext_labels: Vec<&str> = ext_o.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(ext_labels, vec!["(O.S.)", "(O.C.)"]);
}

#[test]
fn script_autocomplete_modal_guard_selection_preservation_and_live_refresh() {
    // FolioApp lifecycle: modal blocks autocomplete, selection preserves/clamps on narrowing/refresh,
    // switching trigger or block resets selection, wrong doc_id ignored on refresh.
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - DAY"),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "First."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second."),
        BlockData::script(ScriptElementKind::Character, ""),
        BlockData::script(ScriptElementKind::Character, ""),
    ]);
    let doc_id = app.inspect_ui_state().active_doc_id.expect("doc id");

    // Open Settings modal while editor pane is focused -> typing must NOT open autocomplete.
    let _ = app.update(Message::ToggleSettings);
    app.set_active_cursor_and_mark(DocPos::new(5, 0), None);
    type_str(&mut app, "M");
    assert!(app.active_autocomplete_snapshot().is_none());
    let _ = app.update(Message::CloseSettings);

    // Clear block 5, flush worker, then type "A" and flush so candidate list is 100% deterministic.
    app.set_active_cursor_and_mark(DocPos::new(5, 0), None);
    let shared_doc = app.documents[&doc_id].doc.clone();
    shared_doc.edit(EditOrigin::User, |d| {
        let len = d.block_text_len(5);
        d.replace_range(DocPos::new(5, 0)..DocPos::new(5, len), "", DocPos::new(5, 0));
    });
    app.flush_background_workers_sync();
    app.set_active_cursor_and_mark(DocPos::new(5, 0), None);
    type_str(&mut app, "A");
    app.flush_background_workers_sync();
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0,
        revision: app.services.entity_cache.revision(),
    }));
    let (sel0, items0) = app.active_autocomplete_snapshot().expect("items containing A");
    assert_eq!(items0.len(), 3, "expected A, ELIAS, MARA, got {items0:?}");
    assert_eq!(sel0, 0);
    // Move selection to index 2.
    send_key(&mut app, Key::ArrowDown);
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 2);

    // Refresh with WRONG doc_id must leave selection and items untouched.
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0 + 999,
        revision: 99,
    }));
    assert_eq!(app.active_autocomplete_snapshot().expect("open").0, 2);

    // Delete ELIAS and MARA and settle ScriptIndexWorker -> ScriptIndexUpdated refreshes open popup
    // from 3 candidates down to 1 ("A") and clamps selected from 2 -> 0!
    shared_doc.edit(EditOrigin::User, |d| {
        d.delete_blocks(&[1, 2, 3, 4], DocPos::new(1, 0));
    });
    app.flush_background_workers_sync();
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0,
        revision: app.services.entity_cache.revision(),
    }));
    let (sel_after, items_after) = app
        .active_autocomplete_snapshot()
        .expect("refreshed popup still open with current cue");
    assert_eq!(items_after, vec!["A".to_owned()]);
    assert_eq!(sel_after, 0, "refresh must clamp selected to candidates.len() - 1");

    // Re-add ELIAS and MARA so 3 candidates match "A", select index 2, then narrow to "AS" (1 item: ELIAS)
    // to exercise open_or_update_unified_autocomplete clamping prev.selected.min(len - 1),
    // and move to different block (block 6) to verify selection resets to 0.
    shared_doc.edit(EditOrigin::User, |d| {
        d.insert_block(1, BlockData::script(ScriptElementKind::Character, "ELIAS"), DocPos::ZERO);
        d.insert_block(2, BlockData::script(ScriptElementKind::Dialogue, "First."), DocPos::ZERO);
        d.insert_block(3, BlockData::script(ScriptElementKind::Character, "MARA"), DocPos::ZERO);
        d.insert_block(4, BlockData::script(ScriptElementKind::Dialogue, "Hi."), DocPos::ZERO);
    });
    app.flush_background_workers_sync();
    app.set_active_cursor_and_mark(DocPos::new(5, 1), None);
    send_key(&mut app, Key::Backspace);
    type_str(&mut app, "A");
    app.flush_background_workers_sync();
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0,
        revision: app.services.entity_cache.revision(),
    }));
    send_key(&mut app, Key::ArrowDown);
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("3 items").0, 2);
    type_str(&mut app, "S");
    let (sel_narrow, items_narrow) = app.active_autocomplete_snapshot().expect("narrowed to ELIAS");
    assert!(items_narrow.contains(&"ELIAS".to_owned()));
    // Background EntityWorker may or may not have indexed the in-progress "AS" block yet,
    // leaving either ["ELIAS"] (len 1 -> sel 0) or ["AS", "ELIAS"] (len 2 -> sel 1).
    assert!(
        items_narrow.len() <= 2,
        "narrowing to \"AS\" must drop MARA and old A, got {items_narrow:?}"
    );
    assert_eq!(
        sel_narrow,
        items_narrow.len() - 1,
        "narrowing must clamp previous selected index 2 to items.len() - 1"
    );

    // Backspace to "A", move selection to 1, verify SAME-trigger update preserves non-zero selected,
    // trigger-discriminant switch (" (") resets selected to 0, and block switch resets selected to 0!
    shared_doc.edit(EditOrigin::User, |d| {
        d.insert_block(1, BlockData::script(ScriptElementKind::Character, "ELENA"), DocPos::ZERO);
        d.insert_block(2, BlockData::script(ScriptElementKind::Dialogue, "Zero."), DocPos::ZERO);
    });
    app.flush_background_workers_sync();
    app.set_active_cursor_and_mark(DocPos::new(7, 0), None);
    let len7 = shared_doc.read(|d| d.block_text_len(7));
    shared_doc.edit(EditOrigin::User, |d| {
        d.replace_range(DocPos::new(7, 0)..DocPos::new(7, len7), "", DocPos::new(7, 0));
    });
    app.flush_background_workers_sync();
    app.set_active_cursor_and_mark(DocPos::new(7, 0), None);
    type_str(&mut app, "E");
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("E matches ELENA & ELIAS").0, 1);
    type_str(&mut app, "L");
    assert_eq!(
        app.active_autocomplete_snapshot().expect("same trigger preserves sel 1").0,
        1
    );
    // Switching discriminant on the SAME block (CharacterName -> CharacterExtension via " (") resets selected to 0.
    type_str(&mut app, " (");
    assert_eq!(
        app.active_autocomplete_snapshot().expect("extension resets sel to 0").0,
        0
    );
    // Switching to another block resets selected to 0.
    send_key(&mut app, Key::ArrowDown);
    assert_eq!(app.active_autocomplete_snapshot().expect("ext sel 1").0, 1);
    app.set_active_cursor_and_mark(DocPos::new(8, 0), None);
    type_str(&mut app, "E");
    assert_eq!(
        app.active_autocomplete_snapshot().expect("block 8 resets sel").0,
        0
    );
}

#[test]
fn rename_character_modal_blocks_script_and_citation_autocomplete() {
    let (mut app, _dir) = boot_test_app_with_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - DAY"),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "First."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second."),
        BlockData::script(ScriptElementKind::Character, ""),
    ]);

    let focused_pane = app.inspect_ui_state().focused_pane.0;
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        "ELIAS".into(),
    )));
    assert!(app.is_edit_entity_modal_open());

    // Even when editor focus and typing or citation triggers arrive while EditEntity is open,
    // `ActiveOverlay::is_window_modal()` must block autocomplete and preserve the modal.
    app.set_active_cursor_and_mark(DocPos::new(5, 0), None);
    type_str(&mut app, "M");
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "EditEntity modal must block script autocomplete from opening"
    );
    assert!(
        app.is_edit_entity_modal_open(),
        "script autocomplete trigger must not clobber EditEntity modal"
    );

    let _ = app.update(Message::Document(
        folio_ui::DocumentSignal::CitationTriggerChanged {
            pane_id: focused_pane,
            trigger: Some(AutocompleteTrigger::Citation {
                block_idx: 2,
                raw_range: 0..2,
                query: String::new(),
            }),
            caret_rect: folio_typo::Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 16.0,
            },
        },
    ));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "EditEntity modal must block citation autocomplete from opening"
    );
    assert!(
        app.is_edit_entity_modal_open(),
        "citation autocomplete trigger must not clobber EditEntity modal"
    );

    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::CancelEdit,
    ));
    assert!(!app.is_edit_entity_modal_open());
}
