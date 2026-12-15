//! Level 1 BDD scenarios for the cursor-anchored Unicode and Emoji picker shortcuts and UI flow
//! (`Ctrl+.` globally and `C-x 8` in Emacs mode).

use folio_core::{
    DocPos, EditorCommand, Key, KeyOutcome, KeyStroke, KeymapDispatcher, KeymapMode, Modifiers,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    FolioBootConfig, Message, ShortcutContext, ShortcutDispatch, ShortcutOverlayState,
    map_global_shortcut,
};
use folio_ui::{FolioApp, UnicodePickerAction};
use iced::keyboard;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[test]
fn ctrl_dot_shortcut_works_in_cua_and_emacs_and_cx_8_works_in_emacs() {
    let ctrl_dot = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character(".".into()),
        modified_key: keyboard::Key::Character(".".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Period),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: false,
    });

    for mode in [KeymapMode::Cua, KeymapMode::Emacs] {
        let ctx = ShortcutContext {
            keymap_mode: mode,
            overlay: ShortcutOverlayState::None,
        };
        assert!(
            matches!(
                map_global_shortcut(&ctrl_dot, ctx),
                ShortcutDispatch::Intercept(Message::UnicodePicker(UnicodePickerAction::Toggle))
            ),
            "Ctrl+. must toggle Unicode picker in {mode:?} mode"
        );
        // Ctrl+Alt+. and Ctrl+Shift+. must NOT open the Unicode picker.
        for extra_mods in [
            keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT,
            keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        ] {
            let non_match = iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character(".".into()),
                modified_key: keyboard::Key::Character(".".into()),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Period),
                location: keyboard::Location::Standard,
                modifiers: extra_mods,
                text: None,
                repeat: false,
            });
            assert!(matches!(
                map_global_shortcut(&non_match, ctx),
                ShortcutDispatch::PassThrough
            ));
        }
    }

    // Matching via key, modified_key, or physical Code::Period independently must each trigger Toggle.
    let cua_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    let variants = [
        (
            keyboard::Key::Character(".".into()),
            keyboard::Key::Unidentified,
            keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
        ),
        (
            keyboard::Key::Unidentified,
            keyboard::Key::Character(".".into()),
            keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
        ),
        (
            keyboard::Key::Unidentified,
            keyboard::Key::Unidentified,
            keyboard::key::Physical::Code(keyboard::key::Code::Period),
        ),
    ];
    for (key, modified_key, physical_key) in variants {
        let ev = iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::CTRL,
            text: None,
            repeat: false,
        });
        assert!(matches!(
            map_global_shortcut(&ev, cua_ctx),
            ShortcutDispatch::Intercept(Message::UnicodePicker(UnicodePickerAction::Toggle))
        ));
    }

    let mut disp = KeymapDispatcher::new(KeymapMode::Emacs);
    let first = disp.dispatch(KeyStroke::new(Key::Char('x'), Modifiers::CTRL));
    assert!(matches!(first, KeyOutcome::PendingPrefix(_)));
    let second = disp.dispatch(KeyStroke::plain('8'));
    assert_eq!(second, KeyOutcome::Command(EditorCommand::OpenUnicodePicker));
}

#[test]
fn unicode_picker_inserts_at_caret_and_escape_cancels_cleanly() {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("unicode.md");
    fs::write(&doc_path, "Hello ").expect("write unicode.md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Toggle));
    assert!(app.active_unicode_picker_snapshot().is_some());
    let _ = app.update(Message::DismissOverlay);
    assert!(app.active_unicode_picker_snapshot().is_none());
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Hello ");

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::QueryChanged(
        "U+1F525".to_owned(),
    )));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Submit));
    assert!(app.active_unicode_picker_snapshot().is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello \u{1f525}"
    );

    // Explicitly chosen lowercase Unicode scalars (like λ) must not be uppercased even inside
    // auto-uppercase screenplay elements such as Character cues.
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::InsertBlockType(
        pane,
        0,
        folio_core::BlockType::Character,
    ));
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::QueryChanged(
        "U+03BB".to_owned(),
    )));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Submit));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "λ");
}

