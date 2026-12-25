use folio_core::BlockType;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioBootConfig, Message, ShortcutDispatch, map_global_shortcut};
use folio_ui::block_picker::{
    BLOCK_MENU_SEARCH_ID, INSERT_PICKER_SEARCH_ID, block_type_keywords, block_type_stable_key,
    rank_block_types, record_block_type_usage,
};
use folio_ui::{AppSettings, FolioApp, PaletteMessage, PaletteNavKey, PaletteUsageEntry};
use iced::Size;
use iced::keyboard::{self, Key, Modifiers};
use iced_test::Simulator;
use std::collections::BTreeMap;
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

fn boot_test_app() -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_palette_clock_secs(Some(1_700_000_000));
    (dir, app)
}

#[test]
fn block_picker_empty_query_preserves_grid_order_and_fuzzy_query_ranks_with_frecency() {
    let all = BlockType::insertable_all();
    let mut usage: BTreeMap<String, PaletteUsageEntry> = BTreeMap::new();
    let now = 1_700_000_000;

    // Empty or whitespace-only query returns the default canonical grid order unchanged.
    assert_eq!(rank_block_types(all, "", &usage, now), all);
    assert_eq!(rank_block_types(all, "   ", &usage, now), all);

    // Fuzzy query matches badges, names, and keywords.
    let warn_res = rank_block_types(all, "warn", &usage, now);
    assert_eq!(warn_res.first(), Some(&BlockType::CalloutWarning));

    let math_res = rank_block_types(all, "math", &usage, now);
    assert_eq!(math_res.first(), Some(&BlockType::Latex));

    // Exact badge match ("H1") ranks Heading1 first over other headings.
    let h1_res = rank_block_types(all, "h1", &usage, now);
    assert_eq!(h1_res.first(), Some(&BlockType::Heading1));

    // Exact display name match ("Text") gets the exact bonus over prefix matches.
    let text_res = rank_block_types(all, "text", &usage, now);
    assert_eq!(text_res.first(), Some(&BlockType::Text));

    // Frecency promotes frequently chosen callouts on tied query.
    let before_frecency = rank_block_types(all, "callout", &usage, now);
    assert_eq!(before_frecency.first(), Some(&BlockType::CalloutNote));

    for _ in 0..4 {
        record_block_type_usage(&mut usage, BlockType::CalloutCaution, now);
    }
    let after_frecency = rank_block_types(all, "callout", &usage, now);
    assert_eq!(after_frecency.first(), Some(&BlockType::CalloutCaution));

    // Old usage decays relative to recent usage.
    let old_ts = now - 30 * 24 * 3600;
    let mut decay_usage = BTreeMap::new();
    record_block_type_usage(&mut decay_usage, BlockType::CalloutTip, old_ts);
    record_block_type_usage(&mut decay_usage, BlockType::CalloutWarning, now);
    let decayed = rank_block_types(all, "callout", &decay_usage, now);
    assert_eq!(decayed.first(), Some(&BlockType::CalloutWarning));

    // Every BlockType variant has a unique non-empty stable key and non-empty keywords.
    let every = [
        BlockType::Text,
        BlockType::Heading1,
        BlockType::Heading2,
        BlockType::Heading3,
        BlockType::Heading4,
        BlockType::Heading5,
        BlockType::Heading6,
        BlockType::BulletItem,
        BlockType::NumberedItem,
        BlockType::Quote,
        BlockType::CalloutNote,
        BlockType::CalloutTip,
        BlockType::CalloutImportant,
        BlockType::CalloutWarning,
        BlockType::CalloutCaution,
        BlockType::Code,
        BlockType::Latex,
        BlockType::Image,
        BlockType::Table,
        BlockType::Divider,
        BlockType::BibliographyEntry,
    ];
    let mut seen_keys = std::collections::HashSet::new();
    for bt in every {
        let key = block_type_stable_key(bt);
        assert!(!key.is_empty(), "empty stable key for {bt:?}");
        assert!(seen_keys.insert(key), "duplicate stable key {key}");
        assert!(!block_type_keywords(bt).is_empty(), "empty keywords for {bt:?}");
    }

    // Non-matching garbage returns empty.
    assert!(rank_block_types(all, "zzzzqqqq", &usage, now).is_empty());

    // Scoring hierarchy boundaries:
    // 1. Exact badge match ("t" == "T") carries the +500 bonus and beats a frecency-boosted
    //    keyword match (Latex has keyword "tex" + 3 recent uses = +360).
    let mut t_usage = BTreeMap::new();
    for _ in 0..3 {
        record_block_type_usage(&mut t_usage, BlockType::Latex, now);
    }
    assert_eq!(
        rank_block_types(
            &[BlockType::Latex, BlockType::Text],
            "t",
            &t_usage,
            now
        )
        .first(),
        Some(&BlockType::Text)
    );

    // 2. Prefix display-name match ("te" -> "Text", badge "T") carries the +220 prefix bonus and
    //    beats a frecency-boosted keyword match ("Latex" has keyword "tex" + 1 recent use = +120).
    let mut te_usage = BTreeMap::new();
    record_block_type_usage(&mut te_usage, BlockType::Latex, now);
    assert_eq!(
        rank_block_types(&[BlockType::Latex, BlockType::Text], "te", &te_usage, now).first(),
        Some(&BlockType::Text)
    );

    // 3. Non-prefix display-name match ("block" inside "Code Block") gets 2x weight and beats
    //    a frecency-boosted keyword match ("Quote" has keyword "blockquote" + 1 recent use = +120).
    let mut block_usage = BTreeMap::new();
    record_block_type_usage(&mut block_usage, BlockType::Quote, now);
    assert_eq!(
        rank_block_types(&[BlockType::Quote, BlockType::Code], "block", &block_usage, now).first(),
        Some(&BlockType::Code)
    );
}

