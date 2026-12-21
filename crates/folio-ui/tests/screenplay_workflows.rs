//! Level 3 integration & simulator tests for Wave 4 screenwriting workflows:
//! - S6c (`fol-gu7l`): Unified Search `BlockKindMask` `PopoverDropdown` filter & auto-reset,
//!   plus quiet status-bar Session Timer & Target popover.
//! - S7c (`fol-0sh5`) / `fol-dgyf`: `.fountain` & `.fdx` File Open, `.fountain`/`.fdx`/Screenplay
//!   `.pdf` Export, `File -> Export As` submenu, and unified adaptive inline `DocumentMetadata` card.

use folio_core::{
    BlockData, BlockFlags, BlockKindMask, BlockType, DocumentMetadata, DocumentMetadataField,
    ScriptElementKind,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, screenplay_page_body_height_px};
use folio_ui::app::{
    FileMenuSubmenu, FolioBootConfig, LeftDrawer, METADATA_CARD_ID, METADATA_FIELD_ABSTRACT_ID,
    METADATA_FIELD_CONTACT_ID, METADATA_FIELD_CREDIT_ID, METADATA_FIELD_DRAFT_ID,
    METADATA_TOGGLE_SECONDARY_ID, Message, MetadataAction, RIGHT_TAB_ENTITIES_ID, RightDrawer,
    SEARCH_BLOCK_SCOPE_TRIGGER_ID, SESSION_TIMER_POPOVER_ID, SESSION_TIMER_PRESET_25_ID,
    SESSION_TIMER_RESET_ID, SESSION_TIMER_START_PAUSE_ID, SESSION_TIMER_TARGET_CLEAR_ID,
    SESSION_TIMER_TARGET_PAGES_ID, SESSION_TIMER_TARGET_WORDS_ID, STATUS_SESSION_TIMER_TRIGGER_ID,
    SessionTarget, SessionTargetKind, SessionTimerAction,
};
use folio_ui::{FolioApp, PaletteCommandId, PaletteMessage};
use iced::Size;
use iced::widget::text_editor;
use iced_test::{Simulator, selector};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tempfile::tempdir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn boot_app_with_files(files: &[(&str, &str)]) -> (FolioApp, tempfile::TempDir, Vec<PathBuf>) {
    let dir = tempdir().expect("tempdir");
    let mut paths = Vec::with_capacity(files.len());
    for &(name, contents) in files {
        let p = dir.path().join(name);
        fs::write(&p, contents).expect("write fixture file");
        paths.push(p);
    }
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: paths.clone(),
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    (app, dir, paths)
}

fn apply_messages(app: &mut FolioApp, msgs: Vec<Message>) {
    for msg in msgs {
        let _ = app.update(msg);
    }
}

// =========================================================================
// S6c: Unified BlockKindMask Search Scope PopoverDropdown
// =========================================================================

#[test]
fn search_scope_dropdown_hides_script_scopes_on_pure_prose_documents() {
    let prose = "# Essay Title\n\nAlpha in body text.\n\n> Alpha in quote.\n";
    let (mut app, _dir, _) = boot_app_with_files(&[("essay.md", prose)]);
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("alpha".into()));
    app.flush_background_workers_sync();

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim.find(selector::id(SEARCH_BLOCK_SCOPE_TRIGGER_ID)).is_ok(),
        "Search drawer must render the block scope dropdown trigger"
    );

    // Click the scope trigger to open the PopoverDropdown.
    let _ = sim.click(selector::id(SEARCH_BLOCK_SCOPE_TRIGGER_ID));

    // All prose scopes must be visible.
    for label in ["All blocks", "Body text", "Headings", "Quotes", "Code"] {
        assert!(
            sim.find(label).is_ok(),
            "Prose scope dropdown must show '{label}'"
        );
    }
    // Zero screenplay scopes may appear on pure prose documents.
    for script_label in [
        "Scene Headings",
        "Action",
        "Characters",
        "Dialogue",
        "Parentheticals",
        "Transitions",
        "Shots",
    ] {
        assert!(
            sim.find(script_label).is_err(),
            "Pure prose document must NOT show screenplay scope '{script_label}'"
        );
    }
}

