//! Tier 1 + Layer 2 Simulator tests for E3 (`fol-nbxs`):
//! unfocused `[[Entity]]` dotted-underline rendering across all 3 themes,
//! click-to-inspect via `doc_widget` unfocused-link hit-testing, and inline `[[`
//! autocomplete with 4-category creation and zero metadata mutation for bare/Character tags.

use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentMetadata, EditOrigin, EditorSession, EntityCategory,
    EntityEntry, ScriptElementKind, detect_active_entity_trigger,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    AlignmentMode, FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::app::{
    AUTOCOMPLETE_POPUP_ID, AutocompleteTrigger, EDIT_ENTITY_ALIASES_INPUT_ID,
    EDIT_ENTITY_CASE_TOGGLE_ID, EDIT_ENTITY_CAT_CONCEPT_ID, EDIT_ENTITY_CAT_LOC_ID,
    EDIT_ENTITY_MODAL_ID, EDIT_ENTITY_NAME_INPUT_ID, EDIT_ENTITY_SAVE_ID, ENTITIES_ADD_BTN_ID,
    ENTITIES_FILTER_ALL_ID, ENTITIES_FILTER_CHARACTERS_ID, ENTITIES_FILTER_CONCEPTS_ID,
    ENTITIES_FILTER_LOCATIONS_ID, ENTITIES_FILTER_TERMS_ID, ENTITIES_SCRIPT_TIMING_ID,
    EntitiesInspectorAction,
    FOCUS_FILTER_BAR_ID, FolioApp, FolioBootConfig, Message, RIGHT_TAB_ENTITIES_ID, RightDrawer,
};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::render_list::{
    DocumentFrameParams, FocusDimmingMode, FocusFilter, FrameRenderResources, PaneSurface,
    SpellFrameParams, UiBlockCache, VisibleLinkKind, VisibleLinkRect, block_matches_focus_filter,
    build_document_frame,
};
use folio_ui::theme::PaperTheme;
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Once, OnceLock};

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

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::from_entries([
            ("meet", 1),
            ("captain", 1),
            ("mara", 1),
            ("harbor", 1),
            ("diner", 1),
            ("today", 1),
        ]))
    }))
}

fn boot_test_app() -> (FolioApp, tempfile::TempDir) {
    ensure_cpu_simulator_backend();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, "").expect("write draft.md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    (app, dir)
}

#[test]
fn detect_active_entity_trigger_matches_open_tag_and_skips_code_escapes_and_pipe() {
    let t = detect_active_entity_trigger("Meet [[Cap", 10).expect("active trigger");
    assert_eq!(t.replace_range, 5..10);
    assert_eq!(t.query, "Cap");

    // Consumes auto-closed trailing `]]`.
    let t2 = detect_active_entity_trigger("Meet [[Cap]]", 10).expect("auto-closed trigger");
    assert_eq!(t2.replace_range, 5..12);
    assert_eq!(t2.query, "Cap");

    // Skips escaped `\[[`, inline code span, pipe display editing, and closed tags.
    assert!(detect_active_entity_trigger(r"Escaped \[[Cap", 14).is_none());
    assert!(detect_active_entity_trigger("Code `[[Cap", 11).is_none());
    assert!(detect_active_entity_trigger("Pipe [[Captain|Cap", 18).is_none());
    assert!(detect_active_entity_trigger("Closed [[Captain]] ", 19).is_none());
}