#[test]
fn insert_picker_and_block_menu_auto_focus_search_switch_grid_to_ranked_list_and_submit() {
    let (_dir, mut app) = boot_test_app();
    let snap0 = app.inspect_ui_state();
    let pane = snap0.focused_pane;
    let initial_blocks = snap0.active_doc_blocks.len();

    // 1. Open InsertPicker -> unfocuses editor to focus search box, shows default 2-column grid.
    let _task = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 160.0));
    assert!(
        !app.is_editor_focused(),
        "OpenInsertPicker must move focus to {INSERT_PICKER_SEARCH_ID}"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Insert block").is_ok());
        assert!(sim.find("Divider").is_ok());
        assert!(sim.find("To Do").is_err(), "Todo is now a block flag, not a block type");
    }

    // 2. Typing "callout" switches from grid to fuzzy-ranked list; Down selects second result (Tip).
    let _ = app.update(Message::BlockPickerQueryChanged("callout".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Note Callout").is_ok());
        assert!(sim.find("Tip Callout").is_ok());
        assert!(sim.find("Divider").is_err());
    }
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));

    // 3. Submitting inserts Tip Callout after block 0 and persists frecency usage.
    let _ = app.update(Message::BlockPickerSubmit);
    let snap1 = app.inspect_ui_state();
    assert_eq!(snap1.active_doc_blocks.len(), initial_blocks + 1);
    assert_eq!(snap1.active_doc_blocks[1].0, BlockType::CalloutTip);
    assert!(
        app.block_type_usage_snapshot()
            .contains_key(block_type_stable_key(BlockType::CalloutTip))
    );

    // 4. Open BlockMenu on block 0 via gripper click (press + release without drag).
    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    assert!(
        !app.is_editor_focused(),
        "Opening BlockMenu must move focus to {BLOCK_MENU_SEARCH_ID}"
    );

    // With empty query, Backspace still triggers DeleteSelectedBlocks via GlobalShortcutLayer.
    let bs = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(keyboard::key::Named::Backspace),
        modified_key: Key::Named(keyboard::key::Named::Backspace),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Backspace),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_shortcut(&bs, app.shortcut_context()),
        ShortcutDispatch::Intercept(Message::DeleteSelectedBlocks)
    ));

    // Once user types into BlockMenu search, Backspace edits the query instead of deleting blocks!
    let _ = app.update(Message::BlockPickerQueryChanged("quote".into()));
    assert!(matches!(
        map_global_shortcut(&bs, app.shortcut_context()),
        ShortcutDispatch::PassThrough
    ));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Quote").is_ok());
        assert!(sim.find("Heading 3").is_err());
    }

    // Submitting converts block 0 into Quote and records Quote usage.
    let _ = app.update(Message::BlockPickerSubmit);
    let snap2 = app.inspect_ui_state();
    assert_eq!(snap2.active_doc_blocks[0].0, BlockType::Quote);
    assert!(
        app.block_type_usage_snapshot()
            .contains_key(block_type_stable_key(BlockType::Quote))
    );

    // Settings JSON round-trip preserves block_type_usage.
    let snap = app.settings_snapshot();
    let json = serde_json::to_string(&snap).expect("serialize settings");
    let parsed: AppSettings = serde_json::from_str(&json).expect("deserialize settings");
    assert_eq!(parsed.block_type_usage, snap.block_type_usage);
}

#[test]
fn insert_picker_groups_headings_and_alerts_into_in_place_dropdowns_while_search_stays_flat() {
    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let initial_blocks = app.inspect_ui_state().active_doc_blocks.len();

    // 1. Open Insert Picker: empty query shows grouped Heading and Alert dropdown triggers,
    //    not 6 individual Heading tiles or 5 individual Callout tiles.
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 160.0));
    let alert_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-heading"))
                .is_ok(),
            "empty Insert Picker grid must show grouped Heading trigger"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-alert"))
                .is_ok(),
            "empty Insert Picker grid must show grouped Alert trigger"
        );
        assert!(
            sim.find("Heading 2").is_err(),
            "Heading 2 must stay tucked inside Heading dropdown when query is empty"
        );
        assert!(
            sim.find("Warning Callout").is_err(),
            "Warning Callout must stay tucked inside Alert dropdown when query is empty"
        );

        // Open Alert dropdown, press Escape -> closes only Alert dropdown, Insert Picker stays open.
        sim.click(iced_test::selector::id("block-picker-group-alert"))
            .expect("open Alert dropdown");
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "Alert dropdown must morph in place"
        );
        assert!(sim.find("Warning").is_ok());
        let esc = iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(keyboard::key::Named::Escape),
            modified_key: Key::Named(keyboard::key::Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let _ = sim.simulate([esc]);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
            "first Escape must close Alert sub-dropdown"
        );
        assert!(sim.find("Insert block").is_ok(), "Insert Picker must stay open");

        // Re-open Alert dropdown and pick Warning.
        sim.click(iced_test::selector::id("block-picker-group-alert"))
            .expect("reopen Alert dropdown");
        sim.click("Warning").expect("select Warning alert variant");
        sim.into_messages().collect()
    };
    for msg in alert_msgs {
        let _ = app.update(msg);
    }
    let snap1 = app.inspect_ui_state();
    assert_eq!(snap1.active_doc_blocks.len(), initial_blocks + 1);
    assert_eq!(snap1.active_doc_blocks[1].0, BlockType::CalloutWarning);

    // 2. Open Insert Picker again and insert Heading 3 from the grouped Heading dropdown.
    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 160.0));
    let heading_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-picker-group-heading"))
            .expect("open Heading dropdown");
        sim.click("Heading 3").expect("select Heading 3");
        sim.into_messages().collect()
    };
    for msg in heading_msgs {
        let _ = app.update(msg);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].0,
        BlockType::Heading3
    );

    // 3. Fuzzy search still exposes individual variants directly ("h2", "warn").
    let _ = app.update(Message::OpenInsertPicker(pane, 0, 120.0, 160.0));
    let _ = app.update(Message::BlockPickerQueryChanged("h2".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Heading 2").is_ok());
    }
}