#[test]
fn search_scope_dropdown_filters_screenplay_dialogue_and_resets_when_switching_to_prose() {
    let fountain = "\
INT. LAB - NIGHT

MARA studies the beacon in Action.

MARA
The beacon hums in Dialogue.

ELIAS
Another beacon signal here.
";
    let prose = "# Essay\n\nThe beacon shines in prose body text.\n";
    let (mut app, _dir, _paths) =
        boot_app_with_files(&[("script.fountain", fountain), ("essay.md", prose)]);

    // Focus tab 0 (script.fountain).
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::SelectTab(pane, 0));
    app.flush_background_workers_sync();
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("beacon".into()));
    app.flush_background_workers_sync();

    // Unfiltered search matches Action + 2 Dialogue lines = 3 matches.
    assert_eq!(
        app.search.matches.len(),
        3,
        "All blocks scope must match beacon in Action and both Dialogue blocks"
    );

    // Open the scope dropdown via Simulator and verify all 7 screenplay scopes appear, then click Dialogue.
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.click(selector::id(SEARCH_BLOCK_SCOPE_TRIGGER_ID));
        for script_label in [
            "Scene Headings",
            "Action",
            "Characters",
            "Dialogue",
            "Parentheticals",
            "Transitions",
            "Shots",
        ] {
            assert!(
                sim.find(script_label).is_ok(),
                "Screenplay document must show scope '{script_label}'"
            );
        }
        let _ = sim.click("Dialogue");
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);
    app.flush_background_workers_sync();

    assert_eq!(app.search.block_kind_mask, BlockKindMask::DIALOGUE);
    assert_eq!(
        app.search.matches.len(),
        2,
        "Dialogue scope must exclude Action and match only the 2 Dialogue blocks"
    );
    let snap = app.inspect_ui_state();
    for m in app.search.matches.iter() {
        let (bt, _) = &snap.active_doc_blocks[m.block_idx as usize];
        assert_eq!(
            *bt,
            BlockType::Dialogue,
            "Every match under Dialogue scope must belong to a Dialogue block"
        );
    }

    // Switching to pure prose tab (tab 1) must automatically reset script-only block_kind_mask to ALL!
    let _ = app.update(Message::SelectTab(pane, 1));
    app.flush_background_workers_sync();

    assert_eq!(
        app.search.block_kind_mask,
        BlockKindMask::ALL,
        "Switching to a pure prose document with a script-only scope must reset to BlockKindMask::ALL"
    );
    assert_eq!(
        app.search.matches.len(),
        1,
        "Prose document must immediately find its 'beacon' match after scope auto-reset"
    );
}

// =========================================================================
// S6c: Quiet Session Timer & Target Popover
// =========================================================================

#[test]
fn session_timer_popover_toggles_dismisses_and_ticks_with_zero_idle_cpu() {
    let (mut app, _dir, _) = boot_app_with_files(&[("draft.md", "# Draft\n\nInitial words here.\n")]);
    let _ = app.update(Message::SetHideStatusBarInFocus(false));

    // Idle by default: zero ticking subscription.
    assert!(
        !app.session_timer_is_ticking(),
        "Session timer must NOT tick while idle (0% idle CPU)"
    );
    assert!(!app.session_timer_snapshot().popover_open);

    // Click status bar trigger via Simulator to open popover.
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(STATUS_SESSION_TIMER_TRIGGER_ID)).is_ok(),
            "Status bar must render clickable session timer trigger"
        );
        let _ = sim.click(selector::id(STATUS_SESSION_TIMER_TRIGGER_ID));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);
    assert!(app.session_timer_snapshot().popover_open);

    // Popover renders expected controls; click 25:00 preset to start countdown.
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SESSION_TIMER_POPOVER_ID)).is_ok());
        assert!(sim.find(selector::id(SESSION_TIMER_START_PAUSE_ID)).is_ok());
        assert!(sim.find(selector::id(SESSION_TIMER_PRESET_25_ID)).is_ok());
        let _ = sim.click(selector::id(SESSION_TIMER_PRESET_25_ID));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);

    assert!(app.session_timer_is_ticking());
    assert_eq!(app.session_timer_snapshot().remaining_secs, Some(25 * 60));

    // Deterministic tick decrements remaining time and increments elapsed time.
    let _ = app.update(Message::SessionTimerTick);
    let after_tick = app.session_timer_snapshot();
    assert_eq!(after_tick.remaining_secs, Some(25 * 60 - 1));
    assert_eq!(after_tick.elapsed_secs, 1);

    // Quiet status-bar badge shows 24:59 while countdown is active.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("24:59").is_ok(),
            "Active countdown must show remaining time badge in status bar"
        );
    }

    // Escape (DismissOverlay) closes the popover without stopping the active countdown.
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.session_timer_snapshot().popover_open);
    assert!(app.session_timer_is_ticking());

    // Start a 1-minute custom countdown and tick 60 times -> reaches 0, stops ticking, sets toast.
    let _ = app.update(Message::SessionTimer(SessionTimerAction::CustomMinutesChanged(
        "1".into(),
    )));
    let _ = app.update(Message::SessionTimer(
        SessionTimerAction::ApplyCustomCountdown,
    ));
    assert_eq!(app.session_timer_snapshot().remaining_secs, Some(60));
    for _ in 0..60 {
        let _ = app.update(Message::SessionTimerTick);
    }
    assert!(
        !app.session_timer_is_ticking(),
        "Countdown reaching 0 must stop ticking automatically"
    );
    assert_eq!(app.session_timer_snapshot().remaining_secs, Some(0));
    assert_eq!(app.inspect_ui_state().status_toast, "Session timer complete");
}

