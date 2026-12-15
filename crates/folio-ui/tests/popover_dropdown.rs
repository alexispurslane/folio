//! Tier 1 behavior tests for Folio's unified button-turns-into-dropdown widget (`PopoverDropdown`).

use folio_cite::CitationStyle;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{ArticleFont, FontLibrary};
use folio_ui::app::{FolioApp, FolioBootConfig, FontChoice, Message, SettingsTab};
use folio_ui::{PaperTheme, RightDrawer, kit};
use iced::widget::{column, container, space};
use iced::{Element, Event, Length, Point, Size, keyboard, mouse};
use iced_test::Simulator;
use std::fmt;
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fruit {
    Apple,
    Banana,
    Cherry,
    Date,
    Elderberry,
    Fig,
    Grape,
}

impl Fruit {
    const ALL: [Self; 7] = [
        Self::Apple,
        Self::Banana,
        Self::Cherry,
        Self::Date,
        Self::Elderberry,
        Self::Fig,
        Self::Grape,
    ];
}

impl fmt::Display for Fruit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Apple => f.write_str("Apple"),
            Self::Banana => f.write_str("Banana"),
            Self::Cherry => f.write_str("Cherry"),
            Self::Date => f.write_str("Date"),
            Self::Elderberry => f.write_str("Elderberry"),
            Self::Fig => f.write_str("Fig"),
            Self::Grape => f.write_str("Grape"),
        }
    }
}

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

fn boot_test_app(tmp: &TempDir) -> FolioApp {
    FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    })
    .0
}

fn key_press(key: keyboard::Key, code: keyboard::key::Code, mods: keyboard::Modifiers) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Code(code),
        location: keyboard::Location::Standard,
        modifiers: mods,
        text: None,
        repeat: false,
    })
}

fn escape_event() -> Event {
    key_press(
        keyboard::Key::Named(keyboard::key::Named::Escape),
        keyboard::key::Code::Escape,
        keyboard::Modifiers::empty(),
    )
}

fn arrow_down_event() -> Event {
    key_press(
        keyboard::Key::Named(keyboard::key::Named::ArrowDown),
        keyboard::key::Code::ArrowDown,
        keyboard::Modifiers::empty(),
    )
}

fn arrow_up_event() -> Event {
    key_press(
        keyboard::Key::Named(keyboard::key::Named::ArrowUp),
        keyboard::key::Code::ArrowUp,
        keyboard::Modifiers::empty(),
    )
}

fn enter_event() -> Event {
    key_press(
        keyboard::Key::Named(keyboard::key::Named::Enter),
        keyboard::key::Code::Enter,
        keyboard::Modifiers::empty(),
    )
}

fn dropdown_harness<'a>(selected: Fruit, top_spacer_px: f32) -> Element<'a, Fruit> {
    let p = PaperTheme::PaperLight.palette();
    let dd = kit::with_id(
        "test-fruit-dropdown",
        kit::dropdown(Fruit::ALL, Some(selected), |f| f, p).width(Length::Fixed(180.0)),
    );
    container(
        column![
            space::vertical().height(Length::Fixed(top_spacer_px)),
            dd,
        ]
        .width(Length::Fill),
    )
    .padding(16)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[test]
fn dropdown_trigger_morphs_in_place_into_elevated_card_and_selects_option() {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(500.0, 400.0),
        dropdown_harness(Fruit::Apple, 24.0),
    );

    // Closed state: trigger renders selected value and downward chevron, no upward header or options.
    let trigger_bounds = sim
        .find(iced_test::selector::id("test-fruit-dropdown"))
        .expect("find closed trigger")
        .bounds();
    assert!(sim.find("Apple").is_ok(), "closed trigger must show active label");
    assert!(sim.find("▾").is_ok(), "closed trigger must show downward chevron");
    assert!(sim.find("▴").is_err(), "closed trigger must not show open upward chevron");
    assert!(sim.find("Cherry").is_err(), "closed dropdown must not expose menu rows");

    // Click trigger to morph into the elevated dropdown card.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("click dropdown trigger");

    let up_chevron = sim
        .find("▴")
        .expect("open dropdown card must render morphing header with upward chevron");
    assert!(
        (up_chevron.bounds().y - trigger_bounds.y).abs() < 20.0,
        "morphing header ({:?}) must align in place over trigger ({:?})",
        up_chevron.bounds(),
        trigger_bounds
    );
    assert!(
        sim.find("✓").is_ok(),
        "open dropdown must mark the currently selected option with a checkmark"
    );

    // Click "Cherry" option row directly by label.
    sim.click("Cherry")
        .expect("open dropdown must expose selectable option rows");

    let msgs: Vec<Fruit> = sim.into_messages().collect();
    assert_eq!(msgs, vec![Fruit::Cherry]);
}