#[test]
fn turn_into_block_menu_groups_headings_and_alerts_and_marks_active_variant() {
    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;

    // Convert block 0 to Heading 2, then open Turn Into menu on block 0.
    let _ = app.update(Message::BlockMenuConvert(pane, 0, BlockType::Heading2));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Heading2
    );

    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);

    let convert_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-heading"))
                .is_ok()
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-alert"))
                .is_ok()
        );
        assert!(sim.find("Heading 2").is_err());

        sim.click(iced_test::selector::id("block-picker-group-heading"))
            .expect("open Turn Into Heading dropdown");
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_SELECTED_CHECK_ID))
                .is_ok(),
            "active Heading 2 variant must show a checkmark inside Heading dropdown"
        );
        sim.click("Heading 4").expect("convert block 0 to Heading 4");
        sim.into_messages().collect()
    };
    for msg in convert_msgs {
        let _ = app.update(msg);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Heading4
    );
}

#[test]
fn grouped_picker_metadata_and_membership_cover_headings_and_alerts() {
    use folio_ui::block_picker::{
        BLOCK_PICKER_GROUP_ALERT_ID, BLOCK_PICKER_GROUP_HEADING_ID, BlockPickerGroup, group_badge,
        group_contains, group_label, group_member_label, group_members, group_trigger_id,
    };

    assert_eq!(group_label(BlockPickerGroup::Heading), "Heading");
    assert_eq!(group_label(BlockPickerGroup::Alert), "Alert");
    assert_eq!(group_badge(BlockPickerGroup::Heading), "H");
    assert_eq!(group_badge(BlockPickerGroup::Alert), "!");
    assert_eq!(
        group_trigger_id(BlockPickerGroup::Heading),
        BLOCK_PICKER_GROUP_HEADING_ID
    );
    assert_eq!(
        group_trigger_id(BlockPickerGroup::Alert),
        BLOCK_PICKER_GROUP_ALERT_ID
    );
    assert_eq!(group_members(BlockPickerGroup::Heading).len(), 6);
    assert_eq!(group_members(BlockPickerGroup::Alert).len(), 5);
    assert!(group_contains(BlockPickerGroup::Heading, BlockType::Heading1));
    assert!(group_contains(BlockPickerGroup::Heading, BlockType::Heading6));
    assert!(!group_contains(BlockPickerGroup::Heading, BlockType::Text));
    assert!(group_contains(BlockPickerGroup::Alert, BlockType::CalloutNote));
    assert!(group_contains(BlockPickerGroup::Alert, BlockType::CalloutCaution));
    assert!(!group_contains(BlockPickerGroup::Alert, BlockType::Quote));
    assert_eq!(group_member_label(BlockType::CalloutNote), "Note");
    assert_eq!(group_member_label(BlockType::CalloutTip), "Tip");
    assert_eq!(group_member_label(BlockType::CalloutImportant), "Important");
    assert_eq!(group_member_label(BlockType::CalloutWarning), "Warning");
    assert_eq!(group_member_label(BlockType::CalloutCaution), "Caution");
    assert_eq!(group_member_label(BlockType::Heading2), "Heading 2");
}

