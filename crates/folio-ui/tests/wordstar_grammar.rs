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
        ch_idx in 0usize..29,
    ) {
        const KEYS: [Key; 29] = [
            Key::Char('e'), Key::Char('x'), Key::Char('s'), Key::Char('d'),
            Key::Char('a'), Key::Char('f'), Key::Char('w'), Key::Char('z'),
            Key::Char('r'), Key::Char('c'),
            Key::Char('b'), Key::Char('i'), Key::Char('u'), Key::Char('h'),
            Key::Char('k'), Key::Char('y'), Key::Backspace,
            Key::Char('p'), Key::Char(','), Key::Char('.'),
            Key::Char('o'), Key::Char('l'), Key::Char('j'), Key::Char('/'),
            Key::Char('n'),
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
        if matches!(key, Key::Char('p' | ',' | '.' | 'o' | 'l' | 'j' | '/' | 'n')) {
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

    // Hold Ctrl -> dwell timeout reveals perimeter rails and suppresses the CUA floating toolbar
    // so the top Yellow rail never collides with it.
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let _ = app.update(Message::WordStarDwellTimeout(1));
    let bold_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_HUD_RAILS_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id(
                folio_ui::app::SELECTION_LINK_BUTTON_ID
            ))
            .is_err(),
            "floating CUA selection toolbar must stay hidden while WordStar HUD owns perimeter chrome"
        );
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

#[test]
fn wordstar_selection_shows_blue_verbs_between_blocks_and_ctrl_fills_in_rest() {
    let (_dir, mut app) = boot_wordstar_app();
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "Alpha beta gamma");
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Text));
    app.type_in_block_at(1, 0, "Second paragraph");

    // Select a word via shift-motion without holding Ctrl
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::WordStarCtrlChanged(false));

    // Stage 1 (selection active, Ctrl NOT held): CUA toolbar absent, Blue verbs visible & clickable,
    // Teal Action Deck hidden until Ctrl fills it in.
    let click_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(
                folio_ui::app::SELECTION_LINK_BUTTON_ID
            ))
            .is_err(),
            "floating CUA selection toolbar must never appear in WordStar mode"
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_HUD_RAILS_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_BOLD_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_STRIKE_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_PASTE_ID))
                .is_err(),
            "Teal Action Deck must stay hidden until Ctrl fills in the full HUD"
        );
        let _ = sim
            .click(iced_test::selector::id(WORDSTAR_SLOT_BOLD_ID))
            .expect("always-on Blue Bold pill must be clickable without holding Ctrl");
        sim.into_messages().collect()
    };
    for msg in click_msgs {
        let _ = app.update(msg);
    }
    assert!(
        app.inspect_ui_state().active_doc_blocks[0]
            .1
            .contains("**Alpha**"),
        "clicking Blue Bold pill without Ctrl must bold the selected word"
    );

    // Stage 2 (holding Ctrl past 180 ms dwell): fills in the rest (Teal Action Deck + motion rails)
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let ep = app.wordstar_dwell_epoch();
    let _ = app.update(Message::WordStarDwellTimeout(ep));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_BOLD_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_PASTE_ID))
                .is_ok(),
            "holding Ctrl must fill in the Teal Action Deck alongside the Blue selection verbs"
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_MOVE_DOWN_ID)).is_ok());
    }

    // Stage 3 (releasing Ctrl while keeping selection): Teal deck hides, Blue selection verbs stay
    let _ = app.update(Message::WordStarCtrlChanged(false));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(WORDSTAR_SLOT_BOLD_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_PASTE_ID))
                .is_err(),
            "releasing Ctrl must retract the full HUD while keeping Blue selection verbs"
        );
    }
}

