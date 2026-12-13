use folio_core::{
    BlockData, BlockFlags, BlockType, DocumentBuffer, DocumentMetadata, DocumentMetadataField,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    BlockFlagAction, FolioBootConfig, METADATA_CARD_ID, METADATA_FIELD_ABSTRACT_ID,
    METADATA_FIELD_AFFILIATION_ID, METADATA_FIELD_AUTHOR_ID, METADATA_FIELD_CONTACT_ID,
    METADATA_FIELD_CREDIT_ID, METADATA_FIELD_DATE_ID, METADATA_FIELD_DRAFT_ID,
    METADATA_FIELD_EMAIL_ID, METADATA_FIELD_KEYWORDS_ID, METADATA_FIELD_ORCID_ID,
    METADATA_FIELD_SUBTITLE_ID, METADATA_FIELD_TITLE_ID, METADATA_FIELD_WEBSITE_ID,
    METADATA_REFRESH_BUTTON_ID, METADATA_TOGGLE_SECONDARY_ID, Message, MetadataAction,
    MetadataCardSections, document_metadata_card_height_px, infer_document_metadata,
    resolve_metadata_card_sections,
};
use folio_ui::settings::{AuthorField, AuthorProfile};
use folio_ui::{FolioApp, PaletteCommandId, command_unavailable_reason};
use iced::Size;
use iced::widget::text_editor;
use iced_test::Simulator;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

fn boot_doc(md: &str, filename: &str) -> (tempfile::TempDir, std::path::PathBuf, FolioApp) {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join(filename);
    let settings_path = dir.path().join("settings.json");
    fs::write(&doc_path, md).expect("write doc");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_today_ymd_for_tests(Some("2026-12-11".into()));
    (dir, doc_path, app)
}

#[test]
fn infer_document_metadata_prefers_h1_then_first_heading_then_filename_and_author_profile() {
    let profile = AuthorProfile {
        name: "  Alexis Purslane  ".into(),
        email: "alexis@example.org".into(),
        affiliation: "Folio Lab".into(),
        orcid: "0000-0002-1825-0097".into(),
        website: "https://folio.example".into(),
    };

    // Prefers H1 even when an H2 appears before it.
    let doc_h1 = DocumentBuffer::from_markdown("## Prelude\n\n# True Manuscript Title\n\nBody.\n");
    let inferred = infer_document_metadata(
        &doc_h1,
        Some(Path::new("/tmp/ignored-slug.md")),
        &profile,
        "2026-12-11",
    );
    assert_eq!(inferred.title, "True Manuscript Title");
    assert_eq!(inferred.author, "Alexis Purslane");
    assert_eq!(inferred.affiliation, "Folio Lab");
    assert_eq!(inferred.email, "alexis@example.org");
    assert_eq!(inferred.orcid, "0000-0002-1825-0097");
    assert_eq!(inferred.website, "https://folio.example");
    assert_eq!(inferred.date, "2026-12-11");

    // Falls back to cleaned filename stem when no headings exist.
    let doc_no_h = DocumentBuffer::from_markdown("Just body prose without any heading.\n");
    let from_file = infer_document_metadata(
        &doc_no_h,
        Some(Path::new("/tmp/notes_on-knuth_plass.md")),
        &profile,
        "2026-12-11",
    );
    assert_eq!(from_file.title, "notes on knuth plass");
}

#[test]
fn insert_metadata_seeds_from_settings_hides_in_picker_and_disables_palette_command() {
    let (_dir, _path, mut app) = boot_doc("# On Marginalia\n\nOpening paragraph.\n", "essay.md");
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::SetAuthorField(
        AuthorField::Name,
        "Alexis Purslane".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Affiliation,
        "Folio Press".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Orcid,
        "0000-0002-1825-0097".into(),
    ));

    // Before inserting: Metadata appears in Insert Picker and Command Palette command is enabled.
    assert!(command_unavailable_reason(
        PaletteCommandId::InsertDocumentMetadata,
        &app.command_palette_context_snapshot()
    )
    .is_none());
    let _ = app.update(Message::OpenInsertPicker(pane, 0, 260.0, 180.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(
            sim.find("Metadata").is_ok(),
            "Insert Picker must list Metadata when document has none"
        );
    }

    // Insert DocumentMetadata block from any slot locks it at index 0.
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::DocumentMetadata));
    let (idx, block_id, meta) = app
        .active_doc_metadata_snapshot()
        .expect("DocumentMetadata must be inserted");
    assert_eq!(idx, 0);
    assert_eq!(meta.title, "On Marginalia");
    assert_eq!(meta.author, "Alexis Purslane");
    assert_eq!(meta.affiliation, "Folio Press");
    assert_eq!(meta.orcid, "0000-0002-1825-0097");
    assert_eq!(meta.date, "2026-12-11");

    // Attempting a second insert is blocked (singleton invariant).
    let count_before = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::DocumentMetadata));
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), count_before);
    assert_eq!(app.active_doc_metadata_snapshot().map(|(_, id, _)| id), Some(block_id));

    // Insert Picker hides Metadata and Command Palette marks it unavailable.
    assert!(command_unavailable_reason(
        PaletteCommandId::InsertDocumentMetadata,
        &app.command_palette_context_snapshot()
    )
    .is_some());
    let _ = app.update(Message::OpenInsertPicker(pane, 0, 260.0, 180.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(
            sim.find("Metadata").is_err(),
            "Insert Picker must hide Metadata once the document already has one"
        );
    }
}