#[test]
fn grouped_picker_grid_collapses_headings_and_alerts_once_in_canonical_order() {
    use folio_ui::block_picker::{
        BLOCK_PICKER_GROUP_SCRIPT_ID, BlockPickerGridEntry, BlockPickerGroup, SCRIPT_GROUP_MEMBERS,
        build_default_picker_grid, group_contains, group_label, group_members, group_trigger_id,
    };

    assert_eq!(group_trigger_id(BlockPickerGroup::Script), BLOCK_PICKER_GROUP_SCRIPT_ID);
    assert_eq!(group_label(BlockPickerGroup::Script), "Script");
    assert_eq!(group_members(BlockPickerGroup::Script), &SCRIPT_GROUP_MEMBERS);

    let grid = build_default_picker_grid(BlockType::insertable_all());
    let heading_groups = grid
        .iter()
        .filter(|e| **e == BlockPickerGridEntry::Group(BlockPickerGroup::Heading))
        .count();
    let alert_groups = grid
        .iter()
        .filter(|e| **e == BlockPickerGridEntry::Group(BlockPickerGroup::Alert))
        .count();
    let script_groups = grid
        .iter()
        .filter(|e| **e == BlockPickerGridEntry::Group(BlockPickerGroup::Script))
        .count();
    assert_eq!(heading_groups, 1);
    assert_eq!(alert_groups, 1);
    assert_eq!(script_groups, 1);
    assert_eq!(grid[0], BlockPickerGridEntry::Single(BlockType::Text));
    assert_eq!(
        grid[1],
        BlockPickerGridEntry::Group(BlockPickerGroup::Heading)
    );
    for entry in &grid {
        if let BlockPickerGridEntry::Single(bt) = entry {
            assert!(!group_contains(BlockPickerGroup::Heading, *bt));
            assert!(!group_contains(BlockPickerGroup::Alert, *bt));
            assert!(!group_contains(BlockPickerGroup::Script, *bt));
        }
    }
    // Collapsing 6 headings -> 1 (saves 5), 5 alerts -> 1 (saves 4), and 7 script -> 1 (saves 6)
    // saves exactly 15 tiles.
    assert_eq!(grid.len(), BlockType::insertable_all().len() - 15);
}

#[test]
fn clicking_rendered_left_drag_gripper_over_document_canvas_opens_block_menu() {
    use folio_ui::{DocumentSignal, VisibleBlockRect};

    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let br = VisibleBlockRect {
        block_idx: 0,
        block_type: BlockType::Text,
        x: 160.0,
        y: 80.0,
        width: 680.0,
        height: 36.0,
        grip_y: 84.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
    };
    app.set_visible_blocks_for_tests(vec![br], 1280.0, 800.0);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(br)),
        pointer_window_y: 0.0,
    }));

    let click_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-drag-gripper"))
            .expect("rendered drag gripper must be clickable above DocumentWidget");
        sim.into_messages().collect()
    };
    for m in click_msgs {
        let _ = app.update(m);
    }

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("block-menu-flag-todo"))
                .is_ok(),
            "clicking rendered left drag gripper must open Block Menu without DocumentWidget stealing focus"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-alert"))
                .is_ok()
        );
    }

    // Also test real two-frame press -> re-render -> release (as on Wayland/Sway)!
    let _ = app.update(Message::DismissOverlay);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(br)),
        pointer_window_y: 0.0,
    }));
    let (grip_center, press_msgs): (iced::Point, Vec<Message>) = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let center = sim
            .find(iced_test::selector::id("block-drag-gripper"))
            .expect("gripper visible before press")
            .bounds()
            .center();
        sim.point_at(center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
            iced::mouse::Button::Left,
        ))]);
        (center, sim.into_messages().collect())
    };
    for m in press_msgs {
        let _ = app.update(m);
    }
    let release_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.point_at(grip_center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ))]);
        sim.into_messages().collect()
    };
    for m in release_msgs {
        let _ = app.update(m);
    }
    let mut sim2 = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim2.find(iced_test::selector::id("block-menu-flag-todo"))
            .is_ok(),
        "two-frame press -> view -> release on left drag gripper must open Block Menu"
    );
}

#[test]
fn block_menu_flag_submenus_open_on_hover_with_mark_and_comment() {
    use folio_core::BlockFlags;

    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);

    // Block Menu renders Copy, Cut, Delete, Todo, Critique in menu-row style (no Duplicate, no flat Flag Todo buttons).
    let hover_todo_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Copy").is_ok());
        assert!(sim.find("Cut").is_ok());
        assert!(sim.find("Duplicate").is_err(), "Duplicate row must be removed from BlockMenu");
        assert!(sim.find("Delete").is_ok());
        assert!(sim.find("Flag Todo").is_err(), "old flat Flag Todo button must be replaced by submenu");
        assert!(sim.find("Mark").is_err(), "submenu must stay closed until hovered or clicked");
        let todo_center = sim
            .find(iced_test::selector::id("block-menu-flag-todo"))
            .expect("Todo submenu row must exist")
            .bounds()
            .center();
        sim.point_at(todo_center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: todo_center,
        })]);
        sim.into_messages().collect()
    };
    for m in hover_todo_msgs {
        let _ = app.update(m);
    }

    // Hovering Todo opens Mark + Comment submenu; clicking Mark toggles Todo flag.
    let mark_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Mark").is_ok(), "hovering Todo must reveal Mark submenu item");
        assert!(sim.find("Comment").is_ok(), "hovering Todo must reveal Comment submenu item");
        sim.click("Mark").expect("click Mark in Todo submenu");
        sim.into_messages().collect()
    };
    for m in mark_msgs {
        let _ = app.update(m);
    }
    assert!(
        app.inspect_ui_state().active_doc_block_annotations[0].has_flag(BlockFlags::TODO),
        "clicking Mark in Todo submenu must set Todo flag"
    );

    // Reopen Block Menu, hover Critique -> open Comment -> opens margin comment editor.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    let hover_crit_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let crit_center = sim
            .find(iced_test::selector::id("block-menu-flag-critique"))
            .expect("Critique submenu row must exist")
            .bounds()
            .center();
        sim.point_at(crit_center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: crit_center,
        })]);
        sim.into_messages().collect()
    };
    for m in hover_crit_msgs {
        let _ = app.update(m);
    }

    // Hovering a non-submenu row (Copy) closes the flag submenu cleanly.
    let hover_copy_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Comment").is_ok(), "Critique submenu must be open");
        let copy_center = sim.find("Copy").expect("Copy row").bounds().center();
        sim.point_at(copy_center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: copy_center,
        })]);
        sim.into_messages().collect()
    };
    for m in hover_copy_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find("Comment").is_err(),
            "hovering Copy must close the open flag submenu"
        );
    }
}