#[test]
fn wordstar_chord_table_and_slot_classification_contracts() {
    // Exhaustive chord-to-slot + ring + selection-gate + slot-partition contract
    let all_cases: &[(Key, WordStarSlot, bool, bool)] = &[
        // (key, expected_slot, requires_extended, requires_selection)
        (Key::Char('e'), WordStarSlot::LineUp, false, false),
        (Key::Char('x'), WordStarSlot::LineDown, false, false),
        (Key::Char('s'), WordStarSlot::CharLeft, false, false),
        (Key::Char('d'), WordStarSlot::CharRight, false, false),
        (Key::Char('a'), WordStarSlot::WordLeft, true, false),
        (Key::Char('f'), WordStarSlot::WordRight, true, false),
        (Key::Char('w'), WordStarSlot::SentencePrev, true, false),
        (Key::Char('z'), WordStarSlot::SentenceNext, true, false),
        (Key::Char('r'), WordStarSlot::BlockUp, true, false),
        (Key::Char('c'), WordStarSlot::BlockDown, true, false),
        (Key::Char('b'), WordStarSlot::SelBold, false, true),
        (Key::Char('i'), WordStarSlot::SelItalic, false, true),
        (Key::Char('u'), WordStarSlot::SelUnderline, false, true),
        (Key::Char('h'), WordStarSlot::SelStrikethrough, false, true),
        (Key::Char('k'), WordStarSlot::SelLink, false, true),
        (Key::Char('y'), WordStarSlot::SelCopy, false, true),
        (Key::Backspace, WordStarSlot::SelCut, false, true),
        (Key::Char('p'), WordStarSlot::EditPaste, false, false),
        (Key::Char(','), WordStarSlot::EditUndo, false, false),
        (Key::Char('<'), WordStarSlot::EditUndo, false, false),
        (Key::Char('.'), WordStarSlot::EditRedo, false, false),
        (Key::Char('>'), WordStarSlot::EditRedo, false, false),
        (Key::Char('o'), WordStarSlot::BlockMoveUp, false, false),
        (Key::Char('l'), WordStarSlot::BlockMoveDown, false, false),
        (Key::Char('j'), WordStarSlot::BlockDuplicate, false, false),
        (Key::Char('/'), WordStarSlot::BlockTurnInto, false, false),
        (Key::Char('?'), WordStarSlot::BlockTurnInto, false, false),
        (Key::Char('n'), WordStarSlot::BlockInsertBelow, false, false),
    ];

    for (key, expected_slot, req_ext, req_sel) in all_cases {
        for ring in [WordStarRingMode::Minimal, WordStarRingMode::Extended] {
            for has_sel in [false, true] {
                let allowed = (!*req_ext || ring == WordStarRingMode::Extended)
                    && (!*req_sel || has_sel);
                let expected = allowed.then_some(*expected_slot);
                assert_eq!(
                    map_wordstar_chord(ring, has_sel, key),
                    expected,
                    "chord mismatch for key={key:?} ring={ring:?} has_sel={has_sel}"
                );
            }
        }
        let expect_motion = matches!(
            expected_slot,
            WordStarSlot::LineUp
                | WordStarSlot::LineDown
                | WordStarSlot::CharLeft
                | WordStarSlot::CharRight
                | WordStarSlot::WordLeft
                | WordStarSlot::WordRight
                | WordStarSlot::SentencePrev
                | WordStarSlot::SentenceNext
                | WordStarSlot::BlockUp
                | WordStarSlot::BlockDown
        );
        assert_eq!(expected_slot.is_motion(), expect_motion);
        assert_eq!(expected_slot.is_extended_motion(), *req_ext);
        assert_eq!(expected_slot.is_selection_verb(), *req_sel);
    }

    for unmapped in [Key::Char('q'), Key::Char('t'), Key::Char('g'), Key::Char('v'), Key::Tab] {
        assert_eq!(map_wordstar_chord(WordStarRingMode::Extended, true, &unmapped), None);
    }
}