#[test]
fn unfocused_entity_tag_renders_dotted_underline_subtle_tint_and_visible_entity_hit_rect_across_all_themes()
{
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Meet [[Captain Mara|Mara]] at dawn."),
        BlockData::text("Captain Mara walks alone."),
    ]);
    let typo = TypographyConfig {
        alignment: AlignmentMode::RaggedRight,
        ..TypographyConfig::default()
    };

    for theme in PaperTheme::all() {
        let palette = theme.palette();
        let (entity_ink, entity_underline) = palette.entity_tag_colors(false);
        assert_ne!(
            entity_ink, palette.ink,
            "entity tint must differ from body ink on {theme:?}"
        );
        assert_ne!(
            entity_ink, palette.accent,
            "entity tint must be subtler than link accent on {theme:?}"
        );

        let mut layout = ParagraphLayoutEngine::new(shared_fonts());
        let mut atlas = GlyphAtlas::new(512, 512);
        let cache = UiBlockCache::new();
        let mut session = EditorSession::default();
        session.cursor = DocPos::new(1, 0);
        let params = DocumentFrameParams {
            viewport_width: 800.0,
            viewport_height: 600.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme,
            surface: PaneSurface::Paper,
            typo: typo.clone(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            focus_filter: FocusFilter::None,
            typewriter_scroll: false,
            show_page_breaks: false,
            ime_preedit: None,
            show_caret: false,
            drop_indicator: None,
            dragging_block: None,
            selected_blocks: BTreeSet::new(),
            image_dimensions: HashMap::new(),
            labels_epoch: 0,
            spell: SpellFrameParams::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
            screenplay_page_breaks: None,
            motion: Default::default(),
            transclusion: Default::default(),
        };
        let res = FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        };
        let frame = build_document_frame(&mut doc, &session, res, &params, |_| None);

        let entity_rects: Vec<_> = frame
            .link_rects
            .iter()
            .filter(|r| r.kind == VisibleLinkKind::Entity)
            .collect();
        assert_eq!(entity_rects.len(), 1, "expected 1 entity hit rect on {theme:?}");
        assert_eq!(entity_rects[0].block_idx, 0);
        assert_eq!(entity_rects[0].target, "Captain Mara");

        let dot_quads = frame
            .quads
            .iter()
            .filter(|q| q.kind == 0 && q.fg_color == entity_underline)
            .count();
        assert!(
            dot_quads >= 3,
            "expected dotted underline segments (>= 3) on {theme:?}, got {dot_quads}"
        );

        let tinted_glyphs = frame
            .quads
            .iter()
            .filter(|q| (q.kind == 1 || q.kind == 2) && q.fg_color == entity_ink)
            .count();
        assert!(
            tinted_glyphs >= 4,
            "expected tinted glyphs for 'Mara' on {theme:?}"
        );
    }
}

#[test]
fn clicking_unfocused_entity_tag_opens_right_inspector_and_selects_entity() {
    let (mut app, _dir) = boot_test_app();
    let pane_id = app.inspect_ui_state().focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_text(DocPos::ZERO, "Meet [[Captain Mara]] today.");
    });
    app.flush_background_workers_sync();

    app.set_visible_links_for_tests(vec![VisibleLinkRect {
        block_idx: 0,
        raw_range: 5..21,
        target: "Captain Mara".into(),
        kind: VisibleLinkKind::Entity,
        x: 120.0,
        y: 40.0,
        width: 90.0,
        height: 22.0,
    }]);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 150.0,
        local_y: 50.0,
        viewport_width: 800.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pane_id.0,
    }));

    assert!(
        app.settings.panels.right_panel_open,
        "clicking an unfocused [[Entity]] must open the right inspector"
    );
    assert_eq!(
        app.selected_inspector_entity(),
        Some("Captain Mara"),
        "clicking [[Captain Mara]] must select Captain Mara in the inspector"
    );
}