#[test]
fn dropdown_header_click_and_outside_click_dismiss_without_emitting_selection() {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(500.0, 400.0),
        dropdown_harness(Fruit::Banana, 24.0),
    );

    // Open, then click the morphing header ("▴") to close without selecting.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("open dropdown");
    assert!(sim.find("▴").is_ok());
    sim.click("▴").expect("click morphing header to close");
    assert!(
        sim.find("▴").is_err(),
        "clicking the morphing header must close the dropdown"
    );

    // Re-open, then click far outside the card to dismiss.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("reopen dropdown");
    assert!(sim.find("▴").is_ok());
    let outside = Point::new(450.0, 350.0);
    sim.point_at(outside);
    let _ = sim.simulate([
        Event::Mouse(mouse::Event::CursorMoved { position: outside }),
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
    assert!(
        sim.find("▴").is_err(),
        "clicking outside the dropdown card must dismiss it"
    );

    let msgs: Vec<Fruit> = sim.into_messages().collect();
    assert!(
        msgs.is_empty(),
        "dismissing via header or backdrop must emit no selection: {msgs:?}"
    );
}

#[test]
fn dropdown_keyboard_arrows_enter_selects_and_escape_dismisses() {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(500.0, 400.0),
        dropdown_harness(Fruit::Apple, 24.0),
    );

    // Open, press Escape -> closes without selecting.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("open dropdown");
    assert!(sim.find("▴").is_ok());
    let _ = sim.simulate([escape_event()]);
    assert!(
        sim.find("▴").is_err(),
        "Escape must close the open dropdown"
    );

    // Re-open (starts on Apple = index 0), press ArrowDown twice -> Cherry (2), ArrowUp -> Banana (1), Enter -> Banana.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("reopen dropdown");
    let _ = sim.simulate([
        arrow_down_event(),
        arrow_down_event(),
        arrow_up_event(),
        enter_event(),
    ]);
    assert!(
        sim.find("▴").is_err(),
        "Enter must close the dropdown after selecting"
    );

    let msgs: Vec<Fruit> = sim.into_messages().collect();
    assert_eq!(msgs, vec![Fruit::Banana]);
}

#[test]
fn dropdown_near_bottom_clamps_inside_window_bounds_so_last_option_is_clickable() {
    let win_h = 260.0;
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(420.0, win_h),
        dropdown_harness(Fruit::Apple, 195.0),
    );

    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("open dropdown near bottom");

    let grape = sim
        .find("Grape")
        .expect("last option Grape must be laid out inside clamped card");
    assert!(
        grape.bounds().y + grape.bounds().height <= win_h - 4.0,
        "last option ({:?}) must stay clamped inside window height {win_h}",
        grape.bounds()
    );
    sim.click("Grape").expect("click clamped Grape option");
    let msgs: Vec<Fruit> = sim.into_messages().collect();
    assert_eq!(msgs, vec![Fruit::Grape]);
}

#[test]
fn escape_closes_open_dropdown_inside_settings_without_dismissing_settings_modal() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));

    // Open Font family dropdown, press Escape ONCE -> must close dropdown and NOT publish DismissOverlay.
    let first_esc_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("iA Writer Quattro")
            .expect("open Font family dropdown");
        assert!(
            sim.find("▴").is_ok(),
            "Font family dropdown must open as morphing popover"
        );
        let _ = sim.simulate([escape_event()]);
        assert!(
            sim.find("▴").is_err(),
            "first Escape must close only the open dropdown"
        );
        sim.into_messages().collect()
    };
    for msg in first_esc_msgs {
        let _ = app.update(msg);
    }
    assert!(
        app.inspect_ui_state().overlays.settings_open,
        "first Escape while a dropdown is open inside Settings must keep Settings open"
    );

    // Second Escape (no dropdown open) closes Settings cleanly.
    let second_esc_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.simulate([escape_event()]);
        sim.into_messages().collect()
    };
    for msg in second_esc_msgs {
        let _ = app.update(msg);
    }
    assert!(
        !app.inspect_ui_state().overlays.settings_open,
        "second Escape with no dropdown open must dismiss Settings"
    );
}