#[test]
fn wordstar_hud_dwell_state_and_block_promotion_contracts() {
    use folio_ui::WordStarHudState;

    // 1. WordStarHudState dwell epoch, idempotence, reveal, and dismiss contracts
    let mut hud = WordStarHudState::default();
    assert!(!hud.is_visible());
    assert_eq!(hud.armed_dwell_epoch(), None);
    assert_eq!(hud.on_ctrl_changed(false), None);

    let ep1 = hud.on_ctrl_changed(true).expect("first Ctrl hold must arm epoch 1");
    assert_eq!(ep1, 1);
    assert_eq!(hud.armed_dwell_epoch(), Some(1));
    assert!(!hud.is_visible());
    assert_eq!(hud.on_ctrl_changed(true), None, "repeated Ctrl=true must be idempotent");

    hud.on_dwell_timeout(ep1 + 1);
    assert!(!hud.is_visible(), "stale or mismatched dwell epoch must not reveal HUD");
    hud.on_dwell_timeout(ep1);
    assert!(hud.is_visible(), "matching dwell epoch while Ctrl held must reveal HUD");
    assert_eq!(hud.armed_dwell_epoch(), None, "revealed HUD must not keep dwell timer armed");

    hud.last_fired = Some(WordStarSlot::LineUp);
    assert_eq!(hud.on_ctrl_changed(false), None);
    assert!(!hud.is_visible());
    assert_eq!(hud.last_fired, None);

    let ep2 = hud.on_ctrl_changed(true).expect("second Ctrl hold must advance epoch");
    assert_eq!(ep2, 2);
    hud.on_dwell_timeout(ep2);
    assert!(hud.is_visible());
    hud.last_fired = Some(WordStarSlot::BlockMoveDown);
    hud.dismiss();
    assert!(!hud.is_visible());
    assert!(!hud.ctrl_held);
    assert_eq!(hud.last_fired, None);
    assert_eq!(hud.armed_dwell_epoch(), None);

    // 3. Multi-block promotion, no-selection stability, and partial-tail demotion contracts
    let doc = DocumentBuffer::from_markdown("First block\n\nSecond block");
    let mut session = EditorSession::new();
    let mut selected_blocks = BTreeSet::from([0]);
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert_eq!(
        selected_blocks,
        BTreeSet::from([0]),
        "no inline selection leaves existing block selection untouched"
    );

    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(1, "Second block".len());
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert_eq!(
        selected_blocks,
        BTreeSet::from([0, 1]),
        "full multi-block span must promote every covered block"
    );

    session.cursor = DocPos::new(1, 3);
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert!(
        selected_blocks.is_empty(),
        "shrinking end inside second block must demote multi-block selection"
    );

    session.mark = Some(DocPos::new(0, 2));
    session.cursor = DocPos::new(1, "Second block".len());
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert!(
        selected_blocks.is_empty(),
        "non-zero start offset must not promote to whole-block selection"
    );

    // Out-of-bounds selection (e.g. stale cursor after block delete) must clear safely without panic
    selected_blocks.insert(0);
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(99, 0);
    sync_whole_block_selection_promotion(&doc, &session, &mut selected_blocks);
    assert!(
        selected_blocks.is_empty(),
        "out-of-bounds selection must clear selected_blocks without panicking"
    );
}