#[test]
fn inline_metadata_form_renders_all_fields_edits_refreshes_only_blank_and_round_trips_markdown() {
    let (dir, doc_path, mut app) = boot_doc(
        "---\ntitle: Custom Title\n---\n\n# Heading Title\n\nBody paragraph.\n",
        "paper.md",
    );
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Name,
        "Alexis Purslane".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Email,
        "alexis@example.org".into(),
    ));

    let (idx, block_id, initial) = app
        .active_doc_metadata_snapshot()
        .expect("leading YAML frontmatter must load as DocumentMetadata");
    assert_eq!(idx, 0);
    assert_eq!(initial.title, "Custom Title");
    assert!(initial.author.is_empty());

    // Inline interactive form card renders all 10 fields and the Refresh inferred button.
    let refresh_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1380.0, 900.0),
            app.view(),
        );
        for id in [
            METADATA_CARD_ID,
            METADATA_FIELD_TITLE_ID,
            METADATA_FIELD_SUBTITLE_ID,
            METADATA_FIELD_AUTHOR_ID,
            METADATA_FIELD_AFFILIATION_ID,
            METADATA_FIELD_EMAIL_ID,
            METADATA_FIELD_ORCID_ID,
            METADATA_FIELD_WEBSITE_ID,
            METADATA_FIELD_DATE_ID,
            METADATA_FIELD_KEYWORDS_ID,
            METADATA_FIELD_ABSTRACT_ID,
            METADATA_REFRESH_BUTTON_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "expected metadata widget {id} in document canvas overlay"
            );
        }
        sim.click(iced_test::selector::id(METADATA_REFRESH_BUTTON_ID))
            .expect("click Refresh inferred button");
        sim.into_messages().collect()
    };
    for m in refresh_msgs {
        let _ = app.update(m);
    }

    // Refresh inferred must keep user's Custom Title while filling blank Author, Email, Date!
    let (_, id_after_refresh, refreshed) = app.active_doc_metadata_snapshot().expect("metadata");
    assert_eq!(id_after_refresh, block_id, "durable BlockId must stay intact");
    assert_eq!(refreshed.title, "Custom Title");
    assert_eq!(refreshed.author, "Alexis Purslane");
    assert_eq!(refreshed.email, "alexis@example.org");
    assert_eq!(refreshed.date, "2026-12-11");

    // Edit Keywords via FieldChanged and Abstract via multi-line text_editor actions.
    let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
        pane_id: pane,
        block_id,
        block_idx: 0,
        field: DocumentMetadataField::Keywords,
        value: "typography, rust".into(),
    }));
    let _ = app.update(Message::Metadata(MetadataAction::AbstractAction {
        pane_id: pane,
        block_id,
        block_idx: 0,
        action: text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(
            "Line one.\nLine two.".into(),
        ))),
    }));
    // Attach a Todo flag to the metadata block too and verify saving to .md round-trips both!
    let _ = app.update(Message::BlockFlag(BlockFlagAction::ToggleFlag {
        pane_id: pane,
        block_idx: 0,
        flag: BlockFlags::TODO,
    }));

    app.save_active_document_to_path(doc_path.clone())
        .expect("save markdown with frontmatter");
    let raw_md = fs::read_to_string(&doc_path).expect("read saved md");
    assert!(raw_md.starts_with("---\ntitle: Custom Title\n"));
    assert!(raw_md.contains("author: Alexis Purslane\n"));
    assert!(raw_md.contains("keywords: [typography, rust]\n"));
    assert!(raw_md.contains("abstract: |-\n  Line one.\n  Line two.\n"));

    let reloaded = DocumentBuffer::from_markdown(&raw_md);
    reloaded.check_invariants();
    assert_eq!(
        reloaded.block(0).data,
        BlockData::document_metadata(DocumentMetadata {
            title: "Custom Title".into(),
            subtitle: String::new(),
            author: "Alexis Purslane".into(),
            affiliation: String::new(),
            email: "alexis@example.org".into(),
            orcid: String::new(),
            website: String::new(),
            date: "2026-12-11".into(),
            abstract_text: "Line one.\nLine two.".into(),
            keywords: "typography, rust".into(),
            credit: String::new(),
            draft: String::new(),
            contact: String::new(),
            ..DocumentMetadata::default()
        })
    );
    assert!(reloaded.block_flags(reloaded.block(0).id).contains(BlockFlags::TODO));
    drop(dir);
}