#[test]
fn settings_and_inspector_dropdowns_select_values_by_option_label() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);

    // Settings -> Typography -> Font family selects Iosevka Etoile by label.
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));
    let font_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("iA Writer Quattro")
            .expect("open Font family dropdown");
        sim.click("Iosevka Etoile")
            .expect("select Iosevka Etoile from open popover");
        sim.into_messages().collect()
    };
    assert!(
        font_msgs
            .iter()
            .any(|m| matches!(m, Message::SelectArticleFont(FontChoice(ArticleFont::IosevkaEtoile)))),
        "selecting Iosevka Etoile must emit SelectArticleFont: {font_msgs:?}"
    );
    for msg in font_msgs {
        let _ = app.update(msg);
    }
    assert_eq!(
        app.inspect_ui_state().persisted_settings.article_font,
        ArticleFont::IosevkaEtoile
    );

    // Close Settings, open Right Inspector -> Citations, change Citation Style by label.
    let _ = app.update(Message::CloseSettings);
    if !app.inspect_ui_state().panels.right_panel_open {
        let _ = app.update(Message::ToggleRightPanel);
    }
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
    let cite_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("doc-citation-style-dropdown"))
            .expect("open citation style dropdown");
        sim.click(CitationStyle::ChicagoNotes.display_name())
            .expect("select Chicago Notes option");
        sim.into_messages().collect()
    };
    for msg in cite_msgs {
        let _ = app.update(msg);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_citation_style,
        Some(CitationStyle::ChicagoNotes)
    );
}

#[test]
fn clamp_popover_rect_and_step_dropdown_index_enforce_boundaries() {
    use folio_ui::{clamp_popover_rect, step_dropdown_index};
    use iced::Rectangle;

    // Room available -> preserves exact in-place trigger (x, y).
    let in_place = clamp_popover_rect(
        Rectangle {
            x: 120.0,
            y: 80.0,
            width: 160.0,
            height: 28.0,
        },
        Size::new(180.0, 140.0),
        Size::new(800.0, 600.0),
        8.0,
    );
    assert_eq!(in_place, Point::new(120.0, 80.0));

    // Near right and bottom edges -> clamps inward to `window - card - margin`.
    let clamped = clamp_popover_rect(
        Rectangle {
            x: 700.0,
            y: 520.0,
            width: 120.0,
            height: 28.0,
        },
        Size::new(180.0, 140.0),
        Size::new(800.0, 600.0),
        8.0,
    );
    assert_eq!(clamped, Point::new(612.0, 452.0));

    // Negative / tiny trigger coords -> clamps to margin.
    let min_clamped = clamp_popover_rect(
        Rectangle {
            x: -20.0,
            y: 2.0,
            width: 120.0,
            height: 28.0,
        },
        Size::new(180.0, 140.0),
        Size::new(800.0, 600.0),
        8.0,
    );
    assert_eq!(min_clamped, Point::new(8.0, 8.0));

    // Keyboard stepping wraps cleanly and handles empty/None/out-of-bounds.
    assert_eq!(step_dropdown_index(None, 0, 1), None);
    assert_eq!(step_dropdown_index(Some(0), 0, -1), None);
    assert_eq!(step_dropdown_index(None, 4, 1), Some(0));
    assert_eq!(step_dropdown_index(None, 4, -1), Some(3));
    assert_eq!(step_dropdown_index(Some(4), 4, 1), Some(0));
    assert_eq!(step_dropdown_index(Some(4), 4, -1), Some(3));
    assert_eq!(step_dropdown_index(Some(99), 4, 1), Some(0));
    assert_eq!(step_dropdown_index(Some(0), 4, -1), Some(3));
    assert_eq!(step_dropdown_index(Some(3), 4, 1), Some(0));
    assert_eq!(step_dropdown_index(Some(1), 4, 1), Some(2));
}