#[test]
fn file_menu_submenus_open_on_hover_and_close_when_hovering_other_rows() {
    use folio_ui::app::FileMenuSubmenu;

    let (_dir, mut app) = boot_test_app();
    let _ = app.update(Message::ToggleFileMenu);
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::None);

    // Hover "Open Recent" -> opens Recent submenu without clicking.
    let recent_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let center = sim.find("Open Recent").expect("Open Recent row").bounds().center();
        sim.point_at(center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: center,
        })]);
        sim.into_messages().collect()
    };
    for m in recent_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Recent,
        "hovering Open Recent must open the Recent submenu"
    );

    // Hover "Export As" -> switches directly to Export submenu.
    let export_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let center = sim.find("Export As").expect("Export As row").bounds().center();
        sim.point_at(center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: center,
        })]);
        sim.into_messages().collect()
    };
    for m in export_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Export,
        "hovering Export As must open the Export submenu"
    );

    // Hover "Save" -> closes submenu cleanly.
    let save_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let center = sim.find("Save").expect("Save row").bounds().center();
        sim.point_at(center);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: center,
        })]);
        sim.into_messages().collect()
    };
    for m in save_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::None,
        "hovering Save must close the open File submenu"
    );
}

#[test]
fn script_group_tile_opens_all_seven_script_types_and_fuzzy_ranks_slugline_and_dialogue() {
    let usage: BTreeMap<String, PaletteUsageEntry> = BTreeMap::new();
    let now = 1_700_000_000;

    // Fuzzy search ranks individual script types by keywords in both insertable and convertible lists.
    let slug_insert = rank_block_types(BlockType::insertable_all(), "slugline", &usage, now);
    assert_eq!(
        slug_insert.first(),
        Some(&BlockType::SceneHeading),
        "fuzzy search 'slugline' in insertable_all must rank SceneHeading first"
    );
    let dlg_convert = rank_block_types(BlockType::convertible_all(), "dialogue", &usage, now);
    assert_eq!(
        dlg_convert.first(),
        Some(&BlockType::Dialogue),
        "fuzzy search 'dialogue' in convertible_all must rank Dialogue first"
    );

    // Insert Picker opens with a single Script PopoverDropdown tile listing all 7 script types.
    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 140.0));

    let insert_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-picker-group-script"))
            .expect("Insert Picker must render a grouped Script PopoverDropdown tile");
        for label in [
            "Scene Heading",
            "Action",
            "Character",
            "Parenthetical",
            "Dialogue",
            "Transition",
            "Shot",
        ] {
            assert!(
                sim.find(label).is_ok(),
                "opened Script dropdown must list {label:?}"
            );
        }
        sim.click("Scene Heading")
            .expect("clicking Scene Heading in Script dropdown must insert it");
        sim.into_messages().collect()
    };
    for m in insert_msgs {
        let _ = app.update(m);
    }
    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_blocks[1].0,
        BlockType::SceneHeading,
        "picking Scene Heading from Script PopoverDropdown must insert a SceneHeading block"
    );

    // Modify Block menu ("Turn into") also groups Script into one tile and converts preserving BlockId.
    let id_before = snap.active_doc_block_ids[1];
    let _ = app.update(Message::BlockGripperPress(pane, 1, 120.0, 160.0));
    let _ = app.update(Message::BlockDragRelease);

    let convert_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-picker-group-script"))
            .expect("Modify Block menu must render the grouped Script PopoverDropdown tile");
        sim.click("Character")
            .expect("clicking Character in Script dropdown must convert block");
        sim.into_messages().collect()
    };
    for m in convert_msgs {
        let _ = app.update(m);
    }
    let after = app.inspect_ui_state();
    assert_eq!(after.active_doc_blocks[1].0, BlockType::Character);
    assert_eq!(
        after.active_doc_block_ids[1], id_before,
        "converting via Script PopoverDropdown must preserve durable BlockId"
    );
}

