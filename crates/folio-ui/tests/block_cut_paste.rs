//! Level 1 BDD and Layer 2 `iced_test::Simulator` specs for `BlockMenu` Cut/Copy
//! and `InsertPicker` Paste blocks.

use folio_core::BlockType;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    BLOCK_MENU_COPY_ID, BLOCK_MENU_CUT_ID, FolioBootConfig, INSERT_PICKER_PASTE_BUTTON_ID, Message,
};
use folio_ui::FolioApp;
use iced::Size;
use iced_test::{Simulator, selector};
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_app_with_markdown(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (dir, app)
}

fn click_id(app: &mut FolioApp, id: &'static str) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let _ = sim
            .click(selector::id(id))
            .unwrap_or_else(|e| panic!("expected widget id {id:?} to be clickable: {e:?}"));
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
}

fn open_block_menu(app: &mut FolioApp, block_idx: usize) {
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::BlockGripperPress(pane, block_idx, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
}

fn select_blocks_via_shift_gripper(app: &mut FolioApp, indices: &[usize]) {
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::ShiftHeldChanged(true));
    for &idx in indices {
        let _ = app.update(Message::BlockGripperPress(pane, idx, 80.0, 140.0));
    }
    let _ = app.update(Message::ShiftHeldChanged(false));
}

#[test]
fn cut_single_block_from_block_menu_then_paste_via_insert_picker_and_undo() {
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Quoted line\n\nOmega");
    let pane = app.inspect_ui_state().focused_pane;

    open_block_menu(&mut app, 1);
    click_id(&mut app, BLOCK_MENU_CUT_ID);

    let after_cut = app.inspect_ui_state();
    assert_eq!(
        after_cut.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );
    assert!(app.is_editor_focused());
    assert_eq!(after_cut.status_toast, "Cut block");

    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste block").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    let after_paste = app.inspect_ui_state();
    assert_eq!(
        after_paste.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
            (BlockType::Quote, "Quoted line".to_owned()),
        ]
    );
    assert!(app.is_editor_focused());
    assert_eq!(after_paste.status_toast, "Pasted block");

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Quoted line".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );
}

#[test]
fn cut_three_selected_blocks_removes_atomically_and_pastes_all_three_in_order() {
    let (_dir, mut app) = boot_app_with_markdown("# First\n\n> Second\n\nThird\n\nFourth");
    let pane = app.inspect_ui_state().focused_pane;

    select_blocks_via_shift_gripper(&mut app, &[0, 1, 2]);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("3 blocks selected").is_ok());
    }
    click_id(&mut app, BLOCK_MENU_CUT_ID);

    let after_cut = app.inspect_ui_state();
    assert_eq!(
        after_cut.active_doc_blocks,
        vec![(BlockType::Text, "Fourth".to_owned())]
    );
    assert_eq!(app.active_selected_block_count(), 0);
    assert_eq!(after_cut.status_toast, "Cut 3 blocks");

    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 3 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    let after_paste = app.inspect_ui_state();
    assert_eq!(
        after_paste.active_doc_blocks,
        vec![
            (BlockType::Text, "Fourth".to_owned()),
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
        ]
    );
    assert_eq!(after_paste.status_toast, "Pasted 3 blocks");

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Fourth".to_owned())]
    );

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
            (BlockType::Text, "Fourth".to_owned()),
        ]
    );
}

#[test]
fn copy_blocks_from_block_menu_enables_paste_in_insert_picker() {
    let (_dir, mut app) = boot_app_with_markdown("# Title\n\n> Note\n\nBody");
    let pane = app.inspect_ui_state().focused_pane;

    select_blocks_via_shift_gripper(&mut app, &[0, 1]);
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    let after_copy = app.inspect_ui_state();
    assert_eq!(
        after_copy.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
            (BlockType::Text, "Body".to_owned()),
        ]
    );
    assert_eq!(after_copy.status_toast, "Copied 2 blocks");
    assert_eq!(app.active_selected_block_count(), 0);

    let _ = app.update(Message::OpenInsertPicker(pane, 3, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 2 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
            (BlockType::Text, "Body".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
        ]
    );
}

#[test]
fn external_clipboard_markdown_offers_paste_and_overrides_stale_copied_blocks() {
    let (_dir, mut app) = boot_app_with_markdown("Existing paragraph.");
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
    }

    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "# Title\n\nBody".into(),
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 2 blocks").is_ok());
    }

    let _ = app.update(Message::BlockPickerQueryChanged("callout".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
    }
    let _ = app.update(Message::BlockPickerQueryChanged("paste".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
    }
    let _ = app.update(Message::BlockPickerQueryChanged(String::new()));
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Existing paragraph.".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Text, "Body".to_owned()),
        ]
    );

    // Copying one block then receiving a different external clipboard switches to external text.
    open_block_menu(&mut app, 0);
    click_id(&mut app, BLOCK_MENU_COPY_ID);
    let _ = app.update(Message::OpenInsertPicker(pane, 3, 120.0, 200.0));
    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "> External\n\nTwo".into(),
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Paste 2 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Existing paragraph.".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Text, "Body".to_owned()),
            (BlockType::Quote, "External".to_owned()),
            (BlockType::Text, "Two".to_owned()),
        ]
    );
}

#[test]
fn convert_mode_never_shows_paste_blocks_row() {
    let (_dir, mut app) = boot_app_with_markdown("# Title\n\nBody");
    open_block_menu(&mut app, 0);
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    let _ = app.update(Message::OpenConvertPickerFocused);
    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "# External\n\nPara".into(),
    )));
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1100.0, 760.0),
        app.view(),
    );
    assert!(sim.find("Turn into").is_ok());
    assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
}