#[test]
fn session_timer_tracks_prose_and_screenplay_net_words_pages_and_targets() {
    // 1. Pure prose: net_pages = net_words / 250.0, Words target progress_ratio exact.
    let (mut app, _dir, _) = boot_app_with_files(&[("essay.md", "# Essay\n\nStart.\n")]);
    assert_eq!(app.session_timer_snapshot().net_words_added, 0);

    // Add 125 words -> +125 words, +0.5 pages.
    let added_125 = (0..125).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
    app.insert_text_in_active_pane(&format!(" {added_125}"));
    let snap_prose = app.session_timer_snapshot();
    assert_eq!(snap_prose.net_words_added, 125);
    assert!(
        (snap_prose.net_pages_added - 0.5).abs() < 1e-4,
        "Prose net pages must equal net_words / 250.0 (got {})",
        snap_prose.net_pages_added
    );

    // Set Words target = 250 -> progress_ratio = 0.5.
    let _ = app.update(Message::SessionTimer(SessionTimerAction::SelectTargetKind(
        SessionTargetKind::Words,
    )));
    let _ = app.update(Message::SessionTimer(
        SessionTimerAction::TargetInputChanged("250".into()),
    ));
    let _ = app.update(Message::SessionTimer(SessionTimerAction::ApplyTarget));
    let snap_target = app.session_timer_snapshot();
    assert_eq!(snap_target.target, Some(SessionTarget::Words(250)));
    assert!(
        (snap_target.progress_ratio.expect("ratio") - 0.5).abs() < 1e-4,
        "Words target 125/250 must yield progress ratio 0.5"
    );

    // Clear target resets cleanly.
    let _ = app.update(Message::SessionTimer(SessionTimerAction::TogglePopover));
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SESSION_TIMER_TARGET_WORDS_ID)).is_ok());
        assert!(sim.find(selector::id(SESSION_TIMER_TARGET_PAGES_ID)).is_ok());
        let _ = sim.click(selector::id(SESSION_TIMER_TARGET_CLEAR_ID));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);
    assert_eq!(app.session_timer_snapshot().target, None);
    assert_eq!(app.session_timer_snapshot().progress_ratio, None);

    // 2. Screenplay document: net pages derives from 55-line screenplay page height (non-omitted).
    let script = "INT. CAFE - DAY\n\nRain taps the glass.\n";
    let (mut script_app, _dir2, _) = boot_app_with_files(&[("scene.fountain", script)]);
    let initial_pages = script_app.session_timer_snapshot().net_pages_added;
    assert!(
        initial_pages.abs() < 1e-4,
        "Freshly opened screenplay must start at 0.0 net session pages"
    );

    let pane = script_app.inspect_ui_state().focused_pane;
    // Append 10 new Action blocks to grow non-omitted screenplay height.
    for _ in 0..10 {
        let end = script_app.inspect_ui_state().active_doc_blocks.len();
        let _ = script_app.update(Message::InsertBlockType(pane, end, BlockType::Action));
        let new_idx = script_app.inspect_ui_state().active_doc_blocks.len() - 1;
        script_app.type_in_block_at(new_idx, 0, "A long beat of screenplay action fills the line.");
    }
    let expected_page_h = f64::from(screenplay_page_body_height_px(&script_app.typo));
    let snap_script = script_app.session_timer_snapshot();
    assert!(expected_page_h > 100.0);
    assert!(
        snap_script.net_pages_added > 0.1,
        "Adding screenplay blocks must advance screenplay net pages (got {})",
        snap_script.net_pages_added
    );

    // Setting Pages target = 1 computes progress_ratio from screenplay net pages.
    let _ = script_app.update(Message::SessionTimer(SessionTimerAction::SelectTargetKind(
        SessionTargetKind::Pages,
    )));
    let _ = script_app.update(Message::SessionTimer(
        SessionTimerAction::TargetInputChanged("1".into()),
    ));
    let _ = script_app.update(Message::SessionTimer(SessionTimerAction::ApplyTarget));
    let ratio = script_app
        .session_timer_snapshot()
        .progress_ratio
        .expect("pages progress ratio");
    assert!(
        (ratio - (snap_script.net_pages_added as f32).clamp(0.0, 1.0)).abs() < 1e-4,
        "Pages target progress must track screenplay net_pages_added"
    );
}

// =========================================================================
// S7c: .fountain & .fdx File Open, Export Submenu, Screenplay PDF, Title Page Editor
// =========================================================================

