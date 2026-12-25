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
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_CHEVRON_DOWN_ID))
            .is_ok(),
        "closed trigger must show downward chevron"
    );
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
        "closed trigger must not show open upward chevron"
    );
    assert!(sim.find("Cherry").is_err(), "closed dropdown must not expose menu rows");

    // Click trigger to morph into the elevated dropdown card.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("click dropdown trigger");

    let up_chevron = sim
        .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
        .expect("open dropdown card must render morphing header with upward chevron");
    assert!(
        (up_chevron.bounds().y - trigger_bounds.y).abs() < 20.0,
        "morphing header ({:?}) must align in place over trigger ({:?})",
        up_chevron.bounds(),
        trigger_bounds
    );
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_SELECTED_CHECK_ID))
            .is_ok(),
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

    // Open, then click the morphing header to close without selecting.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("open dropdown");
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok()
    );
    sim.click(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
        .expect("click morphing header to close");
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
        "clicking the morphing header must close the dropdown"
    );

    // Re-open, then click far outside the card to dismiss.
    sim.click(iced_test::selector::id("test-fruit-dropdown"))
        .expect("reopen dropdown");
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok()
    );
    let outside = Point::new(450.0, 350.0);
    sim.point_at(outside);
    let _ = sim.simulate([
        Event::Mouse(mouse::Event::CursorMoved { position: outside }),
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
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
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok()
    );
    let _ = sim.simulate([escape_event()]);
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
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
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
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
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "Font family dropdown must open as morphing popover"
        );
        let _ = sim.simulate([escape_event()]);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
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
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "dropdown must be open before hotkey"
        );
        let ctrl_shift_p = key_press(
            keyboard::Key::Character("p".into()),
            keyboard::key::Code::KeyP,
            keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        );
        let _ = sim.simulate([ctrl_shift_p]);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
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
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok()
    );
    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_SELECTED_CHECK_ID))
            .is_ok()
    );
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
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "Heading dropdown must be open"
        );

        // ArrowDown must stay inside the open Heading dropdown (not close it via GlobalShortcutOverlay).
        let _ = sim.simulate([arrow_down_event()]);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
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
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "Backspace while Heading dropdown is open must not dismiss it or delete blocks"
        );

        // Enter selects the highlighted heading option cleanly.
        let _ = sim.simulate([enter_event()]);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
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