#[test]
fn modify_block_menu_shows_dual_dialogue_toggle_and_all_five_flag_rows() {
    use folio_core::{BlockFlags, DocumentBuffer};

    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;

    // Seed a Character + Dialogue pair inside the active document.
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Character));
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::Dialogue));

    // On a prose Text block (block 0), Dual dialogue row must NOT appear, while all 5 flag rows appear.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 820.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("block-menu-dual-dialogue-toggle"))
                .is_err(),
            "Dual dialogue toggle must not show on prose Text blocks"
        );
        for flag_id in [
            "block-menu-flag-todo",
            "block-menu-flag-critique",
            "block-menu-flag-synopsis",
            "block-menu-flag-omitted",
            "block-menu-flag-alt",
        ] {
            assert!(
                sim.find(iced_test::selector::id(flag_id)).is_ok(),
                "Modify Block menu must show {flag_id}"
            );
        }
    }

    // On the Dialogue block (block 2), Dual dialogue toggle MUST appear and flip `dual` on Character (block 1).
    let _ = app.update(Message::DismissOverlay);
    let _ = app.update(Message::BlockGripperPress(pane, 2, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let toggle_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 820.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-menu-dual-dialogue-toggle"))
            .expect("Modify Block menu on Dialogue must show Dual dialogue toggle");
        sim.into_messages().collect()
    };
    for m in toggle_msgs {
        let _ = app.update(m);
    }

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let is_dual = app.documents[&doc_id]
        .doc
        .read(|doc: &DocumentBuffer| doc.block(1).data.is_dual_character());
    assert!(
        is_dual,
        "clicking Dual dialogue toggle on Dialogue must set dual = true on owning Character"
    );

    // Converting dual Character away to Action must clear dual = false.
    let _ = app.update(Message::BlockMenuConvert(pane, 1, BlockType::Action));
    let still_dual = app.documents[&doc_id]
        .doc
        .read(|doc: &DocumentBuffer| doc.block(1).data.is_dual_character());
    assert!(
        !still_dual,
        "converting dual Character to Action must clear dual = false"
    );

    // Toggling Synopsis flag via submenu marks BlockFlags::SYNOPSIS.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    let hover_syn: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 820.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-menu-flag-synopsis"))
            .expect("Synopsis row must open submenu");
        sim.into_messages().collect()
    };
    for m in hover_syn {
        let _ = app.update(m);
    }
    let mark_syn: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 820.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("block-menu-toggle-synopsis"))
            .expect("Synopsis submenu must expose Mark toggle");
        sim.into_messages().collect()
    };
    for m in mark_syn {
        let _ = app.update(m);
    }
    assert!(
        app.inspect_ui_state().active_doc_block_annotations[0].has_flag(BlockFlags::SYNOPSIS),
        "clicking Synopsis Mark must set BlockFlags::SYNOPSIS"
    );
}

#[test]
fn insert_block_at_top_of_document_via_top_edge_hover_bar_and_undo() {
    use folio_ui::{
        BLOCK_INSERT_BOTTOM_BUTTON_ID, BLOCK_INSERT_TOP_BUTTON_ID, BlockInsertEdge, DocumentSignal,
        HoveredBlock, VisibleBlockRect,
    };

    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let before_blocks = app.inspect_ui_state().active_doc_blocks;
    let orig_block0_id = app.inspect_ui_state().active_doc_block_ids[0];
    let orig_block0 = before_blocks[0].clone();

    let rect0 = VisibleBlockRect {
        block_idx: 0,
        block_type: orig_block0.0,
        x: 120.0,
        y: 64.0,
        width: 600.0,
        height: 44.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: 64.0,
    };
    app.set_visible_blocks_for_tests(vec![rect0], 1100.0, 760.0);

    // 1. Hovering the bottom half of block 0 shows only the bottom `+` bar (`insert_at = 1`).
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::bottom(rect0)),
        pointer_window_y: 100.0,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID))
                .is_ok(),
            "hovering bottom half of block 0 must render bottom + bar"
        );
        assert!(
            sim.find(iced_test::selector::id(BLOCK_INSERT_TOP_BUTTON_ID))
                .is_err(),
            "only one + bar must be visible at a time on block 0"
        );
    }

    // 2. Hovering the top half / top margin of block 0 shows only the top `+` bar (`insert_at = 0`).
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Top)),
        pointer_window_y: 66.0,
    }));
    let open_top_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID))
                .is_err(),
            "top-edge hover on block 0 must hide the bottom + bar"
        );
        sim.click(iced_test::selector::id(BLOCK_INSERT_TOP_BUTTON_ID))
            .expect("clicking top + bar on block 0 must open Insert Picker at index 0");
        sim.into_messages().collect()
    };
    for m in open_top_msgs {
        let _ = app.update(m);
    }
    let pick_quote_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.click("Quote")
            .expect("picking Quote from top Insert Picker");
        sim.into_messages().collect()
    };
    for m in pick_quote_msgs {
        let _ = app.update(m);
    }

    let after = app.inspect_ui_state();
    assert_eq!(after.active_doc_blocks.len(), before_blocks.len() + 1);
    assert_eq!(
        after.active_doc_blocks[0],
        (BlockType::Quote, String::new()),
        "picking Quote from block 0 top + bar must insert at index 0"
    );
    assert_eq!(
        after.active_doc_blocks[1], orig_block0,
        "previous block 0 must shift to index 1"
    );
    assert_eq!(
        after.active_doc_block_ids[1], orig_block0_id,
        "previous block 0 must preserve its durable BlockId when shifted to index 1"
    );

    // 3. Ctrl+Z removes inserted block 0 and restores the prior document.
    let _ = app.update(Message::ContextUndo);
    let undone = app.inspect_ui_state();
    assert_eq!(undone.active_doc_blocks, before_blocks);
    assert_eq!(undone.active_doc_block_ids[0], orig_block0_id);

    // 4. Inserting DocumentMetadata at index 0 works and shifts old block 0 to index 1.
    let _ = app.update(Message::InsertBlockType(pane, 0, BlockType::DocumentMetadata));
    let after_meta = app.inspect_ui_state();
    assert_eq!(after_meta.active_doc_blocks[0].0, BlockType::DocumentMetadata);
    assert_eq!(after_meta.active_doc_blocks[1], orig_block0);
    assert_eq!(after_meta.active_doc_block_ids[1], orig_block0_id);
}