#[test]
fn fountain_and_fdx_open_load_typed_blocks_title_page_and_script_inspector() {
    let fountain = "\
Title: THE LAST LIGHTHOUSE
Credit: Written by
Author: Mara Vance
Draft date: 2026-12-12

INT. LIGHTHOUSE - NIGHT

= Mara inspects the Fresnel lens.

[[Note: sharpen the opening tension]]

The lantern rotates above the storm.

MARA
Keep the beam steady.

ELIAS ^
Hold the shutter open!

/*
EXT. CLIFFSIDE - NIGHT

An omitted beat that stays dimmed.
*/
";
    let (mut app, dir, _) = boot_app_with_files(&[("notes.md", "# Notes\n\nProse.\n")]);
    let ftn_path = dir.path().join("lighthouse.fountain");
    fs::write(&ftn_path, fountain).expect("write fountain");

    let _ = app.open_file_in_focused_pane(ftn_path);
    app.flush_background_workers_sync();

    let (meta_idx, _block_id, meta) = app
        .active_doc_metadata_snapshot()
        .expect("Fountain title page must load as singleton DocumentMetadata block");
    assert_eq!(meta_idx, 0);
    assert_eq!(meta.title, "THE LAST LIGHTHOUSE");
    assert_eq!(meta.author, "Mara Vance");
    assert_eq!(meta.credit, "Written by");
    assert_eq!(meta.date, "2026-12-12");

    let ui = app.inspect_ui_state();
    assert!(ui
        .active_doc_blocks
        .iter()
        .any(|(bt, _)| *bt == BlockType::SceneHeading));
    assert!(ui
        .active_doc_blocks
        .iter()
        .any(|(bt, _)| *bt == BlockType::Action));
    assert!(ui
        .active_doc_blocks
        .iter()
        .any(|(bt, _)| *bt == BlockType::Character));
    assert!(ui
        .active_doc_blocks
        .iter()
        .any(|(bt, _)| *bt == BlockType::Dialogue));
    // Verify dual dialogue flag on ELIAS and annotations (Synopsis, Critique, Omitted).
    let active_id = ui.active_doc_id.expect("active doc");
    let has_dual = app.documents[&active_id].doc.read(|doc| {
        (0..doc.block_count()).any(|i| {
            matches!(
                doc.block(i).data,
                BlockData::Script {
                    kind: ScriptElementKind::Character,
                    dual: true,
                    ..
                }
            )
        })
    });
    assert!(has_dual, "Fountain dual dialogue '^' must set dual = true");
    assert!(
        ui.active_doc_block_annotations
            .iter()
            .any(|a| a.flags().contains(BlockFlags::SYNOPSIS)),
        "Fountain '= synopsis' must load Synopsis flag"
    );
    assert!(
        ui.active_doc_block_annotations
            .iter()
            .any(|a| a.flags().contains(BlockFlags::CRITIQUE)),
        "Fountain '[[note]]' must load Critique flag"
    );
    assert!(
        ui.active_doc_block_annotations
            .iter()
            .any(|a| a.flags().contains(BlockFlags::OMITTED)),
        "Fountain '/* ... */' must load Omitted flag"
    );

    // ScriptIndexWorker indexed MARA and ELIAS, and RightDrawer::Script tab renders in Simulator!
    let script_snap = app.services.entity_cache.snapshot();
    assert!(
        script_snap
            .characters
            .iter()
            .any(|c| c.canonical_name == "MARA"),
        "ScriptIndexWorker must index MARA on opened .fountain file"
    );
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(RIGHT_TAB_ENTITIES_ID)).is_ok(),
            "Opening a .fountain screenplay must expose the RightDrawer::Entities tab"
        );
    }

    // Export to .fdx, then reopen that .fdx file and verify blocks & title page survive!
    let fdx_path = dir.path().join("roundtrip.fdx");
    app.export_active_document_to_path("fdx", &fdx_path)
        .expect("export .fdx");
    let _ = app.open_file_in_focused_pane(fdx_path);
    app.flush_background_workers_sync();
    assert_eq!(
        app.active_doc_metadata_snapshot().map(|(_, _, m)| m.title),
        Some("THE LAST LIGHTHOUSE".into())
    );
    assert!(app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .any(|(bt, _)| *bt == BlockType::Dialogue));

    // Malformed .fdx XML must fail gracefully with an error toast without replacing the active tab.
    let bad_fdx = dir.path().join("broken.fdx");
    fs::write(&bad_fdx, "<NotFinalDraft><broken").expect("write broken fdx");
    let prev_doc = app.inspect_ui_state().active_doc_id;
    let _ = app.open_file_in_focused_pane(bad_fdx);
    assert_eq!(
        app.inspect_ui_state().active_doc_id,
        prev_doc,
        "Malformed .fdx must not open a broken tab"
    );
    assert!(
        !app.inspect_ui_state().status_toast.is_empty(),
        "Malformed .fdx must surface a status error toast"
    );
}