#[test]
fn popover_dropdown_scrolls_on_keyboard_and_expands_for_long_labels() {
    use folio_ui::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
    use iced::widget::Id;

    // 1. Long option list (30 items) inside 300 px max height: End/Home scroll the menu so
    // bottom options scroll into view and become clickable / selectable via Enter.
    let long_options: Vec<PopoverOption<usize>> = (0..30)
        .map(|i| PopoverOption::plain(i, format!("Option Number {i:02}"), i == 0))
        .collect();
    let long_view = || -> Element<'static, usize> {
        let p = PaperTheme::PaperLight.palette();
        let dd = PopoverDropdown::new(
            PopoverTriggerConfig::control("Option Number 00"),
            long_options.clone(),
            |v| v,
            p,
        )
        .id(Id::new("long-dropdown"))
        .width(Length::Fixed(180.0));
        container(dd).padding(12).into()
    };
    let end_event = key_press(
        keyboard::Key::Named(keyboard::key::Named::End),
        keyboard::key::Code::End,
        keyboard::Modifiers::empty(),
    );
    let home_event = key_press(
        keyboard::Key::Named(keyboard::key::Named::Home),
        keyboard::key::Code::Home,
        keyboard::Modifiers::empty(),
    );

    struct MenuScrollState;
    impl iced_test::Selector for MenuScrollState {
        type Output = (f32, iced::Rectangle, iced::Rectangle);
        fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<Self::Output> {
            match candidate {
                iced_test::selector::Candidate::Scrollable {
                    bounds,
                    content_bounds,
                    translation,
                    ..
                } => Some((translation.y, bounds, content_bounds)),
                _ => None,
            }
        }
        fn description(&self) -> String {
            "dropdown scrollable state".into()
        }
    }

    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(420.0, 420.0), long_view());
    sim.click(iced_test::selector::id("long-dropdown"))
        .expect("open long dropdown");
    let (y_before, s_bounds, s_content) = sim
        .find(MenuScrollState)
        .expect("opened long dropdown must expose scrollable");
    assert_eq!(y_before, 0.0, "dropdown must start scrolled to top");
    assert!(
        s_content.height > s_bounds.height + 100.0,
        "30 options must overflow 300 px max card height: bounds={s_bounds:?} content={s_content:?}"
    );
    let _ = sim.simulate([end_event.clone()]);
    let (y_after_end, _, _) = sim
        .find(MenuScrollState)
        .expect("scrollable state after End");
    assert!(
        y_after_end > 200.0,
        "pressing End must scroll the dropdown scrollable down to Option 29 (got y={y_after_end}, bounds={s_bounds:?}, content={s_content:?})"
    );
    // Clicking near the bottom of the visible scroll viewport must hit a bottom option (>= 20).
    let click_bottom = Point::new(s_bounds.x + 60.0, s_bounds.y + s_bounds.height - 12.0);
    sim.point_at(click_bottom);
    let _ = sim.simulate([
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
    let scrolled_click_msgs: Vec<usize> = sim.into_messages().collect();
    assert!(
        scrolled_click_msgs.first().copied().is_some_and(|v| v >= 20),
        "clicking bottom of scrolled menu ({click_bottom:?}) must select a bottom option (>= 20), got {scrolled_click_msgs:?}"
    );

    let mut sim_end =
        Simulator::with_size(iced::Settings::default(), Size::new(420.0, 420.0), long_view());
    sim_end
        .click(iced_test::selector::id("long-dropdown"))
        .expect("open long dropdown for End+Enter");
    let _ = sim_end.simulate([end_event.clone(), enter_event()]);
    assert_eq!(
        sim_end.into_messages().collect::<Vec<_>>(),
        vec![29],
        "End + Enter must select the last option (29)"
    );

    let mut sim_home =
        Simulator::with_size(iced::Settings::default(), Size::new(420.0, 420.0), long_view());
    sim_home
        .click(iced_test::selector::id("long-dropdown"))
        .expect("open long dropdown for Home test");
    let _ = sim_home.simulate([end_event, home_event, enter_event()]);
    assert_eq!(
        sim_home.into_messages().collect::<Vec<_>>(),
        vec![0],
        "End then Home + Enter must select option 0"
    );

    // 2. Narrow trigger (84 px) with a very long option label: card width must expand wider than
    // the narrow trigger, and trigger's `▾` chevron must stay inside the 84 px trigger bounds.
    let narrow_view = || -> Element<'static, usize> {
        let p = PaperTheme::PaperLight.palette();
        let dd = PopoverDropdown::new(
            PopoverTriggerConfig::control("Very Long Current Selection Label"),
            vec![
                PopoverOption::plain(0, "Very Long Current Selection Label", true),
                PopoverOption::plain(1, "Extraordinarily Wide Option Entry Label", false),
            ],
            |v| v,
            p,
        )
        .id(Id::new("narrow-dropdown"))
        .width(Length::Fixed(84.0));
        container(dd).padding(12).into()
    };
    let mut sim_narrow =
        Simulator::with_size(iced::Settings::default(), Size::new(420.0, 300.0), narrow_view());
    let trig = sim_narrow
        .find(iced_test::selector::id("narrow-dropdown"))
        .expect("narrow trigger");
    let chev = sim_narrow
        .find(iced_test::selector::id(folio_ui::POPOVER_CHEVRON_DOWN_ID))
        .expect("trigger chevron");
    assert!(
        chev.bounds().x + chev.bounds().width <= trig.bounds().x + trig.bounds().width + 1.0,
        "trigger chevron {:?} must not overflow narrow trigger {:?}",
        chev.bounds(),
        trig.bounds()
    );
    sim_narrow
        .click(iced_test::selector::id("narrow-dropdown"))
        .expect("open narrow dropdown");
    let wide_opt = sim_narrow
        .find("Extraordinarily Wide Option Entry Label")
        .expect("wide option rendered");
    assert!(
        wide_opt.bounds().width > trig.bounds().width + 40.0,
        "opened card must expand wider than narrow 84 px trigger to fit option label (opt={:?}, trig={:?})",
        wide_opt.bounds(),
        trig.bounds()
    );
}

