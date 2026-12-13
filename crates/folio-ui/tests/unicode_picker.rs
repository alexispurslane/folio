//! Level 1 BDD scenarios for the cursor-anchored Unicode and Emoji picker shortcuts and UI flow
//! (`Ctrl+.` globally and `C-x 8` in Emacs mode).

use folio_core::{
    DocPos, EditorCommand, Key, KeyOutcome, KeyStroke, KeymapDispatcher, KeymapMode, Modifiers,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    FolioBootConfig, Message, ShortcutContext, ShortcutDispatch, map_global_shortcut,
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
            command_palette_open: false,
            has_dismissable_overlay: false,
            block_menu_open: false,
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
        command_palette_open: false,
        has_dismissable_overlay: false,
        block_menu_open: false,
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