#[test]
fn scrolled_off_top_of_block_zero_hides_top_insert_bar() {
    use folio_ui::{
        BLOCK_INSERT_TOP_BUTTON_ID, BlockInsertEdge, DocumentSignal, HoveredBlock, VisibleBlockRect,
    };

    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let first_bt = app.inspect_ui_state().active_doc_blocks[0].0;
    // Tall block 0 whose top edge has scrolled above the viewport (`y = -40.0`).
    let rect0 = VisibleBlockRect {
        block_idx: 0,
        block_type: first_bt,
        x: 120.0,
        y: -40.0,
        width: 600.0,
        height: 200.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: -40.0,
    };
    app.set_visible_blocks_for_tests(vec![rect0], 1100.0, 760.0);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Top)),
        pointer_window_y: 12.0,
    }));
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1100.0, 760.0),
        app.view(),
    );
    assert!(
        sim.find(iced_test::selector::id(BLOCK_INSERT_TOP_BUTTON_ID))
            .is_err(),
        "top + bar must not render over scrolled-off block 0 when br.y < 0.0"
    );

    // Non-zero blocks always normalize BlockInsertEdge::Top to Bottom.
    let rect1 = VisibleBlockRect {
        block_idx: 1,
        y: 64.0,
        height: 40.0,
        ..rect0
    };
    let normalized = HoveredBlock::new(rect1, BlockInsertEdge::Top);
    assert_eq!(normalized.insert_edge, BlockInsertEdge::Bottom);
    assert_eq!(normalized.insert_at(), 2);

    // DocumentMetadata at index 0 also normalizes Top to Bottom (both in constructor and insert_at).
    let meta0 = VisibleBlockRect {
        block_idx: 0,
        block_type: BlockType::DocumentMetadata,
        y: 64.0,
        height: 120.0,
        ..rect0
    };
    assert!(!HoveredBlock::allows_top_insert(meta0));
    let normalized_meta = HoveredBlock::new(meta0, BlockInsertEdge::Top);
    assert_eq!(normalized_meta.insert_edge, BlockInsertEdge::Bottom);
    assert_eq!(normalized_meta.insert_at(), 1);
    let raw_top_meta = HoveredBlock {
        rect: meta0,
        insert_edge: BlockInsertEdge::Top,
    };
    assert_eq!(raw_top_meta.insert_at(), 1);
}

#[test]
fn block_picker_empty_query_grid_nav_and_metadata_candidate_parity() {
    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;

    // 1. Empty-query keyboard navigation in InsertPicker:
    // Grid starts at index 0 (Text), row 1 col 0 is BulletItem (ArrowDown from 0).
    let before_count = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 160.0));
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::BlockPickerSubmit);
    let after_insert = app.inspect_ui_state();
    assert_eq!(
        after_insert.active_doc_blocks.len(),
        before_count + 1,
        "empty-query ArrowDown + Enter in InsertPicker must insert the highlighted grid tile"
    );
    assert_eq!(
        after_insert.active_doc_blocks[1].0,
        BlockType::BulletItem,
        "row 1 col 0 in InsertPicker grid must insert BulletItem"
    );

    // 2. Empty-query navigation in BlockMenu: open on block 0 (Heading1 -> Group(Heading) at idx 1,
    // or navigate Down to NumberedItem at idx 3) and submit converts block 0.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    // Block 1 is BulletItem (idx 2 in grid); ArrowDown moves to Quote (idx 4).
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::BlockPickerSubmit);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].0,
        BlockType::Quote,
        "empty-query ArrowDown + Enter from BulletItem in BlockMenu must convert to Quote"
    );

    // 3. Candidate-list parity in BlockMenu when DocumentMetadata is absent:
    // Searching "metadata" must be navigable and submit DocumentMetadata (opening confirm popup).
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::BlockPickerQueryChanged("metadata".into()));
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::BlockPickerSubmit);
    assert!(
        app.is_confirm_convert_to_metadata_open(),
        "BlockMenu search for 'metadata' when document has no metadata must navigate & submit DocumentMetadata"
    );
    let _ = app.update(Message::DismissOverlay);

    // 4. Candidate-list parity in InsertPicker when DocumentMetadata ALREADY exists:
    // Insert DocumentMetadata first, then query "title": matches Heading1 ("title") + Heading2 ("subtitle")
    // (2 items when DocumentMetadata is excluded, vs 3 items if buggy insertable_all() leaked DocumentMetadata).
    let _ = app.update(Message::InsertBlockType(pane, 0, BlockType::DocumentMetadata));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::DocumentMetadata
    );
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 160.0));
    let _ = app.update(Message::BlockPickerQueryChanged("title".into()));
    let expected_candidates: Vec<BlockType> = BlockType::insertable_all()
        .iter()
        .copied()
        .filter(|&bt| bt != BlockType::DocumentMetadata)
        .collect();
    let expected_ranked = rank_block_types(
        &expected_candidates,
        "title",
        &app.block_type_usage_snapshot(),
        0,
    );
    assert!(
        expected_ranked.len() >= 2,
        "expected >= 2 non-metadata candidates matching 'title', got {expected_ranked:?}"
    );
    let expected_last = *expected_ranked.last().expect("last match");
    // ArrowUp from 0 wraps to the LAST valid candidate (`expected_last`), whereas stale
    // insertable_all() would step to out-of-bounds index `expected_ranked.len()` and submit index 0!
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)));
    let _ = app.update(Message::BlockPickerSubmit);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].0,
        expected_last,
        "ArrowUp from 0 on 'title' when DocumentMetadata already exists must submit the last matching candidate ({expected_last:?}), not wrap to index 0"
    );

    // 5. Empty-query horizontal stepping (`ArrowRight` -> Group(Heading)) + submit keeps InsertPicker open
    // and requests opening the Heading group dropdown without inserting a spurious block.
    let before_group_submit = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 160.0));
    let _ = app.update(Message::BlockPickerGridStep(1));
    let _ = app.update(Message::BlockPickerSubmit);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        before_group_submit,
        "submitting a grouped tile (Heading) must open its dropdown instead of inserting a block"
    );
}