#[test]
fn ctrl_shift_p_closes_open_inspector_dropdown_and_opens_palette() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);
    if !app.inspect_ui_state().panels.right_panel_open {
        let _ = app.update(Message::ToggleRightPanel);
    }
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));

    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("doc-citation-style-dropdown"))
            .expect("open citation style dropdown");
        assert!(sim.find("▴").is_ok(), "dropdown must be open before hotkey");
        let ctrl_shift_p = key_press(
            keyboard::Key::Character("p".into()),
            keyboard::key::Code::KeyP,
            keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        );
        let _ = sim.simulate([ctrl_shift_p]);
        assert!(
            sim.find("▴").is_err(),
            "global shortcut must dismiss the open dropdown overlay before opening palette"
        );
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
    assert!(app.is_command_palette_open());
}

#[test]
fn picker_tile_grouped_dropdown_renders_badges_and_emits_selected_variant() {
    use folio_ui::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
    use iced::widget::Id;

    let p = PaperTheme::DarkInk.palette();
    let cfg = PopoverTriggerConfig::picker_tile("Alert", "!", Some(p.accent), true);
    let opts = vec![
        PopoverOption::plain("note", "Note", false)
            .with_badge("!", Some(p.accent))
            .with_id("opt-note"),
        PopoverOption::plain("warn", "Warning", true)
            .with_badge("!", Some(p.search_minimap_pill))
            .with_id("opt-warn"),
    ];
    let elem: Element<'_, &'static str> = container(
        PopoverDropdown::new(cfg, opts, |v| v, p)
            .min_menu_width(190.0)
            .id(Id::new("alert-group-trigger")),
    )
    .padding(16)
    .width(Length::Fixed(180.0))
    .into();

    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(400.0, 300.0), elem);
    assert!(sim.find("Alert").is_ok());
    assert!(sim.find("Warning").is_err());

    sim.click(iced_test::selector::id("alert-group-trigger"))
        .expect("open grouped alert dropdown");
    assert!(sim.find("▴").is_ok());
    assert!(sim.find("✓").is_ok());
    sim.click(iced_test::selector::id("opt-note"))
        .expect("select Note variant by option ID");

    let msgs: Vec<&'static str> = sim.into_messages().collect();
    assert_eq!(msgs, vec!["note"]);
}

#[test]
fn regression_block_menu_heading_dropdown_handles_arrows_and_backspace_without_closing_or_deleting() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);
    let pane_id = app.workspace.focused_pane;
    let initial_blocks = app.inspect_ui_state().active_doc_blocks.len();
    assert!(initial_blocks >= 1);

    // Open BlockMenu with empty query (sets command_palette_open = true and block_menu_open = true).
    let _ = app.update(Message::BlockGripperPress(pane_id, 0, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    assert!(app.shortcut_context().is_empty_block_menu());

    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("Heading").expect("open grouped Heading dropdown");
        assert!(sim.find("▴").is_ok(), "Heading dropdown must be open");

        // ArrowDown must stay inside the open Heading dropdown (not close it via GlobalShortcutOverlay).
        let _ = sim.simulate([arrow_down_event()]);
        assert!(
            sim.find("▴").is_ok(),
            "ArrowDown must move highlight inside open Heading dropdown without closing it"
        );

        // Backspace while dropdown is open must NOT fire DeleteSelectedBlocks or close dropdown.
        let backspace = key_press(
            keyboard::Key::Named(keyboard::key::Named::Backspace),
            keyboard::key::Code::Backspace,
            keyboard::Modifiers::empty(),
        );
        let _ = sim.simulate([backspace]);
        assert!(
            sim.find("▴").is_ok(),
            "Backspace while Heading dropdown is open must not dismiss it or delete blocks"
        );

        // Enter selects the highlighted heading option cleanly.
        let _ = sim.simulate([enter_event()]);
        assert!(
            sim.find("▴").is_err(),
            "Enter must select the heading option and close the dropdown"
        );
        sim.into_messages().collect()
    };

    assert!(
        !msgs
            .iter()
            .any(|m| matches!(m, Message::DeleteSelectedBlocks)),
        "Backspace inside an open BlockMenu dropdown must never emit DeleteSelectedBlocks: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            Message::BlockMenuConvert(
                _,
                _,
                folio_core::BlockType::Heading1
                    | folio_core::BlockType::Heading2
                    | folio_core::BlockType::Heading3
                    | folio_core::BlockType::Heading4
            )
        )),
        "ArrowDown + Enter inside Heading dropdown must emit BlockMenuConvert(Heading*): {msgs:?}"
    );
    for msg in msgs {
        let _ = app.update(msg);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        initial_blocks,
        "document block count must remain intact"
    );
}