#[test]
fn inline_entity_autocomplete_offers_four_category_creation_and_respects_ef3_and_atomic_undo() {
    let (mut app, _dir) = boot_test_app();
    let pane_id = app.inspect_ui_state().focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();

    let _ = app.update(Message::Document(DocumentSignal::Focused {
        pane_id: pane_id.0,
    }));

    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_text(DocPos::ZERO, "Meet at [[Harbor Diner");
    });
    app.flush_background_workers_sync();
    let trigger = AutocompleteTrigger::Entity {
        block_idx: 0,
        raw_range: 8..22,
        query: "Harbor Diner".into(),
    };
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(trigger),
        caret_rect: folio_typo::Rect {
            x: 160.0,
            y: 40.0,
            width: 2.0,
            height: 20.0,
        },
    }));

    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID)).is_ok());
        assert!(sim.find("Create as Character").is_ok());
        assert!(sim.find("Create as Location").is_ok());
        assert!(sim.find("Create as Concept").is_ok());
        assert!(sim.find("Create as Term").is_ok());
    }

    // Accept "Create as Location" (row 1): inserts [[Harbor Diner]] + auto-inserts collapsed
    // DocumentMetadata card at block 0 in ONE atomic undoable edit.
    let _ = app.update(Message::AcceptAutocompleteIndex(1));
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert!(doc.has_metadata_block());
        assert_eq!(doc.metadata_block_index(), Some(0));
        assert_eq!(
            doc.document_metadata(),
            Some(&DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: "Harbor Diner".into(),
                    category: EntityCategory::Location,
                    aliases: Vec::new(),
                    case_sensitive: false,
                }],
                ..DocumentMetadata::default()
            })
        );
        assert_eq!(doc.block_text(1), "Meet at [[Harbor Diner]]");
    });

    // Single Undo reverts BOTH [[Harbor Diner]] AND removes auto-inserted metadata block!
    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.undo();
    });
    app.flush_background_workers_sync();
    doc_handle.read(|doc| {
        assert!(
            !doc.has_metadata_block(),
            "single undo must remove auto-inserted metadata"
        );
        assert_eq!(doc.block_text(0), "Meet at [[Harbor Diner");
    });

    // EF3: Accept "Create as Character" (row 0, default): inserts [[Harbor Diner]]
    // WITHOUT creating DocumentMetadata!
    let trigger2 = AutocompleteTrigger::Entity {
        block_idx: 0,
        raw_range: 8..22,
        query: "Harbor Diner".into(),
    };
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(trigger2),
        caret_rect: folio_typo::Rect {
            x: 160.0,
            y: 40.0,
            width: 2.0,
            height: 20.0,
        },
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Create as Character").is_ok(),
            "after undo flush, row 0 must be the Create as Character creation row"
        );
    }
    let _ = app.update(Message::AcceptAutocompleteIndex(0));
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert!(
            !doc.has_metadata_block(),
            "EF3: choosing default Character must NOT create or mutate DocumentMetadata"
        );
        assert_eq!(doc.block_text(0), "Meet at [[Harbor Diner]]");
    });
}

fn click_widget_id(app: &mut FolioApp, widget_id: &'static str) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id(widget_id))
            .unwrap_or_else(|e| panic!("failed to click `{widget_id}`: {e:?}"));
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
}

fn replace_active_doc_blocks(app: &mut FolioApp, blocks: Vec<BlockData>) {
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        let mut iter = blocks.into_iter();
        let first = iter.next().unwrap_or_else(|| BlockData::text(""));
        doc.insert_block(0, first, DocPos::ZERO);
        while doc.block_count() > 1 {
            doc.delete_block(1, DocPos::ZERO);
        }
        for (idx, blk) in iter.enumerate() {
            doc.insert_block(idx + 1, blk, DocPos::ZERO);
        }
    });
    app.flush_background_workers_sync();
}

#[test]
fn entities_inspector_renders_five_filter_pills_counts_occurrences_and_screenplay_timing() {
    let (mut app, _dir) = boot_test_app();
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    replace_active_doc_blocks(
        &mut app,
        vec![
            BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![
                    EntityEntry {
                        canonical_name: "Harbor Diner".into(),
                        category: EntityCategory::Location,
                        aliases: Vec::new(),
                        case_sensitive: false,
                    },
                    EntityEntry {
                        canonical_name: "Entropy".into(),
                        category: EntityCategory::Concept,
                        aliases: Vec::new(),
                        case_sensitive: false,
                    },
                    EntityEntry {
                        canonical_name: "Qubit".into(),
                        category: EntityCategory::Term,
                        aliases: Vec::new(),
                        case_sensitive: false,
                    },
                ],
                ..DocumentMetadata::default()
            })),
            BlockData::text("Meet [[Captain Mara|Mara]] at Harbor Diner."),
            BlockData::text("Captain Mara studies Entropy and Qubit."),
        ],
    );

    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_ALL_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_CHARACTERS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_LOCATIONS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_CONCEPTS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_FILTER_TERMS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(ENTITIES_ADD_BTN_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id(ENTITIES_SCRIPT_TIMING_ID)).is_err(),
            "pure prose doc must not render screenplay timing band"
        );
        assert!(sim.find("4 entities").is_ok());
        assert!(sim.find("Captain Mara").is_ok());
        assert!(sim.find("Harbor Diner").is_ok());
        assert!(sim.find("Entropy").is_ok());
        assert!(sim.find("Qubit").is_ok());
    }

    // Filter to Terms -> only Qubit visible; filter back to Characters -> select Captain Mara.
    click_widget_id(&mut app, ENTITIES_FILTER_TERMS_ID);
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Qubit").is_ok());
        assert!(sim.find("Captain Mara").is_err());
    }
    click_widget_id(&mut app, ENTITIES_FILTER_CHARACTERS_ID);
    click_widget_id(&mut app, "entity-row-0");
    assert_eq!(app.selected_inspector_entity(), Some("Captain Mara"));
    // Occurrence 0 is Tag in block 1, occurrence 1 is Prose in block 2.
    click_widget_id(&mut app, "entity-occ-1");
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 2);
    click_widget_id(&mut app, "entity-occ-0");
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 1);

    // Add a SceneHeading -> screenplay timing stats band appears in Entities Inspector.
    doc_handle.edit(EditOrigin::User, |doc| {
        doc.insert_block(
            3,
            BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - DAY"),
            DocPos::new(1, 0),
        );
    });
    app.flush_background_workers_sync();
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(ENTITIES_SCRIPT_TIMING_ID)).is_ok(),
            "Entities Inspector must display screenplay timing stats when script_block_count > 0"
        );
    }
}

