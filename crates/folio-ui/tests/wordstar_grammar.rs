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

    // Parting pocket budgets must stay unchanged so adjacent blocks are never pushed farther apart.
    assert!((WORDSTAR_PARTING_ABOVE_PX - 48.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_SEL_ONLY_PX - 44.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_BASE_PX - 94.0).abs() < f32::EPSILON);
    assert!((WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX - 42.0).abs() < f32::EPSILON);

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

    // Every single-row horizontal rail fits cleanly inside the 42 px single-row pocket.
    for (name, r) in [
        ("top", top),
        ("lower", lower),
        ("sel", sel),
        ("deck", deck),
    ] {
        assert!(
            r.height <= WORDSTAR_PARTING_BELOW_SEL_ONLY_PX - 4.0,
            "{name} rail height {} must fit inside the 40 px single-row budget",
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