#[test]
fn open_or_insert_document_metadata_seeds_screenplay_card_and_jumps_without_duplicating() {
    let fountain = "INT. OBSERVATORY - NIGHT\n\nMARA\nWe found the signal.\n";
    let (mut app, _dir, _) = boot_app_with_files(&[("signal.fountain", fountain)]);

    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    assert!(!app.shortcut_context().has_dismissable_overlay());
    let (meta_idx, block_id, seeded) = app
        .active_doc_metadata_snapshot()
        .expect("OpenOrInsertDocumentMetadata must insert DocumentMetadata");
    assert_eq!(meta_idx, 0);
    assert_eq!(seeded.credit, "Written by");

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id(METADATA_CARD_ID)).is_ok());
        assert!(sim.find("TITLE PAGE & METADATA").is_ok());
        assert!(sim.find(selector::id(METADATA_FIELD_CREDIT_ID)).is_ok());
        assert!(sim.find(selector::id(METADATA_FIELD_DRAFT_ID)).is_ok());
        assert!(sim.find(selector::id(METADATA_FIELD_CONTACT_ID)).is_ok());
        assert!(sim.find(selector::id(METADATA_FIELD_ABSTRACT_ID)).is_err());
        assert!(sim.find(selector::id(METADATA_TOGGLE_SECONDARY_ID)).is_ok());
    }

    let count_before = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), count_before);
    assert_eq!(
        app.active_doc_metadata_snapshot().map(|(_, id, _)| id),
        Some(block_id)
    );
}

#[test]
fn unified_inline_metadata_card_edits_screenplay_title_page_and_exports_fountain_fdx_and_pdf() {
    let fountain = "\
INT. OBSERVATORY - NIGHT

MARA
We found the signal.

/*
EXT. ROOFTOP - NIGHT

OMITTED_SECRET_BEAT
*/
";
    let (mut app, dir, _) = boot_app_with_files(&[("signal.fountain", fountain)]);
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    let (_, block_id, _) = app
        .active_doc_metadata_snapshot()
        .expect("DocumentMetadata block inserted");

    for (field, val) in [
        (DocumentMetadataField::Title, "SIGNAL ZERO"),
        (DocumentMetadataField::Subtitle, "A Pilot"),
        (DocumentMetadataField::Author, "Alexis Rivera"),
        (DocumentMetadataField::Credit, "Written by"),
        (DocumentMetadataField::Draft, "Second Draft"),
        (DocumentMetadataField::Date, "2026-12-12"),
    ] {
        let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
            pane_id: pane,
            block_id,
            block_idx: 0,
            field,
            value: val.into(),
        }));
    }
    let _ = app.update(Message::Metadata(MetadataAction::ContactAction {
        pane_id: pane,
        block_id,
        block_idx: 0,
        action: text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(
            "Rivera Lit\nalexis@example.com".into(),
        ))),
    }));

    assert!(
        app.inspect_ui_state().active_doc_dirty,
        "Editing inline DocumentMetadata must mark the document dirty"
    );
    let (_, id_after, actual_meta) = app.active_doc_metadata_snapshot().expect("metadata");
    assert_eq!(id_after, block_id);
    assert_eq!(
        actual_meta,
        DocumentMetadata {
            title: "SIGNAL ZERO".into(),
            subtitle: "A Pilot".into(),
            author: "Alexis Rivera".into(),
            credit: "Written by".into(),
            draft: "Second Draft".into(),
            date: "2026-12-12".into(),
            contact: "Rivera Lit\nalexis@example.com".into(),
            ..DocumentMetadata::default()
        }
    );

    let out_ftn = dir.path().join("out.fountain");
    let out_fdx = dir.path().join("out.fdx");
    let out_pdf = dir.path().join("out.pdf");
    app.export_active_document_to_path("fountain", &out_ftn)
        .expect("export fountain");
    app.export_active_document_to_path("fdx", &out_fdx)
        .expect("export fdx");
    app.export_active_document_to_path("pdf", &out_pdf)
        .expect("export pdf");

    let ftn_text = fs::read_to_string(&out_ftn).expect("read out.fountain");
    assert!(ftn_text.contains("Title: SIGNAL ZERO"));
    assert!(ftn_text.contains("Author: Alexis Rivera"));
    assert!(ftn_text.contains("Contact:\n   Rivera Lit\n   alexis@example.com\n"));

    let fdx_text = fs::read_to_string(&out_fdx).expect("read out.fdx");
    assert!(fdx_text.contains("<FinalDraft"));
    assert!(fdx_text.contains("SIGNAL ZERO"));
    assert!(!fdx_text.contains("OMITTED_SECRET_BEAT"));

    let pdf_bytes = fs::read(&out_pdf).expect("read out.pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
    let pdf_decoded = extract_pdf_decoded_text(&pdf_bytes);
    assert!(
        pdf_decoded.contains("SIGNAL ZERO"),
        "decoded PDF text missing title: {pdf_decoded:?}"
    );
    assert!(
        pdf_decoded.contains("Rivera Lit"),
        "decoded PDF text missing contact: {pdf_decoded:?}"
    );
    assert!(!pdf_decoded.contains("OMITTED_SECRET_BEAT"));
}

