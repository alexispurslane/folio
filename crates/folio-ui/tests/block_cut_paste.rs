//! Level 1 BDD and Layer 2 `iced_test::Simulator` specs for `BlockMenu` Cut/Copy
//! and `InsertPicker` Paste blocks.

use folio_core::{BlockType, DocPos};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    ACTIVE_BLOCK_HANDLE_PILL_ID, BLOCK_MENU_COPY_ID, BLOCK_MENU_CUT_ID, BLOCK_MENU_DELETE_ID,
    BLOCK_MENU_DUPLICATE_ID, BLOCK_MENU_FLAG_TODO_ID, FolioBootConfig,
    INSERT_PICKER_PASTE_BUTTON_ID, MULTI_BLOCK_GRIPPER_ID, MULTI_BLOCK_MENU_BUTTON_ID,
    MULTI_BLOCK_SELECTION_PILL_ID, Message, SELECTION_TOOLBAR_ID,
};
use folio_ui::block_picker::{BLOCK_MENU_SEARCH_ID, INSERT_PICKER_SEARCH_ID};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::kit::{
    BLOCK_BUBBLE_COPY_ID, BLOCK_BUBBLE_CUT_ID, BLOCK_BUBBLE_DELETE_ID, BLOCK_BUBBLE_DUPLICATE_ID,
    BLOCK_BUBBLE_PASTE_BELOW_ID, FLOATING_BUBBLE_HEIGHT_PX, block_action_bubble_size,
};
use folio_ui::{BLOCK_INSERT_BOTTOM_BUTTON_ID, FolioApp};
use iced::{Event, Point, Size, touch};
use iced_test::{Simulator, selector};
use proptest::prelude::*;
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
        // Paste sits in the top actions section above the block-type filter, so filtering block
        // types keeps the top Paste row visible and prevents vertical layout jump.
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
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