#[test]
fn edit_entity_modal_adds_metadata_atomically_and_semantic_rename_preserves_custom_display_ef4() {
    let (mut app, _dir) = boot_test_app();
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    replace_active_doc_blocks(
        &mut app,
        vec![
            BlockData::text("Meet [[OldName|Custom]] at dusk."),
            BlockData::text("OldName waits quietly."),
            BlockData::text("Unrelated paragraph."),
        ],
    );
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));

    // 1. Click "+ Add", create Location "Harbor" with alias "the docks" and case-sensitive = true.
    click_widget_id(&mut app, ENTITIES_ADD_BTN_ID);
    assert!(app.is_edit_entity_modal_open());
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_NAME_INPUT_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_ALIASES_INPUT_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EDIT_ENTITY_CASE_TOGGLE_ID)).is_ok());
    }
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("Harbor".into()),
    ));
    click_widget_id(&mut app, EDIT_ENTITY_CAT_LOC_ID);
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::AliasesChanged("the docks, pier".into()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::CaseSensitiveToggled(true),
    ));
    click_widget_id(&mut app, EDIT_ENTITY_SAVE_ID);
    app.flush_background_workers_sync();
    assert!(!app.is_edit_entity_modal_open());

    doc_handle.read(|doc| {
        assert_eq!(doc.metadata_block_index(), Some(0));
        let meta = doc.document_metadata().expect("auto-inserted metadata");
        assert_eq!(meta.entities.len(), 1);
        assert_eq!(meta.entities[0].canonical_name, "Harbor");
        assert_eq!(meta.entities[0].category, EntityCategory::Location);
        assert_eq!(meta.entities[0].aliases, vec!["the docks", "pier"]);
        assert!(meta.entities[0].case_sensitive);
    });

    // Single Undo removes the auto-inserted metadata block cleanly.
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    doc_handle.read(|doc| assert!(!doc.has_metadata_block()));

    // 2. EF4: Semantic Rename of OldName -> NewName via EditEntity modal preserves Custom display!
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        "OldName".into(),
    )));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("NewName".into()),
    ));
    click_widget_id(&mut app, EDIT_ENTITY_CAT_CONCEPT_ID);
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::AliasesChanged("AliasOne".into()),
    ));
    click_widget_id(&mut app, EDIT_ENTITY_SAVE_ID);
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert_eq!(doc.metadata_block_index(), Some(0));
        assert_eq!(
            doc.block_text(1),
            "Meet [[NewName|Custom]] at dusk.",
            "EF4: Semantic Rename must update target while preserving Custom display text"
        );
        assert_eq!(
            doc.block_text(2),
            "OldName waits quietly.",
            "unchecked plain-prose mention stays untouched by default"
        );
        let meta = doc.document_metadata().expect("metadata saved");
        assert_eq!(meta.entities[0].canonical_name, "NewName");
        assert_eq!(meta.entities[0].category, EntityCategory::Concept);
        assert_eq!(meta.entities[0].aliases, vec!["AliasOne"]);
    });

    // Single atomic Undo reverts BOTH the [[NewName|Custom]] rename AND auto-inserted metadata!
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    doc_handle.read(|doc| {
        assert!(!doc.has_metadata_block());
        assert_eq!(doc.block_text(0), "Meet [[OldName|Custom]] at dusk.");
    });
}