#[test]
fn inline_slash_uses_unified_grid_dropdowns_and_fuzzy_list() {
    let (_dir, mut app) = boot_test_app();
    let pane = app.inspect_ui_state().focused_pane;
    let target = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pane, target, BlockType::Text));
    app.set_active_cursor_and_mark(folio_core::DocPos::new(target, 0), None);
    let id_before = app.inspect_ui_state().active_doc_block_ids[target];

    // Given an empty paragraph, When the user types bare `/`,
    // Then the inline popup renders the shared 2-column grid with Heading/Alert/Script dropdowns
    // and Down-arrow steps by one full 2-column grid row (0 -> 2).
    app.dispatch_editor_key_stroke(folio_core::KeyStroke::plain('/'));
    assert_eq!(
        app.active_autocomplete_snapshot().map(|s| s.0),
        Some(0)
    );
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::AutocompleteMove {
        pane_id: pane.0,
        delta: 1,
    }));
    assert_eq!(
        app.active_autocomplete_snapshot().map(|s| s.0),
        Some(2),
        "Down arrow on empty inline `/` grid must step by one 2-column row (0 -> 2)"
    );
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id("block-picker-group-heading")).is_ok());
        assert!(sim.find(iced_test::selector::id("block-picker-group-alert")).is_ok());
        assert!(sim.find(iced_test::selector::id("block-picker-group-script")).is_ok());
        let _ = sim
            .click(iced_test::selector::id("block-picker-group-alert"))
            .expect("Alert dropdown tile must open in inline slash popup");
        let _ = sim
            .click("Tip")
            .expect("Tip option inside Alert dropdown must be clickable");
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
    let after = app.inspect_ui_state();
    assert_eq!(
        after.active_doc_blocks[target],
        (BlockType::CalloutTip, String::new()),
        "picking Alert -> Tip from bare `/` must remove `/` and convert to CalloutTip"
    );
    assert_eq!(
        after.active_doc_block_ids[target], id_before,
        "inline slash conversion must preserve durable BlockId"
    );

    // Given a fresh empty paragraph, When the user types `/quo`,
    // Then the popup switches from the grouped grid to the fuzzy-ranked row list.
    let target2 = after.active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pane, target2, BlockType::Text));
    app.set_active_cursor_and_mark(folio_core::DocPos::new(target2, 0), None);
    for ch in "/quo".chars() {
        app.dispatch_editor_key_stroke(folio_core::KeyStroke::plain(ch));
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id("autocomplete-row-0")).is_ok());
        assert!(sim.find("Quote").is_ok());
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-heading")).is_err(),
            "non-empty /query must show the fuzzy list instead of the grouped grid"
        );
    }
}

#[test]
fn ctrl_slash_opens_unified_convert_picker_in_cua_and_preserves_emacs_undo() {
    let (_dir, mut app) = boot_test_app();
    let ctrl_slash = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Character("/".into()),
        modified_key: Key::Character("/".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Slash),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::CTRL,
        text: None,
        repeat: false,
    });

    // Given CUA mode (default), When Ctrl+/ is pressed, Then GlobalShortcutLayer opens Convert picker.
    assert!(matches!(
        map_global_shortcut(&ctrl_slash, app.shortcut_context()),
        ShortcutDispatch::Intercept(Message::OpenConvertPickerFocused)
    ));

    let id0 = app.inspect_ui_state().active_doc_block_ids[0];
    app.set_active_cursor_and_mark(folio_core::DocPos::new(0, 0), None);
    let _ = app.update(Message::OpenConvertPickerFocused);
    assert!(
        !app.is_editor_focused(),
        "OpenConvertPickerFocused must focus the convert picker search box"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Turn into").is_ok());
        assert!(sim.find(iced_test::selector::id("block-picker-group-heading")).is_ok());
        assert!(sim.find(iced_test::selector::id("block-picker-group-alert")).is_ok());
        assert!(sim.find(iced_test::selector::id("block-picker-group-script")).is_ok());
    }
    let _ = app.update(Message::BlockPickerQueryChanged("quote".into()));
    let _ = app.update(Message::BlockPickerSubmit);
    let after = app.inspect_ui_state();
    assert_eq!(after.active_doc_blocks[0].0, BlockType::Quote);
    assert_eq!(after.active_doc_block_ids[0], id0);

    // Given Emacs mode, When Ctrl+/ is pressed, Then GlobalShortcutLayer passes through so C-/ stays Undo.
    let _ = app.update(Message::SetKeymap(folio_core::KeymapMode::Emacs));
    assert!(matches!(
        map_global_shortcut(&ctrl_slash, app.shortcut_context()),
        ShortcutDispatch::PassThrough
    ));
}
