//! Level 1 BDD scenarios and Level 2 stateless property-based specifications for
//! `KeymapMode::WordStar`, modifier separation (`Ctrl`=text, `Alt`=app, `Super`=WM),
//! sentence stepping, whole-block selection promotion, and mouse-clickable Action Deck.

use folio_core::{BlockType, DocPos, DocumentBuffer, EditorSession, Key, KeymapMode};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    FolioBootConfig, Message, ShortcutContext, ShortcutDispatch, ShortcutOverlayState,
    map_global_shortcut,
};
use folio_ui::{
    FolioApp, PaletteHotkey, PaletteMessage, SentenceStepOutcome, WORDSTAR_HUD_RAILS_ID,
    WORDSTAR_SLOT_BOLD_ID, WORDSTAR_SLOT_DUPLICATE_ID, WORDSTAR_SLOT_MOVE_DOWN_ID,
    WORDSTAR_SLOT_STRIKE_ID, WORDSTAR_SLOT_TURN_INTO_ID, WordStarRingMode, WordStarSlot,
    map_wordstar_chord, step_sentence_offset, sync_whole_block_selection_promotion,
};
use iced::Size;
use iced::keyboard::{self, Modifiers};
use iced_test::Simulator;
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn boot_wordstar_app() -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::SetKeymap(KeymapMode::WordStar));
    (dir, app)
}

fn key_event(ch: &str, code: keyboard::key::Code, modifiers: Modifiers) -> iced::Event {
    iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character(ch.into()),
        modified_key: keyboard::Key::Character(ch.into()),
        physical_key: keyboard::key::Physical::Code(code),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_wordstar_chord_map_covers_rings_and_selection_gates(
        minimal in any::<bool>(),
        has_sel in any::<bool>(),
        ch_idx in 0usize..28,
    ) {
        const KEYS: [Key; 28] = [
            Key::Char('e'), Key::Char('x'), Key::Char('s'), Key::Char('d'),
            Key::Char('a'), Key::Char('f'), Key::Char('w'), Key::Char('z'),
            Key::Char('r'), Key::Char('c'),
            Key::Char('b'), Key::Char('i'), Key::Char('u'), Key::Char('h'),
            Key::Char('k'), Key::Char('y'), Key::Backspace,
            Key::Char('p'), Key::Char(','), Key::Char('.'),
            Key::Char('o'), Key::Char('l'), Key::Char('j'), Key::Char('/'),
            Key::Char('q'), Key::Char('t'), Key::Char('g'), Key::Char('v'),
        ];
        let ring = if minimal { WordStarRingMode::Minimal } else { WordStarRingMode::Extended };
        let key = &KEYS[ch_idx];
        let mapped = map_wordstar_chord(ring, has_sel, key);

        if let Some(slot) = mapped {
            if slot.is_selection_verb() {
                prop_assert!(has_sel, "selection verb {slot:?} must never fire without selection");
            }
            if minimal {
                prop_assert!(
                    !matches!(
                        slot,
                        WordStarSlot::WordLeft
                            | WordStarSlot::WordRight
                            | WordStarSlot::SentencePrev
                            | WordStarSlot::SentenceNext
                            | WordStarSlot::BlockUp
                            | WordStarSlot::BlockDown
                    ),
                    "Minimal ring must exclude extended motion {slot:?}"
                );
            }
        }
        // Core always-on keys must always map in both rings
        if matches!(key, Key::Char('p' | ',' | '.' | 'o' | 'l' | 'j' | '/')) {
            prop_assert!(mapped.is_some());
        }
        if matches!(key, Key::Char('e' | 'x' | 's' | 'd')) {
            prop_assert!(mapped.is_some());
        }
        if matches!(key, Key::Char('b' | 'i' | 'u' | 'h' | 'k' | 'y') | Key::Backspace) {
            prop_assert_eq!(mapped.is_some(), has_sel);
        }
    }

    #[test]
    fn prop_sentence_step_respects_abbreviations_and_bounds(
        offset_slot in 0usize..80,
        forward in any::<bool>(),
        select in any::<bool>(),
    ) {
        let prose = "Dr. Vance wrote e.g. two tests. Second sentence! Third one?";
        let mut off = offset_slot.min(prose.len());
        while off > 0 && !prose.is_char_boundary(off) {
            off -= 1;
        }
        match step_sentence_offset(prose, off, forward, select) {
            SentenceStepOutcome::Moved(next) | SentenceStepOutcome::AtEndOfBlock(next) => {
                prop_assert!(next <= prose.len() && prose.is_char_boundary(next));
                // Must never stop right after `Dr.` or `e.g.` inside the first sentence
                let dr_end = prose.find("Vance").unwrap();
                let eg_end = prose.find("two").unwrap();
                prop_assert_ne!(next, dr_end, "sentence step must skip Dr. abbreviation");
                prop_assert_ne!(next, eg_end, "sentence step must skip e.g. abbreviation");
            }
            SentenceStepOutcome::CrossPrevBlock | SentenceStepOutcome::CrossNextBlock => {}
        }
    }
}