fn parse_hex_u16_chunks(hex: &str) -> Vec<u16> {
    hex.as_bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .filter_map(|h| u16::from_str_radix(h, 16).ok())
        .collect()
}

fn parse_bfchar_entries(stream: &str, out: &mut std::collections::HashMap<u16, String>) {
    if !stream.contains("beginbfchar") {
        return;
    }
    for line in stream.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let Some(src) = parts
            .first()
            .and_then(|s| s.strip_prefix('<')?.strip_suffix('>'))
        else {
            continue;
        };
        let Some(dst) = parts
            .get(1)
            .and_then(|s| s.strip_prefix('<')?.strip_suffix('>'))
        else {
            continue;
        };
        if parts.len() == 2
            && let Ok(gid) = u16::from_str_radix(src, 16)
            && let Ok(decoded) = String::from_utf16(&parse_hex_u16_chunks(dst))
        {
            out.insert(gid, decoded);
        }
    }
}

fn extract_pdf_decoded_text(pdf_bytes: &[u8]) -> String {
    use flate2::read::ZlibDecoder;
    use std::collections::HashMap;
    use std::io::Read as _;

    let mut inflated_streams = Vec::new();
    let mut pos = 0usize;
    let stream_marker = b"stream\n";
    let end_marker = b"\nendstream";
    while let Some(rel) = pdf_bytes[pos..]
        .windows(stream_marker.len())
        .position(|w| w == stream_marker)
    {
        let start = pos + rel + stream_marker.len();
        let Some(end_rel) = pdf_bytes[start..]
            .windows(end_marker.len())
            .position(|w| w == end_marker)
        else {
            break;
        };
        let raw = &pdf_bytes[start..start + end_rel];
        let mut decoder = ZlibDecoder::new(raw);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_ok()
            && let Ok(text) = String::from_utf8(out)
        {
            inflated_streams.push(text);
        }
        pos = start + end_rel + end_marker.len();
    }

    let mut gid_to_unicode: HashMap<u16, String> = HashMap::new();
    for s in &inflated_streams {
        parse_bfchar_entries(s, &mut gid_to_unicode);
    }

    let mut combined = String::from_utf8_lossy(pdf_bytes).into_owned();
    for s in &inflated_streams {
        combined.push('\n');
        combined.push_str(s);
        for line in s.lines() {
            let t = line.trim();
            let Some(open) = t.find('<') else {
                continue;
            };
            let Some(close) = t.rfind("> Tj") else {
                continue;
            };
            if open >= close {
                continue;
            }
            combined.push('\n');
            for gid in parse_hex_u16_chunks(&t[open + 1..close]) {
                if let Some(ch) = gid_to_unicode.get(&gid) {
                    combined.push_str(ch);
                }
            }
        }
    }
    combined
}

#[test]
fn file_menu_renders_title_page_and_screenplay_export_submenu_entries() {
    let (mut app, _dir, _) = boot_app_with_files(&[("essay.md", "# Draft\n\nBody.\n")]);
    let _ = app.update(Message::ToggleFileMenu);
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Export));

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim.find("Title Page & Metadata").is_ok(),
        "File menu must offer 'Title Page & Metadata'"
    );
    assert!(
        sim.find("Fountain").is_ok(),
        "File -> Export As submenu must offer 'Fountain'"
    );
    assert!(
        sim.find("Final Draft").is_ok(),
        "File -> Export As submenu must offer 'Final Draft'"
    );
    assert!(
        sim.find("Screenplay PDF").is_ok(),
        "File -> Export As submenu must offer 'Screenplay PDF'"
    );
    // Keep LeftDrawer imported cleanly for future assertions.
    assert_ne!(LeftDrawer::Outline, LeftDrawer::Search);
}

#[test]
fn converting_last_script_block_to_prose_resets_script_only_search_scope() {
    let fountain = "MARA\nEcho line.\n";
    let (mut app, _dir, _) = boot_app_with_files(&[("tiny.fountain", fountain)]);
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("echo".into()));
    let _ = app.update(Message::SetSearchBlockScope(BlockKindMask::DIALOGUE));
    app.flush_background_workers_sync();
    assert_eq!(app.search.block_kind_mask, BlockKindMask::DIALOGUE);
    assert_eq!(app.search.matches.len(), 1);

    // Convert all script blocks in the document to prose Text -> script_block_count drops to 0.
    let count = app.inspect_ui_state().active_doc_blocks.len();
    for idx in 0..count {
        let _ = app.update(Message::BlockMenuConvert(pane, idx, BlockType::Text));
    }
    app.flush_background_workers_sync();

    assert_eq!(
        app.search.block_kind_mask,
        BlockKindMask::ALL,
        "Removing the last script block must reset a script-only scope back to ALL"
    );
    assert_eq!(
        app.search.matches.len(),
        1,
        "After scope reset, prose 'Echo' match must remain visible"
    );
}