#[test]
fn block_dialogs_place_icon_actions_at_top_above_consistent_selector_group() {
    let (_dir, mut app) = boot_app_with_markdown("# Heading\n\nBody paragraph");
    let pane = app.inspect_ui_state().focused_pane;

    // 1. Block selection menu (`BlockMenu`): actions at top with aligned 14 px icon rail,
    //    followed by gray "Turn into" title, search box, and 2-column grid.
    open_block_menu(&mut app, 0);
    let block_menu_row_w = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let copy_row = sim.find(selector::id(BLOCK_MENU_COPY_ID)).expect("Copy row").bounds();
        let cut_row = sim.find(selector::id(BLOCK_MENU_CUT_ID)).expect("Cut row").bounds();
        let dup_row = sim
            .find(selector::id(BLOCK_MENU_DUPLICATE_ID))
            .expect("Duplicate row")
            .bounds();
        let del_row = sim
            .find(selector::id(BLOCK_MENU_DELETE_ID))
            .expect("Delete row")
            .bounds();
        let todo_row = sim
            .find(selector::id(BLOCK_MENU_FLAG_TODO_ID))
            .expect("Todo flag row")
            .bounds();
        let title = sim.find("Turn into").expect("Turn into title").bounds();
        let search = sim
            .find(selector::id(BLOCK_MENU_SEARCH_ID))
            .expect("BlockMenu search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();

        assert!(copy_row.y < cut_row.y && cut_row.y < dup_row.y && dup_row.y < del_row.y);
        assert!(del_row.y + del_row.height <= todo_row.y + 1.0);
        assert!(
            todo_row.y + todo_row.height <= title.y + 1.0,
            "actions must sit above Turn into header: todo={todo_row:?}, title={title:?}"
        );
        assert!(
            title.y + title.height <= search.y + 1.0,
            "gray title must sit directly above fuzzy search input: title={title:?}, search={search:?}"
        );
        assert!(
            search.y + search.height <= para.y + 1.0,
            "fuzzy search input must sit directly above 2-column block grid: search={search:?}, para={para:?}"
        );

        // Every action row must reserve a 14 px leading icon slot (+ 8 px gap + 10 px left pad = 32 px)
        // so all action labels and flag labels align cleanly on one vertical rail.
        for (label, row_rect) in [
            ("Copy", copy_row),
            ("Cut", cut_row),
            ("Duplicate", dup_row),
            ("Delete", del_row),
            ("Todo", todo_row),
        ] {
            let lbl = sim
                .find(label)
                .unwrap_or_else(|e| panic!("expected label {label:?}: {e:?}"))
                .bounds();
            let inset_x = lbl.x - row_rect.x;
            assert!(
                (inset_x - 32.0).abs() <= 2.0,
                "{label:?} label must align on the 32 px icon rail (10 pad + 14 icon + 8 gap), got inset {inset_x} (row={row_rect:?}, lbl={lbl:?})"
            );
        }
        copy_row.width
    };

    // Copy the block so InsertPicker shows its Paste block action.
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    // 2. Block insertion (`InsertPicker` in Insert mode): Paste action with icon sits at the TOP
    //    above the grouped "Insert block" title, search box, and 2-column grid, and stays steady
    //    when typing into "Filter block types…".
    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    let search_y_before_filter = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let paste_row = sim
            .find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID))
            .expect("Paste block row")
            .bounds();
        let paste_lbl = sim.find("Paste block").expect("Paste block label").bounds();
        let title = sim.find("Insert block").expect("Insert block title").bounds();
        let search = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("InsertPicker search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();

        assert!(
            paste_row.y + paste_row.height <= title.y + 1.0,
            "Paste block action must sit at the top ABOVE Insert block title: paste={paste_row:?}, title={title:?}"
        );
        assert!(
            title.y + title.height <= search.y + 1.0,
            "Insert block title must sit above fuzzy search input: title={title:?}, search={search:?}"
        );
        assert!(
            search.y + search.height <= para.y + 1.0,
            "fuzzy search input must sit directly above 2-column block grid: search={search:?}, para={para:?}"
        );
        let paste_inset_x = paste_lbl.x - paste_row.x;
        assert!(
            (paste_inset_x - 32.0).abs() <= 2.0,
            "Paste block label must align on the same 32 px icon rail as BlockMenu actions, got {paste_inset_x}"
        );
        assert!(
            (paste_row.width - block_menu_row_w).abs() <= 1.0,
            "InsertPicker and BlockMenu sheets must use identical card width and padding: insert={}, block_menu={block_menu_row_w}",
            paste_row.width
        );
        search.y
    };

    let _ = app.update(Message::BlockPickerQueryChanged("callout".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        let search_after = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("search input after filtering")
            .bounds();
        assert!(
            (search_after.y - search_y_before_filter).abs() <= 1.0,
            "typing into Filter block types must not shift the search input vertically: before={search_y_before_filter}, after={}",
            search_after.y
        );
    }

    // 3. Block transmutation (`InsertPicker` in Convert mode): no top actions, same selector group
    //    order (gray "Turn into" title -> search input -> 2-column block grid).
    let _ = app.update(Message::OpenConvertPickerFocused);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
        let title = sim.find("Turn into").expect("Turn into title").bounds();
        let search = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("Convert search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();
        assert!(title.y + title.height <= search.y + 1.0);
        assert!(search.y + search.height <= para.y + 1.0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_block_action_bubble_size_is_consistent_monotonic_and_fits_narrow_phone(
        has_copy_cut_dup in any::<bool>(),
        badge_chars in prop::option::of(1usize..12),
    ) {
        let sz = block_action_bubble_size(has_copy_cut_dup, badge_chars);
        prop_assert_eq!(sz.height, FLOATING_BUBBLE_HEIGHT_PX);
        prop_assert!(sz.width > 0.0 && sz.width.is_finite());
        // Even on a 320 px narrow phone viewport with 8 px horizontal margins (304 px max),
        // the single-block and standard multi-block bubbles must never exceed 304 px.
        if badge_chars.unwrap_or(0) <= 9 {
            prop_assert!(
                sz.width <= 304.0,
                "bubble width {} must fit inside 320 px phone viewport (has_ccd={has_copy_cut_dup}, badge={badge_chars:?})",
                sz.width
            );
        }
        let compact = block_action_bubble_size(false, None);
        let full = block_action_bubble_size(true, None);
        prop_assert!(full.width > compact.width);
        if let Some(n) = badge_chars {
            let with_badge = block_action_bubble_size(has_copy_cut_dup, Some(n));
            let without_badge = block_action_bubble_size(has_copy_cut_dup, None);
            prop_assert!(with_badge.width > without_badge.width);
        }
    }
}

fn click_id_at_size(app: &mut FolioApp, size: Size, id: &'static str) -> Vec<Message> {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
        let _ = sim
            .click(selector::id(id))
            .unwrap_or_else(|e| panic!("expected widget id {id:?} to be clickable at {size:?}: {e:?}"));
        sim.into_messages().collect()
    };
    for msg in msgs.iter().cloned() {
        let _ = app.update(msg);
    }
    msgs
}

#[test]
fn single_block_floating_bubble_exposes_all_icon_actions_and_executes_them_directly() {
    let phone = Size::new(375.0, 812.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Beta\n\nGamma");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);

    // All 7 controls sit inside ACTIVE_BLOCK_HANDLE_PILL_ID in left-to-right order.
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let bubble = sim
            .find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID))
            .expect("active block floating bubble")
            .bounds();
        assert!(
            (bubble.height - FLOATING_BUBBLE_HEIGHT_PX).abs() <= 2.0,
            "active block bubble must share FLOATING_BUBBLE_HEIGHT_PX ({FLOATING_BUBBLE_HEIGHT_PX}), got {bubble:?}"
        );
        let ids = [
            "block-drag-gripper",
            BLOCK_BUBBLE_COPY_ID,
            BLOCK_BUBBLE_CUT_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
            BLOCK_BUBBLE_DUPLICATE_ID,
            BLOCK_BUBBLE_DELETE_ID,
            BLOCK_INSERT_BOTTOM_BUTTON_ID,
        ];
        let mut prev_right = -1.0_f32;
        for id in ids {
            let b = sim
                .find(selector::id(id))
                .unwrap_or_else(|e| panic!("expected bubble control {id:?}: {e:?}"))
                .bounds();
            assert!(
                b.x >= prev_right - 0.5,
                "bubble control {id:?} must follow left-to-right order (prev_right={prev_right}, bounds={b:?})"
            );
            prev_right = b.x + b.width;
        }
    }

    // 1. Copy via top-level bubble icon, then Paste below via bubble icon + clipboard ready.
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_COPY_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Copied block");
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_PASTE_BELOW_ID);
    let _ = app.update(Message::PasteBlocksBelowReady(pane, 2, None));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "Gamma".to_owned()),
        ]
    );
    assert_eq!(app.inspect_ui_state().status_toast, "Pasted block");

    // 2. Delete via top-level bubble icon removes block 2 immediately.
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "Gamma".to_owned()),
        ]
    );

    // 3. Duplicate via top-level bubble icon duplicates block 1 directly.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DUPLICATE_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "Gamma".to_owned()),
        ]
    );

    // 4. Cut via top-level bubble icon cuts block 1 directly and preserves clipboard blocks.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_CUT_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Cut block");
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 3);

    // 5. Sole DocumentMetadata block hides Copy/Cut/Duplicate while keeping gripper, Paste, Delete, +.
    let (_dir2, mut meta_app) = boot_app_with_markdown("---\ntitle: Doc\n---\n\nBody");
    let _ = meta_app.update(Message::WindowResized(phone));
    meta_app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = meta_app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, meta_app.view());
        assert!(sim.find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID)).is_ok());
        assert!(sim.find(selector::id("block-drag-gripper")).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_DUPLICATE_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).is_ok());
    }
}