#[test]
fn wordstar_modifier_separation_alt_for_app_ctrl_for_text_super_unused() {
    let ctx = ShortcutContext {
        keymap_mode: KeymapMode::WordStar,
        overlay: ShortcutOverlayState::None,
    };

    // Alt owns all app-level shortcuts in WordStar mode
    assert!(matches!(
        map_global_shortcut(
            &key_event("P", keyboard::key::Code::KeyP, Modifiers::ALT | Modifiers::SHIFT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Hotkey(PaletteHotkey::AltX)))
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("s", keyboard::key::Code::KeyS, Modifiers::ALT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::SaveActiveDocument)
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("S", keyboard::key::Code::KeyS, Modifiers::ALT | Modifiers::SHIFT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::SaveAsActiveDocument)
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("B", keyboard::key::Code::KeyB, Modifiers::ALT | Modifiers::SHIFT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::ToggleWorkbench)
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("f", keyboard::key::Code::KeyF, Modifiers::ALT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::OpenSearchPanel { replace: false })
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event(".", keyboard::key::Code::Period, Modifiers::ALT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::UnicodePicker(_))
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("q", keyboard::key::Code::KeyQ, Modifiers::ALT),
            ctx
        ),
        ShortcutDispatch::Intercept(Message::RequestQuit)
    ));

    // Super is never claimed by Folio in WordStar mode (reserved for Linux WM)
    for (ch, code, mods) in [
        ("s", keyboard::key::Code::KeyS, Modifiers::LOGO),
        ("f", keyboard::key::Code::KeyF, Modifiers::LOGO),
        ("q", keyboard::key::Code::KeyQ, Modifiers::LOGO),
        ("P", keyboard::key::Code::KeyP, Modifiers::LOGO | Modifiers::SHIFT),
        ("B", keyboard::key::Code::KeyB, Modifiers::LOGO | Modifiers::SHIFT),
        (".", keyboard::key::Code::Period, Modifiers::LOGO),
    ] {
        assert!(
            matches!(map_global_shortcut(&key_event(ch, code, mods), ctx), ShortcutDispatch::PassThrough),
            "Super+{ch} must stay unclaimed for the window manager in WordStar mode"
        );
    }

    // Ctrl+S / Ctrl+F / Ctrl+. / Ctrl+Q / Ctrl+Shift+B / Ctrl+Shift+P must NOT fire app commands
    for (ch, code, mods) in [
        ("s", keyboard::key::Code::KeyS, Modifiers::CTRL),
        ("f", keyboard::key::Code::KeyF, Modifiers::CTRL),
        (".", keyboard::key::Code::Period, Modifiers::CTRL),
        ("q", keyboard::key::Code::KeyQ, Modifiers::CTRL),
        ("B", keyboard::key::Code::KeyB, Modifiers::CTRL | Modifiers::SHIFT),
        ("P", keyboard::key::Code::KeyP, Modifiers::CTRL | Modifiers::SHIFT),
    ] {
        assert!(
            !matches!(
                map_global_shortcut(&key_event(ch, code, mods), ctx),
                ShortcutDispatch::Intercept(
                    Message::SaveActiveDocument
                        | Message::SaveAsActiveDocument
                        | Message::OpenSearchPanel { .. }
                        | Message::UnicodePicker(_)
                        | Message::RequestQuit
                        | Message::ToggleWorkbench
                        | Message::Palette(_)
                )
            ),
            "Ctrl+{ch} must never trigger an app-level shortcut in WordStar mode"
        );
    }
}

#[test]
fn wordstar_whole_block_promotion_and_mouse_clickable_action_deck() {
    // 1. Pure whole-block promotion and demotion rule
    let doc = DocumentBuffer::from_markdown("First block\n\nSecond block");
    let mut session = EditorSession::new();
    let mut selected_blocks = BTreeSet::new();
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(0, "First block".len());
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert_eq!(selected_blocks, BTreeSet::from([0]));

    session.cursor = DocPos::new(0, 5);
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert!(selected_blocks.is_empty(), "partial coverage must demote selected_blocks");

    // 2. Live app HUD reveal after 180 ms dwell + mouse-clickable Action Deck verbs
    let (_dir, mut app) = boot_wordstar_app();
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "Alpha beta gamma");
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Text));
    app.type_in_block_at(1, 0, "Second paragraph");
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let id0_before = app.inspect_ui_state().active_doc_block_ids[0];

    // Hold Ctrl -> dwell timeout reveals perimeter rails
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let _ = app.update(Message::WordStarDwellTimeout(1));
    let bold_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_HUD_RAILS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_STRIKE_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_DUPLICATE_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_TURN_INTO_ID)).is_ok());
        let _ = sim
            .click(iced_test::selector::id(WORDSTAR_SLOT_BOLD_ID))
            .expect("Bold icon pill on Action Deck must be mouse-clickable");
        sim.into_messages().collect()
    };
    for msg in bold_msgs {
        let _ = app.update(msg);
    }
    assert!(
        app.inspect_ui_state().active_doc_blocks[0]
            .1
            .contains("**Alpha**"),
        "clicking [B] on Action Deck must bold the selected word"
    );
    assert!(app.is_editor_focused(), "clicking Action Deck must keep editor focus");

    // Clicking [L] Move Block Down moves block 0 below block 1 and preserves durable BlockId
    let move_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let _ = sim
            .click(iced_test::selector::id(WORDSTAR_SLOT_MOVE_DOWN_ID))
            .expect("Move Block Down on Action Deck must be mouse-clickable");
        sim.into_messages().collect()
    };
    for msg in move_msgs {
        let _ = app.update(msg);
    }
    let after = app.inspect_ui_state();
    assert_eq!(after.active_doc_block_ids[1], id0_before);
}