#[test]
fn popover_dropdown_focusable_keyboard_reopen_and_closes_on_parent_scroll() {
    use folio_ui::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
    use iced::widget::{Id, scrollable};

    let space_event = key_press(
        keyboard::Key::Named(keyboard::key::Named::Space),
        keyboard::key::Code::Space,
        keyboard::Modifiers::empty(),
    );

    // 1. Focusable keyboard access when closed: PopoverDropdown registers as `Candidate::Focusable`,
    // keeps focus after Escape closes it so Space re-opens without mouse input, and loses focus on outside click.
    {
        struct FocusableById(Id);
        impl iced_test::Selector for FocusableById {
            type Output = bool;
            fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<bool> {
                match candidate {
                    iced_test::selector::Candidate::Focusable { id, state, .. }
                        if id == Some(&self.0) =>
                    {
                        Some(state.is_focused())
                    }
                    _ => None,
                }
            }
            fn description(&self) -> String {
                "focusable PopoverDropdown by id".into()
            }
        }

        let focusable_view = || -> Element<'static, Fruit> {
            let p = PaperTheme::PaperLight.palette();
            let dd = kit::dropdown(Fruit::ALL, Some(Fruit::Apple), |f| f, p)
                .width(Length::Fixed(180.0))
                .id(Id::new("focusable-fruit-dropdown"));
            container(dd)
                .padding(16)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        let mut sim_kb = Simulator::with_size(
            iced::Settings::default(),
            Size::new(420.0, 320.0),
            focusable_view(),
        );
        assert_eq!(
            sim_kb.find(FocusableById(Id::new("focusable-fruit-dropdown"))).ok(),
            Some(false),
            "PopoverDropdown must register in Iced's Focusable tree initially unfocused"
        );
        sim_kb
            .click(iced_test::selector::id("focusable-fruit-dropdown"))
            .expect("focus and open dropdown");
        let _ = sim_kb.simulate([escape_event()]);
        assert!(
            sim_kb
                .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
            "Escape must close dropdown"
        );
        assert_eq!(
            sim_kb.find(FocusableById(Id::new("focusable-fruit-dropdown"))).ok(),
            Some(true),
            "closing with Escape must leave PopoverDropdown focused for keyboard re-open"
        );
        let _ = sim_kb.simulate([space_event.clone()]);
        assert!(
            sim_kb
                .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_ok(),
            "Space on focused closed PopoverDropdown must open its overlay"
        );
        let _ = sim_kb.simulate([arrow_down_event(), enter_event()]);
        assert_eq!(
            sim_kb.into_messages().collect::<Vec<_>>(),
            vec![Fruit::Banana],
            "Space on focused closed PopoverDropdown must open it for ArrowDown + Enter"
        );

        let mut sim_blur = Simulator::with_size(
            iced::Settings::default(),
            Size::new(420.0, 320.0),
            focusable_view(),
        );
        sim_blur
            .click(iced_test::selector::id("focusable-fruit-dropdown"))
            .expect("open");
        let _ = sim_blur.simulate([escape_event()]);
        sim_blur.point_at(Point::new(390.0, 300.0));
        let _ = sim_blur.simulate([
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            space_event,
        ]);
        assert!(
            sim_blur
                .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
                .is_err(),
            "clicking outside must blur PopoverDropdown so Space does not reopen it"
        );
    }

    // 2. Parent-scroll detachment: scrolling parent scrollable until trigger leaves viewport closes overlay.
    let scrolled_parent_view = || -> Element<'static, usize> {
        let p = PaperTheme::PaperLight.palette();
        let dd = PopoverDropdown::new(
            PopoverTriggerConfig::control("Scoped"),
            vec![
                PopoverOption::plain(0, "Scoped", true),
                PopoverOption::plain(1, "Other", false),
            ],
            |v| v,
            p,
        )
        .id(Id::new("scrolled-dd"))
        .width(Length::Fixed(140.0));
        let content = column![dd, space::vertical().height(Length::Fixed(900.0))]
            .width(Length::Fill)
            .padding(8);
        container(scrollable(content).height(Length::Fixed(200.0)))
            .width(Length::Fixed(320.0))
            .height(Length::Fixed(200.0))
            .into()
    };
    let mut sim_scroll = Simulator::with_size(
        iced::Settings::default(),
        Size::new(420.0, 300.0),
        scrolled_parent_view(),
    );
    sim_scroll
        .click(iced_test::selector::id("scrolled-dd"))
        .expect("open dropdown inside scrollable");
    assert!(
        sim_scroll
            .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok(),
        "dropdown must be open before parent scroll"
    );
    sim_scroll.point_at(Point::new(280.0, 150.0));
    let _ = sim_scroll.simulate([Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -400.0 },
    })]);
    assert!(
        sim_scroll
            .find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_err(),
        "scrolling parent scrollable so trigger leaves viewport must close the floating popover"
    );
}

#[test]
fn block_picker_filtered_nav_respects_singleton_metadata_candidates_and_cached_ranking() {
    use folio_core::BlockType;
    use folio_ui::{PaletteMessage, PaletteNavKey};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);
    let pane = app.workspace.focused_pane;

    // Insert a singleton DocumentMetadata block first.
    let _ = app.update(Message::InsertBlockType(pane, 0, BlockType::DocumentMetadata));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::DocumentMetadata
    );

    // Open InsertPicker and filter for "metadata": since DocumentMetadata already exists,
    // filtered candidates must be empty, Down must not panic or overshoot, and Submit is a no-op.
    let _ = app.update(Message::OpenInsertPicker(pane, 1, 100.0, 120.0));
    let _ = app.update(Message::BlockPickerQueryChanged("metadata".to_owned()));
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::BlockPickerSubmit);
    let meta_count = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .filter(|(bt, _)| *bt == BlockType::DocumentMetadata)
        .count();
    assert_eq!(meta_count, 1, "singleton DocumentMetadata must not be duplicated");

    // Filtering for "heading", stepping Down twice, and submitting inserts the 3rd ranked heading.
    let _ = app.update(Message::BlockPickerQueryChanged("heading".to_owned()));
    let before_len = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::BlockPickerSubmit);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        before_len + 1,
        "submitting cached filtered heading selection must insert exactly one block"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].0,
        BlockType::Heading3,
        "stepping Down twice on 'heading' filter must select Heading 3"
    );
}