#[test]
fn wordstar_rails_fit_inside_unchanged_parting_pockets_without_overlap() {
    use folio_ui::{
        WORDSTAR_PARTING_ABOVE_PX, WORDSTAR_PARTING_BELOW_BASE_PX,
        WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX, WORDSTAR_PARTING_BELOW_SEL_ONLY_PX,
        WORDSTAR_RAIL_DECK_ID, WORDSTAR_RAIL_LEFT_ID, WORDSTAR_RAIL_LOWER_ID,
        WORDSTAR_RAIL_RIGHT_ID, WORDSTAR_RAIL_SEL_ID, WORDSTAR_RAIL_TOP_ID,
    };

    // Parting pocket budgets stay tightly matched to the scaled 33 px WordStar rails.
    assert!((WORDSTAR_PARTING_ABOVE_PX - 41.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_SEL_ONLY_PX - 38.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_BASE_PX - 80.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX - 36.0).abs() < f32::EPSILON);

    let (_dir, mut app) = boot_wordstar_app();
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "First paragraph above.");
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Text));
    app.type_in_block_at(1, 0, "Focused middle paragraph with enough prose to measure cleanly.");
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::Text));
    app.type_in_block_at(2, 0, "Third paragraph below.");
    app.set_active_cursor_and_mark(DocPos::new(1, 14), Some(DocPos::new(1, 0)));
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let ep = app.wordstar_dwell_epoch();
    let _ = app.update(Message::WordStarDwellTimeout(ep));

    let win = Size::new(1280.0, 800.0);
    let mut sim = Simulator::with_size(iced::Settings::default(), win, app.view());
    let top = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_TOP_ID))
        .expect("top rail")
        .visible_bounds()
        .expect("top bounds");
    let left = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_LEFT_ID))
        .expect("left rail")
        .visible_bounds()
        .expect("left bounds");
    let right = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_RIGHT_ID))
        .expect("right rail")
        .visible_bounds()
        .expect("right bounds");
    let lower = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_LOWER_ID))
        .expect("lower rail")
        .visible_bounds()
        .expect("lower bounds");
    let sel = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_SEL_ID))
        .expect("sel rail")
        .visible_bounds()
        .expect("sel bounds");
    let deck = sim
        .find(iced_test::selector::id(WORDSTAR_RAIL_DECK_ID))
        .expect("deck rail")
        .visible_bounds()
        .expect("deck bounds");

    // Every single-row horizontal rail fits cleanly inside the 36 px single-row pocket.
    for (name, r) in [
        ("top", top),
        ("lower", lower),
        ("sel", sel),
        ("deck", deck),
    ] {
        assert!(
            r.height <= WORDSTAR_PARTING_BELOW_SEL_ONLY_PX - 4.0,
            "{name} rail height {} must fit inside the 34 px single-row budget",
            r.height
        );
        assert!(
            r.x >= 0.0 && r.x + r.width <= win.width,
            "{name} rail horizontal bounds {r:?} must stay inside window width {}",
            win.width
        );
    }

    // Stacked lower rails must never overlap each other and must fit inside the 134 px bottom pocket.
    assert!(
        lower.y + lower.height < sel.y,
        "lower rail {lower:?} must stay strictly above selection rail {sel:?}"
    );
    assert!(
        sel.y + sel.height < deck.y,
        "selection rail {sel:?} must stay strictly above action deck {deck:?}"
    );
    let bottom_span = (deck.y + deck.height) - lower.y;
    assert!(
        bottom_span <= WORDSTAR_PARTING_BELOW_BASE_PX + WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX - 6.0,
        "bottom 3-rail span {bottom_span} px must fit inside the unchanged bottom parting pocket"
    );

    // Side rails must sit cleanly to the left and right of the centered block without overlapping.
    assert!(
        left.x + left.width < right.x,
        "left rail {left:?} and right rail {right:?} must not overlap"
    );
    assert!(
        left.x >= 0.0 && right.x + right.width <= win.width,
        "side rails {left:?} / {right:?} must stay inside window width {}",
        win.width
    );

    drop(sim);

    // Worst-case multi-block selection width (longer "↑ 2 Blks" / "Type (2)…" labels) must still
    // stay on a single 39 px row and inside a 1100 px window.
    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::BlockDown,
        select: true,
        from_mouse: false,
    });
    let narrow_win = Size::new(1100.0, 760.0);
    let mut sim_multi = Simulator::with_size(iced::Settings::default(), narrow_win, app.view());
    let deck_multi = sim_multi
        .find(iced_test::selector::id(WORDSTAR_RAIL_DECK_ID))
        .expect("multi-block deck rail")
        .visible_bounds()
        .expect("multi-block deck bounds");
    assert!(
        deck_multi.height <= WORDSTAR_PARTING_BELOW_SEL_ONLY_PX - 4.0,
        "multi-block deck rail must stay single-row (got height {})",
        deck_multi.height
    );
    assert!(
        deck_multi.x >= 0.0 && deck_multi.x + deck_multi.width <= narrow_win.width,
        "multi-block deck rail {deck_multi:?} must fit inside 1100 px window"
    );
}

