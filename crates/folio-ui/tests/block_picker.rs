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

    let todo_res = rank_block_types(all, "cone", &usage, now);
    assert_eq!(todo_res.first(), Some(&BlockType::Todo));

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
        BlockType::Todo,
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
    // 1. Exact badge match ("warn" == "WARN") carries the +500 bonus and beats a frecency-boosted
    //    keyword match (Todo has keyword "warning" + 3 recent uses = +360).
    let mut warn_usage = BTreeMap::new();
    for _ in 0..3 {
        record_block_type_usage(&mut warn_usage, BlockType::Todo, now);
    }
    assert_eq!(
        rank_block_types(&[BlockType::Todo, BlockType::CalloutWarning], "warn", &warn_usage, now)
            .first(),
        Some(&BlockType::CalloutWarning)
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
    let _task = app.update(Message::OpenInsertPicker(pane, 0, 120.0, 160.0));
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
        assert!(sim.find("To Do").is_ok());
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
    let _ = app.update(Message::BlockPickerQueryChanged("todo".into()));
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
        assert!(sim.find("To Do").is_ok());
        assert!(sim.find("Heading 3").is_err());
    }

    // Submitting converts block 0 into Todo and records Todo usage.
    let _ = app.update(Message::BlockPickerSubmit);
    let snap2 = app.inspect_ui_state();
    assert_eq!(snap2.active_doc_blocks[0].0, BlockType::Todo);
    assert!(
        app.block_type_usage_snapshot()
            .contains_key(block_type_stable_key(BlockType::Todo))
    );

    // Settings JSON round-trip preserves block_type_usage.
    let snap = app.settings_snapshot();
    let json = serde_json::to_string(&snap).expect("serialize settings");
    let parsed: AppSettings = serde_json::from_str(&json).expect("deserialize settings");
    assert_eq!(parsed.block_type_usage, snap.block_type_usage);
}