#[test]
fn regression_touch_tap_opens_and_selects_popover_dropdown_inside_scrolled_scrollable() {
    use iced::touch;
    use iced::widget::scrollable;

    let p = PaperTheme::PaperLight.palette();
    let dd = kit::with_id(
        "scrolled-fruit-dropdown",
        kit::dropdown(Fruit::ALL, Some(Fruit::Apple), |f| f, p).width(Length::Fixed(180.0)),
    );
    let view: Element<'_, Fruit> = container(
        scrollable(
            column![
                space::vertical().height(Length::Fixed(340.0)),
                dd,
                space::vertical().height(Length::Fixed(400.0)),
            ]
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(16)
    .width(Length::Fill)
    .height(Length::Fill)
    .into();

    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(400.0, 320.0), view);

    // Scroll down by 240 px so the dropdown trigger sits clearly inside the visible viewport
    // while its content-space layout y differs from its window-space touch coordinate by 240 px.
    sim.point_at(Point::new(120.0, 120.0));
    let _ = sim.simulate([Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -240.0 },
    })]);

    let content_trigger = sim
        .find(iced_test::selector::id("scrolled-fruit-dropdown"))
        .expect("scrolled trigger present")
        .bounds();
    // Scrollable::operate reports content-space coordinates; subtract the 240 px scroll offset
    // to get the visible on-screen tap coordinate where the user's finger lands.
    let tap_pt = Point::new(content_trigger.center().x, content_trigger.center().y - 240.0);
    assert!(
        tap_pt.y > 20.0 && tap_pt.y < 300.0,
        "scrolled trigger visible center {tap_pt:?} must be inside visible viewport"
    );

    // Real touch tap with iced_winit's cursor synced to the touch position.
    sim.point_at(tap_pt);
    let _ = sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: tap_pt,
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(1),
            position: tap_pt,
        }),
    ]);

    assert!(
        sim.find(iced_test::selector::id(folio_ui::POPOVER_OPEN_HEADER_ID))
            .is_ok(),
        "tapping a PopoverDropdown inside a scrolled Scrollable must open its popover card"
    );

    let cherry_pt = sim
        .find("Cherry")
        .expect("open popover must expose Cherry option")
        .bounds()
        .center();
    sim.point_at(cherry_pt);
    let _ = sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(2),
            position: cherry_pt,
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(2),
            position: cherry_pt,
        }),
    ]);

    assert_eq!(
        sim.into_messages().collect::<Vec<_>>(),
        vec![Fruit::Cherry],
        "tapping Cherry inside the opened scrolled dropdown must select it"
    );
}

#[test]
fn regression_touch_press_inside_settings_modal_never_leaks_to_document_behind_it() {
    use iced::touch;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(&tmp);
    app.set_motion_instant_mode(true);
    let vp = Size::new(1280.0, 800.0);
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));
    assert!(app.inspect_ui_state().overlays.settings_open);

    // Tap the non-interactive Settings header title area (y = 82..130, directly over DocumentWidget
    // at y = 40..770 and above Settings' Scrollable).
    let card_bounds = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(iced_test::selector::id(folio_ui::app::SETTINGS_MODAL_CARD_ID))
            .expect("settings card")
            .bounds()
    };
    let tap_pt = Point::new(card_bounds.x + 300.0, card_bounds.y + 24.0);
    // Test both with a hovering desktop cursor (`Available`) and with `Cursor::Unavailable`
    // (real Android/iOS touchscreens with no mouse pointer, where `TouchOpaque` is the sole
    // barrier preventing the press from reaching the modal scrim or `DocumentWidget`).
    for use_mouse_cursor in [false, true] {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
            if use_mouse_cursor {
                sim.point_at(tap_pt);
            }
            let _ = sim.simulate([
                Event::Touch(touch::Event::FingerPressed {
                    id: touch::Finger(7),
                    position: tap_pt,
                }),
                Event::Touch(touch::Event::FingerLifted {
                    id: touch::Finger(7),
                    position: tap_pt,
                }),
            ]);
            sim.into_messages().collect()
        };
        for msg in msgs {
            let _ = app.update(msg);
        }
        assert!(
            app.inspect_ui_state().overlays.settings_open,
            "touching non-interactive space inside Settings (use_mouse_cursor={use_mouse_cursor}) must never leak through to the scrim or DocumentWidget and close Settings"
        );
    }
}