#[test]
fn entity_focus_pass_dims_non_matching_blocks_across_prose_aliases_and_screenplay() {
    let (mut app, _dir) = boot_test_app();
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    replace_active_doc_blocks(
        &mut app,
        vec![
            BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: "Valen".into(),
                    category: EntityCategory::Character,
                    aliases: vec!["Captain V".into()],
                    case_sensitive: false,
                }],
                ..DocumentMetadata::default()
            })),
            BlockData::text("Meet [[Valen|The Captain]] at dawn."),
            BlockData::text("Quiet harbor with empty boats."),
            BlockData::text("Captain V checks the compass."),
            BlockData::script(ScriptElementKind::Character, "VALEN"),
            BlockData::script(ScriptElementKind::Dialogue, "Cast off now."),
        ],
    );

    let filter = FocusFilter::Entity {
        canonical_name: "Valen".into(),
    };
    let snap = doc_handle.snapshot();
    assert!(block_matches_focus_filter(&snap, 1, &filter));
    assert!(!block_matches_focus_filter(&snap, 2, &filter));
    assert!(block_matches_focus_filter(&snap, 3, &filter));
    assert!(block_matches_focus_filter(&snap, 4, &filter));
    assert!(block_matches_focus_filter(&snap, 5, &filter));

    // FocusEntityAtCaret on [[Valen|The Captain]] activates Entity Focus Pass and steps cleanly.
    app.set_active_cursor_and_mark(DocPos::new(1, 8), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(app.active_focus_filter(), filter);
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(FOCUS_FILTER_BAR_ID)).is_ok());
        assert!(sim.find("Valen (3 mentions)").is_ok());
    }

    // Step Next jumps from block 1 -> block 3 (alias mention) -> block 5 (Dialogue) -> block 1.
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 3);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 5);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 1);
}

#[test]
fn focus_filter_set_clear_caret_detection_parenthetical_turns_and_cached_bar_counts() {
    let (mut app, _dir) = boot_test_app();
    replace_active_doc_blocks(
        &mut app,
        vec![
            BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: "Valen".into(),
                    category: EntityCategory::Character,
                    aliases: vec!["Captain V".into()],
                    case_sensitive: false,
                }],
                ..DocumentMetadata::default()
            })),
            BlockData::text("Meet [[Valen|The Boss]] at dawn."),
            BlockData::text("Captain V watches the tide quietly."),
            BlockData::script(ScriptElementKind::SceneHeading, "INT."),
            BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT"),
            BlockData::script(ScriptElementKind::Character, "MARA"),
            BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
            BlockData::script(ScriptElementKind::Dialogue, "First line."),
            BlockData::script(ScriptElementKind::Character, "MARA"),
            BlockData::script(ScriptElementKind::Dialogue, "Second line."),
            BlockData::script(ScriptElementKind::Character, "SILENT"),
        ],
    );

    // 1. SetFocusFilter resolves alias -> canonical and displays cached mention counts + 1-based index.
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "Captain V".into(),
    }));
    assert_eq!(
        app.active_focus_filter(),
        FocusFilter::Entity {
            canonical_name: "Valen".into(),
        }
    );
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Valen (2 mentions)").is_ok());
        assert!(sim.find("2 / 2").is_ok());
    }

    // 2. ClearFocusFilter clears the filter and removes the floating stepper bar.
    let _ = app.update(Message::ClearFocusFilter);
    assert_eq!(app.active_focus_filter(), FocusFilter::None);
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(FOCUS_FILTER_BAR_ID)).is_err());
    }

    // 3. FocusEntityAtCaret detects prose hit only when caret is within hit range, and skips empty scenes.
    app.set_active_cursor_and_mark(DocPos::new(2, 25), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(app.active_focus_filter(), FocusFilter::None);

    app.set_active_cursor_and_mark(DocPos::new(2, 4), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(
        app.active_focus_filter(),
        FocusFilter::Entity {
            canonical_name: "Valen".into(),
        }
    );
    let _ = app.update(Message::ClearFocusFilter);

    // Caret outside [[Valen|The Boss]] tag in block 1 does not trigger focus.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(app.active_focus_filter(), FocusFilter::None);

    // Empty-location SceneHeading does not trigger focus; named SceneHeading does.
    app.set_active_cursor_and_mark(DocPos::new(3, 0), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(app.active_focus_filter(), FocusFilter::None);

    app.set_active_cursor_and_mark(DocPos::new(4, 0), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert_eq!(
        app.active_focus_filter(),
        FocusFilter::Entity {
            canonical_name: "HARBOR DINER".into(),
        }
    );

    // 4. Pure screenplay speaker with Parenthetical reports `(2 lines)` and steps over parenthetical cleanly.
    app.set_active_cursor_and_mark(DocPos::new(9, 0), None);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "MARA".into(),
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("MARA (2 lines)").is_ok());
        assert!(sim.find("2 / 2").is_ok());
    }
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 7);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.active_tab_cursor_and_mark().expect("cursor").0.block, 9);

    // 5. Pure speaker with 0 dialogue lines falls back to cue turn count (`1 line`).
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Entity {
        canonical_name: "SILENT".into(),
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("SILENT (1 line)").is_ok());
    }
}