#[test]
fn session_timer_stopwatch_pause_resume_reset_and_stats_reset() {
    let (mut app, _dir, _) = boot_app_with_files(&[("essay.md", "# Draft\n\nStart.\n")]);
    let _ = app.update(Message::SessionTimer(SessionTimerAction::TogglePopover));

    // Click Start in Simulator -> ticking stopwatch advances on tick.
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.click(selector::id(SESSION_TIMER_START_PAUSE_ID));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);
    assert!(app.session_timer_is_ticking());

    let _ = app.update(Message::SessionTimerTick);
    let _ = app.update(Message::SessionTimerTick);
    assert_eq!(app.session_timer_snapshot().elapsed_secs, 2);

    // Pause -> ticking stops, extra ticks do not advance elapsed_secs.
    let _ = app.update(Message::SessionTimer(SessionTimerAction::ToggleStartPause));
    assert!(!app.session_timer_is_ticking());
    let _ = app.update(Message::SessionTimerTick);
    assert_eq!(app.session_timer_snapshot().elapsed_secs, 2);

    // Reset clock via Simulator -> returns to 00:00 and idle.
    let msgs = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.click(selector::id(SESSION_TIMER_RESET_ID));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(&mut app, msgs);
    assert!(!app.session_timer_is_ticking());
    assert_eq!(app.session_timer_snapshot().elapsed_secs, 0);

    // Add words then ResetSessionStats -> net words and net pages reset cleanly to 0.
    app.insert_text_in_active_pane(" five extra words added here");
    assert_eq!(app.session_timer_snapshot().net_words_added, 5);
    let _ = app.update(Message::SessionTimer(SessionTimerAction::ResetSessionStats));
    assert_eq!(app.session_timer_snapshot().net_words_added, 0);
    assert!(app.session_timer_snapshot().net_pages_added.abs() < 1e-6);
}

#[test]
fn overlay_exclusivity_and_command_palette_wiring_for_session_timer_and_title_page() {
    let (mut app, _dir, _) = boot_app_with_files(&[("draft.md", "# Draft\n\nBody.\n")]);

    // Opening Session Timer via Command Palette replaces File Menu cleanly.
    let _ = app.update(Message::ToggleFileMenu);
    assert!(app.inspect_ui_state().overlays.file_menu_open);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleSessionTimer,
    )));
    assert!(!app.inspect_ui_state().overlays.file_menu_open);
    assert!(app.session_timer_snapshot().popover_open);

    // Executing EditTitlePage via Command Palette dismisses Session Timer and inserts inline metadata.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::EditTitlePage,
    )));
    assert!(!app.session_timer_snapshot().popover_open);
    assert!(!app.shortcut_context().has_dismissable_overlay());
    assert_eq!(
        app.active_doc_metadata_snapshot().map(|(idx, _, _)| idx),
        Some(0),
        "Palette EditTitlePage must insert singleton DocumentMetadata at index 0"
    );

    // Every new Command Palette ID has a valid catalog spec.
    for id in [
        PaletteCommandId::ToggleSessionTimer,
        PaletteCommandId::EditTitlePage,
        PaletteCommandId::ImportFountain,
        PaletteCommandId::ImportFadeIn,
        PaletteCommandId::ImportFdx,
        PaletteCommandId::ExportFountain,
        PaletteCommandId::ExportFdx,
        PaletteCommandId::ExportScreenplayPdf,
    ] {
        assert!(!id.spec().label.is_empty());
    }
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_fadein_zip(xml: &[u8]) -> Vec<u8> {
    let name = b"document.xml";
    let crc = crc32_ieee(xml);
    let size = xml.len() as u32;
    let mut out = Vec::new();
    // Local file header
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0x0800u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // Store
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x5421u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(xml);

    let cd_offset = out.len() as u32;
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0x0800u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x5421u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(name);

    let cd_size = (out.len() as u32) - cd_offset;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn file_menu_renders_import_submenu_entries_for_fountain_fadein_and_fdx() {
    let (mut app, _dir, _) = boot_app_with_files(&[("essay.md", "# Draft\n\nBody.\n")]);
    let _ = app.update(Message::ToggleFileMenu);
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Import));

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(sim.find("Import").is_ok(), "File menu must offer 'Import'");
    assert!(
        sim.find("Fountain").is_ok(),
        "File -> Import submenu must offer 'Fountain'"
    );
    assert!(
        sim.find("Fade In").is_ok(),
        "File -> Import submenu must offer 'Fade In'"
    );
    assert!(
        sim.find("Final Draft").is_ok(),
        "File -> Import submenu must offer 'Final Draft'"
    );
}