#[test]
fn regression_unicode_picker_keyboard_reaches_all_columns_and_cycles_categories() {
    use folio_core::UnicodeCategory;
    use iced::{Event, Size};
    use iced_test::Simulator;

    let key_press = |key: keyboard::Key, code: keyboard::key::Code, mods: keyboard::Modifiers| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers: mods,
            text: None,
            repeat: false,
        })
    };

    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("unicode_nav.md");
    fs::write(&doc_path, "Start ").expect("write md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    let send_key = |app: &mut FolioApp, ev: Event| {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.simulate([ev]);
            sim.into_messages().collect()
        };
        for m in msgs {
            let _ = app.update(m);
        }
    };

    let initial_all_count = app.active_unicode_picker_snapshot().expect("open").2;

    // Plain ArrowRight / ArrowLeft with empty query step across grid columns 0 -> 1 -> 2 -> 1.
    send_key(
        &mut app,
        key_press(
            keyboard::Key::Named(keyboard::key::Named::ArrowRight),
            keyboard::key::Code::ArrowRight,
            keyboard::Modifiers::empty(),
        ),
    );
    assert_eq!(
        app.active_unicode_picker_snapshot().expect("open").1,
        1,
        "ArrowRight with empty query must step into column 1"
    );
    send_key(
        &mut app,
        key_press(
            keyboard::Key::Named(keyboard::key::Named::ArrowRight),
            keyboard::key::Code::ArrowRight,
            keyboard::Modifiers::empty(),
        ),
    );
    assert_eq!(app.active_unicode_picker_snapshot().expect("open").1, 2);
    send_key(
        &mut app,
        key_press(
            keyboard::Key::Named(keyboard::key::Named::ArrowLeft),
            keyboard::key::Code::ArrowLeft,
            keyboard::Modifiers::empty(),
        ),
    );
    assert_eq!(app.active_unicode_picker_snapshot().expect("open").1, 1);

    // Tab twice cycles All -> Emoji -> Typography (distinct count < 160), and Shift+Tab twice
    // returns cleanly to All.
    let expected_typo_count = folio_core::rank_unicode_entries(
        "",
        Some(UnicodeCategory::Typography),
        folio_core::UNICODE_PICKER_MAX_RESULTS,
    )
    .len();
    assert_ne!(initial_all_count, expected_typo_count);
    for _ in 0..2 {
        send_key(
            &mut app,
            key_press(
                keyboard::Key::Named(keyboard::key::Named::Tab),
                keyboard::key::Code::Tab,
                keyboard::Modifiers::empty(),
            ),
        );
    }
    assert_eq!(
        app.active_unicode_picker_snapshot().expect("open").2,
        expected_typo_count,
        "two Tab presses must advance category filter from All -> Emoji -> Typography"
    );
    for _ in 0..2 {
        send_key(
            &mut app,
            key_press(
                keyboard::Key::Named(keyboard::key::Named::Tab),
                keyboard::key::Code::Tab,
                keyboard::Modifiers::SHIFT,
            ),
        );
    }
    assert_eq!(
        app.active_unicode_picker_snapshot().expect("open").2,
        initial_all_count,
        "two Shift+Tab presses must cycle category filter back to All"
    );

    // With a non-empty filter query, Alt+Right / Alt+Left still step horizontally across columns.
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::QueryChanged(
        "arrow".to_owned(),
    )));
    send_key(
        &mut app,
        key_press(
            keyboard::Key::Named(keyboard::key::Named::ArrowRight),
            keyboard::key::Code::ArrowRight,
            keyboard::Modifiers::ALT,
        ),
    );
    assert_eq!(
        app.active_unicode_picker_snapshot().expect("open").1,
        1,
        "Alt+ArrowRight must step horizontally even while search query is non-empty"
    );
}

#[test]
fn regression_unicode_picker_clamps_width_and_wraps_categories_in_narrow_window() {
    use folio_core::UnicodeCategory;
    use folio_ui::UNICODE_PICKER_POPUP_ID;
    use iced::Size;
    use iced_test::{Simulator, selector};

    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("unicode_narrow.md");
    fs::write(&doc_path, "Hello ").expect("write unicode_narrow.md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));

    for win_w in [260.0_f32, 320.0_f32] {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(win_w, 560.0),
            app.view(),
        );
        let popup = sim
            .find(selector::id(UNICODE_PICKER_POPUP_ID))
            .expect("unicode picker popup")
            .bounds();
        assert!(
            popup.x >= 0.0 && popup.x + popup.width <= win_w + 0.5,
            "UnicodePicker popup ({popup:?}) overflowed narrow {win_w} px window"
        );
        let labels: Vec<&str> = std::iter::once("All")
            .chain(UnicodeCategory::ALL.iter().map(|c| c.label()))
            .collect();
        for label in labels {
            let chip = sim
                .find(label)
                .unwrap_or_else(|_| panic!("missing category chip `{label}` at win_w={win_w}"))
                .bounds();
            assert!(
                chip.width > 12.0
                    && chip.height > 10.0
                    && chip.x >= popup.x - 0.5
                    && chip.x + chip.width <= popup.x + popup.width + 0.5,
                "category chip `{label}` ({chip:?}) clipped outside UnicodePicker popup ({popup:?}) at win_w={win_w}"
            );
        }
        // Clicking the last category chip inside the narrow window must work.
        let last_cat = *UnicodeCategory::ALL.last().unwrap();
        let _ = sim.click(last_cat.label());
        let msgs: Vec<_> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::UnicodePicker(UnicodePickerAction::SelectCategory(Some(c))) if *c == last_cat
            )),
            "clicking `{}` chip in {win_w} px window must emit SelectCategory({last_cat:?})",
            last_cat.label()
        );
    }
}

#[test]
fn unicode_picker_scroll_y_preserves_exact_viewport_offset_without_quantization_drift() {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("unicode_scroll.md");
    fs::write(&doc_path, "Start ").expect("write md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    assert_eq!(app.active_unicode_picker_scroll_y(), Some(0.0));

    // Sub-row scroll deltas (< 36 px row stride) must be stored verbatim without quantization drift.
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::ScrollY(18)));
    assert_eq!(
        app.active_unicode_picker_scroll_y(),
        Some(18.0),
        "ScrollY(18) must preserve exact pixel offset instead of quantizing back to 0.0"
    );

    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::ScrollY(53)));
    assert_eq!(
        app.active_unicode_picker_scroll_y(),
        Some(53.0),
        "ScrollY(53) must preserve exact pixel offset instead of quantizing to 36.0"
    );
}