#[test]
fn adaptive_metadata_card_sections_heights_and_prose_toggle_work_without_hiding_populated_fields() {
    let empty = DocumentMetadata::default();
    let prose_default = resolve_metadata_card_sections(&empty, false, false);
    assert_eq!(
        prose_default,
        MetadataCardSections {
            show_scholarly: true,
            show_title_page: false,
        }
    );
    let script_default = resolve_metadata_card_sections(&empty, true, false);
    assert_eq!(
        script_default,
        MetadataCardSections {
            show_scholarly: false,
            show_title_page: true,
        }
    );
    let both = resolve_metadata_card_sections(&empty, false, true);
    assert_eq!(
        both,
        MetadataCardSections {
            show_scholarly: true,
            show_title_page: true,
        }
    );
    assert!(document_metadata_card_height_px(both) > document_metadata_card_height_px(prose_default));
    assert!(document_metadata_card_height_px(prose_default) > document_metadata_card_height_px(script_default));

    // Populated title-page fields stay visible even when toggled_secondary is false on prose.
    let populated_tp = DocumentMetadata {
        credit: "Written by".into(),
        ..DocumentMetadata::default()
    };
    assert!(resolve_metadata_card_sections(&populated_tp, false, false).show_title_page);

    // Populated scholarly fields stay visible even when toggled_secondary is false on script.
    let populated_sch = DocumentMetadata {
        orcid: "0000-0002-1825-0097".into(),
        ..DocumentMetadata::default()
    };
    assert!(resolve_metadata_card_sections(&populated_sch, true, false).show_scholarly);

    // Prose doc: title-page fields hidden initially, revealed by clicking METADATA_TOGGLE_SECONDARY_ID.
    let (_dir, _path, mut app) = boot_doc("---\ntitle: Essay\n---\n\nBody.\n", "essay.md");
    let toggle_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(METADATA_FIELD_AFFILIATION_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(METADATA_FIELD_CREDIT_ID)).is_err());
        assert!(sim.find("Show title page fields ▾").is_ok());
        sim.click(iced_test::selector::id(METADATA_TOGGLE_SECONDARY_ID))
            .expect("click Show title page fields");
        sim.into_messages().collect()
    };
    for m in toggle_msgs {
        let _ = app.update(m);
    }
    let mut sim_expanded = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1380.0, 900.0),
        app.view(),
    );
    assert!(sim_expanded.find(iced_test::selector::id(METADATA_FIELD_CREDIT_ID)).is_ok());
    assert!(sim_expanded.find(iced_test::selector::id(METADATA_FIELD_DRAFT_ID)).is_ok());
    assert!(sim_expanded.find(iced_test::selector::id(METADATA_FIELD_CONTACT_ID)).is_ok());
    assert!(sim_expanded.find("Hide title page fields ▴").is_ok());
}

#[test]
fn convert_to_metadata_confirm_handles_multi_select_outside_select_and_block_menu_anchor() {
    let (_dir, _path, mut app) = boot_doc(
        "Alpha block.\n\nBeta block.\n\nGamma block.\n",
        "multi_meta.md",
    );
    let pane = app.inspect_ui_state().focused_pane;

    // Multi-select blocks 0 and 1, then request convert on block 2 (NOT in selection) -> converts only [2].
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        2,
        BlockType::DocumentMetadata,
    ));
    assert!(app.is_confirm_convert_to_metadata_open());
    assert_eq!(app.confirm_convert_to_metadata_selected_yes(), Some(true));
    let _ = app.update(Message::ConfirmConvertToMetadata);
    let after_single = app.inspect_ui_state();
    assert_eq!(after_single.active_doc_blocks.len(), 3);
    assert_eq!(
        after_single.active_doc_blocks[0].0,
        BlockType::DocumentMetadata
    );
    assert_eq!(after_single.active_doc_blocks[1].1, "Alpha block.");
    assert_eq!(after_single.active_doc_blocks[2].1, "Beta block.");

    // Undo restores all three blocks cleanly.
    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].1,
        "Gamma block."
    );

    // Multi-select blocks 0 and 1, then request convert on block 0 -> converts [0, 1].
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        0,
        BlockType::DocumentMetadata,
    ));
    assert!(app.is_confirm_convert_to_metadata_open());
    let _ = app.update(Message::ConfirmConvertToMetadata);
    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_blocks.len(),
        2,
        "two converted blocks collapse into one metadata card"
    );
    assert_eq!(snap.active_doc_blocks[0].0, BlockType::DocumentMetadata);
    assert_eq!(snap.active_doc_blocks[1].1, "Gamma block.");
}