#[test]
fn wordstar_hud_frame_and_parting_glide_in_lockstep_with_caret() {
    use folio_typo::Rect;
    use folio_ui::motion::{CARET_GLIDE_MACRO_MS, MotionClock, MotionClockInit, WordStarRailSync};
    use folio_ui::{WORDSTAR_PARTING_ABOVE_PX, WORDSTAR_PARTING_BELOW_BASE_PX};

    let mut clock = MotionClock::new(MotionClockInit {
        panels: folio_ui::PanelSettings::default(),
        workbench_framed: false,
        left_tab_idx: 0,
        right_tab_idx: 0,
        reduce_motion: false,
        instant_mode: false,
    });
    let pane_id = 1u64;
    let origin = (0.0_f32, 48.0_f32);

    // Reveal the full HUD on block 0 and let reveal settle completely.
    clock.sync_wordstar_rail_parting(WordStarRailSync {
        pane_id,
        full_visible: true,
        sel_visible: false,
        deck_visible: true,
        frame_range: (0, 0),
        from_doc_frame: None,
    });
    for _ in 0..8 {
        let _ = clock.advance_dt_ms(40.0);
    }
    clock.check_invariants();
    assert!(!clock.has_active(), "settled HUD reveal must reach 0% idle CPU");

    // Move from block 0 (y=100, h=50) to block 1 (y=160, h=70) alongside a macro CaretGlide.
    let from_caret = Rect {
        x: 260.0,
        y: 100.0,
        width: 2.0,
        height: 22.0,
    };
    let target_caret = Rect {
        x: 260.0,
        y: 160.0,
        width: 2.0,
        height: 22.0,
    };
    let block0_frame = (250.0, 148.0, 680.0, 58.0);
    let block1_frame = (250.0, 208.0, 680.0, 78.0);
    let from_doc_frame = (
        block0_frame.0 - origin.0,
        block0_frame.1 - origin.1,
        block0_frame.2,
        block0_frame.3,
    );

    clock.begin_caret_glide_with_style(pane_id, from_caret, true);
    clock.sync_wordstar_rail_parting(WordStarRailSync {
        pane_id,
        full_visible: true,
        sel_visible: false,
        deck_visible: true,
        frame_range: (1, 1),
        from_doc_frame: Some(from_doc_frame),
    });
    assert!(clock.has_active(), "block switch must animate HUD frame and parting");

    // Frame 0 (elapsed = 0): zero teleport on HUD frame and block parting.
    let f0 = clock.resolve_wordstar_hud_frame(pane_id, block1_frame, origin, 0.0);
    assert!((f0.1 - block0_frame.1).abs() < 0.01, "HUD frame must start at old block Y");
    assert!((f0.3 - block0_frame.3).abs() < 0.01, "HUD frame must start at old block height");
    let p0 = clock.active_block_parting(pane_id).expect("parting active");
    assert!(p0.y_offset_for(0).abs() < 0.01, "block 0 must start unshifted at frame 0");
    assert!(
        (p0.y_offset_for(1) - WORDSTAR_PARTING_BELOW_BASE_PX).abs() < 0.05,
        "block 1 must start at its old parted offset at frame 0"
    );

    // Mid-flight (40 ms): HUD frame, block parting, and caret all share exact ease_out_expo pace.
    let _ = clock.advance_dt_ms(40.0);
    clock.check_invariants();
    let caret_u = clock
        .active_caret_glide()
        .expect("caret glide active")
        .progress();
    let f_mid = clock.resolve_wordstar_hud_frame(pane_id, block1_frame, origin, 0.0);
    let expected_mid_y = block0_frame.1 + (block1_frame.1 - block0_frame.1) * caret_u;
    let expected_mid_h = block0_frame.3 + (block1_frame.3 - block0_frame.3) * caret_u;
    assert!(
        (f_mid.1 - expected_mid_y).abs() < 0.05,
        "HUD Y {f_mid:?} must match caret ease_out_expo pace (expected {expected_mid_y})"
    );
    assert!(
        (f_mid.3 - expected_mid_h).abs() < 0.05,
        "HUD height {f_mid:?} must match caret ease_out_expo pace (expected {expected_mid_h})"
    );
    let p_mid = clock.active_block_parting(pane_id).expect("parting active");
    assert!(
        (p_mid.y_offset_for(0) - (-WORDSTAR_PARTING_ABOVE_PX * caret_u)).abs() < 0.05,
        "block 0 must glide smoothly up toward -WORDSTAR_PARTING_ABOVE_PX"
    );
    assert!(
        (p_mid.y_offset_for(1) - WORDSTAR_PARTING_BELOW_BASE_PX * (1.0 - caret_u)).abs() < 0.05,
        "block 1 must glide smoothly up toward 0"
    );
    let caret_mid = clock
        .active_caret_glide()
        .expect("caret glide active")
        .resolve_draw_rect(target_caret);
    assert!(caret_mid.y > from_caret.y && caret_mid.y < target_caret.y);

    // Chaining a second move mid-glide (1 -> 2) from the live interpolated frame must not jump back.
    let live_doc_mid = (f_mid.0 - origin.0, f_mid.1 - origin.1, f_mid.2, f_mid.3);
    let block2_frame = (250.0, 290.0, 680.0, 64.0);
    clock.begin_caret_glide_with_style(pane_id, caret_mid, true);
    clock.sync_wordstar_rail_parting(WordStarRailSync {
        pane_id,
        full_visible: true,
        sel_visible: false,
        deck_visible: true,
        frame_range: (2, 2),
        from_doc_frame: Some(live_doc_mid),
    });
    let f_chain0 = clock.resolve_wordstar_hud_frame(pane_id, block2_frame, origin, 0.0);
    assert!(
        (f_chain0.1 - f_mid.1).abs() < 0.05,
        "chained block switch must continue from live interpolated Y without jumping backward"
    );

    // After CARET_GLIDE_MACRO_MS, both caret and HUD frame settle cleanly with 0% idle CPU.
    for _ in 0..4 {
        let _ = clock.advance_dt_ms(CARET_GLIDE_MACRO_MS / 3.0);
    }
    clock.check_invariants();
    assert!(!clock.has_active(), "HUD frame glide must settle to 0% idle CPU");
    let f_end = clock.resolve_wordstar_hud_frame(pane_id, block2_frame, origin, 0.0);
    assert!((f_end.1 - block2_frame.1).abs() < 0.01);
    assert!((f_end.3 - block2_frame.3).abs() < 0.01);

    // Reduce motion must snap immediately without activating frame glide.
    clock.set_reduce_motion(true);
    clock.sync_wordstar_rail_parting(WordStarRailSync {
        pane_id,
        full_visible: true,
        sel_visible: false,
        deck_visible: true,
        frame_range: (3, 3),
        from_doc_frame: Some((250.0, 242.0, 680.0, 64.0)),
    });
    assert!(
        !clock.has_active(),
        "reduce_motion must snap HUD frame immediately without starting a glide"
    );
}