#[test]
fn entity_autocomplete_ranking_exact_match_zero_mentions_block_idx_and_live_refresh() {
    use folio_ui::app::WorkerEvent;

    let (mut app, _dir) = boot_test_app();
    let pane_id = app.inspect_ui_state().focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    replace_active_doc_blocks(
        &mut app,
        vec![
            BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![
                    EntityEntry {
                        canonical_name: "Captain Mara".into(),
                        category: EntityCategory::Character,
                        aliases: vec!["The Boss".into()],
                        case_sensitive: false,
                    },
                    EntityEntry {
                        canonical_name: "Unused Ghost".into(),
                        category: EntityCategory::Character,
                        aliases: Vec::new(),
                        case_sensitive: false,
                    },
                    EntityEntry {
                        canonical_name: "Harbor Diner".into(),
                        category: EntityCategory::Location,
                        aliases: vec!["Pier Cafe".into()],
                        case_sensitive: false,
                    },
                ],
                ..DocumentMetadata::default()
            })),
            BlockData::text("Captain Mara visits [[Captain Mara]] once."),
            BlockData::text("Insert here: [[the"),
        ],
    );

    let caret = folio_typo::Rect {
        x: 160.0,
        y: 60.0,
        width: 2.0,
        height: 20.0,
    };

    // 1. Empty query shows `Entity` header, lists existing entities (with `Character · 2` vs `Character`),
    //    and hides `Create as ...` creation rows.
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 2,
            raw_range: 13..15,
            query: String::new(),
        }),
        caret_rect: caret,
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Entity").is_ok(), "header label must render");
        assert!(sim.find("Character · 2").is_ok());
        assert!(sim.find("Character").is_ok());
        assert!(sim.find("Character · 0").is_err(), "0-mention entity must omit count dot");
        assert!(sim.find("Create as Character").is_err(), "empty query must not show creation rows");
    }

    // 2. Alias substring query (`cafe`) matches Harbor Diner via alias_sub.
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 2,
            raw_range: 13..18,
            query: "cafe".into(),
        }),
        caret_rect: caret,
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Harbor Diner").is_ok());
    }

    // 3. Exact canonical match suppresses `Create as ...` rows.
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 2,
            raw_range: 13..18,
            query: "Captain Mara".into(),
        }),
        caret_rect: caret,
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Captain Mara").is_ok());
        assert!(sim.find("Create as Character").is_err());
    }

    // 4. Alias prefix query (`the`) on block 2 accepts Captain Mara into block 2 (not 0 or 1).
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 2,
            raw_range: 13..18,
            query: "the".into(),
        }),
        caret_rect: caret,
    }));
    let _ = app.update(Message::AcceptAutocompleteIndex(0));
    doc_handle.read(|doc| {
        assert_eq!(doc.block_text(2), "Insert here: [[Captain Mara]]");
    });

    // 5. Open autocomplete refreshes live when EntityIndexPublished arrives for active doc.
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 2,
            raw_range: 13..15,
            query: "Solstice".into(),
        }),
        caret_rect: caret,
    }));
    doc_handle.edit(EditOrigin::User, |doc| {
        doc.insert_block(3, BlockData::text("Meet [[Solstice]] now."), DocPos::ZERO);
    });
    app.flush_background_workers_sync();
    let rev = app.services.entity_cache.revision();
    let _ = app.update(Message::Worker(WorkerEvent::EntityIndexUpdated {
        doc_id: doc_id.0,
        revision: rev,
    }));
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Solstice").is_ok());
        assert!(
            sim.find("Create as Character").is_err(),
            "live refresh must drop Create rows once Solstice enters the index"
        );
    }
}