fn drag_select_full_blocks(app: &mut FolioApp, vp: Size, first: usize, last: usize) {
    let pane = app.inspect_ui_state().focused_pane;
    let frame = app
        .render_pane_frame(pane, vp.width, vp.height)
        .expect("render pane frame");
    let b0 = frame
        .block_rects
        .iter()
        .copied()
        .find(|b| b.block_idx == first)
        .unwrap_or_else(|| panic!("expected visible block {first}"));
    let b1 = frame
        .block_rects
        .iter()
        .copied()
        .find(|b| b.block_idx == last)
        .unwrap_or_else(|| panic!("expected visible block {last}"));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane.0,
        local_x: b0.x,
        local_y: b0.y + 10.0,
        viewport_width: vp.width,
    }));
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pane.0,
        local_x: b1.x + b1.width - 2.0,
        local_y: b1.y + 10.0,
        viewport_width: vp.width,
        viewport_height: vp.height,
        window_pos: Point::new(b1.x + b1.width - 2.0, b1.y + 50.0),
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pane.0,
    }));
    assert_eq!(app.active_selected_block_count(), last - first + 1);
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
}

#[test]
fn multi_block_and_text_selection_bubbles_share_kit_component_and_block_actions() {
    let vp = Size::new(1100.0, 760.0);
    let (_dir, mut app) = boot_app_with_markdown("# First\n\n> Second\n\nThird");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // Text selection bubble shares FLOATING_BUBBLE_HEIGHT_PX.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let text_bubble_h = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(selector::id(SELECTION_TOOLBAR_ID))
            .expect("text selection bubble")
            .bounds()
            .height
    };
    assert!(
        (text_bubble_h - FLOATING_BUBBLE_HEIGHT_PX).abs() <= 2.0,
        "text selection bubble height must match FLOATING_BUBBLE_HEIGHT_PX ({FLOATING_BUBBLE_HEIGHT_PX}), got {text_bubble_h}"
    );

    // Drag across all of blocks 0 and 1 so the floating multi-block bubble appears directly.
    drag_select_full_blocks(&mut app, vp, 0, 1);

    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let multi_bubble = sim
            .find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID))
            .expect("multi-block floating bubble")
            .bounds();
        assert!(
            (multi_bubble.height - text_bubble_h).abs() <= 2.0,
            "multi-block bubble height ({}) must match text selection bubble height ({text_bubble_h})",
            multi_bubble.height
        );
        for id in [
            MULTI_BLOCK_GRIPPER_ID,
            MULTI_BLOCK_MENU_BUTTON_ID,
            BLOCK_BUBBLE_COPY_ID,
            BLOCK_BUBBLE_CUT_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
            BLOCK_BUBBLE_DUPLICATE_ID,
            BLOCK_BUBBLE_DELETE_ID,
            BLOCK_INSERT_BOTTOM_BUTTON_ID,
        ] {
            assert!(
                sim.find(selector::id(id)).is_ok(),
                "multi-block floating bubble must include control {id:?}"
            );
        }
    }

    // Tapping the drag handle without dragging opens BlockMenu for all selected blocks.
    let grip_pt = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(selector::id(MULTI_BLOCK_GRIPPER_ID))
            .expect("multi-block gripper")
            .bounds()
            .center()
    };
    let tap_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.point_at(grip_pt);
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(7),
                position: grip_pt,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(7),
                position: grip_pt,
            }),
        ]);
        sim.into_messages().collect()
    };
    for m in tap_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find("2 blocks selected").is_ok());
    }

    // Close BlockMenu, re-select blocks 0..=1, then Copy + Paste below (inserts at last_block + 1 = gap 2).
    let _ = app.update(Message::DismissOverlay);
    drag_select_full_blocks(&mut app, vp, 0, 1);
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_COPY_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Copied 2 blocks");

    drag_select_full_blocks(&mut app, vp, 0, 1);
    let paste_msgs = click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_BELOW_ID);
    let emitted_insert_at = paste_msgs
        .iter()
        .find_map(|m| match m {
            Message::PasteBlocksBelow(p, idx) if *p == pane => Some(*idx),
            _ => None,
        })
        .expect("clicking Paste below on multi-block bubble must emit PasteBlocksBelow");
    assert_eq!(
        emitted_insert_at, 2,
        "multi-block Paste below must target last_block + 1 (gap 2), not inside the selection"
    );
    let _ = app.update(Message::PasteBlocksBelowReady(pane, emitted_insert_at, None));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
        ]
    );

    // Re-select blocks 0..=1, click + on multi-block bubble, then click Divider inside the
    // opened InsertPicker -> must insert Divider at last_block + 1 (index 2).
    drag_select_full_blocks(&mut app, vp, 0, 1);
    let _ = click_id_at_size(&mut app, vp, BLOCK_INSERT_BOTTOM_BUTTON_ID);
    let divider_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find("Insert block").is_ok());
        let _ = sim.click("Divider").expect("Divider tile in InsertPicker");
        sim.into_messages().collect()
    };
    for m in divider_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].0,
        BlockType::Divider,
        "multi-block + button must open InsertPicker targeting last_block + 1 (index 2)"
    );

    // Re-select blocks 0..=1, click Cut on multi-block bubble -> removes both atomically.
    drag_select_full_blocks(&mut app, vp, 0, 1);
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_CUT_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Cut 2 blocks");
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].0, BlockType::Divider);
}