#[test]
fn wordstar_shift_hides_selection_and_action_decks_leaving_only_motion_rails() {
    use folio_ui::{
        WORDSTAR_PARTING_BELOW_SEL_ONLY_PX, WORDSTAR_RAIL_DECK_ID, WORDSTAR_RAIL_LEFT_ID,
        WORDSTAR_RAIL_LOWER_ID, WORDSTAR_RAIL_RIGHT_ID, WORDSTAR_RAIL_SEL_ID, WORDSTAR_RAIL_TOP_ID,
    };

    let (_dir, mut app) = boot_wordstar_app();
    app.type_in_block_at(0, 0, "Alpha beta gamma");
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let ep = app.wordstar_dwell_epoch();
    let _ = app.update(Message::WordStarDwellTimeout(ep));

    // Without Shift: all 6 rails (4 motion + Blue selection verbs + Teal action deck) are visible.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        for id in [
            WORDSTAR_RAIL_TOP_ID,
            WORDSTAR_RAIL_LEFT_ID,
            WORDSTAR_RAIL_RIGHT_ID,
            WORDSTAR_RAIL_LOWER_ID,
            WORDSTAR_RAIL_SEL_ID,
            WORDSTAR_RAIL_DECK_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "{id} must appear while Ctrl is held without Shift"
            );
        }
    }

    // With Shift held (Ctrl still held, text still selected): ONLY the 4 motion rails stay shown.
    let _ = app.update(Message::ShiftHeldChanged(true));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        for id in [
            WORDSTAR_RAIL_TOP_ID,
            WORDSTAR_RAIL_LEFT_ID,
            WORDSTAR_RAIL_RIGHT_ID,
            WORDSTAR_RAIL_LOWER_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "{id} must remain visible while Ctrl+Shift is held"
            );
        }
        assert!(
            sim.find(iced_test::selector::id(WORDSTAR_RAIL_SEL_ID)).is_err(),
            "Blue selection verbs rail must hide while Shift is held"
        );
        assert!(
            sim.find(iced_test::selector::id(WORDSTAR_RAIL_DECK_ID)).is_err(),
            "Teal always-on action deck must hide while Shift is held"
        );
    }

    // Verify parting below tightens to the single lower motion row when Shift hides both decks.
    let mut clock = folio_ui::motion::MotionClock::new(folio_ui::motion::MotionClockInit {
        panels: folio_ui::PanelSettings::default(),
        workbench_framed: false,
        left_tab_idx: 0,
        right_tab_idx: 0,
        reduce_motion: false,
        instant_mode: true,
    });
    clock.sync_wordstar_rail_parting(folio_ui::motion::WordStarRailSync {
        pane_id: 1,
        full_visible: true,
        sel_visible: false,
        deck_visible: false,
        frame_range: (0, 0),
        from_doc_frame: None,
    });
    let parting = clock.active_block_parting(1).expect("motion rails parted");
    assert!(
        (parting.below_px - WORDSTAR_PARTING_BELOW_SEL_ONLY_PX).abs() < 0.05,
        "Ctrl+Shift with only lower motion rail must use single-row parting (got {})",
        parting.below_px
    );

    // Releasing Ctrl while Shift stays held hides the selection-only rail too.
    let _ = app.update(Message::WordStarCtrlChanged(false));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(WORDSTAR_RAIL_SEL_ID)).is_err(),
            "selection-only Blue rail must stay hidden while Shift is held"
        );
    }

    // Releasing Shift restores the Blue selection verbs rail cleanly.
    let _ = app.update(Message::ShiftHeldChanged(false));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(WORDSTAR_RAIL_SEL_ID)).is_ok(),
            "releasing Shift must restore the Blue selection verbs rail"
        );
    }
}