#[test]
fn fadein_import_opens_unsaved_tab_via_open_drop_and_cli_and_handles_corrupt_archives() {
    let osf = r#"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="30">
  <titlepage>
    <para><style basestylename="Title"/><text>NIGHT HARBOR</text></para>
    <para><style basestylename="Author"/><text>Jade Mercer</text></para>
  </titlepage>
  <paragraphs>
    <para><style basestylename="Scene Heading"/><text>INT. PIER - NIGHT</text></para>
    <para><style basestylename="Character" dual="1"/><text>MARA</text></para>
    <para><style basestylename="Dialogue" dual="1"/><text>Hold steady.</text></para>
    <para><style basestylename="Character" dual="2"/><text>ELIAS</text></para>
    <para><style basestylename="Dialogue" dual="2"/><text>Steady.</text></para>
  </paragraphs>
</document>"#;

    let (mut app, dir, _) = boot_app_with_files(&[("notes.md", "# Notes\n\nProse.\n")]);
    let fadein_path = dir.path().join("harbor.fadein");
    fs::write(&fadein_path, build_stored_fadein_zip(osf.as_bytes())).expect("write .fadein");

    // 1. Open via File > Open / open_file_in_focused_pane -> unsaved tab titled from metadata.
    let _ = app.open_file_in_focused_pane(fadein_path.clone());
    app.flush_background_workers_sync();
    let ui = app.inspect_ui_state();
    assert_eq!(ui.active_doc_path, None, "imported .fadein must open as unsaved tab");
    assert_eq!(ui.active_doc_title.as_deref(), Some("NIGHT HARBOR.md"));
    assert_eq!(
        app.active_doc_metadata_snapshot().map(|(_, _, m)| m.author),
        Some("Jade Mercer".into())
    );
    assert!(ui.active_doc_blocks.iter().any(|(bt, _)| *bt == BlockType::SceneHeading));
    assert!(ui.active_doc_blocks.iter().any(|(bt, _)| *bt == BlockType::Dialogue));

    // 2. Drag-and-drop FileDropped opens an unsaved tab titled from file stem when no titlepage exists.
    let untitled_osf = r#"<document><paragraphs>
      <para><style basestylename="Action"/><text>Storm rolls in.</text></para>
    </paragraphs></document>"#;
    let stem_path = dir.path().join("storm_draft.fadein");
    fs::write(&stem_path, build_stored_fadein_zip(untitled_osf.as_bytes()))
        .expect("write stem .fadein");
    let _ = app.update(Message::FileDropped(stem_path.clone()));
    let ui_drop = app.inspect_ui_state();
    assert_eq!(ui_drop.active_doc_path, None);
    assert_eq!(ui_drop.active_doc_title.as_deref(), Some("storm_draft.md"));

    // 3. Corrupt .fadein archive surfaces a clean error toast without replacing the active tab.
    let corrupt_path = dir.path().join("corrupt.fadein");
    fs::write(&corrupt_path, b"not-a-zip").expect("write corrupt .fadein");
    let prev_doc = app.inspect_ui_state().active_doc_id;
    let _ = app.open_file_in_focused_pane(corrupt_path);
    assert_eq!(app.inspect_ui_state().active_doc_id, prev_doc);
    assert!(
        app.inspect_ui_state().status_toast.contains("Could not import"),
        "corrupt .fadein must surface user-facing error toast, got: {}",
        app.inspect_ui_state().status_toast
    );

    // 4. Booting directly with a CLI .fadein path opens it cleanly as an unsaved tab.
    let settings_path = dir.path().join("cli_settings.json");
    let (cli_app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![fadein_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let cli_ui = cli_app.inspect_ui_state();
    assert_eq!(cli_ui.active_doc_path, None);
    assert_eq!(cli_ui.active_doc_title.as_deref(), Some("NIGHT HARBOR.md"));

    // 5. Message::SaveActiveDocument persists edits directly to an already-backed .md file.
    let (mut save_app, save_dir, _) = boot_app_with_files(&[("script.md", "# Draft\n\nOpening.\n")]);
    let save_path = save_dir.path().join("script.md");
    save_app.type_in_block_at(1, 0, "Updated prose. ");
    let _ = save_app.update(Message::SaveActiveDocument);
    let saved_on_disk = fs::read_to_string(&save_path).expect("read saved script.md");
    assert!(
        saved_on_disk.contains("Updated prose."),
        "Message::SaveActiveDocument must write canonical Markdown to disk, got: {saved_on_disk}"
    );
}