#[test]
fn wordstar_ctrl_n_opens_insert_picker_below_and_focuses_new_block() {
    use folio_ui::WORDSTAR_SLOT_INSERT_BELOW_ID;
    use folio_ui::block_picker::INSERT_PICKER_SEARCH_ID;

    let ws_ctx = ShortcutContext {
        overlay: ShortcutOverlayState::None,
        keymap_mode: KeymapMode::WordStar,
    };
    let cua_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        ..ws_ctx
    };
    let emacs_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Emacs,
        ..ws_ctx
    };

    // 1. Ctrl+N intercepts as WordStarSlot::BlockInsertBelow in WordStar, rejects Ctrl+Shift+N,
    // and leaves CUA and Emacs untouched.
    assert!(matches!(
        map_global_shortcut(
            &key_event("n", keyboard::key::Code::KeyN, Modifiers::CTRL),
            ws_ctx,
        ),
        ShortcutDispatch::Intercept(Message::WordStarSlot {
            slot: WordStarSlot::BlockInsertBelow,
            select: false,
            from_mouse: false,
        })
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event(
                "n",
                keyboard::key::Code::KeyN,
                Modifiers::CTRL | Modifiers::SHIFT
            ),
            ws_ctx,
        ),
        ShortcutDispatch::PassThrough
    ));
    assert!(!matches!(
        map_global_shortcut(
            &key_event("n", keyboard::key::Code::KeyN, Modifiers::CTRL),
            cua_ctx,
        ),
        ShortcutDispatch::Intercept(Message::WordStarSlot { .. })
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_event("n", keyboard::key::Code::KeyN, Modifiers::CTRL),
            emacs_ctx,
        ),
        ShortcutDispatch::PassThrough
    ));

    // 2. Given 2 paragraphs with caret in block 0, Ctrl+N opens the Insert Block picker and
    // submitting inserts & focuses a new block at index 1 right below block 0.
    let (_dir, mut app) = boot_wordstar_app();
    let pane = app.inspect_ui_state().focused_pane;
    app.type_in_block_at(0, 0, "First paragraph");
    let _ = app.update(Message::InsertBlockType(pane, 1, BlockType::Text));
    app.type_in_block_at(1, 0, "Second paragraph");
    app.set_active_cursor_and_mark(DocPos::new(0, 5), None);
    let ids_before = app.inspect_ui_state().active_doc_block_ids;

    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::BlockInsertBelow,
        select: false,
        from_mouse: false,
    });
    assert!(
        !app.is_editor_focused(),
        "Ctrl+N must open the Insert Block picker and move focus to its search box"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(INSERT_PICKER_SEARCH_ID))
                .is_ok(),
            "Ctrl+N must render the shared Insert Block picker"
        );
    }
    let _ = app.update(Message::BlockPickerQueryChanged("heading 2".to_owned()));
    let _ = app.update(Message::BlockPickerSubmit);
    let after = app.inspect_ui_state();
    assert!(
        app.is_editor_focused(),
        "submitting Insert Block picker must refocus the editor"
    );
    assert_eq!(after.active_doc_blocks.len(), ids_before.len() + 1);
    assert_eq!(after.active_doc_blocks[1].0, BlockType::Heading2);
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(1, 0))
    );
    assert_eq!(after.active_doc_block_ids[0], ids_before[0]);
    assert_eq!(after.active_doc_block_ids[2], ids_before[1]);

    // 3. Multi-block selection [0, 1] + clicking [N] New… on the Teal Action Deck opens the picker
    // targeting right below block 1 (index 2) without stealing focus back to the editor.
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::BlockDown,
        select: true,
        from_mouse: false,
    });
    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::BlockDown,
        select: true,
        from_mouse: false,
    });
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let ep = app.wordstar_dwell_epoch();
    let _ = app.update(Message::WordStarDwellTimeout(ep));
    let click_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let _ = sim
            .click(iced_test::selector::id(WORDSTAR_SLOT_INSERT_BELOW_ID))
            .expect("[N] New… button on Teal Action Deck must be clickable");
        sim.into_messages().collect()
    };
    for msg in click_msgs {
        let _ = app.update(msg);
    }
    assert!(
        !app.is_editor_focused(),
        "clicking [N] New… on the Teal Action Deck must keep focus in the Insert Block picker"
    );
    let _ = app.update(Message::BlockPickerQueryChanged("code block".to_owned()));
    let _ = app.update(Message::BlockPickerSubmit);
    let after_multi = app.inspect_ui_state();
    assert_eq!(after_multi.active_doc_blocks.len(), ids_before.len() + 2);
    assert_eq!(after_multi.active_doc_blocks[2].0, BlockType::Code);
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(2, 0))
    );
}
