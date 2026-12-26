//! Layer 2: Pure-UI Real Iced Widget-Tree, Click, Drag, Typing & Shortcut PBT.
//!
//! Every transition drives ONLY real `iced_test::Simulator` clicks, drags, keyboard
//! shortcuts, and `typewrite` events (zero direct `app.update` or buffer shortcuts).

use crate::actions::{SimDropZone, arb_placement};
use crate::fixtures::{
    FixturePaths, boot_headless_app, ensure_cpu_simulator_backend, env_cases,
    install_opener_recorder, setup_fixtures,
};
use crate::sub_driver::IcedSubscriptionDriver;
use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::{BlockType, DocPos, KeyStroke, KeymapMode, TabSaveState};
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoCredentials, LegacySessionCredentials, PathPattern,
    PublicationFormat, PublicationPublishResult, ScannedPublication,
};
use folio_integrations::firefox_sync::{FirefoxSyncCredentials, SyncEndpoints};
use folio_integrations::substack::{
    SubstackAccountConfig, SubstackPublishOutcome, SubstackPublication,
};
use folio_typo::AlignmentMode;
use folio_ui::app::{
    ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID, ATPROTO_OAUTH_START_ID,
    ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID, ATPROTO_TOGGLE_LEGACY_MODE_ID,
    AUTOCOMPLETE_POPUP_ID, BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_TRIGGER_ID, BLOCK_MENU_COPY_ID,
    BLOCK_MENU_CUT_ID, BLOCK_MENU_DELETE_ID,
    BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID, BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_PASTE_BELOW_ID, BLOCK_MENU_SUBMENU_CARD_ID,
    BLOCK_MENU_TOGGLE_CRITIQUE_ID,
    BLOCK_MENU_TOGGLE_TODO_ID, BlockFlagAction, CONFIRM_DELETE_BLOCKS_CANCEL_ID,
    CONFIRM_DELETE_BLOCKS_CONFIRM_ID, CONFIRM_DELETE_BLOCKS_DONT_ASK_ID,
    CONFIRM_DELETE_BLOCKS_MODAL_ID, EDIT_ENTITY_MODAL_ID, ENTITIES_ADD_BTN_ID, ENTITIES_FILTER_ALL_ID,
    ENTITIES_FILTER_CHARACTERS_ID, ENTITIES_FILTER_CONCEPTS_ID, ENTITIES_FILTER_LOCATIONS_ID,
    ENTITIES_FILTER_TERMS_ID, ENTITIES_SCRIPT_TIMING_ID, EXTERNAL_DISK_CONFLICT_BANNER_ID,
    EXTERNAL_DISK_CONFLICT_KEEP_ID, EXTERNAL_DISK_CONFLICT_RELOAD_ID, FILE_MENU_BACK_ID,
    FILE_MENU_CLEAR_RECENT_ID, FILE_MENU_EXPORT_MD_ID, FILE_MENU_EXPORT_SUBMENU_ID,
    FILE_MENU_IMPORT_FOUNTAIN_ID, FILE_MENU_IMPORT_SUBMENU_ID, FILE_MENU_RECENT_FIRST_ID,
    FILE_MENU_RECENT_SUBMENU_ID,
    FOCUS_FILTER_BAR_ID,
    FOCUS_FILTER_CLEAR_ID, FOCUS_FILTER_NEXT_ID, FileMenuSubmenu, FolioApp, LeftDrawer,
    MARGIN_COMMENT_AUTHOR_ID, MARGIN_COMMENT_EDITOR_ID, MARGIN_COMMENT_INPUT_ID, METADATA_CARD_ID,
    METADATA_FIELD_ABSTRACT_ID, METADATA_FIELD_AFFILIATION_ID, METADATA_FIELD_CONTACT_ID,
    METADATA_FIELD_CREDIT_ID, METADATA_FIELD_DRAFT_ID, METADATA_TOGGLE_SECONDARY_ID,
    MULTI_BLOCK_GRIPPER_ID, MULTI_BLOCK_SELECTION_PILL_ID, Message,
    PUBLISH_CANCEL_ID, PUBLISH_CLOSE_ID, PUBLISH_DESCRIPTION_INPUT_ID, PUBLISH_DIALOG_ID,
    PUBLISH_REFRESH_PUBLICATIONS_ID, PUBLISH_SUBMIT_ID, PUBLISH_SUBSTACK_NOTICE_ID,
    PUBLISH_TITLE_INPUT_ID, RIGHT_TAB_ENTITIES_ID, RightDrawer, SEARCH_BLOCK_SCOPE_TRIGGER_ID,
    SELECTION_BOLD_BUTTON_ID, SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID,
    SELECTION_ITALIC_BUTTON_ID, SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID,
    SELECTION_PASTE_BUTTON_ID, SELECTION_STRIKE_BUTTON_ID, SELECTION_TOOLBAR_ID,
    SELECTION_UNDERLINE_BUTTON_ID, SELECTION_UNLINK_BUTTON_ID, SESSION_TIMER_POPOVER_ID,
    SESSION_TIMER_PRESET_25_ID, SESSION_TIMER_RESET_ID, SESSION_TIMER_START_PAUSE_ID,
    SESSION_TIMER_TARGET_INPUT_ID, SESSION_TIMER_TARGET_WORDS_ID, SETTINGS_ATPROTO_CHECKBOX_ID,
    SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID, SETTINGS_AUTO_UPDATE_CHECKBOX_ID,
    SETTINGS_CONFIRM_BLOCK_DELETE_ID, SETTINGS_FIREFOX_DISCONNECT_ID, SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_CHROME_CHECKBOX_ID, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
    SETTINGS_NAV_INTEGRATIONS_ID, SETTINGS_NAV_UPDATES_ID, SETTINGS_REDUCE_MOTION_ID,
    SETTINGS_SUBSTACK_ADD_ID, SETTINGS_SUBSTACK_CHECKBOX_ID, SETTINGS_SUBSTACK_CONNECT_ID,
    SETTINGS_SUBSTACK_DISCONNECT_ID, SETTINGS_SUBSTACK_EXTENSION_ID, SETTINGS_UPDATE_CHECK_NOW_ID,
    STATUS_AUTOSAVE_INDICATOR_ID, STATUS_SESSION_TIMER_TRIGGER_ID, STATUS_UPDATE_TRIGGER_ID,
    SUBSTACK_ADD_SUBMIT_ID, SUBSTACK_CONNECT_CANCEL_ID, SUBSTACK_DETECT_BROWSER_ID,
    SUBSTACK_NAME_INPUT_ID, SUBSTACK_URL_INPUT_ID, SUBSTACK_WIZARD_BACK_ID,
    SUBSTACK_WIZARD_BROWSER_CHROME_ID, SUBSTACK_WIZARD_BROWSER_GECKO_ID, SUBSTACK_WIZARD_CLOSE_ID,
    SUBSTACK_WIZARD_COPY_PATH_ID, SUBSTACK_WIZARD_DIALOG_ID, SUBSTACK_WIZARD_NEXT_ID,
    SUBSTACK_WIZARD_OPEN_FOLDER_ID, SUBSTACK_WIZARD_SKIP_ID, SUBSTACK_WIZARD_STEP_CONNECT_ID,
    SUBSTACK_WIZARD_STEP_INSTALL_ID, SUBSTACK_WIZARD_STEP_OVERVIEW_ID, SessionTarget, SettingsTab,
    SubstackWizardStep, TITLEBAR_FILE_MENU_ID, TITLEBAR_PUBLISH_ID, TITLEBAR_REDO_ID,
    TITLEBAR_UNDO_ID, TITLEBAR_WORKBENCH_ID, UNSAVED_CHANGES_DIALOG_ID,
    UNSAVED_DIALOG_CANCEL_ID, UNSAVED_DIALOG_DISCARD_ID, UNSAVED_DIALOG_SAVE_ID, UPDATE_POPOVER_ID,
    UPDATE_POPOVER_INSTALL_ID, UPDATE_POPOVER_LATER_ID, UPDATE_POPOVER_RESTART_ID,
    UPDATE_POPOVER_SKIP_ID, UpdateAction, tab_autosaved_dot_id, tab_dirty_dot_id,
    transclusion_change_button_id,
};
use folio_ui::block_picker::BLOCK_PICKER_GROUP_SCRIPT_ID;
use folio_ui::kit::{
    BLOCK_BUBBLE_COPY_ID, BLOCK_BUBBLE_CUT_ID, BLOCK_BUBBLE_DELETE_ID,
    BLOCK_BUBBLE_PASTE_BELOW_ID, BLOCK_BUBBLE_PASTE_INLINE_ID,
};
use folio_ui::{
    BLOCK_INSERT_BOTTOM_BUTTON_ID, DocumentSignal, PaneId, PaneRect, PaperTheme,
    SystemAppearance, ThemePreference, VisibleBlockRect,
    VisibleLinkRect,
};
use iced::{Event, Point, Rectangle, Settings as IcedSettings, Size, keyboard, mouse};
use iced_test::Simulator;
use proptest::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tempfile::TempDir;

#[derive(Debug, Clone, Copy)]
enum PaletteFocusSource {
    DocumentEditor,
    SearchInput,
    BookmarksSearchInput,
    SettingsModal,
}

#[derive(Debug, Clone)]
enum ViewInteraction {
    OpenFileMenuAndSwitchSubmenus {
        test_padding_click: bool,
    },
    OpenSettingsAndClickNav(SettingsTab),
    ClickTypographyControl(usize),
    ClickWritingControl(usize),
    ClickCitationsDefaultPlacement(BibliographyPlacement),
    DragSecondTabOntoDropZone {
        target_pane_slot: usize,
        zone: SimDropZone,
    },
    SwitchLeftDocumentTabs(LeftDrawer),
    SwitchRightInspectorTabs(RightDrawer),
    TypeInRightBookmarksSearch(usize),
    ClickResetDocumentCitationsIfPresent,
    ToggleOutlineSidebar,
    ToggleWorkbenchButton,
    OpenCommandPaletteAndRun {
        choice: usize,
        focus_source: PaletteFocusSource,
    },
    HoverAndActivateUnfocusedLink(usize),
    EditSelectionLinkWithShiftAndColon,
    FlagBlockAndEditMarginComment(usize),
    EditActiveDocAndVerifyView(usize),
    VerifyEntitiesInspectorTab,
    ClickUnfocusedEntityTag,
    VerifySearchBlockScopeDropdown,
    DriveSpeakerFocusPass,
    ToggleSessionTimerPopover,
    OpenScriptBlockPicker {
        use_modify_menu: bool,
        pick_slot: usize,
    },
    TriggerScriptAutocomplete {
        mode_slot: usize,
    },
    /// Types `/` into a fresh empty paragraph, verifies the unified 2-column grid + dropdowns,
    /// then picks Heading 1 via the Heading dropdown or presses Escape.
    SlashPopup {
        click_row: bool,
    },
    /// Presses `Ctrl+/` in CUA mode to open the unified non-fullscreen Turn-into picker, checks
    /// the 2-column grid + dropdowns, then fuzzy-converts or dismisses.
    ConvertPickerPopup {
        accept: bool,
    },
    /// Switches to WordStar keymap via Settings, reveals perimeter rails, and clicks an Action Deck verb.
    WordStarHudAndMouseAction,
    VerifyAdaptiveMetadataCard,
    InsertBlockViaEdgeBar {
        top_edge: bool,
    },
    ConvertBlockToMetadataPopup {
        confirm: bool,
        use_keyboard: bool,
    },
    OpenUnicodePickerAndPick {
        query_slot: usize,
    },
    AutosaveAndUnsavedDialog {
        cancel_via_escape: bool,
    },
    ExerciseIntegrationsSettings(u8),
    ExercisePublishModal {
        dismiss_via_escape: bool,
    },
    ExerciseUpdatePopover,
    ExerciseBlockExportMenu {
        is_bib: bool,
    },
    SearchPanelOp {
        choice: usize,
    },
    InsertAndReplaceTransclusion,
    ExerciseExternalDiskConflictBanner {
        reload: bool,
    },
    TouchControlsAndCanvas,
    UnifiedBlockBubbleAndDeleteConfirm {
        confirm_delete: bool,
        dont_ask_again: bool,
    },
    PressEscapeKey,
}

const BOOKMARKS_QUERIES: &[&str] = &["kant", "typst", "plato"];

fn arb_view_interaction() -> impl Strategy<Value = ViewInteraction> {
    prop_oneof![
        1 => any::<bool>().prop_map(|test_padding_click| {
            ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click }
        }),
        1 => prop_oneof![
            Just(SettingsTab::Typography),
            Just(SettingsTab::Writing),
            Just(SettingsTab::Author),
            Just(SettingsTab::Citations),
            Just(SettingsTab::Integrations),
            Just(SettingsTab::Updates),
        ]
        .prop_map(ViewInteraction::OpenSettingsAndClickNav),
        1 => (0usize..11).prop_map(ViewInteraction::ClickTypographyControl),
        2 => (0usize..10).prop_map(ViewInteraction::ClickWritingControl),
        1 => arb_placement().prop_map(ViewInteraction::ClickCitationsDefaultPlacement),
        3 => (
            0usize..4,
            prop_oneof![
                Just(SimDropZone::Right),
                Just(SimDropZone::Bottom),
                Just(SimDropZone::Left),
                Just(SimDropZone::Top),
                Just(SimDropZone::Center),
            ],
        )
            .prop_map(|(target_pane_slot, zone)| {
                ViewInteraction::DragSecondTabOntoDropZone {
                    target_pane_slot,
                    zone,
                }
            }),
        1 => prop_oneof![
            Just(LeftDrawer::Outline),
            Just(LeftDrawer::Search),
            Just(LeftDrawer::Spelling),
        ]
        .prop_map(ViewInteraction::SwitchLeftDocumentTabs),
        1 => prop_oneof![
            Just(RightDrawer::DocumentCitations),
            Just(RightDrawer::AllBookmarks),
        ]
        .prop_map(ViewInteraction::SwitchRightInspectorTabs),
        2 => (0usize..BOOKMARKS_QUERIES.len()).prop_map(ViewInteraction::TypeInRightBookmarksSearch),
        1 => Just(ViewInteraction::ClickResetDocumentCitationsIfPresent),
        1 => Just(ViewInteraction::ToggleOutlineSidebar),
        1 => Just(ViewInteraction::ToggleWorkbenchButton),
        2 => (
            0usize..4,
            prop_oneof![
                Just(PaletteFocusSource::DocumentEditor),
                Just(PaletteFocusSource::SearchInput),
                Just(PaletteFocusSource::BookmarksSearchInput),
                Just(PaletteFocusSource::SettingsModal),
            ],
        )
            .prop_map(|(choice, focus_source)| ViewInteraction::OpenCommandPaletteAndRun {
                choice,
                focus_source,
            }),
        1 => (0usize..4).prop_map(ViewInteraction::EditActiveDocAndVerifyView),
        2 => (0usize..3).prop_map(ViewInteraction::HoverAndActivateUnfocusedLink),
        2 => Just(ViewInteraction::EditSelectionLinkWithShiftAndColon),
        2 => (0usize..3).prop_map(ViewInteraction::FlagBlockAndEditMarginComment),
        2 => Just(ViewInteraction::VerifyEntitiesInspectorTab),
        2 => Just(ViewInteraction::ClickUnfocusedEntityTag),
        2 => Just(ViewInteraction::VerifySearchBlockScopeDropdown),
        2 => Just(ViewInteraction::VerifyAdaptiveMetadataCard),
        2 => any::<bool>().prop_map(|top_edge| ViewInteraction::InsertBlockViaEdgeBar { top_edge }),
        2 => (any::<bool>(), any::<bool>()).prop_map(|(confirm, use_keyboard)| {
            ViewInteraction::ConvertBlockToMetadataPopup {
                confirm,
                use_keyboard,
            }
        }),
        2 => Just(ViewInteraction::DriveSpeakerFocusPass),
        2 => Just(ViewInteraction::ToggleSessionTimerPopover),
        2 => (any::<bool>(), 0usize..7).prop_map(|(use_modify_menu, pick_slot)| {
            ViewInteraction::OpenScriptBlockPicker {
                use_modify_menu,
                pick_slot,
            }
        }),
        2 => (0usize..2).prop_map(|mode_slot| ViewInteraction::TriggerScriptAutocomplete {
            mode_slot,
        }),
        2 => any::<bool>().prop_map(|click_row| ViewInteraction::SlashPopup { click_row }),
        2 => any::<bool>().prop_map(|accept| ViewInteraction::ConvertPickerPopup { accept }),
        2 => Just(ViewInteraction::WordStarHudAndMouseAction),
        2 => (0usize..3).prop_map(|query_slot| ViewInteraction::OpenUnicodePickerAndPick {
            query_slot,
        }),
        2 => any::<bool>().prop_map(|cancel_via_escape| {
            ViewInteraction::AutosaveAndUnsavedDialog { cancel_via_escape }
        }),
        1 => (0u8..5u8).prop_map(ViewInteraction::ExerciseIntegrationsSettings),
        1 => any::<bool>().prop_map(|dismiss_via_escape| {
            ViewInteraction::ExercisePublishModal { dismiss_via_escape }
        }),
        2 => Just(ViewInteraction::ExerciseUpdatePopover),
        2 => any::<bool>().prop_map(|is_bib| ViewInteraction::ExerciseBlockExportMenu { is_bib }),
        2 => (0usize..4).prop_map(|choice| ViewInteraction::SearchPanelOp { choice }),
        2 => Just(ViewInteraction::InsertAndReplaceTransclusion),
        2 => any::<bool>().prop_map(|reload| {
            ViewInteraction::ExerciseExternalDiskConflictBanner { reload }
        }),
        2 => Just(ViewInteraction::TouchControlsAndCanvas),
        2 => (any::<bool>(), any::<bool>()).prop_map(|(confirm_delete, dont_ask_again)| {
            ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
                confirm_delete,
                dont_ask_again,
            }
        }),
        1 => Just(ViewInteraction::PressEscapeKey),
    ]
}

const SIM_VIEWPORT: Size = Size::new(1280.0, 800.0);

fn build_sim<'a>(app: &'a FolioApp) -> Simulator<'a, Message> {
    ensure_cpu_simulator_backend();
    Simulator::with_size(IcedSettings::default(), SIM_VIEWPORT, app.view())
}

fn apply_messages(app: &mut FolioApp, msgs: Vec<Message>) -> usize {
    let count = msgs.len();
    for m in msgs {
        let _ = app.update(m);
    }
    count
}

fn key_press_char(ch: &str, modifiers: keyboard::Modifiers) -> Event {
    let key = keyboard::Key::Character(ch.into());
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

fn key_press_named(named: keyboard::key::Named, modifiers: keyboard::Modifiers) -> Event {
    let key = keyboard::Key::Named(named);
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

fn send_key_through_view(app: &mut FolioApp, ev: Event) {
    send_key_in_sim(app, None, ev);
}

fn send_key_after_focusing_widget(app: &mut FolioApp, focus_id: &str, ev: Event) {
    send_key_in_sim(app, Some(focus_id), ev);
}

fn send_key_in_sim(app: &mut FolioApp, focus_id: Option<&str>, ev: Event) {
    let (mods, release) = match &ev {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            location,
            modifiers,
            ..
        }) => (
            *modifiers,
            Some(Event::Keyboard(keyboard::Event::KeyReleased {
                key: key.clone(),
                modified_key: modified_key.clone(),
                physical_key: *physical_key,
                location: *location,
                modifiers: *modifiers,
            })),
        ),
        _ => (keyboard::Modifiers::empty(), None),
    };
    let msgs = {
        let mut sim = build_sim(app);
        if let Some(id_str) = focus_id {
            sim.click(iced_test::selector::id(id_str.to_owned()))
                .unwrap_or_else(|e| panic!("click focus target {id_str:?} failed: {e:?}"));
        }
        if !mods.is_empty() {
            let _ = sim.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(mods))]);
        }
        let _ = sim.simulate([ev]);
        if let Some(rel) = release {
            let _ = sim.simulate([rel]);
        }
        if !mods.is_empty() {
            let _ = sim.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::empty(),
            ))]);
        }
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, msgs);
}

fn pane_safe_local_point(
    cb: Rectangle,
    x_frac: f32,
    y_frac: f32,
    pad_x: f32,
    pad_y: f32,
) -> (f32, f32) {
    let px = pad_x.min((cb.width * 0.45).max(1.0));
    let py = pad_y.min((cb.height * 0.45).max(1.0));
    let lx = (cb.width * x_frac).clamp(px, (cb.width - px).max(px));
    let ly = (cb.height * y_frac).clamp(py, (cb.height - py).max(py));
    (lx, ly)
}

fn sim_viewport_rect() -> Rectangle {
    Rectangle {
        x: 0.0,
        y: 0.0,
        width: SIM_VIEWPORT.width,
        height: SIM_VIEWPORT.height,
    }
}

fn click_id_through_view(app: &mut FolioApp, id_str: &str) -> Result<Rectangle, String> {
    let (bounds, click_pt, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(id_str.to_owned()))
            .map_err(|e| format!("widget id {id_str:?} not found in FolioApp::view(): {e:?}"))?;
        let bounds = target.bounds();
        let visible = bounds.intersection(&sim_viewport_rect()).ok_or_else(|| {
            format!(
                "widget id {id_str:?} bounds {bounds:?} lie completely outside SIM_VIEWPORT {:?}",
                sim_viewport_rect()
            )
        })?;
        let click_pt = visible.center();
        sim.point_at(click_pt);
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, click_pt, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "clicking widget id {id_str:?} at {click_pt:?} (bounds={bounds:?}) emitted zero Messages!"
    );
    Ok(bounds)
}

fn click_text_through_view(app: &mut FolioApp, label: &str) -> Result<Rectangle, String> {
    let (bounds, click_pt, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(label)
            .map_err(|e| format!("selector {label:?} not found in FolioApp::view(): {e:?}"))?;
        let bounds = target.bounds();
        let visible = bounds.intersection(&sim_viewport_rect()).ok_or_else(|| {
            format!(
                "selector {label:?} bounds {bounds:?} lie completely outside SIM_VIEWPORT {:?}",
                sim_viewport_rect()
            )
        })?;
        let click_pt = visible.center();
        sim.point_at(click_pt);
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, click_pt, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "clicking visible widget {label:?} at {click_pt:?} (bounds={bounds:?}) emitted zero Messages!"
    );
    Ok(bounds)
}

struct DropdownOptionSelector<'a> {
    label: &'a str,
    trigger: Rectangle,
    min_menu_width: f32,
    require_outside_trigger_row: bool,
}

impl<'a> DropdownOptionSelector<'a> {
    fn control(label: &'a str, trigger: Rectangle) -> Self {
        Self {
            label,
            trigger,
            min_menu_width: 0.0,
            require_outside_trigger_row: true,
        }
    }

    fn picker_tile(label: &'a str, trigger: Rectangle) -> Self {
        Self {
            label,
            trigger,
            min_menu_width: 176.0,
            require_outside_trigger_row: false,
        }
    }
}

impl iced_test::selector::Selector for DropdownOptionSelector<'_> {
    type Output = Rectangle;

    fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<Self::Output> {
        let iced_test::selector::Candidate::Text {
            bounds, content, ..
        } = candidate
        else {
            return None;
        };
        if content != self.label {
            return None;
        }
        let card_w = self
            .trigger
            .width
            .max(self.min_menu_width)
            .min(SIM_VIEWPORT.width - 24.0);
        let max_x = (SIM_VIEWPORT.width - card_w - 12.0).max(12.0);
        let card_x = self.trigger.x.clamp(12.0, max_x);
        let aligned_x = bounds.x >= card_x - 2.0 && bounds.x + bounds.width <= card_x + card_w + 2.0;
        let row_ok = !self.require_outside_trigger_row
            || (bounds.center_y() - self.trigger.center_y()).abs() > 4.0;
        (aligned_x && row_ok).then_some(bounds)
    }

    fn description(&self) -> String {
        format!("dropdown option {:?}", self.label)
    }
}

fn select_dropdown_option_through_view(
    app: &mut FolioApp,
    dropdown_id: &str,
    option_label: &str,
    already_selected: bool,
) {
    let msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let trigger = sim
            .click(iced_test::selector::id(dropdown_id.to_owned()))
            .unwrap_or_else(|e| panic!("open dropdown {dropdown_id:?} failed: {e:?}"))
            .bounds();
        let option_bounds = if already_selected {
            sim.find(iced_test::selector::id(folio_ui::POPOVER_SELECTED_CHECK_ID))
                .unwrap_or_else(|e| {
                    panic!("find selected checkmark in {dropdown_id:?} failed: {e:?}")
                })
                .bounds()
        } else {
            sim.find(DropdownOptionSelector::control(option_label, trigger))
                .unwrap_or_else(|e| {
                    panic!("find option {option_label:?} in {dropdown_id:?} failed: {e:?}")
                })
        };
        sim.point_at(option_bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "selecting {option_label:?} from dropdown {dropdown_id:?} emitted zero Messages!"
    );
}

fn has_any_open_overlay_for_dismiss(app: &FolioApp) -> bool {
    let snap = app.inspect_ui_state();
    app.shortcut_context().has_dismissable_overlay()
        || snap.overlays.settings_open
        || snap.overlays.file_menu_open
        || app.is_update_popover_open()
        || app.is_substack_wizard_open()
        || app.is_unsaved_changes_dialog_open()
        || app.is_citation_editor_open()
        || app.is_kill_ring_picker_open()
        || app.is_context_menu_open()
        || app.is_confirm_convert_to_metadata_open()
        || app.is_delete_blocks_confirm_open()
        || app.is_block_export_menu_open()
        || app.active_unicode_picker_snapshot().is_some()
        || app.active_autocomplete_snapshot().is_some()
}

fn dismiss_overlays_via_ui(app: &mut FolioApp) {
    if app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "settings-close").expect("click Settings close button");
    }
    for _ in 0..6 {
        if !has_any_open_overlay_for_dismiss(app) {
            break;
        }
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    }
}

/// Collapses any active prose selection and transient WordStar HUD dwell before testing pane
/// hover chrome (`+` insert bar, block export pill, or transclusion replace button), which
/// `FolioApp::view_pane_hover_chrome` intentionally suppresses while the WordStar Blue Selection
/// Verbs rail or WordStar HUD occupies the parted gap.
fn collapse_selection_for_hover_chrome(app: &mut FolioApp) {
    let _ = app.update(Message::WordStarCtrlChanged(false));
    if let Some((cur, mark)) = app.active_tab_cursor_and_mark()
        && (mark.is_some() || app.active_selected_block_count() > 0)
    {
        app.set_active_cursor_and_mark(cur, None);
    }
}

fn open_settings_tab_via_ui(app: &mut FolioApp, tab: SettingsTab) {
    if app.inspect_ui_state().overlays.file_menu_open {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    }
    if !app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "titlebar-toggle-settings").expect("click Settings button");
    }
    let nav_id = match tab {
        SettingsTab::Typography => "settings-nav-typography",
        SettingsTab::Writing => "settings-nav-writing",
        SettingsTab::Author => "settings-nav-author",
        SettingsTab::Citations => "settings-nav-citations",
        SettingsTab::Integrations => SETTINGS_NAV_INTEGRATIONS_ID,
        SettingsTab::Updates => SETTINGS_NAV_UPDATES_ID,
    };
    click_id_through_view(app, nav_id).expect("click Settings sidebar tab");
}

fn click_focused_editor_canvas(app: &mut FolioApp, step: usize) {
    let pane_id = app.inspect_ui_state().focused_pane.0;
    let canvas_id = format!("workspace-pane-canvas-{pane_id}");
    let msgs = {
        let mut sim = build_sim(app);
        let bounds = sim
            .find(iced_test::selector::id(canvas_id.clone()))
            .unwrap_or_else(|e| panic!("find editor canvas {canvas_id:?} failed: {e:?}"))
            .bounds();
        // Stay inside the prose column: clear of the left drag gripper (< 48 px),
        // clear of right-margin comment decks / narrow-gutter pills, and below any
        // rendered opaque DocumentMetadata card.
        let card_bounds = sim
            .find(iced_test::selector::id(METADATA_CARD_ID))
            .ok()
            .map(|t| t.bounds());
        let comment_bounds = sim
            .find(iced_test::selector::id("margin-comment-card-0-0"))
            .or_else(|_| sim.find(iced_test::selector::id("margin-comment-pill-0")))
            .ok()
            .map(|t| t.bounds())
            .filter(|b| b.intersection(&bounds).is_some());
        let gripper_bounds = sim
            .find(iced_test::selector::id("block-drag-gripper"))
            .ok()
            .map(|t| t.bounds())
            .filter(|b| b.intersection(&bounds).is_some());
        let gripper_clear_pad =
            gripper_bounds.map_or(0.0, |gb| (gb.x + gb.width + 8.0) - bounds.x);
        let left_pad = 56.0_f32
            .max(gripper_clear_pad)
            .min(bounds.width * 0.40);
        let max_x_span = ((bounds.width * 0.55).min(260.0) - left_pad).max(1.0) as usize;
        let mut min_y = card_bounds
            .map_or(bounds.y + 16.0, |mb| (mb.y + mb.height + 12.0).max(bounds.y + 16.0));
        if let Some(cb_comment) = comment_bounds {
            min_y = min_y.max(cb_comment.y + cb_comment.height + 12.0);
        }
        let (x, y) = if min_y + 12.0 < bounds.y + bounds.height {
            let max_dy = (bounds.y + bounds.height - min_y - 12.0).max(1.0) as usize;
            (
                bounds.x + left_pad + ((step * 37) % max_x_span) as f32,
                min_y + ((step * 29) % max_dy) as f32,
            )
        } else if let Some(mb) = card_bounds {
            // Card fills pane height: click the canvas gutter outside the opaque card.
            let gutter_x = if mb.x - bounds.x >= 8.0 {
                bounds.x + 4.0
            } else {
                (bounds.x + bounds.width - 4.0).max(bounds.x + 2.0)
            };
            (gutter_x, bounds.y + (bounds.height * 0.5).clamp(4.0, bounds.height - 4.0))
        } else {
            let max_dy = (bounds.height - 32.0).max(1.0) as usize;
            (
                bounds.x + left_pad + ((step * 37) % max_x_span) as f32,
                bounds.y + 16.0 + ((step * 29) % max_dy) as f32,
            )
        };
        sim.point_at(Point::new(x, y));
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, msgs);
}

fn replace_text_in_input_via_ui(app: &mut FolioApp, id_str: &str, text: &str) {
    let click_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("click input {id_str:?} failed: {e:?}"));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, click_msgs);

    let edit_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("re-click input {id_str:?} failed: {e:?}"));
        let _ = sim.simulate([
            Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::COMMAND,
            )),
            key_press_char("a", keyboard::Modifiers::COMMAND),
            Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::empty(),
            )),
            key_press_named(
                keyboard::key::Named::Backspace,
                keyboard::Modifiers::empty(),
            ),
        ]);
        if !text.is_empty() {
            sim.typewrite(text);
        }
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, edit_msgs);
}

fn assert_iced_view_reflects_app_state(app: &FolioApp, step: usize) {
    let snap = app.inspect_ui_state();
    let mut sim = build_sim(app);
    let root_bounds = sim
        .find(iced_test::selector::id("workspace-root"))
        .expect("workspace-root container must exist in FolioApp::view()")
        .bounds();
    assert!(
        root_bounds.width > 100.0 && root_bounds.height > 100.0,
        "step {step}: workspace-root collapsed to {root_bounds:?}"
    );

    let mut pixel_rects: Vec<(PaneId, Rectangle)> = Vec::with_capacity(snap.panes.len());
    for pane in &snap.panes {
        let widget_id = format!("workspace-pane-{}", pane.pane_id.0);
        let pb = sim
            .find(iced_test::selector::id(widget_id.clone()))
            .unwrap_or_else(|e| {
                panic!("step {step}: missing {widget_id} in FolioApp::view(): {e:?}")
            })
            .bounds();

        assert!(pb.width >= 20.0 && pb.height >= 20.0);
        assert!(
            pb.x >= root_bounds.x - 1.0
                && pb.y >= root_bounds.y - 1.0
                && pb.x + pb.width <= root_bounds.x + root_bounds.width + 1.0
                && pb.y + pb.height <= root_bounds.y + root_bounds.height + 1.0
        );
        let actual_norm = PaneRect {
            x: (pb.x - root_bounds.x) / root_bounds.width,
            y: (pb.y - root_bounds.y) / root_bounds.height,
            width: pb.width / root_bounds.width,
            height: pb.height / root_bounds.height,
        };
        assert!(actual_norm.approx_eq(pane.rect, 0.025));
        pixel_rects.push((pane.pane_id, pb));

        let header_id = format!("pane-recessed-header-{}", pane.pane_id.0);
        if snap.is_single_pane || pane.pane_id == snap.focused_pane {
            assert!(
                sim.find(iced_test::selector::id(header_id.clone()))
                    .is_err(),
                "step {step}: focused or single pane must not render {header_id}"
            );
        } else {
            assert!(
                sim.find(iced_test::selector::id(header_id.clone())).is_ok(),
                "step {step}: unfocused split pane missing recessed header {header_id}"
            );
        }

        let canvas_id = format!("workspace-pane-canvas-{}", pane.pane_id.0);
        let cb = sim
            .find(iced_test::selector::id(canvas_id.clone()))
            .expect("leaf pane canvas bounds")
            .bounds();
        assert!(
            ((cb.y - pb.y) - folio_ui::PANE_HEADER_SLOT_HEIGHT_PX).abs() < 1.0,
            "step {step}: {canvas_id} must reserve the fixed {} px top header slot regardless of focus (pane={pb:?}, canvas={cb:?})",
            folio_ui::PANE_HEADER_SLOT_HEIGHT_PX
        );

        for ((title, _), &(tab_id, save_state)) in pane.tabs.iter().zip(&pane.tab_save_states) {
            assert!(
                sim.find(title.as_str()).is_ok(),
                "step {step}: rendered view missing tab label {title:?}"
            );
            let dirty_dot = tab_dirty_dot_id(tab_id);
            let autosaved_dot = tab_autosaved_dot_id(tab_id);
            match save_state {
                TabSaveState::Clean => {
                    assert!(
                        sim.find(iced_test::selector::id(dirty_dot)).is_err(),
                        "step {step}: clean tab must not render dirty dot"
                    );
                    assert!(
                        sim.find(iced_test::selector::id(autosaved_dot)).is_err(),
                        "step {step}: clean tab must not render autosaved dot"
                    );
                }
                TabSaveState::Dirty => {
                    assert!(
                        sim.find(iced_test::selector::id(dirty_dot)).is_ok(),
                        "step {step}: dirty tab must render bold primary-color dot"
                    );
                    assert!(
                        sim.find(iced_test::selector::id(autosaved_dot)).is_err(),
                        "step {step}: dirty tab must not render gray autosaved dot"
                    );
                }
                TabSaveState::Autosaved => {
                    assert!(
                        sim.find(iced_test::selector::id(dirty_dot)).is_err(),
                        "step {step}: autosaved tab must not render primary dirty dot"
                    );
                    assert!(
                        sim.find(iced_test::selector::id(autosaved_dot)).is_ok(),
                        "step {step}: autosaved tab must render muted gray autosaved dot"
                    );
                }
            }
        }
    }

    for (i, &(pid_a, a)) in pixel_rects.iter().enumerate() {
        for &(pid_b, b) in pixel_rects.iter().skip(i + 1) {
            let x_overlap = a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5;
            let y_overlap = a.y < b.y + b.height - 0.5 && b.y < a.y + a.height - 0.5;
            assert!(
                !(x_overlap && y_overlap),
                "step {step}: Iced laid-out panes {pid_a:?} and {pid_b:?} overlap!"
            );
        }
    }

    assert_iced_hud_and_sidebars(&mut sim, app, &snap, step);
}

fn assert_iced_autosave_hud(
    sim: &mut iced_test::Simulator<'_, Message>,
    snap: &folio_ui::app::FolioUiSnapshot,
    step: usize,
) {
    match snap.active_doc_save_state {
        TabSaveState::Autosaved => {
            assert!(
                sim.find(iced_test::selector::id(STATUS_AUTOSAVE_INDICATOR_ID))
                    .is_ok(),
                "step {step}: status HUD missing autosave indicator for Autosaved doc"
            );
            assert!(
                sim.find("Autosaved").is_ok(),
                "step {step}: status HUD missing 'Autosaved' text"
            );
        }
        TabSaveState::Clean => {
            assert!(
                sim.find(iced_test::selector::id(STATUS_AUTOSAVE_INDICATOR_ID))
                    .is_err(),
                "step {step}: clean doc must not show autosave status indicator"
            );
        }
        TabSaveState::Dirty => {
            assert!(
                sim.find(iced_test::selector::id(STATUS_AUTOSAVE_INDICATOR_ID))
                    .is_err(),
                "step {step}: dirty doc must not show stale autosave status indicator"
            );
        }
    }
}

struct BoundsTextSelector<'a> {
    label: &'a str,
    container: Rectangle,
}

impl iced_test::Selector for BoundsTextSelector<'_> {
    type Output = Rectangle;

    fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<Self::Output> {
        let iced_test::selector::Candidate::Text {
            content, bounds, ..
        } = candidate
        else {
            return None;
        };
        if content != self.label {
            return None;
        }
        let inside = bounds.x >= self.container.x - 2.0
            && bounds.y >= self.container.y - 2.0
            && bounds.x + bounds.width <= self.container.x + self.container.width + 2.0
            && bounds.y + bounds.height <= self.container.y + self.container.height + 2.0;
        inside.then_some(bounds)
    }

    fn description(&self) -> String {
        format!("text {:?} inside {:?}", self.label, self.container)
    }
}

/// Whether the status HUD must render: `show_status_bar`, and outside pure Focus mode
/// (no sidebar open, single pane) also `hide_status_bar_in_focus` off.
fn status_hud_expected(app: &FolioApp) -> bool {
    let snap = app.inspect_ui_state();
    let s = &snap.persisted_settings;
    let workbench_sheet =
        snap.panels.outline_open || snap.panels.right_panel_open || !snap.is_single_pane;
    s.show_status_bar && !(s.focus_chrome.hide_status_bar_in_focus && !workbench_sheet)
}

/// Drives the Writing settings checkboxes until the status HUD renders in the current layout.
fn ensure_status_hud_visible(app: &mut FolioApp) {
    dismiss_overlays_via_ui(app);
    if status_hud_expected(app) {
        return;
    }
    open_settings_tab_via_ui(app, SettingsTab::Writing);
    if !app.settings.show_status_bar {
        click_id_through_view(app, "settings-show-status-bar").expect("show status bar");
    }
    if !status_hud_expected(app) {
        click_id_through_view(app, "settings-hide-status-bar-in-focus")
            .expect("stop hiding status bar in Focus mode");
    }
    dismiss_overlays_via_ui(app);
    assert!(
        status_hud_expected(app),
        "status HUD must be expected visible after re-enabling"
    );
}

fn expected_status_hud_pages(app: &FolioApp, words: usize) -> usize {
    if app.active_doc_script_block_count() == 0 {
        return if words == 0 { 0 } else { words.div_ceil(250) };
    }
    let Some(open) = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .and_then(|t| app.documents.get(&t.doc_id))
    else {
        return 0;
    };
    let doc_snap = open.doc.snapshot();
    folio_typo::compute_screenplay_page_breaks(
        &doc_snap,
        &folio_typo::ScreenplayPdfOptions::default(),
    )
    .total_body_pages
}

fn assert_iced_hud_and_sidebars(
    sim: &mut iced_test::Simulator<'_, Message>,
    app: &FolioApp,
    snap: &folio_ui::app::FolioUiSnapshot,
    step: usize,
) {
    let words = snap.active_doc_word_count;
    let paragraphs = snap.active_doc_paragraph_count;
    let read_mins = if words == 0 { 0 } else { words.div_ceil(230) };
    let word_label = if words == 1 { "word" } else { "words" };
    let para_label = if paragraphs == 1 {
        "paragraph"
    } else {
        "paragraphs"
    };
    let pages = expected_status_hud_pages(app, words);
    let page_label = if pages == 1 { "page" } else { "pages" };
    if status_hud_expected(app) {
        let expected_stats = format!(
            "{}%  ·  {words} {word_label}  ·  {paragraphs} {para_label}  ·  {pages} {page_label}  ·  {read_mins} min read  ·  {} typed today",
            snap.active_scroll_percent, snap.words_typed_today
        );
        assert!(
            sim.find(expected_stats.as_str()).is_ok(),
            "step {step}: status HUD missing exact live stats {expected_stats:?}"
        );
        if let Some((_, url)) = app.hovered_link() {
            assert!(
                sim.find(url).is_ok(),
                "step {step}: status HUD missing hovered link preview {url:?}"
            );
        }
        assert_iced_autosave_hud(sim, snap, step);
    } else {
        assert!(
            sim.find(iced_test::selector::id("status-hud")).is_err(),
            "step {step}: status HUD must be hidden when show_status_bar is false or Focus mode hides it"
        );
    }

    if snap.panels.outline_open {
        assert!(
            sim.find(iced_test::selector::id("left-tab-outline"))
                .is_ok()
        );
        if snap.left_drawer_tab == LeftDrawer::Outline {
            let map_bounds = sim
                .find(iced_test::selector::id("outline-doc-map"))
                .expect("outline-doc-map container bounds")
                .bounds();
            for (_, heading_title) in &snap.active_doc_headings {
                if !heading_title.is_empty() {
                    let sel = BoundsTextSelector {
                        label: heading_title.as_str(),
                        container: map_bounds,
                    };
                    assert!(
                        sim.find(sel).is_ok(),
                        "step {step}: outline/map missing heading {heading_title:?} inside outline-doc-map bounds {map_bounds:?} (headings={:?})",
                        snap.active_doc_headings,
                    );
                }
            }
        }
    } else {
        assert!(
            sim.find(iced_test::selector::id("left-tab-outline"))
                .is_err()
        );
    }

    assert_eq!(
        sim.find(iced_test::selector::id("inspector-tab-citations"))
            .is_ok(),
        snap.panels.right_panel_open
    );
    if snap.panels.right_panel_open {
        assert!(
            sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID))
                .is_ok(),
            "step {step}: unified right-tab-entities must always render when right panel is open"
        );
    }
    assert_eq!(
        sim.find(iced_test::selector::id("inspector-tab-search"))
            .is_ok(),
        snap.panels.outline_open
    );
    assert_eq!(
        sim.find(iced_test::selector::id("settings-nav-typography"))
            .is_ok(),
        snap.overlays.settings_open
    );
    assert_iced_publish_overlay_state(sim, app, step);
}

fn assert_iced_publish_overlay_state(
    sim: &mut iced_test::Simulator<'_, Message>,
    app: &FolioApp,
    step: usize,
) {
    assert_eq!(
        sim.find(iced_test::selector::id(TITLEBAR_PUBLISH_ID))
            .is_ok(),
        app.is_publish_available(),
        "step {step}: titlebar-publish visibility must match is_publish_available()"
    );
    assert_eq!(
        sim.find(iced_test::selector::id(PUBLISH_DIALOG_ID)).is_ok(),
        app.is_publish_dialog_open(),
        "step {step}: publish-dialog visibility must match is_publish_dialog_open()"
    );
}

fn run_file_menu_interaction(app: &mut FolioApp, step: usize, test_padding_click: bool) {
    if app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "settings-close").expect("close Settings before File menu");
    }
    if !app.inspect_ui_state().overlays.file_menu_open {
        click_text_through_view(app, "File").expect("click File button");
    }
    assert!(app.inspect_ui_state().overlays.file_menu_open);

    let recent_bounds = click_text_through_view(app, "Open Recent").expect("click Open Recent");
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Recent
    );
    {
        let mut sim = build_sim(app);
        assert!(sim.find("Clear Recent").is_ok());
    }

    if test_padding_click {
        let menu_x = if app.inspect_ui_state().panels.outline_open {
            335.0
        } else {
            44.0
        };
        let msgs: Vec<Message> = {
            let mut sim = build_sim(app);
            sim.point_at(Point::new(menu_x + 3.0, recent_bounds.center_y()));
            let _ = sim.simulate(iced_test::simulator::click());
            sim.into_messages().collect()
        };
        apply_messages(app, msgs);
        assert!(
            app.inspect_ui_state().overlays.file_menu_open,
            "step {step}: clicking File menu inner padding leaked to backdrop"
        );
    }

    click_text_through_view(app, "Import").expect("click Import");
    assert!(app.inspect_ui_state().overlays.file_menu_open);
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Import
    );
    {
        let mut sim = build_sim(app);
        assert!(sim.find("Fountain").is_ok());
        assert!(sim.find("Fade In").is_ok());
        assert!(sim.find("Final Draft").is_ok());
    }

    click_text_through_view(app, "Export As").expect("click Export As");
    assert!(app.inspect_ui_state().overlays.file_menu_open);
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Export
    );
    let mut sim = build_sim(app);
    assert!(sim.find("BibTeX").is_ok());
    assert!(sim.find("CSL-JSON").is_ok());
}

fn run_settings_nav_interaction(app: &mut FolioApp, tab: SettingsTab) {
    open_settings_tab_via_ui(app, tab);
    let snap = app.inspect_ui_state();
    assert!(snap.overlays.settings_open);
    assert_eq!(snap.settings_tab, tab);

    let mut sim = build_sim(app);
    match tab {
        SettingsTab::Typography => {
            assert!(sim.find("Font family").is_ok());
            assert!(sim.find(iced_test::selector::id("settings-theme")).is_ok());
            assert!(
                sim.find(iced_test::selector::id("settings-alignment"))
                    .is_ok()
            );
            assert!(
                sim.find(iced_test::selector::id("settings-heading-alignment"))
                    .is_ok()
            );
            assert!(sim.find("Ligatures").is_ok());
        }
        SettingsTab::Writing => {
            assert!(sim.find("Focus dimming").is_ok());
            assert!(sim.find("Keymap").is_ok());
            assert!(sim.find(iced_test::selector::id("settings-keymap")).is_ok());
        }
        SettingsTab::Author => {
            assert!(sim.find("Author profile").is_ok());
            assert!(
                sim.find(iced_test::selector::id("settings-author-name"))
                    .is_ok()
            );
            assert!(
                sim.find(iced_test::selector::id("settings-author-orcid"))
                    .is_ok()
            );
        }
        SettingsTab::Citations => {
            assert!(sim.find("Defaults for new documents").is_ok());
            assert!(sim.find("Default style").is_ok());
            assert!(sim.find("Default placement").is_ok());
            assert!(
                sim.find(iced_test::selector::id("settings-default-placement"))
                    .is_ok()
            );
        }
        SettingsTab::Integrations => assert_settings_integrations_tab(&mut sim, app),
        SettingsTab::Updates => assert_settings_updates_tab(&mut sim, app),
    }
}

fn assert_settings_updates_tab(sim: &mut iced_test::Simulator<'_, Message>, app: &FolioApp) {
    assert!(
        sim.find("App updates").is_ok(),
        "Updates tab must render the App updates section"
    );
    let is_appimage = app.is_appimage_updater_configured();
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_AUTO_UPDATE_CHECKBOX_ID))
            .is_ok(),
        is_appimage,
        "auto-update checkbox renders on Settings > Updates strictly for AppImage builds"
    );
}

fn assert_settings_integrations_tab(
    sim: &mut iced_test::Simulator<'_, Message>,
    app: &FolioApp,
) {
    assert!(
        sim.find(iced_test::selector::id(SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID))
            .is_ok(),
        "Integrations tab must render local Firefox archive checkbox"
    );
    assert!(
        sim.find(iced_test::selector::id(SETTINGS_LOCAL_CHROME_CHECKBOX_ID))
            .is_ok(),
        "Integrations tab must render local Chrome archive checkbox"
    );
    assert!(
        sim.find(iced_test::selector::id(SETTINGS_AUTO_UPDATE_CHECKBOX_ID))
            .is_err(),
        "App updates must live on Settings > Updates, not Settings > Integrations"
    );
    assert!(
        sim.find(iced_test::selector::id(SETTINGS_UPDATE_CHECK_NOW_ID))
            .is_err(),
        "Check now must live on Settings > Updates, not Settings > Integrations"
    );
    let fx_signed_in = app.is_firefox_sync_signed_in();
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_FIREFOX_SYNC_CHECKBOX_ID))
            .is_ok(),
        fx_signed_in
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_FIREFOX_DISCONNECT_ID))
            .is_ok(),
        fx_signed_in
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_FIREFOX_SIGNIN_ID))
            .is_ok(),
        !fx_signed_in
    );
    let at_signed_in = app.atproto_session().is_some();
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_ATPROTO_CHECKBOX_ID))
            .is_ok(),
        at_signed_in
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_ATPROTO_DISCONNECT_ID))
            .is_ok(),
        at_signed_in
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_ATPROTO_SIGNIN_ID))
            .is_ok(),
        !at_signed_in
    );
    let sub_connected = !app.substack_config().publications.is_empty();
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_SUBSTACK_CHECKBOX_ID))
            .is_ok(),
        sub_connected
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_SUBSTACK_ADD_ID))
            .is_ok(),
        sub_connected
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_SUBSTACK_DISCONNECT_ID))
            .is_ok(),
        sub_connected
    );
    assert_eq!(
        sim.find(iced_test::selector::id(SETTINGS_SUBSTACK_CONNECT_ID))
            .is_ok(),
        !sub_connected
    );
}

fn click_stepper_right_through_view(app: &mut FolioApp, stepper_id: &str) {
    let (before_b, pt, msgs): (Rectangle, Point, Vec<Message>) = {
        let mut sim = build_sim(app);
        let b = sim
            .find(iced_test::selector::id(stepper_id.to_owned()))
            .unwrap_or_else(|e| panic!("find stepper {stepper_id:?} failed: {e:?}"))
            .bounds();
        // Settings modal is 636px tall centered in 800px (`y = 82..718`, bottom padding 16px).
        // Iced `scrollable::operate` reports un-scrolled content bounds, so scroll to the bottom
        // and offset the click target by the exact clamped scroll distance when below the fold.
        let modal_bottom = 717.0_f32;
        let overflow = (b.y + b.height + 16.0 - modal_bottom).max(0.0);
        if overflow > 0.0 {
            let scroll_pt = Point::new(b.center_x(), 400.0);
            sim.point_at(scroll_pt);
            let _ = sim.simulate([
                Event::Mouse(mouse::Event::CursorMoved {
                    position: scroll_pt,
                }),
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Pixels {
                        x: 0.0,
                        y: -(overflow + 40.0),
                    },
                }),
            ]);
        }
        let pt = Point::new(b.x + b.width - 10.0, b.center_y() - overflow);
        sim.point_at(pt);
        let _ = sim.simulate(iced_test::simulator::click());
        (b, pt, sim.into_messages().collect())
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "clicking '+' on stepper {stepper_id:?} emitted zero Messages! (before={before_b:?}, pt={pt:?})"
    );
}

fn run_typography_control_choice(app: &mut FolioApp, step: usize, choice: usize) {
    open_settings_tab_via_ui(app, SettingsTab::Typography);
    let before = app.inspect_ui_state().persisted_settings;
    match choice % 11 {
        0 => {
            select_dropdown_option_through_view(
                app,
                "settings-theme",
                "Paper Light",
                app.settings.theme == ThemePreference::PaperLight,
            );
            assert_eq!(app.settings.theme, ThemePreference::PaperLight);
            assert_eq!(app.active_theme(), PaperTheme::PaperLight);
        }
        1 => {
            select_dropdown_option_through_view(
                app,
                "settings-theme",
                "Dark Ink",
                app.settings.theme == ThemePreference::DarkInk,
            );
            assert_eq!(app.settings.theme, ThemePreference::DarkInk);
            assert_eq!(app.active_theme(), PaperTheme::DarkInk);
        }
        6 => {
            select_dropdown_option_through_view(
                app,
                "settings-theme",
                "OLED Black",
                app.settings.theme == ThemePreference::OledBlack,
            );
            assert_eq!(app.settings.theme, ThemePreference::OledBlack);
            assert_eq!(app.active_theme(), PaperTheme::OledBlack);
        }
        9 => {
            select_dropdown_option_through_view(
                app,
                "settings-theme",
                "System (Light / Dark Ink)",
                app.settings.theme == ThemePreference::SystemDark,
            );
            assert_eq!(app.settings.theme, ThemePreference::SystemDark);
            assert_eq!(
                app.active_theme(),
                app.settings.theme.resolve(app.system_appearance())
            );
        }
        10 => {
            select_dropdown_option_through_view(
                app,
                "settings-theme",
                "System (Light / OLED Black)",
                app.settings.theme == ThemePreference::SystemOled,
            );
            assert_eq!(app.settings.theme, ThemePreference::SystemOled);
            assert_eq!(
                app.active_theme(),
                app.settings.theme.resolve(app.system_appearance())
            );
        }
        7 => {
            let before_lh = app.settings.line_height_mult;
            click_stepper_right_through_view(app, "settings-line-height-stepper");
            let expected = (((before_lh + 0.05) * 20.0).round() / 20.0).clamp(1.1, 2.4);
            assert!(
                (app.settings.line_height_mult - expected).abs() < 1e-4,
                "step {step}: line-height stepper did not advance ({before_lh} -> {})",
                app.settings.line_height_mult
            );
        }
        8 => {
            let before_m = app.settings.measure_px;
            click_stepper_right_through_view(app, "settings-measure-stepper");
            let expected = (before_m + 40.0).clamp(440.0, 960.0);
            assert!(
                (app.settings.measure_px - expected).abs() < 1e-2,
                "step {step}: measure stepper did not advance ({before_m} -> {})",
                app.settings.measure_px
            );
        }
        2 => {
            select_dropdown_option_through_view(
                app,
                "settings-alignment",
                "Justified",
                app.typo.alignment == AlignmentMode::Justified,
            );
            assert_eq!(app.typo.alignment, AlignmentMode::Justified);
        }
        3 => {
            select_dropdown_option_through_view(
                app,
                "settings-alignment",
                "Ragged right",
                app.typo.alignment == AlignmentMode::RaggedRight,
            );
            assert_eq!(app.typo.alignment, AlignmentMode::RaggedRight);
        }
        4 => {
            click_text_through_view(app, "Ligatures").unwrap();
            assert_eq!(app.typo.enable_ligatures, !before.opentype.enable_ligatures);
        }
        _ => {
            click_text_through_view(app, "Hyphenation").unwrap();
            assert_eq!(
                app.typo.enable_hyphenation,
                !before.opentype.enable_hyphenation
            );
        }
    }
}

fn run_settings_control_interaction(
    app: &mut FolioApp,
    step: usize,
    interaction: &ViewInteraction,
) {
    match interaction {
        ViewInteraction::ClickTypographyControl(choice) => {
            run_typography_control_choice(app, step, *choice);
        }
        ViewInteraction::ClickWritingControl(choice) => {
            open_settings_tab_via_ui(app, SettingsTab::Writing);
            let before = app.inspect_ui_state().persisted_settings;
            match choice % 10 {
                0 => {
                    select_dropdown_option_through_view(
                        app,
                        "settings-keymap",
                        "Emacs",
                        app.settings.keymap_mode == KeymapMode::Emacs,
                    );
                    assert_eq!(app.settings.keymap_mode, KeymapMode::Emacs);
                }
                1 => {
                    select_dropdown_option_through_view(
                        app,
                        "settings-keymap",
                        "CUA",
                        app.settings.keymap_mode == KeymapMode::Cua,
                    );
                    assert_eq!(app.settings.keymap_mode, KeymapMode::Cua);
                }
                8 => {
                    select_dropdown_option_through_view(
                        app,
                        "settings-keymap",
                        "WordStar",
                        app.settings.keymap_mode == KeymapMode::WordStar,
                    );
                    assert_eq!(app.settings.keymap_mode, KeymapMode::WordStar);
                    click_id_through_view(app, "settings-wordstar-ring").unwrap();
                    assert_ne!(app.settings.wordstar_ring, before.wordstar_ring);
                }
                2 => {
                    click_text_through_view(app, "Typewriter scroll (keep active line centered)")
                        .unwrap();
                    assert_eq!(app.settings.typewriter_scroll, !before.typewriter_scroll);
                }
                3 => {
                    click_id_through_view(app, "settings-show-status-bar").unwrap();
                    assert_eq!(app.settings.show_status_bar, !before.show_status_bar);
                }
                6 => {
                    click_id_through_view(app, "settings-hide-status-bar-in-focus").unwrap();
                    assert_eq!(
                        app.settings.focus_chrome.hide_status_bar_in_focus,
                        !before.focus_chrome.hide_status_bar_in_focus
                    );
                }
                4 => {
                    click_id_through_view(app, "settings-smart-quotes").unwrap();
                    assert_eq!(
                        app.settings.writing.smart_quotes,
                        !before.writing.smart_quotes
                    );
                }
                5 => {
                    click_id_through_view(app, "settings-autosave").unwrap();
                    assert_eq!(
                        app.settings.writing.autosave_enabled,
                        !before.writing.autosave_enabled
                    );
                }
                9 => {
                    click_id_through_view(app, SETTINGS_CONFIRM_BLOCK_DELETE_ID).unwrap();
                    assert_eq!(
                        app.settings.confirmations.confirm_block_delete,
                        !before.confirmations.confirm_block_delete
                    );
                }
                _ => {
                    click_id_through_view(app, SETTINGS_REDUCE_MOTION_ID).unwrap();
                    assert_eq!(
                        app.settings.writing.reduce_motion,
                        !before.writing.reduce_motion
                    );
                }
            }
        }
        ViewInteraction::ClickCitationsDefaultPlacement(placement) => {
            open_settings_tab_via_ui(app, SettingsTab::Citations);
            let snap_before = app.inspect_ui_state();
            let doc_before = snap_before.active_doc_placement;
            select_dropdown_option_through_view(
                app,
                "settings-default-placement",
                placement.display_name(),
                snap_before.default_placement == *placement,
            );
            let snap = app.inspect_ui_state();
            assert_eq!(snap.default_placement, *placement);
            assert_eq!(
                snap.active_doc_placement, doc_before,
                "step {step}: Settings default placement mutated already-open document"
            );
        }
        _ => {}
    }
}

fn run_tab_drag_interaction(
    app: &mut FolioApp,
    step: usize,
    target_pane_slot: usize,
    zone: SimDropZone,
) {
    dismiss_overlays_via_ui(app);
    let snap_before = app.inspect_ui_state();
    if snap_before.panes.len() < 4 && snap_before.panes.iter().all(|p| p.tabs.len() < 2) {
        if snap_before.is_single_pane {
            click_text_through_view(app, "File").expect("open File menu for New Tab");
            click_text_through_view(app, "New Tab").expect("click File -> New Tab");
        } else {
            let btn_id = format!("pane-new-tab-{}", snap_before.focused_pane.0);
            click_id_through_view(app, &btn_id).expect("click pane '+' new tab button");
        }
    }
    let snap_ready = app.inspect_ui_state();
    let source_pane = snap_ready
        .panes
        .iter()
        .find(|p| p.tabs.len() >= 2)
        .or_else(|| snap_ready.panes.first())
        .expect("at least one pane");
    let target_tab_idx = source_pane
        .tabs
        .len()
        .checked_sub(1)
        .expect("at least one tab");
    let target_tab_id = format!("tab-pill-{}-{target_tab_idx}", source_pane.pane_id.0);

    let press_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let b = sim
            .find(iced_test::selector::id(target_tab_id.clone()))
            .unwrap_or_else(|e| panic!("tab pill {target_tab_id:?} must exist in view: {e:?}"))
            .bounds();
        // Click left-of-center inside the pill to avoid hitting its right-side close 'x' button.
        sim.point_at(Point::new(b.x + (b.width * 0.35).max(4.0), b.center_y()));
        let _ = sim.simulate([Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))]);
        sim.into_messages().collect()
    };
    apply_messages(app, press_msgs);
    if !app.inspect_ui_state().overlays.is_dragging_tab {
        return;
    }

    // Pick a valid drop target pane: any pane except a 1-tab pane dropping onto itself.
    let snap_dragging = app.inspect_ui_state();
    let from_pane = snap_dragging.focused_pane;
    let valid_targets: Vec<PaneId> = snap_dragging
        .panes
        .iter()
        .filter(|p| p.pane_id != from_pane || p.tabs.len() > 1)
        .map(|p| p.pane_id)
        .collect();
    let Some(&target_pane_id) = valid_targets.get(target_pane_slot % valid_targets.len().max(1))
    else {
        let _ = app.update(Message::TabDragCancel);
        return;
    };

    let zone_slug = match zone {
        SimDropZone::Top => "top",
        SimDropZone::Bottom => "bottom",
        SimDropZone::Left => "left",
        SimDropZone::Right => "right",
        SimDropZone::Center | SimDropZone::TabSlot(_) => "center",
    };
    let drop_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        for slug in ["top", "bottom", "left", "right", "center"] {
            let zid = format!("drop-zone-{}-{slug}", target_pane_id.0);
            assert!(
                sim.find(iced_test::selector::id(zid.clone())).is_ok(),
                "step {step}: mid-drag overlay missing {zid}"
            );
        }
        let target_zone_id = format!("drop-zone-{}-{zone_slug}", target_pane_id.0);
        let z_bounds = sim
            .find(iced_test::selector::id(target_zone_id))
            .expect("drop zone bounds")
            .bounds();
        sim.point_at(z_bounds.center());
        let _ = sim.simulate([
            Event::Mouse(mouse::Event::CursorMoved {
                position: z_bounds.center(),
            }),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        sim.into_messages().collect()
    };
    apply_messages(app, drop_msgs);
    assert!(!app.inspect_ui_state().overlays.is_dragging_tab);
    app.check_internal_invariants();
}

fn run_citation_reset_via_ui(app: &mut FolioApp) {
    dismiss_overlays_via_ui(app);
    if !app.inspect_ui_state().panels.right_panel_open {
        click_id_through_view(app, "titlebar-toggle-right-panel").expect("open right sidebar");
    }
    click_id_through_view(app, "inspector-tab-citations").expect("click Citations tab");

    let snap = app.inspect_ui_state();
    let alt_style = if snap.default_citation_style == CitationStyle::all()[0] {
        CitationStyle::all()[1]
    } else {
        CitationStyle::all()[0]
    };
    let already_selected = snap.active_doc_citation_style == Some(alt_style);
    select_dropdown_option_through_view(
        app,
        "doc-citation-style-dropdown",
        alt_style.display_name(),
        already_selected,
    );
    assert!(app.inspect_ui_state().active_doc_has_custom_citations);

    click_text_through_view(app, "Reset to default")
        .expect("Reset to default button must appear after per-doc override");
    let snap = app.inspect_ui_state();
    assert!(!snap.active_doc_has_custom_citations);
    assert_eq!(
        snap.active_doc_citation_style,
        Some(snap.default_citation_style)
    );
    assert_eq!(snap.active_doc_placement, Some(snap.default_placement));
}

fn run_workbench_button_interaction(app: &mut FolioApp) {
    dismiss_overlays_via_ui(app);
    let before = app.inspect_ui_state().panels;
    let was_workbench = before.outline_open || before.right_panel_open;
    click_id_through_view(app, TITLEBAR_WORKBENCH_ID).expect("toggle Workbench button");
    let after = app.inspect_ui_state().panels;
    if was_workbench {
        assert!(!after.outline_open && !after.right_panel_open);
    } else {
        assert!(after.outline_open || after.right_panel_open);
    }
}

fn run_edit_active_doc_and_verify_view(app: &mut FolioApp, step: usize, choice: usize) {
    dismiss_overlays_via_ui(app);
    click_focused_editor_canvas(app, step);
    let before_blocks = app.inspect_ui_state().active_doc_blocks;
    let is_non_editable =
        |bt: BlockType| matches!(bt, BlockType::DocumentMetadata | BlockType::Transclusion);
    let on_non_editable = app
        .active_tab_cursor_and_mark()
        .and_then(|(cur, _)| before_blocks.get(cur.block))
        .is_some_and(|(bt, _)| is_non_editable(*bt));
    if on_non_editable {
        if let Some(editable_idx) = before_blocks
            .iter()
            .position(|(bt, _)| !is_non_editable(*bt))
        {
            app.set_active_cursor_and_mark(folio_core::DocPos::new(editable_idx, 0), None);
        } else {
            return;
        }
    }
    let type_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        match choice % 2 {
            0 => {
                sim.typewrite(" extra words");
            }
            _ => {
                let titles = ["Axiom One", "Proof Sketch", "Closing Note", "Lemma"];
                let heading = format!("## {}", titles[choice % titles.len()]);
                let _ = sim.simulate([
                    key_press_named(
                        keyboard::key::Named::End,
                        keyboard::Modifiers::empty(),
                    ),
                    key_press_named(
                        keyboard::key::Named::Enter,
                        keyboard::Modifiers::empty(),
                    ),
                ]);
                sim.typewrite(&heading);
            }
        }
        sim.into_messages().collect()
    };
    apply_messages(app, type_msgs);
    assert_ne!(app.inspect_ui_state().active_doc_blocks, before_blocks);
}

fn run_sidebar_and_editor_interaction(
    app: &mut FolioApp,
    step: usize,
    interaction: &ViewInteraction,
) {
    match interaction {
        ViewInteraction::SwitchLeftDocumentTabs(drawer) => {
            dismiss_overlays_via_ui(app);
            if !app.inspect_ui_state().panels.outline_open {
                click_id_through_view(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            let tab_id = match drawer {
                LeftDrawer::Outline => "left-tab-outline",
                LeftDrawer::Search => "inspector-tab-search",
                LeftDrawer::Spelling => "inspector-tab-spelling",
            };
            click_id_through_view(app, tab_id).expect("click left document tab");
            assert_eq!(app.inspect_ui_state().left_drawer_tab, *drawer);
            if *drawer == LeftDrawer::Search {
                let mut sim = build_sim(app);
                assert!(
                    sim.find(iced_test::selector::id("search-mode-find"))
                        .is_ok()
                );
                assert!(
                    sim.find(iced_test::selector::id("search-mode-replace"))
                        .is_ok()
                );
            }
        }
        ViewInteraction::SwitchRightInspectorTabs(drawer) => {
            dismiss_overlays_via_ui(app);
            if !app.inspect_ui_state().panels.right_panel_open {
                click_id_through_view(app, "titlebar-toggle-right-panel")
                    .expect("open right sidebar");
            }
            let tab_id = match drawer {
                RightDrawer::DocumentCitations => "inspector-tab-citations",
                RightDrawer::AllBookmarks => "inspector-tab-library",
                RightDrawer::Entities => folio_ui::app::RIGHT_TAB_ENTITIES_ID,
            };
            click_id_through_view(app, tab_id).expect("click right sources tab");
            assert_eq!(app.inspect_ui_state().right_drawer_tab, *drawer);
            if *drawer == RightDrawer::DocumentCitations {
                let mut sim = build_sim(app);
                assert!(sim.find("This document").is_ok());
                assert!(sim.find("History").is_err());
            }
        }
        ViewInteraction::TypeInRightBookmarksSearch(slot) => {
            dismiss_overlays_via_ui(app);
            click_focused_editor_canvas(app, step);
            if !app.inspect_ui_state().panels.right_panel_open {
                click_id_through_view(app, "titlebar-toggle-right-panel")
                    .expect("open right sidebar");
            }
            click_id_through_view(app, "inspector-tab-library").expect("click Library tab");
            let before_blocks = app.inspect_ui_state().active_doc_blocks;
            replace_text_in_input_via_ui(app, "bookmarks-search", BOOKMARKS_QUERIES[*slot]);
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks,
                before_blocks,
                "step {step}: typing in right-sidebar bookmarks-search leaked into DocumentBuffer"
            );
        }
        ViewInteraction::ClickResetDocumentCitationsIfPresent => run_citation_reset_via_ui(app),
        ViewInteraction::ToggleOutlineSidebar => {
            dismiss_overlays_via_ui(app);
            let before = app.inspect_ui_state().panels.outline_open;
            click_id_through_view(app, "titlebar-toggle-outline").expect("toggle left sidebar");
            assert_eq!(app.inspect_ui_state().panels.outline_open, !before);
        }
        ViewInteraction::ToggleWorkbenchButton => run_workbench_button_interaction(app),
        ViewInteraction::OpenCommandPaletteAndRun {
            choice,
            focus_source,
        } => {
            run_command_palette_interaction(app, step, *choice, *focus_source);
        }
        ViewInteraction::EditActiveDocAndVerifyView(choice) => {
            run_edit_active_doc_and_verify_view(app, step, *choice);
        }
        ViewInteraction::TouchControlsAndCanvas => {
            run_touch_controls_and_canvas_interaction(app, step);
        }
        ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
            confirm_delete,
            dont_ask_again,
        } => {
            run_unified_block_bubble_and_delete_confirm(
                app,
                step,
                *confirm_delete,
                *dont_ask_again,
            );
        }
        ViewInteraction::PressEscapeKey => {
            let had_file_menu = app.inspect_ui_state().overlays.file_menu_open;
            let had_settings = app.inspect_ui_state().overlays.settings_open;
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
            );
            let snap = app.inspect_ui_state();
            if had_file_menu {
                assert!(!snap.overlays.file_menu_open);
                assert_eq!(snap.file_menu_sub, FileMenuSubmenu::None);
            } else if had_settings {
                assert!(!snap.overlays.settings_open);
            }
        }
        other => unreachable!(
            "sidebar/editor handler only accepts variants routed by dispatch_view_interaction: {other:?}"
        ),
    }
}

fn touch_tap_id_through_view(app: &mut FolioApp, id: &str) -> Result<Rectangle, String> {
    let (msgs, bounds) = {
        let mut sim = build_sim(app);
        let found = sim
            .find(iced_test::selector::id(id.to_owned()))
            .map_err(|e| format!("touch find {id:?}: {e:?}"))?;
        let bounds = found.bounds();
        let pt = bounds.center();
        sim.point_at(pt);
        let _ = sim.simulate([
            Event::Touch(iced::touch::Event::FingerPressed {
                id: iced::touch::Finger(1),
                position: pt,
            }),
            Event::Touch(iced::touch::Event::FingerLifted {
                id: iced::touch::Finger(1),
                position: pt,
            }),
        ]);
        (sim.into_messages().collect::<Vec<_>>(), bounds)
    };
    apply_messages(app, msgs);
    Ok(bounds)
}

fn run_touch_controls_and_canvas_interaction(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    let canvas_id = format!("workspace-pane-canvas-{}", pid.0);

    // 1. Touch tap + vertical pan on DocumentWidget canvas scrolls without accidental selection.
    let canvas_bounds = {
        let mut sim = build_sim(app);
        sim.find(iced_test::selector::id(canvas_id))
            .expect("focused document canvas")
            .bounds()
    };
    if canvas_bounds.height >= 40.0 && canvas_bounds.width >= 40.0 {
        let start = Point::new(
            canvas_bounds.center_x(),
            (canvas_bounds.y + canvas_bounds.height * 0.72)
                .clamp(canvas_bounds.y + 18.0, canvas_bounds.y + canvas_bounds.height - 6.0),
        );
        let end_y = (start.y - 36.0).max(canvas_bounds.y + 4.0);
        let msgs = {
            let mut sim = build_sim(app);
            let _ = sim.simulate([
                Event::Touch(iced::touch::Event::FingerPressed {
                    id: iced::touch::Finger(7),
                    position: start,
                }),
                Event::Touch(iced::touch::Event::FingerMoved {
                    id: iced::touch::Finger(7),
                    position: Point::new(start.x, end_y),
                }),
                Event::Touch(iced::touch::Event::FingerLifted {
                    id: iced::touch::Finger(7),
                    position: Point::new(start.x, end_y),
                }),
            ]);
            sim.into_messages().collect::<Vec<_>>()
        };
        let had_touch_signal = msgs.iter().any(|m| {
            matches!(
                m,
                Message::Document(
                    DocumentSignal::WheelScrolled { .. }
                        | DocumentSignal::TouchHoldStarted { .. }
                        | DocumentSignal::TouchTapped { .. }
                )
            )
        });
        assert!(
            had_touch_signal,
            "step {step}: DocumentWidget must translate Event::Touch into touch/scroll signals"
        );
        apply_messages(app, msgs);
    }

    // 2. SelectionToolbar exposes touchable Copy / Cut / conditional Paste inside viewport bounds.
    verify_touch_selection_toolbar_buttons(app, step);

    // 3. PopoverDropdown opens and dismisses cleanly via outside touch tap.
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    if let Ok(trigger_bounds) = touch_tap_id_through_view(app, SEARCH_BLOCK_SCOPE_TRIGGER_ID) {
        let outside = Point::new(
            (trigger_bounds.x + trigger_bounds.width + 180.0).min(SIM_VIEWPORT.width - 12.0),
            (trigger_bounds.y + 8.0).min(SIM_VIEWPORT.height - 12.0),
        );
        let mut sim = build_sim(app);
        sim.point_at(trigger_bounds.center());
        let _ = sim.simulate([
            Event::Touch(iced::touch::Event::FingerPressed {
                id: iced::touch::Finger(2),
                position: trigger_bounds.center(),
            }),
            Event::Touch(iced::touch::Event::FingerLifted {
                id: iced::touch::Finger(2),
                position: trigger_bounds.center(),
            }),
        ]);
        let statuses = sim.simulate([Event::Touch(iced::touch::Event::FingerPressed {
            id: iced::touch::Finger(3),
            position: outside,
        })]);
        assert!(
            statuses
                .first()
                .is_some_and(|s| *s == iced::event::Status::Captured),
            "step {step}: outside touch tap must dismiss open PopoverDropdown and capture the event"
        );
    }

    // 4. UnifiedDocumentMap accepts touch tap without panicking.
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let mut sim = build_sim(app);
    let map_pt = Point::new(80.0, 220.0);
    let _ = sim.simulate([
        Event::Touch(iced::touch::Event::FingerPressed {
            id: iced::touch::Finger(4),
            position: map_pt,
        }),
        Event::Touch(iced::touch::Event::FingerLifted {
            id: iced::touch::Finger(4),
            position: map_pt,
        }),
    ]);
}

fn assert_desktop_bubble_c_formatting_only(app: &mut FolioApp, step: usize, b_idx: usize, sel_end: usize) {
    let pid = app.workspace.focused_pane;
    restore_desktop_pointer_mode(app, pid, SIM_VIEWPORT.width);
    app.set_active_cursor_and_mark(DocPos::new(b_idx, sel_end), Some(DocPos::new(b_idx, 0)));
    let _ = app.pump_focused_pane_frame(SIM_VIEWPORT.width, SIM_VIEWPORT.height);
    let mut sim = build_sim(app);
    for id in [SELECTION_BOLD_BUTTON_ID, SELECTION_LINK_BUTTON_ID] {
        let bounds = sim
            .find(iced_test::selector::id(id.to_owned()))
            .unwrap_or_else(|e| panic!("step {step}: missing desktop Bubble C {id}: {e:?}"))
            .bounds();
        assert!(
            bounds.x >= 0.0
                && bounds.y >= 0.0
                && bounds.x + bounds.width <= SIM_VIEWPORT.width + 1.0
                && bounds.y + bounds.height <= SIM_VIEWPORT.height + 1.0,
            "step {step}: desktop selection toolbar button {id} must stay within viewport: {bounds:?}"
        );
    }
    for omitted in [
        SELECTION_COPY_BUTTON_ID,
        SELECTION_CUT_BUTTON_ID,
        SELECTION_PASTE_BUTTON_ID,
        BLOCK_BUBBLE_PASTE_BELOW_ID,
    ] {
        assert!(
            sim.find(iced_test::selector::id(omitted.to_owned())).is_err(),
            "step {step}: wide desktop pointer Bubble C must omit clipboard button {omitted:?}"
        );
    }
}

fn restore_desktop_pointer_mode(app: &mut FolioApp, pid: PaneId, vp_w: f32) {
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: 100.0,
        local_y: 80.0,
        viewport_width: vp_w,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pid.0 }));
}

fn verify_touch_selection_toolbar_buttons(app: &mut FolioApp, step: usize) {
    let had_editable = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .enumerate()
        .find_map(|(i, (k, t))| {
            matches!(k, BlockType::Text)
                .then(|| t.char_indices().nth(5).map(|(end, _)| (i, end)))
                .flatten()
        });
    let Some((b_idx, sel_end)) = had_editable else {
        return;
    };
    if app.settings.keymap_mode == KeymapMode::WordStar {
        return;
    }
    let _ = app.update(Message::JumpToBlock(b_idx));
    let _ = app.pump_focused_pane_frame(SIM_VIEWPORT.width, SIM_VIEWPORT.height);
    let pid = app.workspace.focused_pane;
    assert_desktop_bubble_c_formatting_only(app, step, b_idx, sel_end);

    // 2. Touch input activates Bubble C clipboard slots (`Copy < Cut < Paste? < Bold`).
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: 100.0,
        local_y: 80.0,
        viewport_width: SIM_VIEWPORT.width,
        tap_streak: 1,
    }));
    app.set_active_cursor_and_mark(DocPos::new(b_idx, sel_end), Some(DocPos::new(b_idx, 0)));
    let _ = app.pump_focused_pane_frame(SIM_VIEWPORT.width, SIM_VIEWPORT.height);
    for id in [SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID] {
        let bounds = {
            let mut sim = build_sim(app);
            sim.find(iced_test::selector::id(id.to_owned()))
                .unwrap_or_else(|e| panic!("step {step}: missing {id}: {e:?}"))
                .bounds()
        };
        assert!(
            bounds.x >= 0.0
                && bounds.y >= 0.0
                && bounds.x + bounds.width <= SIM_VIEWPORT.width + 1.0
                && bounds.y + bounds.height <= SIM_VIEWPORT.height + 1.0,
            "step {step}: selection toolbar button {id} must stay within viewport: {bounds:?}"
        );
    }
    {
        let mut sim = build_sim(app);
        let inline_paste_found = sim
            .find(iced_test::selector::id(SELECTION_PASTE_BUTTON_ID.to_owned()))
            .is_ok();
        let blocks_paste_found = sim
            .find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID.to_owned()))
            .is_ok();
        assert_eq!(
            inline_paste_found,
            app.clipboard_kind().shows_inline_paste(),
            "step {step}: SELECTION_PASTE_BUTTON_ID visibility must match clipboard_kind().shows_inline_paste()"
        );
        assert_eq!(
            blocks_paste_found,
            app.clipboard_kind().shows_paste_blocks_below(),
            "step {step}: Bubble C must show BLOCK_BUBBLE_PASTE_BELOW_ID iff clipboard holds Blocks"
        );
        assert!(
            !(inline_paste_found && blocks_paste_found),
            "step {step}: Bubble C must never show both inline Paste and Paste blocks below"
        );
        if blocks_paste_found {
            let copy = sim.find(iced_test::selector::id(SELECTION_COPY_BUTTON_ID.to_owned())).expect("Copy").bounds();
            let cut = sim.find(iced_test::selector::id(SELECTION_CUT_BUTTON_ID.to_owned())).expect("Cut").bounds();
            let paste = sim.find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID.to_owned())).expect("Paste blocks below").bounds();
            let bold = sim.find(iced_test::selector::id(SELECTION_BOLD_BUTTON_ID.to_owned())).expect("Bold").bounds();
            assert!(
                copy.x < cut.x && cut.x < paste.x && paste.x < bold.x,
                "step {step}: Bubble C homologous slot order Copy < Cut < PasteBlocks < Bold violated"
            );
        }
    }
    touch_tap_id_through_view(app, SELECTION_COPY_BUTTON_ID)
        .expect("touch Copy button on SelectionToolbar");
    assert!(
        app.clipboard_kind().shows_inline_paste(),
        "step {step}: tapping Copy on SelectionToolbar must set inline text clipboard"
    );
    app.set_active_cursor_and_mark(DocPos::new(b_idx, sel_end), Some(DocPos::new(b_idx, 0)));
    let _ = app.pump_focused_pane_frame(SIM_VIEWPORT.width, SIM_VIEWPORT.height);
    {
        let mut sim = build_sim(app);
        let copy = sim.find(iced_test::selector::id(SELECTION_COPY_BUTTON_ID.to_owned())).expect("Copy").bounds();
        let cut = sim.find(iced_test::selector::id(SELECTION_CUT_BUTTON_ID.to_owned())).expect("Cut").bounds();
        let paste = sim
            .find(iced_test::selector::id(SELECTION_PASTE_BUTTON_ID.to_owned()))
            .unwrap_or_else(|e| panic!("step {step}: missing paste button after Copy: {e:?}"))
            .bounds();
        let bold = sim.find(iced_test::selector::id(SELECTION_BOLD_BUTTON_ID.to_owned())).expect("Bold").bounds();
        assert!(
            paste.x >= 0.0
                && paste.y >= 0.0
                && paste.x + paste.width <= SIM_VIEWPORT.width + 1.0
                && paste.y + paste.height <= SIM_VIEWPORT.height + 1.0,
            "step {step}: selection toolbar paste button must stay within viewport: {paste:?}"
        );
        assert!(
            copy.x < cut.x && cut.x < paste.x && paste.x < bold.x,
            "step {step}: Bubble C homologous slot order Copy < Cut < PasteInline < Bold violated"
        );
        assert!(
            sim.find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID.to_owned())).is_err(),
            "step {step}: Bubble C must hide Paste blocks below when clipboard holds inline Text"
        );
    }
    app.set_active_cursor_and_mark(DocPos::new(b_idx, 0), None);
    restore_desktop_pointer_mode(app, pid, SIM_VIEWPORT.width);
}

fn palette_hotkey_press(mode: KeymapMode, repeat: bool) -> Event {
    match mode {
        KeymapMode::Cua => Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("p".into()),
            modified_key: keyboard::Key::Character("P".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyP),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
            text: Some("\u{10}".into()),
            repeat,
        }),
        KeymapMode::Emacs => Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("x".into()),
            modified_key: keyboard::Key::Character("x".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyX),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::ALT,
            text: Some("x".into()),
            repeat,
        }),
        KeymapMode::WordStar => Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("p".into()),
            modified_key: keyboard::Key::Character("P".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyP),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::ALT | keyboard::Modifiers::SHIFT,
            text: None,
            repeat,
        }),
    }
}

fn run_command_palette_interaction(
    app: &mut FolioApp,
    step: usize,
    choice: usize,
    focus_source: PaletteFocusSource,
) {
    dismiss_overlays_via_ui(app);
    let hotkey = palette_hotkey_press(app.settings.keymap_mode, false);
    match focus_source {
        PaletteFocusSource::DocumentEditor => {
            send_key_through_view(app, hotkey);
        }
        PaletteFocusSource::SearchInput => {
            if !app.inspect_ui_state().panels.outline_open {
                click_id_through_view(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            click_id_through_view(app, "inspector-tab-search").expect("select Search tab");
            let search_before = app.search.query.clone();
            send_key_after_focusing_widget(app, "search-query-input", hotkey);
            assert_eq!(
                app.search.query, search_before,
                "step {step}: global palette hotkey must not leak characters into search-query-input"
            );
        }
        PaletteFocusSource::BookmarksSearchInput => {
            if !app.inspect_ui_state().panels.right_panel_open {
                click_id_through_view(app, "titlebar-toggle-right-panel")
                    .expect("open right sidebar");
            }
            click_id_through_view(app, "inspector-tab-library").expect("select Library tab");
            let bm_before = app.bookmarks_query_text().to_owned();
            send_key_after_focusing_widget(app, "bookmarks-search", hotkey);
            assert_eq!(
                app.bookmarks_query_text(),
                bm_before,
                "step {step}: global palette hotkey must not leak characters into bookmarks-search"
            );
        }
        PaletteFocusSource::SettingsModal => {
            open_settings_tab_via_ui(app, SettingsTab::Typography);
            send_key_through_view(app, hotkey);
            assert!(
                !app.inspect_ui_state().overlays.settings_open,
                "step {step}: opening Command Palette from Settings must dismiss Settings"
            );
        }
    }
    assert!(
        app.is_command_palette_open(),
        "step {step}: mode hotkey from {focus_source:?} must open Spotlight Command Palette"
    );
    // Held-key repeat on the active hotkey while command-palette-input is focused must be
    // suppressed without closing the palette or leaking characters into the palette query.
    send_key_after_focusing_widget(
        app,
        "command-palette-input",
        palette_hotkey_press(app.settings.keymap_mode, true),
    );
    assert!(
        app.is_command_palette_open(),
        "step {step}: held hotkey repeat must not flicker Command Palette closed"
    );
    assert_eq!(
        app.active_command_palette_snapshot().expect("open").0,
        "",
        "step {step}: suppressed hotkey repeat must not leak characters into command-palette-input"
    );

    let queries = ["history", "replace", "spelling", "status"];
    let q = queries[choice % queries.len()];
    replace_text_in_input_via_ui(app, "command-palette-input", q);
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id("command-palette-modal"))
                .is_ok()
        );
        assert!(sim.find(iced_test::selector::id("palette-row-0")).is_ok());
        assert!(sim.find(iced_test::selector::id("palette-row-5")).is_err());
    }
    match choice % 3 {
        0 => {
            click_id_through_view(app, "palette-row-0").expect("click top palette command");
        }
        1 => {
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
            );
        }
        _ => {
            send_key_after_focusing_widget(
                app,
                "command-palette-input",
                palette_hotkey_press(app.settings.keymap_mode, false),
            );
        }
    }
    assert!(
        !app.is_command_palette_open(),
        "step {step}: executing, pressing Escape, or toggling hotkey must close Command Palette"
    );
}

fn run_link_view_interaction(
    app: &mut FolioApp,
    paths: &FixturePaths,
    opened_external: &Arc<Mutex<Vec<String>>>,
    step: usize,
    choice: usize,
) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    let canvas_id = format!("workspace-pane-canvas-{}", pid.0);
    let cb = {
        let mut sim = build_sim(app);
        sim.find(iced_test::selector::id(canvas_id))
            .expect("focused pane canvas bounds")
            .bounds()
    };
    let lw = (cb.width - 12.0).clamp(20.0, 120.0);
    // Keep the synthetic link off the pane center where the hovered block `+` insert pill sits.
    let lx = (cb.width * 0.25 - lw * 0.5).clamp(6.0, (cb.width - lw - 6.0).max(6.0));
    let min_ly = if let Ok(card) = build_sim(app).find(iced_test::selector::id(METADATA_CARD_ID)) {
        let mb = card.bounds();
        ((mb.y + mb.height) - cb.y + 8.0).max(8.0)
    } else {
        8.0
    };
    let max_ly = cb.height - 26.0;
    if min_ly > max_ly {
        return;
    }
    let ly = (cb.height * 0.45).clamp(min_ly, max_ly.min(min_ly.max(260.0)));
    let link_local_rect = (lx, ly, lw, 22.0);
    let click_pt = Point::new(cb.x + lx + lw * 0.5, cb.y + ly + 10.0);
    let before_ext = opened_external.lock().expect("opener lock").len();
    match choice % 3 {
        0 => {
            let url = "https://folio.dev/layer2";
            app.set_visible_links_for_tests(vec![VisibleLinkRect {
                block_idx: 0,
                raw_range: 0..url.len(),
                target: url.to_owned(),
                kind: folio_ui::VisibleLinkKind::Link,
                x: link_local_rect.0,
                y: link_local_rect.1,
                width: link_local_rect.2,
                height: link_local_rect.3,
            }]);
            let hover_msgs: Vec<Message> = {
                let mut sim = build_sim(app);
                sim.point_at(click_pt);
                let _ = sim.simulate([Event::Mouse(mouse::Event::CursorMoved {
                    position: click_pt,
                })]);
                sim.into_messages().collect()
            };
            apply_messages(app, hover_msgs);
            assert_eq!(
                app.hovered_link(),
                Some((pid, url)),
                "step {step}: hovering an unfocused link must publish status HUD preview"
            );
            if status_hud_expected(app) {
                let mut sim = build_sim(app);
                assert!(
                    sim.find(url).is_ok(),
                    "step {step}: rendered status HUD must display hovered link target {url:?}"
                );
            }
            let click_msgs: Vec<Message> = {
                let mut sim = build_sim(app);
                sim.point_at(click_pt);
                let _ = sim.simulate(iced_test::simulator::click());
                sim.into_messages().collect()
            };
            let click_dbg = format!("{click_msgs:?}");
            apply_messages(app, click_msgs);
            let opened = opened_external.lock().expect("opener lock");
            assert_eq!(
                opened.len(),
                before_ext + 1,
                "step {step}: clicking hovered link at {click_pt:?} (cb={cb:?}, link={link_local_rect:?}) failed; click_msgs={click_dbg}"
            );
            assert_eq!(opened.last().map(String::as_str), Some(url));
        }
        1 => {
            let target_path = &paths.fixtures[2];
            app.set_visible_links_for_tests(vec![VisibleLinkRect {
                block_idx: 0,
                raw_range: 0..10,
                target: format!("file://{}", target_path.display()),
                kind: folio_ui::VisibleLinkKind::Link,
                x: link_local_rect.0,
                y: link_local_rect.1,
                width: link_local_rect.2,
                height: link_local_rect.3,
            }]);
            let click_msgs: Vec<Message> = {
                let mut sim = build_sim(app);
                sim.point_at(click_pt);
                let _ = sim.simulate(iced_test::simulator::click());
                sim.into_messages().collect()
            };
            apply_messages(app, click_msgs);
            assert_eq!(
                opened_external.lock().expect("opener lock").len(),
                before_ext
            );
            assert_eq!(
                app.inspect_ui_state().active_doc_title.as_deref(),
                Some("gamma.md"),
                "step {step}: clicking a local file: link must open or focus gamma.md"
            );
            let mut sim = build_sim(app);
            assert!(
                sim.find("gamma.md").is_ok(),
                "step {step}: titlebar must display gamma.md tab"
            );
        }
        _ => {
            let url = "https://folio.dev/ctx-menu";
            let snippet = format!(" [CtxLink]({url})");
            app.insert_text_in_active_pane(&snippet);
            let (block_idx, offset) = app
                .inspect_ui_state()
                .active_doc_blocks
                .iter()
                .enumerate()
                .rev()
                .find_map(|(bi, (_, txt))| txt.find("[CtxLink]").map(|off| (bi, off + 2)))
                .expect("inserted context link exists");
            let (ctx_lx, ctx_ly) = pane_safe_local_point(cb, 0.5, 0.5, 16.0, 12.0);
            let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
                pane_id: pid.0,
                window_x: cb.x + ctx_lx,
                window_y: cb.y + ctx_ly,
                has_selection: false,
                click_pos: DocPos::new(block_idx, offset),
            }));
            assert!(
                app.hovered_link().is_none(),
                "step {step}: opening right-click context menu must clear hovered link preview"
            );
            click_text_through_view(app, "Open link")
                .expect("context menu must render clickable Open link item");
            assert!(!app.is_context_menu_open());
            let opened = opened_external.lock().expect("opener lock");
            assert_eq!(opened.len(), before_ext + 1);
            assert_eq!(opened.last().map(String::as_str), Some(url));
        }
    }
}

fn collect_tree_stateful_ptrs(
    tree: &iced::advanced::widget::Tree,
    path: &mut Vec<usize>,
    out: &mut Vec<(Vec<usize>, usize)>,
) {
    if let iced::advanced::widget::tree::State::Some(ref b) = tree.state {
        let ptr = std::ptr::from_ref(b.as_ref()).cast::<()>() as usize;
        out.push((path.clone(), ptr));
    }
    for (idx, child) in tree.children.iter().enumerate() {
        path.push(idx);
        collect_tree_stateful_ptrs(child, path, out);
        path.pop();
    }
}

fn run_selection_link_shift_interaction(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    // Ensure a prose block exists with selectable text, then select its first word.
    app.insert_text_in_active_pane(" luminous");
    let Some((b_idx, word_start)) = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, (bt, txt))| {
            matches!(bt, folio_core::BlockType::Text)
                .then(|| txt.rfind("luminous").map(|pos| (i, pos)))
                .flatten()
        })
    else {
        return;
    };
    // Bring `b_idx` into the pane viewport before selecting text (in a narrow vertical split
    // below a tall metadata card, `b_idx` can sit below the fold, where `fol-tpzq` hides the
    // floating selection toolbar).
    let _ = app.update(Message::JumpToBlock(b_idx));
    app.set_active_cursor_and_mark(
        DocPos::new(b_idx, word_start + "luminous".len()),
        Some(DocPos::new(b_idx, word_start)),
    );
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pid.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(VisibleBlockRect {
            block_idx: b_idx,
            block_type: folio_core::BlockType::Text,
            x: 120.0,
            y: 80.0,
            width: 560.0,
            height: 28.0,
            grip_y: 84.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
        })),
        pointer_window_y: 0.0,
    }));

    // Cycle inline formatting pills (Bold, Italic, Underline, Strikethrough) on the selection,
    // verifying both wrap and unwrap through the floating toolbar (CUA/Emacs) or the always-on
    // Blue Selection Verbs rail (WordStar).
    let is_wordstar = app.settings.keymap_mode == KeymapMode::WordStar;
    let format_pills = if is_wordstar {
        [
            (folio_ui::WORDSTAR_SLOT_BOLD_ID, "**luminous**"),
            (folio_ui::WORDSTAR_SLOT_ITALIC_ID, "*luminous*"),
            (folio_ui::WORDSTAR_SLOT_UNDERLINE_ID, "<u>luminous</u>"),
            (folio_ui::WORDSTAR_SLOT_STRIKE_ID, "~~luminous~~"),
        ]
    } else {
        [
            (SELECTION_BOLD_BUTTON_ID, "**luminous**"),
            (SELECTION_ITALIC_BUTTON_ID, "*luminous*"),
            (SELECTION_UNDERLINE_BUTTON_ID, "<u>luminous</u>"),
            (SELECTION_STRIKE_BUTTON_ID, "~~luminous~~"),
        ]
    };
    let link_trigger_id = if is_wordstar {
        folio_ui::WORDSTAR_SLOT_LINK_ID
    } else {
        SELECTION_LINK_BUTTON_ID
    };
    for (btn_id, expected_wrapped) in format_pills {
        click_id_through_view(app, btn_id).expect("click selection format pill to wrap");
        assert!(
            app.inspect_ui_state()
                .active_doc_blocks
                .get(b_idx)
                .is_some_and(|(_, txt)| txt.contains(expected_wrapped)),
            "step {step}: clicking {btn_id} must wrap selection as {expected_wrapped}"
        );
        click_id_through_view(app, btn_id).expect("click selection format pill to unwrap");
        assert!(
            app.inspect_ui_state()
                .active_doc_blocks
                .get(b_idx)
                .is_some_and(|(_, txt)| !txt.contains(expected_wrapped)),
            "step {step}: clicking {btn_id} again must unwrap {expected_wrapped}"
        );
    }

    click_id_through_view(app, link_trigger_id).expect("click selection link icon button");
    assert!(
        !app.is_editor_focused(),
        "step {step}: opening link input must blur editor"
    );

    // Verify Iced's persistent widget Tree keeps every toolbar/input State intact across Shift
    // (as pressed when typing ':' in "https://").
    let mut tree = {
        let v = app.view();
        iced::advanced::widget::Tree::new(&v)
    };
    let mut before_ptrs = Vec::new();
    collect_tree_stateful_ptrs(&tree, &mut Vec::new(), &mut before_ptrs);
    let _ = app.update(Message::ShiftHeldChanged(true));
    {
        let v = app.view();
        tree.diff(&v);
    }
    let mut after_ptrs = Vec::new();
    collect_tree_stateful_ptrs(&tree, &mut Vec::new(), &mut after_ptrs);
    assert!(
        before_ptrs.iter().all(|e| after_ptrs.contains(e)),
        "step {step}: pressing Shift wiped stateful widget Tree slots while selection link input was open"
    );
    let _ = app.update(Message::ShiftHeldChanged(false));

    {
        let mut sim = build_sim(app);
        let tb = sim
            .find(iced_test::selector::id(SELECTION_TOOLBAR_ID))
            .expect("selection toolbar")
            .bounds();
        let lb = sim
            .find(iced_test::selector::id(SELECTION_LINK_BUTTON_ID))
            .expect("link icon")
            .bounds();
        let inp = sim
            .find(iced_test::selector::id(SELECTION_LINK_INPUT_ID))
            .expect("url input")
            .bounds();
        assert!(inp.x >= lb.x + lb.width && (inp.center_y() - lb.center_y()).abs() <= 4.0);
        assert!(tb.height <= 42.0);
    }

    replace_text_in_input_via_ui(app, SELECTION_LINK_INPUT_ID, "https://folio.dev:8443/docs");
    click_text_through_view(app, "Apply").expect("click Apply link button");
    assert!(
        app.inspect_ui_state()
            .active_doc_blocks
            .get(b_idx)
            .is_some_and(|(_, txt)| txt.contains("[luminous](https://folio.dev:8443/docs)")),
        "step {step}: applying URL with colon must wrap selection into Markdown link"
    );

    // Reopen link editor on the linked selection and click Unlink to remove the Markdown link.
    click_id_through_view(app, link_trigger_id)
        .expect("reopen link editor on linked selection");
    click_id_through_view(app, SELECTION_UNLINK_BUTTON_ID)
        .expect("click Unlink button to strip link");
    assert!(
        app.inspect_ui_state()
            .active_doc_blocks
            .get(b_idx)
            .is_some_and(|(_, txt)| !txt.contains("https://folio.dev:8443/docs")),
        "step {step}: clicking Unlink must remove the Markdown link wrapper"
    );
}

fn verify_comment_editor_tree_stability(app: &mut FolioApp, pid: PaneId, step: usize) {
    let mut tree = {
        let v = app.view();
        iced::advanced::widget::Tree::new(&v)
    };
    let mut before_ptrs = Vec::new();
    collect_tree_stateful_ptrs(&tree, &mut Vec::new(), &mut before_ptrs);
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((pid, 0)))));
    let _ = app.update(Message::ShiftHeldChanged(true));
    {
        let v = app.view();
        tree.diff(&v);
    }
    let mut after_ptrs = Vec::new();
    collect_tree_stateful_ptrs(&tree, &mut Vec::new(), &mut after_ptrs);
    assert!(
        before_ptrs.iter().all(|e| after_ptrs.contains(e)),
        "step {step}: hover/Shift wiped stateful widget Tree slots while margin comment box was open"
    );
    let _ = app.update(Message::ShiftHeldChanged(false));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(None)));
}

fn run_flag_block_margin_comment_interaction(app: &mut FolioApp, step: usize, choice: usize) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    let canvas_id = format!("workspace-pane-canvas-{}", pid.0);
    let mut cb = {
        let mut sim = build_sim(app);
        sim.find(iced_test::selector::id(canvas_id.clone()))
            .expect("focused pane canvas bounds")
            .bounds()
    };
    if cb.width < 220.0 && app.inspect_ui_state().panels.right_panel_open {
        click_id_through_view(app, "titlebar-toggle-right-panel").expect("collapse right panel");
        cb = build_sim(app)
            .find(iced_test::selector::id(canvas_id.clone()))
            .expect("focused pane canvas bounds after right collapse")
            .bounds();
    }
    if cb.width < 220.0 && app.inspect_ui_state().panels.outline_open {
        click_id_through_view(app, "titlebar-toggle-outline").expect("collapse left panel");
        cb = build_sim(app)
            .find(iced_test::selector::id(canvas_id))
            .expect("focused pane canvas bounds after left collapse")
            .bounds();
    }
    let prose_w = (cb.width - 280.0).clamp(120.0, 620.0);
    let block_y = (cb.height * 0.15).clamp(4.0, (cb.height - 24.0).max(4.0));
    let block_h = 36.0_f32.min((cb.height - block_y - 4.0).max(16.0));
    let (grip_x, grip_y) = pane_safe_local_point(cb, 0.2, 0.3, 16.0, 8.0);
    app.set_visible_blocks_for_tests(
        vec![VisibleBlockRect {
            block_idx: 0,
            block_type: folio_core::BlockType::Text,
            x: 48.0,
            y: block_y,
            width: prose_w,
            height: block_h,
            grip_y: block_y + 4.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
        }],
        cb.width,
        cb.height,
    );

    let (target_flag, flag_row_id, toggle_id, note_id) = if choice.is_multiple_of(2) {
        (
            folio_core::BlockFlags::TODO,
            BLOCK_MENU_FLAG_TODO_ID,
            BLOCK_MENU_TOGGLE_TODO_ID,
            BLOCK_MENU_EDIT_TODO_NOTE_ID,
        )
    } else {
        (
            folio_core::BlockFlags::CRITIQUE,
            BLOCK_MENU_FLAG_CRITIQUE_ID,
            BLOCK_MENU_TOGGLE_CRITIQUE_ID,
            BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID,
        )
    };
    let had_flag = app
        .inspect_ui_state()
        .active_doc_block_annotations
        .first()
        .is_some_and(|a| a.has_flag(target_flag));

    // Open Block Menu on block 0, open the flag submenu, and click Mark via real Simulator click.
    let _ = app.update(Message::BlockGripperPress(pid, 0, grip_x, grip_y));
    let _ = app.update(Message::BlockDragRelease);
    click_id_through_view(app, flag_row_id).expect("open Block Menu flag submenu");
    click_id_through_view(app, toggle_id).expect("click Block Menu flag toggle");
    let now_flag = app
        .inspect_ui_state()
        .active_doc_block_annotations
        .first()
        .is_some_and(|a| a.has_flag(target_flag));
    assert_eq!(
        now_flag, !had_flag,
        "step {step}: Block Menu flag toggle must flip {target_flag}"
    );
    if !now_flag {
        return;
    }

    // Re-open Block Menu, open the flag submenu, and click Comment to open the chain editor card.
    let _ = app.update(Message::BlockGripperPress(pid, 0, grip_x, grip_y));
    let _ = app.update(Message::BlockDragRelease);
    click_id_through_view(app, flag_row_id).expect("open Block Menu flag submenu");
    click_id_through_view(app, note_id).expect("click Block Menu note chain action");
    assert!(!app.is_editor_focused());
    {
        let mut sim = build_sim(app);
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok());
    }

    // Tree::diff stability across hover / Shift while the inline comment editor is open.
    verify_comment_editor_tree_stability(app, pid, step);

    let authors = ["", "Editor", "Alexis"];
    let author = authors[choice % authors.len()];
    if !author.is_empty() {
        replace_text_in_input_via_ui(app, MARGIN_COMMENT_AUTHOR_ID, author);
    }
    let notes = [
        ("Verify quote page", "Check archival box 4"),
        ("Tighten closing claim", "Move verb earlier"),
        ("Check figure units", "Match appendix table"),
    ];
    let (line1, line2) = notes[choice % notes.len()];
    let expected_note = format!("{line1}\n{line2}");
    let type_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("focus multi-line text_editor");
        sim.typewrite(line1);
        let _ = sim.simulate([key_press_named(
            keyboard::key::Named::Enter,
            keyboard::Modifiers::empty(),
        )]);
        sim.typewrite(line2);
        sim.into_messages().collect()
    };
    apply_messages(app, type_msgs);
    // Plain Enter must insert a newline without closing the chain editor.
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
            .is_ok(),
        "step {step}: plain Enter must keep multi-line comment editor open"
    );
    let ctrl_enter_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("focus multi-line text_editor before Ctrl+Enter");
        let _ = sim.simulate([key_press_named(
            keyboard::key::Named::Enter,
            keyboard::Modifiers::CTRL,
        )]);
        sim.into_messages().collect()
    };
    apply_messages(app, ctrl_enter_msgs);
    assert!(app.is_editor_focused());
    assert!(
        app.inspect_ui_state().active_doc_block_annotations[0]
            .comments()
            .iter()
            .any(|c| c.text == expected_note
                && c.author.as_deref() == (!author.is_empty()).then_some(author)),
        "step {step}: Ctrl+Enter save must persist multi-line note and optional author on block 0"
    );
    let mut sim = build_sim(app);
    let wide_gutter = cb.width - (48.0 + prose_w + 18.0) - 14.0 >= 160.0;
    if wide_gutter {
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_ok());
    } else {
        assert!(
            sim.find(iced_test::selector::id("margin-comment-pill-0")).is_ok()
                || sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_ok(),
            "step {step}: narrow gutter must show either collapsed pill or hovered fanned card for block 0"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_cases("FOLIO_PBT_L2_CASES", 24),
        max_shrink_iters: env_cases("FOLIO_PBT_SHRINK_ITERS", 100),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn simulator_view_tree_pbt_exercises_real_iced_clicks_drags_opaque_and_escape(
        interactions in prop::collection::vec(arb_view_interaction(), 6..18),
    ) {
        static L2_CASES: AtomicUsize = AtomicUsize::new(0);
        static L2_INTERACTIONS: AtomicUsize = AtomicUsize::new(0);
        static L2_START: OnceLock<Instant> = OnceLock::new();
        let start = *L2_START.get_or_init(Instant::now);

        let tmp = TempDir::new().expect("tempdir");
        let (paths, _, _) = setup_fixtures(tmp.path(), false);
        let rt = IcedSubscriptionDriver::build_runtime();
        let sub_driver = RefCell::new(IcedSubscriptionDriver::new(&rt));

        let mut app = boot_headless_app(
            paths.settings_path.clone(),
            paths.personal_dict_path.clone(),
            paths.citations_db_path.clone(),
            vec![paths.fixtures[0].clone(), paths.fixtures[1].clone()],
        );
        let opened_external = install_opener_recorder(&mut app);
        click_id_through_view(&mut app, "titlebar-toggle-right-panel")
            .expect("click right panel toggle");
        sub_driver.borrow_mut().sync(&app);
        assert_iced_view_reflects_app_state(&app, 0);

        let ctx = Layer2RunCtx {
            paths: &paths,
            opened_external: &opened_external,
            sub_driver: &sub_driver,
        };
        for (step, interaction) in interactions.iter().enumerate() {
            dispatch_view_interaction(&mut app, &ctx, step, interaction);
            if app.active_doc_script_block_count() > 0 {
                sub_driver.borrow_mut().settle_workers(&mut app);
            }
            sub_driver.borrow_mut().sync(&app);
            assert_iced_view_reflects_app_state(&app, step + 1);
            let _ = HashSet::<PaneId>::from_iter(app.workspace.pane_ids());
            L2_INTERACTIONS.fetch_add(1, Ordering::Relaxed);
        }

        let done_cases = L2_CASES.fetch_add(1, Ordering::Relaxed) + 1;
        if done_cases == env_cases("FOLIO_PBT_L2_CASES", 24) as usize {
            let ms = start.elapsed().as_millis().max(1);
            let steps = L2_INTERACTIONS.load(Ordering::Relaxed);
            eprintln!(
                "[PBT Layer 2] {done_cases} simulator traces | {steps} pure-UI click/drag/type/key steps in {ms} ms ({:.0} steps/s)",
                (steps as f64) * 1000.0 / (ms as f64)
            );
        }
    }
}

struct Layer2RunCtx<'a, 'rt> {
    paths: &'a crate::fixtures::FixturePaths,
    opened_external: &'a Arc<Mutex<Vec<String>>>,
    sub_driver: &'a RefCell<IcedSubscriptionDriver<'rt>>,
}

/// Single exhaustive Layer 2 dispatcher shared by the randomized proptest and deterministic
/// replay tests. Has zero wildcard `_ =>` arms so adding a `ViewInteraction` without wiring it
/// fails to compile.
fn dispatch_view_interaction(
    app: &mut FolioApp,
    ctx: &Layer2RunCtx<'_, '_>,
    step: usize,
    interaction: &ViewInteraction,
) {
    match interaction {
        ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click } => {
            run_file_menu_interaction(app, step, *test_padding_click);
        }
        ViewInteraction::OpenSettingsAndClickNav(tab) => {
            run_settings_nav_interaction(app, *tab);
        }
        ViewInteraction::ClickTypographyControl(_)
        | ViewInteraction::ClickWritingControl(_)
        | ViewInteraction::ClickCitationsDefaultPlacement(_) => {
            run_settings_control_interaction(app, step, interaction);
        }
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot,
            zone,
        } => {
            run_tab_drag_interaction(app, step, *target_pane_slot, *zone);
        }
        ViewInteraction::SwitchLeftDocumentTabs(_)
        | ViewInteraction::SwitchRightInspectorTabs(_)
        | ViewInteraction::TypeInRightBookmarksSearch(_)
        | ViewInteraction::ClickResetDocumentCitationsIfPresent
        | ViewInteraction::ToggleOutlineSidebar
        | ViewInteraction::ToggleWorkbenchButton
        | ViewInteraction::OpenCommandPaletteAndRun { .. }
        | ViewInteraction::EditActiveDocAndVerifyView(_)
        | ViewInteraction::TouchControlsAndCanvas
        | ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm { .. }
        | ViewInteraction::PressEscapeKey => {
            run_sidebar_and_editor_interaction(app, step, interaction);
        }
        ViewInteraction::HoverAndActivateUnfocusedLink(choice) => {
            run_link_view_interaction(app, ctx.paths, ctx.opened_external, step, *choice);
        }
        ViewInteraction::EditSelectionLinkWithShiftAndColon => {
            run_selection_link_shift_interaction(app, step);
        }
        ViewInteraction::FlagBlockAndEditMarginComment(choice) => {
            run_flag_block_margin_comment_interaction(app, step, *choice);
        }
        ViewInteraction::VerifyEntitiesInspectorTab => {
            run_verify_entities_inspector_tab(app, ctx.sub_driver, step);
        }
        ViewInteraction::ClickUnfocusedEntityTag => {
            run_click_unfocused_entity_tag(app, ctx.sub_driver, step);
        }
        ViewInteraction::VerifySearchBlockScopeDropdown => {
            run_verify_search_block_scope_dropdown(app, step);
        }
        ViewInteraction::DriveSpeakerFocusPass => {
            run_drive_speaker_focus_pass(app, ctx.sub_driver, step);
        }
        ViewInteraction::ToggleSessionTimerPopover => {
            run_toggle_session_timer_popover(app, step);
        }
        ViewInteraction::OpenScriptBlockPicker {
            use_modify_menu,
            pick_slot,
        } => {
            run_script_block_picker_interaction(app, step, *use_modify_menu, *pick_slot);
        }
        ViewInteraction::TriggerScriptAutocomplete { mode_slot } => {
            run_trigger_script_autocomplete(app, ctx.sub_driver, step, *mode_slot);
        }
        ViewInteraction::SlashPopup { click_row } => run_slash_popup(app, step, *click_row),
        ViewInteraction::ConvertPickerPopup { accept } => {
            run_convert_picker_popup(app, step, *accept)
        }
        ViewInteraction::WordStarHudAndMouseAction => {
            run_wordstar_hud_and_mouse_action(app, step)
        }
        ViewInteraction::VerifyAdaptiveMetadataCard => {
            run_verify_adaptive_metadata_card(app, step);
        }
        ViewInteraction::InsertBlockViaEdgeBar { top_edge } => {
            run_insert_block_via_edge_bar(app, step, *top_edge);
        }
        ViewInteraction::ConvertBlockToMetadataPopup {
            confirm,
            use_keyboard,
        } => {
            run_convert_block_to_metadata_popup(app, step, *confirm, *use_keyboard);
        }
        ViewInteraction::OpenUnicodePickerAndPick { query_slot } => {
            run_unicode_picker_view_interaction(app, step, *query_slot);
        }
        ViewInteraction::AutosaveAndUnsavedDialog { cancel_via_escape } => {
            run_autosave_and_unsaved_dialog_view_interaction(
                app,
                ctx.sub_driver,
                step,
                *cancel_via_escape,
            );
        }
        ViewInteraction::ExerciseIntegrationsSettings(mode) => {
            run_integrations_settings_view_interaction(app, step, *mode);
        }
        ViewInteraction::ExercisePublishModal { dismiss_via_escape } => {
            run_publish_modal_view_interaction(app, step, *dismiss_via_escape);
        }
        ViewInteraction::ExerciseUpdatePopover => {
            run_exercise_update_popover(app, ctx.paths, step);
        }
        ViewInteraction::ExerciseBlockExportMenu { is_bib } => {
            run_exercise_block_export_menu(app, ctx.sub_driver, step, *is_bib);
        }
        ViewInteraction::SearchPanelOp { choice } => {
            run_search_panel_op(app, ctx.sub_driver, step, *choice);
        }
        ViewInteraction::InsertAndReplaceTransclusion => {
            run_transclusion_view_interaction(app, ctx.sub_driver, step);
        }
        ViewInteraction::ExerciseExternalDiskConflictBanner { reload } => {
            run_external_disk_conflict_banner_interaction(app, ctx.paths, ctx.sub_driver, step, *reload);
        }
    }
}

fn ensure_wide_focused_canvas_for_popup(app: &mut FolioApp) -> (PaneId, Rectangle) {
    let pid = app.workspace.focused_pane;
    let canvas_id = format!("workspace-pane-canvas-{}", pid.0);
    let mut cb = build_sim(app)
        .find(iced_test::selector::id(canvas_id.clone()))
        .expect("focused pane canvas bounds")
        .bounds();
    if cb.width < 320.0 && app.inspect_ui_state().panels.right_panel_open {
        click_id_through_view(app, "titlebar-toggle-right-panel").expect("collapse right panel");
        cb = build_sim(app)
            .find(iced_test::selector::id(canvas_id.clone()))
            .expect("focused pane canvas bounds after right collapse")
            .bounds();
    }
    if cb.width < 320.0 && app.inspect_ui_state().panels.outline_open {
        click_id_through_view(app, "titlebar-toggle-outline").expect("collapse left panel");
        cb = build_sim(app)
            .find(iced_test::selector::id(canvas_id))
            .expect("focused pane canvas bounds after left collapse")
            .bounds();
    }
    (pid, cb)
}

fn run_verify_entities_inspector_tab(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
) {
    dismiss_overlays_via_ui(app);
    if !app.inspect_ui_state().panels.right_panel_open {
        click_id_through_view(app, "titlebar-toggle-right-panel").expect("open right sidebar");
    }
    sub_driver.borrow_mut().settle_workers(app);
    click_id_through_view(app, RIGHT_TAB_ENTITIES_ID).expect("click right-tab-entities");
    assert_eq!(app.inspect_ui_state().right_drawer_tab, RightDrawer::Entities);
    {
        let mut sim = build_sim(app);
        for pill in [
            ENTITIES_FILTER_ALL_ID,
            ENTITIES_FILTER_CHARACTERS_ID,
            ENTITIES_FILTER_LOCATIONS_ID,
            ENTITIES_FILTER_CONCEPTS_ID,
            ENTITIES_FILTER_TERMS_ID,
            ENTITIES_ADD_BTN_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(pill)).is_ok(),
                "step {step}: Entities Inspector must render `{pill}`"
            );
        }
        assert_eq!(
            sim.find(iced_test::selector::id(ENTITIES_SCRIPT_TIMING_ID))
                .is_ok(),
            app.active_doc_script_block_count() > 0,
            "step {step}: screenplay timing band presence must match script_block_count > 0"
        );
    }
    click_id_through_view(app, ENTITIES_FILTER_LOCATIONS_ID).expect("click Locations pill");
    click_id_through_view(app, ENTITIES_FILTER_CHARACTERS_ID).expect("click Characters pill");
    click_id_through_view(app, ENTITIES_FILTER_ALL_ID).expect("click All pill");
    let modal_trigger = if build_sim(app)
        .find(iced_test::selector::id("entity-edit-0"))
        .is_ok()
    {
        "entity-edit-0"
    } else {
        ENTITIES_ADD_BTN_ID
    };
    click_id_through_view(app, modal_trigger).expect("open EditEntity modal");
    assert!(
        app.is_edit_entity_modal_open(),
        "step {step}: clicking `{modal_trigger}` must open ActiveOverlay::EditEntity"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(EDIT_ENTITY_MODAL_ID))
                .is_ok(),
            "step {step}: rendered view must show `{EDIT_ENTITY_MODAL_ID}`"
        );
    }
    send_key_through_view(
        app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(
        !app.is_edit_entity_modal_open(),
        "step {step}: Escape must dismiss EditEntity modal"
    );
}

fn run_click_unfocused_entity_tag(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
) {
    dismiss_overlays_via_ui(app);
    let Some(doc_id) = app.inspect_ui_state().active_doc_id else {
        return;
    };
    let doc_handle = app.documents[&doc_id].doc.clone();
    let entity_block = doc_handle.read(|doc| {
        (0..doc.block_count()).find(|&i| {
            doc.block(i).data.contains_entity_tag_start()
                && !folio_core::parse_entity_tags(&doc.block_text(i)).is_empty()
        })
    });
    let target_block = if let Some(b) = entity_block {
        b
    } else {
        doc_handle.edit(folio_core::EditOrigin::User, |doc| {
            let insert_idx = usize::from(doc.has_metadata_block());
            doc.insert_block(
                insert_idx,
                folio_core::BlockData::text("Meet [[Captain Mara|Mara]] at dawn."),
                folio_core::DocPos::ZERO,
            );
            insert_idx
        })
    };
    // Place cursor away from the entity block so the `[[...]]` tag renders unfocused.
    let other_block = doc_handle.read(|doc| {
        (0..doc.block_count())
            .find(|&i| i != target_block)
            .unwrap_or(target_block)
    });
    app.set_active_cursor_and_mark(folio_core::DocPos::new(other_block, 0), None);
    sub_driver.borrow_mut().settle_workers(app);
    let (pane_id, cb) = ensure_wide_focused_canvas_for_popup(app);
    let Some(frame) = app.render_pane_frame(pane_id, cb.width.max(200.0), cb.height.max(80.0))
    else {
        return;
    };
    // Sync the prepared frame's scroll and overlay geometry onto the active tab (matching
    // DocumentWidget::draw -> FrameGeometryReady) so Typewriter Scroll and the inline
    // DocumentMetadata card share the exact coordinate space as `frame.link_rects`.
    if let Some(active_entry) = app.workspace.active_tab_of(pane_id)
        && let Some(tab) = app.tab_models.get_mut(&active_entry.tab_id)
    {
        tab.scroll_y = frame.target_scroll_y;
        tab.last_drawn_scroll_y = frame.target_scroll_y;
        tab.last_viewport_width = cb.width.max(200.0);
        tab.last_viewport_height = cb.height.max(80.0);
        tab.visible_blocks = Arc::from(frame.block_rects);
        tab.visible_images = Arc::from(frame.image_rects);
        tab.visible_videos = Arc::from(frame.video_rects);
        tab.visible_metadata = frame.metadata_rect;
        tab.visible_links = Arc::from(frame.link_rects.clone());
    }
    let Some(rect) = frame
        .link_rects
        .iter()
        .find(|r| {
            r.kind == folio_ui::render_list::VisibleLinkKind::Entity
                && r.x >= 0.0
                && r.y >= 0.0
                && r.x + r.width * 0.5 < cb.width
                && r.y + r.height * 0.5 < cb.height
        })
        .cloned()
    else {
        return;
    };
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane_id.0,
        hovered: None,
        pointer_window_y: 0.0,
    }));
    let click_pt = Point::new(cb.x + rect.x + rect.width * 0.5, cb.y + rect.y + rect.height * 0.5);
    let msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.point_at(click_pt);
        let _ = sim.simulate([
            Event::Mouse(mouse::Event::CursorMoved { position: click_pt }),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        sim.into_messages().collect()
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "step {step}: clicking unfocused entity tag through Simulator emitted zero Messages"
    );
    assert!(
        app.inspect_ui_state().panels.right_panel_open,
        "step {step}: clicking unfocused entity tag must open right panel"
    );
    assert_eq!(
        app.inspect_ui_state().right_drawer_tab,
        RightDrawer::Entities,
        "step {step}: clicking unfocused entity tag must switch to Entities tab"
    );
    assert!(
        app.selected_inspector_entity()
            .is_some_and(|s| s.eq_ignore_ascii_case(&rect.target)),
        "step {step}: clicking unfocused entity tag must select `{}` in Entities Inspector",
        rect.target
    );
    let mut sim = build_sim(app);
    assert!(
        sim.find(iced_test::selector::id(RIGHT_TAB_ENTITIES_ID))
            .is_ok(),
        "step {step}: Entities tab must render after clicking unfocused entity tag"
    );
}

fn run_verify_search_block_scope_dropdown(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    if !app.inspect_ui_state().panels.outline_open {
        click_id_through_view(app, "titlebar-toggle-outline").expect("open left sidebar");
    }
    click_id_through_view(app, "inspector-tab-search").expect("select Search tab");
    let has_script = app.active_doc_script_block_count() > 0;
    let msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let trigger = sim
            .click(iced_test::selector::id(SEARCH_BLOCK_SCOPE_TRIGGER_ID))
            .expect("open search-block-scope-trigger dropdown")
            .bounds();
        assert!(
            sim.find(DropdownOptionSelector::control("Body text", trigger))
                .is_ok(),
            "step {step}: search scope dropdown must list prose scope 'Body text'"
        );
        let scene_opt = sim.find(DropdownOptionSelector::control("Scene Headings", trigger));
        let dlg_opt = sim.find(DropdownOptionSelector::control("Dialogue", trigger));
        if has_script {
            let dlg_bounds = dlg_opt.expect(
                "screenplay document must expose 'Dialogue' in search-block-scope-trigger",
            );
            assert!(
                scene_opt.is_ok(),
                "step {step}: screenplay document must expose 'Scene Headings' in search scope"
            );
            sim.point_at(dlg_bounds.center());
            let _ = sim.simulate(iced_test::simulator::click());
        } else {
            assert!(
                scene_opt.is_err() && dlg_opt.is_err(),
                "step {step}: pure prose doc must hide screenplay scopes in search-block-scope-trigger"
            );
        }
        sim.into_messages().collect()
    };
    apply_messages(app, msgs);
    if has_script {
        assert_eq!(
            app.search.block_kind_mask,
            folio_core::BlockKindMask::DIALOGUE
        );
    }
}

fn run_drive_speaker_focus_pass(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
) {
    dismiss_overlays_via_ui(app);
    let (pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 320.0 {
        return;
    }
    let blocks_snapshot = app.inspect_ui_state().active_doc_blocks;
    let mut speaker_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (bt, t) in &blocks_snapshot {
        if *bt == BlockType::Character {
            let (canon, _) = folio_core::canonical_character_name(t);
            if !canon.is_empty() {
                *speaker_counts.entry(canon).or_insert(0) += 1;
            }
        }
    }
    let multi_turn_speaker = speaker_counts
        .into_iter()
        .find_map(|(name, cnt)| (cnt >= 2).then_some(name));
    let target_speaker = if let Some(name) = multi_turn_speaker {
        name
    } else {
        let end = blocks_snapshot.len();
        let _ = app.update(Message::InsertBlockType(pid, end, BlockType::Character));
        app.type_in_block_at(end, 0, "MARA");
        let _ = app.update(Message::InsertBlockType(pid, end + 1, BlockType::Dialogue));
        app.type_in_block_at(end + 1, 0, "We leave at dawn.");
        let _ = app.update(Message::InsertBlockType(pid, end + 2, BlockType::Character));
        app.type_in_block_at(end + 2, 0, "MARA");
        let _ = app.update(Message::InsertBlockType(pid, end + 3, BlockType::Dialogue));
        app.type_in_block_at(end + 3, 0, "Do not forget the ledger.");
        "MARA".to_owned()
    };
    sub_driver.borrow_mut().settle_workers(app);
    let char_idx = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .position(|(bt, t)| {
            *bt == BlockType::Character && folio_core::canonical_character_name(t).0 == target_speaker
        })
        .expect("multi-turn Character block exists");
    app.set_active_cursor_and_mark(DocPos::new(char_idx, 0), None);
    let _ = app.update(Message::FocusEntityAtCaret);
    assert!(
        !app.active_focus_filter().is_none(),
        "step {step}: FocusEntityAtCaret must activate Entity Focus Pass"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(FOCUS_FILTER_BAR_ID)).is_ok(),
            "step {step}: {FOCUS_FILTER_BAR_ID} must render when Speaker Focus Pass is active"
        );
        assert!(
            sim.find(iced_test::selector::id(FOCUS_FILTER_NEXT_ID)).is_ok(),
            "step {step}: {FOCUS_FILTER_NEXT_ID} must render"
        );
        assert!(
            sim.find(iced_test::selector::id(FOCUS_FILTER_CLEAR_ID)).is_ok(),
            "step {step}: {FOCUS_FILTER_CLEAR_ID} must render"
        );
    }
    click_id_through_view(app, FOCUS_FILTER_NEXT_ID).expect("click focus-filter-next");
    assert!(!app.active_focus_filter().is_none());
    click_id_through_view(app, FOCUS_FILTER_CLEAR_ID).expect("click focus-filter-clear");
    assert!(
        app.active_focus_filter().is_none(),
        "step {step}: clicking focus-filter-clear must dismiss Speaker Focus Pass"
    );
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(FOCUS_FILTER_BAR_ID))
            .is_err(),
        "step {step}: {FOCUS_FILTER_BAR_ID} must disappear after Clear"
    );
}

fn run_toggle_session_timer_popover(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    ensure_status_hud_visible(app);
    click_id_through_view(app, STATUS_SESSION_TIMER_TRIGGER_ID)
        .expect("click status-session-timer-trigger");
    assert!(
        app.is_session_timer_popover_open(),
        "step {step}: clicking status-session-timer-trigger must open session-timer-popover"
    );
    {
        let mut sim = build_sim(app);
        for id in [
            SESSION_TIMER_POPOVER_ID,
            SESSION_TIMER_START_PAUSE_ID,
            SESSION_TIMER_PRESET_25_ID,
            SESSION_TIMER_TARGET_WORDS_ID,
            SESSION_TIMER_RESET_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "step {step}: {id} must render inside session-timer-popover"
            );
        }
    }

    let was_ticking = app.session_timer_is_ticking();
    click_id_through_view(app, SESSION_TIMER_START_PAUSE_ID)
        .expect("click session timer start/pause");
    assert_eq!(
        app.session_timer_is_ticking(),
        !was_ticking,
        "step {step}: clicking Start/Pause must toggle session_timer_is_ticking"
    );

    click_id_through_view(app, SESSION_TIMER_PRESET_25_ID)
        .expect("click 25:00 countdown preset");
    let snap_preset = app.session_timer_snapshot();
    assert!(snap_preset.is_ticking);
    assert_eq!(snap_preset.remaining_secs, Some(25 * 60));

    click_id_through_view(app, SESSION_TIMER_TARGET_WORDS_ID)
        .expect("select Words session target kind");
    replace_text_in_input_via_ui(app, SESSION_TIMER_TARGET_INPUT_ID, "500");
    click_text_through_view(app, "Set").expect("click Set target button");
    assert_eq!(
        app.session_timer_snapshot().target,
        Some(SessionTarget::Words(500)),
        "step {step}: clicking Set must set Words(500) target"
    );

    click_id_through_view(app, SESSION_TIMER_RESET_ID).expect("click Reset clock");
    let snap_reset = app.session_timer_snapshot();
    assert!(!snap_reset.is_ticking);
    assert_eq!(snap_reset.elapsed_secs, 0);
    assert_eq!(snap_reset.remaining_secs, None);

    send_key_through_view(
        app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(
        !app.is_session_timer_popover_open(),
        "step {step}: Escape must dismiss session-timer-popover"
    );
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(SESSION_TIMER_POPOVER_ID))
            .is_err(),
        "step {step}: {SESSION_TIMER_POPOVER_ID} must disappear after Escape"
    );
}

fn run_exercise_update_popover(app: &mut FolioApp, paths: &FixturePaths, step: usize) {
    use folio_integrations::updater::{
        ReleaseUpdateInfo, SemVer, SignaturePolicy, UpdaterConfig, UpdaterOriginPolicy,
    };

    dismiss_overlays_via_ui(app);
    ensure_status_hud_visible(app);
    if !app.is_appimage_updater_configured() {
        let fake_appimage = paths
            .settings_path
            .parent()
            .expect("settings parent")
            .join("Folio-pbt.AppImage");
        let _ = std::fs::write(&fake_appimage, b"fake");
        app.set_appimage_updater_for_tests(Some(UpdaterConfig {
            releases_api_url: "http://127.0.0.1:9/releases/latest".into(),
            current_version: SemVer {
                major: 0,
                minor: 4,
                patch: 0,
                prerelease: None,
            },
            target_arch: "x86_64".into(),
            appimage_path: fake_appimage,
            origin_policy: UpdaterOriginPolicy::LoopbackMock { port: 9 },
            signature_policy: SignaturePolicy::UnconfiguredFailClosed,
        }));
    }
    let tag = format!("v0.9.{}", step % 7 + 1);
    let release = ReleaseUpdateInfo {
        tag_name: tag.clone(),
        version: SemVer {
            major: 0,
            minor: 9,
            patch: (step % 7 + 1) as u64,
            prerelease: None,
        },
        html_url: format!("https://github.com/alexispurslane/folio/releases/tag/{tag}"),
        body: "- Layer 2 updater check".into(),
        asset_name: format!("Folio-{tag}-x86_64.AppImage"),
        asset_url: format!("http://127.0.0.1:9/Folio-{tag}-x86_64.AppImage"),
        asset_size: Some(1_048_576),
        checksums_url: None,
        signature_url: None,
    };
    app.inject_available_update_for_tests(release.clone());
    if app
        .settings
        .integrations
        .updates
        .skipped_update_version
        .as_deref()
        == Some(tag.as_str())
    {
        app.settings.integrations.updates.skipped_update_version = None;
    }

    click_id_through_view(app, STATUS_UPDATE_TRIGGER_ID)
        .expect("click status-update-trigger");
    assert!(
        app.is_update_popover_open(),
        "step {step}: clicking status-update-trigger must open update popover"
    );
    click_id_through_view(app, UPDATE_POPOVER_SKIP_ID)
        .expect("click Skip in update popover");
    assert!(!app.is_update_popover_open());
    assert_eq!(
        app.settings
            .integrations
            .updates
            .skipped_update_version
            .as_deref(),
        Some(tag.as_str())
    );
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(STATUS_UPDATE_TRIGGER_ID))
            .is_err(),
        "step {step}: skipping available update must hide status-update-trigger"
    );

    // Transition to ReadyToRestart and verify the Later dismissal button inside update popover.
    let seq = app.app_update_install_seq();
    let _ = app.update(Message::Update(UpdateAction::InstallFinished {
        seq,
        info: Box::new(release),
        result: Ok(()),
    }));
    assert!(app.is_update_ready_to_restart());
    click_id_through_view(app, STATUS_UPDATE_TRIGGER_ID)
        .expect("reopen ready-to-restart update popover");
    click_id_through_view(app, UPDATE_POPOVER_LATER_ID)
        .expect("click Later in ready-to-restart update popover");
    assert!(!app.is_update_popover_open());
    assert!(
        app.should_show_status_update_indicator(),
        "step {step}: Later must keep status-update-trigger visible"
    );

    open_settings_tab_via_ui(app, SettingsTab::Updates);
    let before_auto = app.settings.integrations.updates.auto_check_updates;
    click_id_through_view(app, SETTINGS_AUTO_UPDATE_CHECKBOX_ID)
        .expect("toggle auto-check updates checkbox");
    assert_eq!(
        app.settings.integrations.updates.auto_check_updates,
        !before_auto
    );
    dismiss_overlays_via_ui(app);
}

fn run_exercise_block_export_menu(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
    is_bib: bool,
) {
    dismiss_overlays_via_ui(app);
    collapse_selection_for_hover_chrome(app);
    let (pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    let target_idx = if is_bib {
        let existing = app
            .inspect_ui_state()
            .active_doc_blocks
            .iter()
            .position(|(bt, _)| *bt == BlockType::BibliographyEntry);
        if let Some(idx) = existing {
            idx
        } else {
            app.append_bibliography_entry_in_active_pane(
                "kant-critique",
                "Kant, Immanuel. Critique of Pure Reason.",
            );
            sub_driver.borrow_mut().settle_workers(app);
            let Some(idx) = app
                .inspect_ui_state()
                .active_doc_blocks
                .iter()
                .position(|(bt, _)| *bt == BlockType::BibliographyEntry)
            else {
                return;
            };
            idx
        }
    } else {
        let existing = app
            .inspect_ui_state()
            .active_doc_blocks
            .iter()
            .position(|(bt, _)| *bt == BlockType::Table);
        if let Some(idx) = existing {
            idx
        } else {
            let _ = app.update(Message::InsertBlockType(pid, 1, BlockType::Table));
            sub_driver.borrow_mut().settle_workers(app);
            1
        }
    };
    let bt = if is_bib {
        BlockType::BibliographyEntry
    } else {
        BlockType::Table
    };
    let rect_h = 36.0_f32.min((cb.height - 16.0).max(16.0));
    let rect_w = (cb.width - 32.0).clamp(180.0, 560.0);
    let rect_x = 16.0_f32.min((cb.width - rect_w).max(0.0));
    let rect_y = 12.0_f32.min((cb.height - rect_h).max(0.0));
    let hovered_rect = VisibleBlockRect {
        block_idx: target_idx,
        block_type: bt,
        x: rect_x,
        y: rect_y,
        width: rect_w,
        height: rect_h,
        grip_y: rect_y + 4.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
    };
    app.set_visible_blocks_for_tests(vec![hovered_rect], cb.width, cb.height);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pid.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(hovered_rect)),
        pointer_window_y: cb.y + rect_y + 8.0,
    }));

    click_id_through_view(app, BLOCK_EXPORT_TRIGGER_ID)
        .expect("click block-export-trigger on hovered Table/Bibliography block");
    assert!(
        app.is_block_export_menu_open(),
        "step {step}: clicking block-export-trigger must open BlockExportMenu"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(BLOCK_EXPORT_DROPDOWN_ID))
                .is_ok(),
            "step {step}: block-export-dropdown must render"
        );
        let expected_ids: &[&str] = if is_bib {
            &[
                "block-export-bib",
                "block-export-json",
                "block-export-yaml",
                "block-export-md",
                "block-export-html",
                "block-export-txt",
            ]
        } else {
            &["block-export-csv", "block-export-xlsx"]
        };
        for id in expected_ids {
            assert!(
                sim.find(iced_test::selector::id(*id)).is_ok(),
                "step {step}: block-export-dropdown missing format row {id}"
            );
        }
    }
    send_key_through_view(
        app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(
        !app.is_block_export_menu_open(),
        "step {step}: Escape must dismiss BlockExportMenu"
    );
}

fn run_search_panel_op(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
    choice: usize,
) {
    dismiss_overlays_via_ui(app);
    if !app.inspect_ui_state().panels.outline_open {
        click_id_through_view(app, "titlebar-toggle-outline").expect("open left sidebar");
    }
    click_id_through_view(app, "inspector-tab-search").expect("switch to Search drawer");
    match choice % 4 {
        0 => {
            click_id_through_view(app, "search-mode-find").expect("click Find mode");
            replace_text_in_input_via_ui(app, "search-query-input", "part");
            sub_driver.borrow_mut().settle_workers(app);
            assert_eq!(app.search.query, "part");
        }
        1 => {
            let before_regex = app.search.regex_mode;
            click_id_through_view(app, "search-toggle-regex").expect("toggle regex");
            sub_driver.borrow_mut().settle_workers(app);
            assert_eq!(app.search.regex_mode, !before_regex);
        }
        2 => {
            let before_case = app.search.exact_case;
            click_id_through_view(app, "search-toggle-case").expect("toggle case");
            sub_driver.borrow_mut().settle_workers(app);
            assert_eq!(app.search.exact_case, !before_case);
        }
        _ => {
            click_id_through_view(app, "search-mode-replace").expect("click Replace mode");
            replace_text_in_input_via_ui(app, "search-query-input", "part");
            replace_text_in_input_via_ui(app, "search-replace-input", "section");
            sub_driver.borrow_mut().settle_workers(app);
            assert_eq!(app.search.replacement, "section");
            assert_eq!(
                app.search.mode,
                folio_ui::app::SearchPanelMode::Replace,
                "step {step}: Replace tab must activate Replace mode"
            );
        }
    }
}

fn run_script_block_picker_interaction(
    app: &mut FolioApp,
    step: usize,
    use_modify_menu: bool,
    pick_slot: usize,
) {
    dismiss_overlays_via_ui(app);
    let (pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    let script_items = [
        ("Scene Heading", BlockType::SceneHeading),
        ("Action", BlockType::Action),
        ("Character", BlockType::Character),
        ("Parenthetical", BlockType::Parenthetical),
        ("Dialogue", BlockType::Dialogue),
        ("Transition", BlockType::Transition),
        ("Shot", BlockType::Shot),
    ];
    let (chosen_label, chosen_bt) = script_items[pick_slot % script_items.len()];
    let target_block_idx = app
        .inspect_ui_state()
        .active_doc_blocks
        .len()
        .saturating_sub(1);
    let id_before = app.inspect_ui_state().active_doc_block_ids[target_block_idx];
    let (anchor_x, anchor_y) = pane_safe_local_point(cb, 0.15, 0.25, 16.0, 8.0);

    if use_modify_menu {
        let _ = app.update(Message::BlockGripperPress(
            pid,
            target_block_idx,
            anchor_x,
            anchor_y,
        ));
        let _ = app.update(Message::BlockDragRelease);
    } else {
        let _ = app.update(Message::OpenInsertPicker(
            pid,
            target_block_idx + 1,
            anchor_x,
            anchor_y,
        ));
    }

    let pick_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let trigger = sim
            .click(iced_test::selector::id(BLOCK_PICKER_GROUP_SCRIPT_ID))
            .unwrap_or_else(|e| {
                panic!("step {step}: {BLOCK_PICKER_GROUP_SCRIPT_ID} not found/clickable: {e:?}")
            })
            .bounds();
        for (label, _) in &script_items {
            assert!(
                sim.find(DropdownOptionSelector::picker_tile(label, trigger))
                    .is_ok(),
                "step {step}: opened Script dropdown missing {label:?}"
            );
        }
        let chosen_bounds = sim
            .find(DropdownOptionSelector::picker_tile(chosen_label, trigger))
            .unwrap_or_else(|e| {
                panic!("step {step}: find {chosen_label:?} in Script dropdown failed: {e:?}")
            });
        sim.point_at(chosen_bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    apply_messages(app, pick_msgs);
    let after = app.inspect_ui_state();
    if use_modify_menu {
        assert_eq!(after.active_doc_blocks[target_block_idx].0, chosen_bt);
        assert_eq!(
            after.active_doc_block_ids[target_block_idx], id_before,
            "step {step}: converting via Script dropdown must preserve durable BlockId"
        );
    } else {
        assert_eq!(after.active_doc_blocks[target_block_idx + 1].0, chosen_bt);
    }
}

fn run_trigger_script_autocomplete(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
    mode_slot: usize,
) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    let end_idx = app.inspect_ui_state().active_doc_blocks.len();

    if mode_slot.is_multiple_of(2) {
        // SceneIntro autocomplete inside a fresh empty SceneHeading block.
        let _ = app.update(Message::InsertBlockType(
            pid,
            end_idx,
            BlockType::SceneHeading,
        ));
        let sh_idx = end_idx;
        app.set_active_cursor_and_mark(DocPos::new(sh_idx, 0), None);
        app.dispatch_editor_key_stroke(KeyStroke::plain('I'));
    } else {
        // CharacterName autocomplete: ensure at least one indexed character exists first.
        let _ = app.update(Message::InsertBlockType(pid, end_idx, BlockType::Character));
        app.type_in_block_at(end_idx, 0, "ELIAS");
        let _ = app.update(Message::InsertBlockType(
            pid,
            end_idx + 1,
            BlockType::Dialogue,
        ));
        app.type_in_block_at(end_idx + 1, 0, "Ready.");
        sub_driver.borrow_mut().settle_workers(app);
        let _ = app.update(Message::InsertBlockType(
            pid,
            end_idx + 2,
            BlockType::Character,
        ));
        let ch_idx = end_idx + 2;
        app.set_active_cursor_and_mark(DocPos::new(ch_idx, 0), None);
        app.dispatch_editor_key_stroke(KeyStroke::plain('E'));
    }

    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "step {step}: script autocomplete must open for mode {mode_slot}"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID))
                .is_ok(),
            "step {step}: {AUTOCOMPLETE_POPUP_ID} must render cleanly in FolioApp::view()"
        );
    }
    send_key_through_view(
        app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "step {step}: Escape must dismiss script autocomplete popup"
    );
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID))
            .is_err(),
        "step {step}: {AUTOCOMPLETE_POPUP_ID} must disappear after Escape"
    );
}

fn run_verify_adaptive_metadata_card(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    let (_pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 320.0 || cb.height < 420.0 {
        return;
    }
    click_text_through_view(app, "File").expect("open File menu for metadata card");
    click_text_through_view(app, "Title Page & Metadata")
        .expect("click File -> Title Page & Metadata");
    assert!(
        !app.shortcut_context().has_dismissable_overlay(),
        "step {step}: File -> Title Page & Metadata must insert/jump inline without opening a modal"
    );
    let (_, _, meta) = app
        .active_doc_metadata_snapshot()
        .expect("File -> Title Page & Metadata must ensure a singleton DocumentMetadata block");
    let has_script = app.active_doc_script_block_count() > 0;
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(METADATA_CARD_ID)).is_ok(),
            "step {step}: inline {METADATA_CARD_ID} must render in viewport"
        );
        if has_script {
            assert!(
                sim.find(iced_test::selector::id(METADATA_FIELD_CREDIT_ID))
                    .is_ok(),
                "step {step}: screenplay card must show Credit field"
            );
            assert!(
                sim.find(iced_test::selector::id(METADATA_FIELD_DRAFT_ID))
                    .is_ok(),
                "step {step}: screenplay card must show Draft field"
            );
            assert!(
                sim.find(iced_test::selector::id(METADATA_FIELD_CONTACT_ID))
                    .is_ok(),
                "step {step}: screenplay card must show Contact editor"
            );
        } else {
            assert!(
                sim.find(iced_test::selector::id(METADATA_FIELD_AFFILIATION_ID))
                    .is_ok(),
                "step {step}: prose card must show Affiliation field"
            );
            assert!(
                sim.find(iced_test::selector::id(METADATA_FIELD_ABSTRACT_ID))
                    .is_ok(),
                "step {step}: prose card must show Abstract editor"
            );
        }
    }
    let secondary_empty = if has_script {
        !meta.has_scholarly_fields()
    } else {
        !meta.has_title_page_fields()
    };
    let toggle_in_canvas = secondary_empty
        && build_sim(app)
            .find(iced_test::selector::id(METADATA_TOGGLE_SECONDARY_ID))
            .is_ok_and(|el| {
                let b = el.bounds();
                b.x >= cb.x
                    && b.y >= cb.y
                    && b.x + b.width <= cb.x + cb.width
                    && b.y + b.height <= cb.y + cb.height
            });
    if toggle_in_canvas {
        let probe_id = if has_script {
            METADATA_FIELD_ABSTRACT_ID
        } else {
            METADATA_FIELD_CREDIT_ID
        };
        let was_visible = build_sim(app)
            .find(iced_test::selector::id(probe_id))
            .is_ok();
        click_id_through_view(app, METADATA_TOGGLE_SECONDARY_ID)
            .expect("toggle secondary metadata section");
        let now_visible = build_sim(app)
            .find(iced_test::selector::id(probe_id))
            .is_ok();
        assert_ne!(
            was_visible, now_visible,
            "step {step}: toggling {METADATA_TOGGLE_SECONDARY_ID} must expand/collapse {probe_id}"
        );
    }
}

fn edge_bar_block0_geometry(
    app: &FolioApp,
    cb: Rectangle,
    first_block_type: BlockType,
) -> (f32, f32, f32, f32) {
    if first_block_type == BlockType::DocumentMetadata
        && let Ok(card) = build_sim(app).find(iced_test::selector::id(METADATA_CARD_ID))
    {
        let mb = card.bounds();
        return (
            (mb.x - cb.x).max(20.0),
            (mb.y - cb.y).max(12.0),
            mb.width.max(120.0),
            mb.height.min((cb.height - 48.0).max(40.0)),
        );
    }
    let px = ((cb.width - 300.0) * 0.5).max(56.0);
    let pw = (cb.width - px - 32.0).clamp(180.0, 560.0);
    (px, 28.0, pw, 40.0)
}

fn run_insert_block_via_edge_bar(app: &mut FolioApp, step: usize, top_edge: bool) {
    dismiss_overlays_via_ui(app);
    collapse_selection_for_hover_chrome(app);
    let (_pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 280.0 || cb.height < 80.0 {
        return;
    }
    let before = app.inspect_ui_state();
    let Some(first_block) = before.active_doc_blocks.first().cloned() else {
        return;
    };
    if first_block.0 == BlockType::BibliographyEntry {
        return;
    }
    let orig_id0 = before.active_doc_block_ids[0];
    // Sync last_viewport_width/height before querying METADATA_CARD_ID so the card's centered X
    // matches the exact viewport width used when hovering below.
    app.set_visible_blocks_for_tests(Vec::new(), cb.width, cb.height);
    let (prose_x, rect0_y, prose_w, rect0_h) = edge_bar_block0_geometry(app, cb, first_block.0);
    let rect0 = VisibleBlockRect {
        block_idx: 0,
        block_type: first_block.0,
        x: prose_x,
        y: rect0_y,
        width: prose_w,
        height: rect0_h,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: rect0_y + 4.0,
    };
    let mut visible = vec![rect0];
    if let Some((second_bt, _)) = before.active_doc_blocks.get(1) {
        let y1 = rect0_y + rect0_h;
        visible.push(VisibleBlockRect {
            block_idx: 1,
            block_type: *second_bt,
            x: prose_x,
            y: y1,
            width: prose_w,
            height: 40.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
            grip_y: y1 + 4.0,
        });
    }
    app.set_visible_blocks_for_tests(visible, cb.width, cb.height);

    let hover_local_x = if first_block.0 == BlockType::DocumentMetadata {
        (rect0.x - 12.0).max(2.0)
    } else {
        rect0.x + rect0.width * 0.5
    };
    let hover_local_y = match (top_edge, step.is_multiple_of(2)) {
        (true, true) => (rect0.y - 8.0).max(2.0),
        (true, false) => rect0.y + 6.0,
        (false, _) => rect0.y + rect0.height - 6.0,
    };
    let hover_pt = Point::new(cb.x + hover_local_x, cb.y + hover_local_y);
    let hover_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.point_at(hover_pt);
        let _ = sim.simulate([Event::Mouse(mouse::Event::CursorMoved {
            position: hover_pt,
        })]);
        sim.into_messages().collect()
    };
    let hover_msg_dbg = format!("{hover_msgs:?}");
    apply_messages(app, hover_msgs);

    let effective_top = top_edge && first_block.0 != BlockType::DocumentMetadata;
    let (expected_id, hidden_id, expected_idx) = if effective_top {
        (
            folio_ui::BLOCK_INSERT_TOP_BUTTON_ID,
            folio_ui::BLOCK_INSERT_BOTTOM_BUTTON_ID,
            0usize,
        )
    } else {
        (
            folio_ui::BLOCK_INSERT_BOTTOM_BUTTON_ID,
            folio_ui::BLOCK_INSERT_TOP_BUTTON_ID,
            1usize,
        )
    };
    {
        let mut sim = build_sim(app);
        let bar_bounds = sim
            .find(iced_test::selector::id(expected_id))
            .unwrap_or_else(|e| {
                panic!(
                    "step {step}: expected {expected_id} when hovering block 0 (top_edge={top_edge}, effective_top={effective_top}, cb={cb:?}, rect0={rect0:?}, hover_pt={hover_pt:?}, hover_msgs={hover_msg_dbg}): {e:?}"
                )
            })
            .bounds();
        assert!(
            sim.find(iced_test::selector::id(hidden_id)).is_err(),
            "step {step}: {hidden_id} must stay hidden while {expected_id} is active"
        );
        let block0_mid_y = cb.y + rect0.y + rect0.height * 0.5;
        if effective_top {
            assert!(
                bar_bounds.center_y() < block0_mid_y,
                "step {step}: top + bar ({bar_bounds:?}) must sit above block 0 midpoint ({block0_mid_y})"
            );
        } else {
            assert!(
                bar_bounds.center_y() > block0_mid_y,
                "step {step}: bottom + bar ({bar_bounds:?}) must sit below block 0 midpoint ({block0_mid_y})"
            );
        }
    }
    let open_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(expected_id))
            .unwrap_or_else(|e| panic!("step {step}: find {expected_id} failed: {e:?}"));
        let bounds = target.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    assert!(
        open_msgs
            .iter()
            .any(|m| matches!(m, Message::OpenInsertPicker(_, idx, _, _) if *idx == expected_idx)),
        "step {step}: clicking {expected_id} must emit OpenInsertPicker(insert_at={expected_idx}), got {open_msgs:?}"
    );
    apply_messages(app, open_msgs);

    let pick_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.click("Quote")
            .unwrap_or_else(|e| panic!("step {step}: picking Quote from edge picker failed: {e:?}"));
        sim.into_messages().collect()
    };
    apply_messages(app, pick_msgs);

    let after = app.inspect_ui_state();
    assert_eq!(
        after.active_doc_blocks.len(),
        before.active_doc_blocks.len() + 1,
        "step {step}: inserting via {expected_id} must add one block"
    );
    assert_eq!(
        after.active_doc_blocks[expected_idx].0,
        BlockType::Quote,
        "step {step}: Quote inserted via {expected_id} must land at index {expected_idx}"
    );
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(expected_idx, 0)),
        "step {step}: cursor must move to ({expected_idx}, 0) after insert"
    );
    let shifted_idx = if effective_top { 1 } else { 0 };
    assert_eq!(
        after.active_doc_block_ids[shifted_idx], orig_id0,
        "step {step}: original block 0 must preserve its durable BlockId at index {shifted_idx}"
    );
}

fn run_convert_block_to_metadata_popup(
    app: &mut FolioApp,
    step: usize,
    confirm: bool,
    use_keyboard: bool,
) {
    use folio_ui::app::{
        CONVERT_METADATA_CONFIRM_NO_ID, CONVERT_METADATA_CONFIRM_POPUP_ID,
        CONVERT_METADATA_CONFIRM_YES_ID,
    };

    dismiss_overlays_via_ui(app);
    let (pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    let before = app.inspect_ui_state();
    let Some(target_idx) = before
        .active_doc_blocks
        .iter()
        .position(|(bt, _)| *bt != BlockType::DocumentMetadata && *bt != BlockType::BibliographyEntry)
    else {
        return;
    };
    let had_meta = app.active_doc_metadata_snapshot().is_some();

    let (anchor_x, anchor_y) = pane_safe_local_point(cb, 0.2, 0.25, 16.0, 8.0);
    let _ = app.update(Message::BlockGripperPress(pid, target_idx, anchor_x, anchor_y));
    let _ = app.update(Message::BlockDragRelease);
    if had_meta {
        {
            let mut sim = build_sim(app);
            assert!(
                sim.find("Metadata").is_err(),
                "step {step}: Block Menu Turn into must hide Metadata when one already exists"
            );
        }
        dismiss_overlays_via_ui(app);
        return;
    }

    let pick_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.click("Metadata")
            .unwrap_or_else(|e| panic!("step {step}: Block Menu Turn into missing Metadata: {e:?}"));
        sim.into_messages().collect()
    };
    apply_messages(app, pick_msgs);

    assert!(
        app.is_confirm_convert_to_metadata_open(),
        "step {step}: picking Metadata in Block Menu must open confirmation popup"
    );
    assert_eq!(app.confirm_convert_to_metadata_selected_yes(), Some(true));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        before.active_doc_blocks,
        "step {step}: confirmation popup must not mutate document before confirmation"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(CONVERT_METADATA_CONFIRM_POPUP_ID))
                .is_ok(),
            "step {step}: {CONVERT_METADATA_CONFIRM_POPUP_ID} must render"
        );
        assert!(
            sim.find(iced_test::selector::id(CONVERT_METADATA_CONFIRM_YES_ID))
                .is_ok()
        );
        assert!(
            sim.find(iced_test::selector::id(CONVERT_METADATA_CONFIRM_NO_ID))
                .is_ok()
        );
    }

    if use_keyboard {
        if confirm {
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Enter, keyboard::Modifiers::empty()),
            );
        } else {
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Tab, keyboard::Modifiers::empty()),
            );
            assert_eq!(app.confirm_convert_to_metadata_selected_yes(), Some(false));
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Enter, keyboard::Modifiers::empty()),
            );
        }
    } else {
        let btn_id = if confirm {
            CONVERT_METADATA_CONFIRM_YES_ID
        } else {
            CONVERT_METADATA_CONFIRM_NO_ID
        };
        click_id_through_view(app, btn_id)
            .unwrap_or_else(|e| panic!("step {step}: clicking {btn_id} failed: {e:?}"));
    }

    assert!(
        !app.is_confirm_convert_to_metadata_open(),
        "step {step}: confirmation popup must close after choice"
    );
    if confirm {
        let after = app.inspect_ui_state();
        assert_eq!(
            after.active_doc_blocks[0].0,
            BlockType::DocumentMetadata,
            "step {step}: confirming must place singleton DocumentMetadata at index 0"
        );
        assert_eq!(app.active_doc_metadata_snapshot().map(|(i, _, _)| i), Some(0));
    } else {
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks,
            before.active_doc_blocks,
            "step {step}: cancelling must leave blocks untouched"
        );
    }
}

fn replay_layer2_interactions(interactions: &[ViewInteraction]) {
    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let rt = IcedSubscriptionDriver::build_runtime();
    let sub_driver = RefCell::new(IcedSubscriptionDriver::new(&rt));
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone(), paths.fixtures[1].clone()],
    );
    let opened_external = install_opener_recorder(&mut app);
    click_id_through_view(&mut app, "titlebar-toggle-right-panel")
        .expect("click right panel toggle");
    sub_driver.borrow_mut().sync(&app);
    let ctx = Layer2RunCtx {
        paths: &paths,
        opened_external: &opened_external,
        sub_driver: &sub_driver,
    };
    for (step, interaction) in interactions.iter().enumerate() {
        dispatch_view_interaction(&mut app, &ctx, step, interaction);
        if app.active_doc_script_block_count() > 0 {
            sub_driver.borrow_mut().settle_workers(&mut app);
        }
        sub_driver.borrow_mut().sync(&app);
        assert_iced_view_reflects_app_state(&app, step + 1);
    }
}

#[test]
fn clicking_editor_prose_after_margin_comment_and_palette_focuses_document() {
    let interactions = vec![
        ViewInteraction::ToggleOutlineSidebar,
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Top,
        },
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 0,
            focus_source: PaletteFocusSource::DocumentEditor,
        },
        ViewInteraction::PressEscapeKey,
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 0,
            focus_source: PaletteFocusSource::DocumentEditor,
        },
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 0,
            focus_source: PaletteFocusSource::DocumentEditor,
        },
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 0,
            focus_source: PaletteFocusSource::DocumentEditor,
        },
        ViewInteraction::ClickCitationsDefaultPlacement(
            BibliographyPlacement::Bibliography,
        ),
        ViewInteraction::FlagBlockAndEditMarginComment(0),
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 0,
            focus_source: PaletteFocusSource::DocumentEditor,
        },
        ViewInteraction::OpenFileMenuAndSwitchSubmenus {
            test_padding_click: false,
        },
        ViewInteraction::OpenCommandPaletteAndRun {
            choice: 1,
            focus_source: PaletteFocusSource::SettingsModal,
        },
        ViewInteraction::EditActiveDocAndVerifyView(3),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn selection_toolbar_stays_clickable_in_narrow_split_pane_with_outline_open() {
    let interactions = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Left,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 2,
            zone: SimDropZone::Right,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        ViewInteraction::SwitchLeftDocumentTabs(LeftDrawer::Outline),
        ViewInteraction::EditSelectionLinkWithShiftAndColon,
        ViewInteraction::OpenFileMenuAndSwitchSubmenus {
            test_padding_click: false,
        },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn selection_toolbar_never_occludes_titlebar_outline_toggle() {
    let interactions = vec![
        ViewInteraction::EditSelectionLinkWithShiftAndColon,
        ViewInteraction::SwitchLeftDocumentTabs(LeftDrawer::Outline),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn settings_default_placement_dropdown_switches_back_with_right_citations_open() {
    let interactions = vec![
        ViewInteraction::ClickCitationsDefaultPlacement(BibliographyPlacement::Footnote),
        ViewInteraction::ClickCitationsDefaultPlacement(BibliographyPlacement::Bibliography),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn hovering_unfocused_link_below_active_selection_toolbar_publishes_preview() {
    let interactions = vec![
        ViewInteraction::EditSelectionLinkWithShiftAndColon,
        ViewInteraction::HoverAndActivateUnfocusedLink(0),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_click_unfocused_entity_tag_with_metadata_card_and_typewriter_scroll() {
    let interactions = vec![
        ViewInteraction::ClickWritingControl(2),
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::ToggleSessionTimerPopover,
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 0 },
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 0 },
        ViewInteraction::ClickUnfocusedEntityTag,
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_screenwriting_chrome_lifecycle_from_prose_to_script() {
    let interactions = vec![
        // Pure prose: right-tab-script absent, Search scope hides screenplay scopes, prose metadata card.
        ViewInteraction::VerifyEntitiesInspectorTab,
        ViewInteraction::ClickUnfocusedEntityTag,
        ViewInteraction::VerifySearchBlockScopeDropdown,
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::ToggleSessionTimerPopover,
        // Insert screenplay blocks via Script PopoverDropdown, then verify script chrome & adaptive card.
        ViewInteraction::OpenScriptBlockPicker {
            use_modify_menu: false,
            pick_slot: 0,
        },
        ViewInteraction::OpenScriptBlockPicker {
            use_modify_menu: true,
            pick_slot: 2,
        },
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::VerifyEntitiesInspectorTab,
        ViewInteraction::VerifySearchBlockScopeDropdown,
        ViewInteraction::DriveSpeakerFocusPass,
        ViewInteraction::TriggerScriptAutocomplete { mode_slot: 0 },
        ViewInteraction::TriggerScriptAutocomplete { mode_slot: 1 },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn mid_word_heading_edit_keeps_outline_and_doc_map_in_sync_across_typography_change() {
    let interactions = vec![
        ViewInteraction::VerifySearchBlockScopeDropdown,
        ViewInteraction::EditActiveDocAndVerifyView(0),
        ViewInteraction::ClickTypographyControl(3),
        ViewInteraction::OpenFileMenuAndSwitchSubmenus {
            test_padding_click: false,
        },
        ViewInteraction::OpenFileMenuAndSwitchSubmenus {
            test_padding_click: false,
        },
        ViewInteraction::ClickCitationsDefaultPlacement(BibliographyPlacement::Bibliography),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_hover_insert_bar_stays_clickable_after_split_and_margin_comment() {
    let interactions = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        ViewInteraction::FlagBlockAndEditMarginComment(0),
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: false },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_top_of_doc_hover_bar_inserts_at_zero_and_bottom_bar_inserts_at_one() {
    let interactions = vec![
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: true },
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: true },
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: false },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_metadata_card_split_ids_and_post_menu_hover_insert_bar_stay_consistent() {
    let interactions = vec![
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::ConvertBlockToMetadataPopup {
            confirm: true,
            use_keyboard: false,
        },
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: false },
        ViewInteraction::EditActiveDocAndVerifyView(0),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_popovers_stay_clickable_in_deeply_stacked_vertical_and_narrow_splits() {
    // 1. Three stacked vertical splits shrink the focused leaf canvas below 130 px; floating
    // pane popovers (BlockMenu, flag submenu, CommentEditor, InsertPicker, ScriptBlockPicker,
    // ContextMenu) must render at window level and remain fully clickable without clipping.
    let vertical = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Bottom,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 1,
            zone: SimDropZone::Bottom,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 2,
            zone: SimDropZone::Bottom,
        },
        ViewInteraction::FlagBlockAndEditMarginComment(1),
        ViewInteraction::HoverAndActivateUnfocusedLink(2),
        ViewInteraction::OpenScriptBlockPicker {
            use_modify_menu: false,
            pick_slot: 0,
        },
        ViewInteraction::ConvertBlockToMetadataPopup {
            confirm: true,
            use_keyboard: false,
        },
    ];
    replay_layer2_interactions(&vertical);

    // 2. Narrow horizontal splits with sidebar open must not clip BlockMenu flag submenus.
    let narrow_horizontal = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Left,
        },
        ViewInteraction::SwitchLeftDocumentTabs(LeftDrawer::Outline),
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        ViewInteraction::FlagBlockAndEditMarginComment(0),
    ];
    replay_layer2_interactions(&narrow_horizontal);

    // 3. Narrow split with DocumentMetadata card and unfocused link click.
    let narrow_meta_link = vec![
        ViewInteraction::VerifyAdaptiveMetadataCard,
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Left,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 1,
            zone: SimDropZone::Right,
        },
        ViewInteraction::HoverAndActivateUnfocusedLink(0),
    ];
    replay_layer2_interactions(&narrow_meta_link);
}

#[test]
fn status_hud_shows_screenplay_break_map_pages_across_split_runs() {
    let interactions = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Top,
        },
        ViewInteraction::TriggerScriptAutocomplete { mode_slot: 0 },
        ViewInteraction::EditSelectionLinkWithShiftAndColon,
        ViewInteraction::DriveSpeakerFocusPass,
        ViewInteraction::OpenFileMenuAndSwitchSubmenus {
            test_padding_click: false,
        },
    ];
    replay_layer2_interactions(&interactions);
}

fn run_unicode_picker_view_interaction(app: &mut FolioApp, step: usize, query_slot: usize) {
    use folio_ui::{UNICODE_PICKER_POPUP_ID, UNICODE_PICKER_SEARCH_ID};

    const QUERIES: &[(&str, &str)] = &[
        ("fire", "\u{1f525}"),
        ("em dash", "\u{2014}"),
        ("U+2192", "\u{2192}"),
    ];
    dismiss_overlays_via_ui(app);
    let (_pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 320.0 {
        return;
    }
    let blocks = app.inspect_ui_state().active_doc_blocks;
    let Some(target_idx) = blocks.iter().position(|(bt, _)| {
        matches!(
            bt,
            BlockType::Text
                | BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Quote
                | BlockType::BulletItem
        )
    }) else {
        return;
    };
    let end_off = blocks[target_idx].1.len();
    app.set_active_cursor_and_mark(DocPos::new(target_idx, end_off), None);

    // Open via real Unicode picker hotkey (`Alt+.` in WordStar, `Ctrl+.` in CUA/Emacs).
    let unicode_mod = if app.settings.keymap_mode == KeymapMode::WordStar {
        keyboard::Modifiers::ALT
    } else {
        keyboard::Modifiers::CTRL
    };
    let unicode_hotkey = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character(".".into()),
        modified_key: keyboard::Key::Character(".".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Period),
        location: keyboard::Location::Standard,
        modifiers: unicode_mod,
        text: None,
        repeat: false,
    });
    send_key_through_view(app, unicode_hotkey);
    assert!(
        app.active_unicode_picker_snapshot().is_some(),
        "step {step}: Unicode picker hotkey ({unicode_mod:?}+.) must open the Unicode picker"
    );

    let (query, expected_glyph) = QUERIES[query_slot % QUERIES.len()];
    {
        let mut sim = build_sim(app);
        let popup_bounds = sim
            .find(iced_test::selector::id(UNICODE_PICKER_POPUP_ID))
            .expect("unicode-picker-popup must render")
            .bounds();
        assert!(
            popup_bounds.x >= 0.0
                && popup_bounds.y >= 0.0
                && popup_bounds.x + popup_bounds.width <= SIM_VIEWPORT.width + 1.0
                && popup_bounds.y + popup_bounds.height <= SIM_VIEWPORT.height + 1.0,
            "step {step}: unicode picker clipped outside viewport: {popup_bounds:?}"
        );
        assert!(
            sim.find(iced_test::selector::id(UNICODE_PICKER_SEARCH_ID))
                .is_ok(),
            "step {step}: unicode-picker-search must render"
        );
    }

    replace_text_in_input_via_ui(app, UNICODE_PICKER_SEARCH_ID, query);
    click_text_through_view(app, expected_glyph).unwrap_or_else(|e| {
        panic!("step {step}: expected {expected_glyph:?} for query {query:?}: {e:?}")
    });
    assert!(
        app.active_unicode_picker_snapshot().is_none(),
        "step {step}: clicking a Unicode tile must close the picker"
    );
    assert!(
        app.inspect_ui_state().active_doc_blocks[target_idx]
            .1
            .contains(expected_glyph),
        "step {step}: picked glyph {expected_glyph:?} must be inserted into active block"
    );
}

#[test]
fn layer2_unicode_picker_opens_via_ctrl_dot_filters_and_inserts_at_caret() {
    let interactions = vec![
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 0 },
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 1 },
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 2 },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_unicode_picker_stays_clickable_in_three_way_vertical_split() {
    let interactions = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Top,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Bottom,
        },
        ViewInteraction::OpenUnicodePickerAndPick { query_slot: 0 },
    ];
    replay_layer2_interactions(&interactions);
}

fn run_autosave_and_unsaved_dialog_view_interaction(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
    cancel_via_escape: bool,
) {
    dismiss_overlays_via_ui(app);
    if !app.settings.writing.autosave_enabled {
        open_settings_tab_via_ui(app, SettingsTab::Writing);
        click_id_through_view(app, "settings-autosave").expect("re-enable autosave");
        dismiss_overlays_via_ui(app);
    }
    ensure_status_hud_visible(app);
    app.insert_text_in_active_pane(" autosave-l2");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert_iced_view_reflects_app_state(app, step);

    sub_driver
        .borrow_mut()
        .advance_time_and_pump(app, folio_core::AUTOSAVE_FLUSH_DELAY_MS);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert_iced_view_reflects_app_state(app, step);

    // Press Quit hotkey (`Alt+Q` in WordStar, `Ctrl+Q` in CUA/Emacs) through the live view.
    let quit_mod = if app.settings.keymap_mode == KeymapMode::WordStar {
        keyboard::Modifiers::ALT
    } else {
        keyboard::Modifiers::CTRL
    };
    let quit_key = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("q".into()),
        modified_key: keyboard::Key::Character("q".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyQ),
        location: keyboard::Location::Standard,
        modifiers: quit_mod,
        text: None,
        repeat: false,
    });
    send_key_through_view(app, quit_key);
    assert!(
        app.is_unsaved_changes_dialog_open(),
        "step {step}: Quit hotkey ({quit_mod:?}+Q) with autosaved edits must open Save? dialog"
    );
    {
        let mut sim = build_sim(app);
        let bounds = sim
            .find(iced_test::selector::id(UNSAVED_CHANGES_DIALOG_ID))
            .expect("unsaved-changes-dialog must render")
            .bounds();
        assert!(
            bounds.width > 120.0 && bounds.height > 80.0,
            "step {step}: unsaved dialog collapsed: {bounds:?}"
        );
        assert!(
            sim.find(iced_test::selector::id(UNSAVED_DIALOG_SAVE_ID)).is_ok(),
            "step {step}: Save button missing"
        );
        assert!(
            sim.find(iced_test::selector::id(UNSAVED_DIALOG_DISCARD_ID)).is_ok(),
            "step {step}: Don't Save button missing"
        );
        assert!(
            sim.find(iced_test::selector::id(UNSAVED_DIALOG_CANCEL_ID)).is_ok(),
            "step {step}: Cancel button missing"
        );
    }

    if cancel_via_escape {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    } else {
        click_id_through_view(app, UNSAVED_DIALOG_CANCEL_ID).expect("click Cancel");
    }
    assert!(
        !app.is_unsaved_changes_dialog_open(),
        "step {step}: Cancel / Escape must close Save? dialog"
    );
    assert!(
        !app.has_committed_quit(),
        "step {step}: Cancel / Escape must not quit"
    );
}

#[test]
fn layer2_autosave_dots_status_bar_and_save_dialog_work_through_live_view() {
    let interactions = vec![
        ViewInteraction::AutosaveAndUnsavedDialog {
            cancel_via_escape: false,
        },
        ViewInteraction::AutosaveAndUnsavedDialog {
            cancel_via_escape: true,
        },
        ViewInteraction::ClickWritingControl(5),
        ViewInteraction::ClickWritingControl(5),
    ];
    replay_layer2_interactions(&interactions);
}

fn run_integrations_settings_view_interaction(app: &mut FolioApp, step: usize, mode: u8) {
    open_settings_tab_via_ui(app, SettingsTab::Integrations);
    match mode % 5 {
        0 => {
            let local_before = app.settings.integrations.local_firefox_archive_enabled;
            click_id_through_view(app, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID)
                .expect("click local Firefox archive checkbox");
            assert_eq!(
                app.settings.integrations.local_firefox_archive_enabled,
                !local_before,
                "step {step}: clicking settings-local-firefox-checkbox must toggle setting"
            );
            let chrome_before = app.settings.integrations.local_chrome_archive_enabled;
            click_id_through_view(app, SETTINGS_LOCAL_CHROME_CHECKBOX_ID)
                .expect("click local Chrome archive checkbox");
            assert_eq!(
                app.settings.integrations.local_chrome_archive_enabled,
                !chrome_before,
                "step {step}: clicking settings-local-chrome-checkbox must toggle setting"
            );
        }
        1 => {
            if app.atproto_session().is_some() {
                click_id_through_view(app, SETTINGS_ATPROTO_DISCONNECT_ID)
                    .expect("disconnect ATProto before inline sign-in check");
            }
            click_id_through_view(app, SETTINGS_ATPROTO_SIGNIN_ID)
                .expect("open inline ATProto sign-in");
            {
                let mut sim = build_sim(app);
                for id in [
                    ATPROTO_HANDLE_INPUT_ID,
                    ATPROTO_OAUTH_START_ID,
                    ATPROTO_TOGGLE_LEGACY_MODE_ID,
                ] {
                    assert!(sim.find(iced_test::selector::id(id)).is_ok());
                }
            }
            click_id_through_view(app, ATPROTO_TOGGLE_LEGACY_MODE_ID)
                .expect("toggle ATProto legacy password mode");
            {
                let mut sim = build_sim(app);
                assert!(sim.find(iced_test::selector::id(ATPROTO_PASSWORD_INPUT_ID)).is_ok());
                assert!(sim.find(iced_test::selector::id(ATPROTO_LEGACY_SUBMIT_ID)).is_ok());
            }
            click_id_through_view(app, ATPROTO_SIGNIN_CANCEL_ID)
                .expect("cancel ATProto sign-in");
        }
        2 => {
            if !app.is_firefox_sync_signed_in() {
                install_l2_firefox_sync_session(app);
            }
            let enabled_before = app.settings.integrations.firefox_sync_enabled;
            click_id_through_view(app, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID)
                .expect("toggle Firefox Sync checkbox");
            assert_eq!(app.settings.integrations.firefox_sync_enabled, !enabled_before);
            let mut sim = build_sim(app);
            assert!(sim.find(iced_test::selector::id(SETTINGS_FIREFOX_SIGNIN_ID)).is_err());
            assert_eq!(sim.find("Sync Now").is_ok(), !enabled_before);
            drop(sim);
            click_id_through_view(app, SETTINGS_FIREFOX_DISCONNECT_ID)
                .expect("disconnect Firefox Sync via Settings UI");
            assert!(!app.is_firefox_sync_signed_in());
        }
        3 => {
            if app.atproto_session().is_none() {
                let _ = install_l2_atproto_session(app);
            }
            let enabled_before = app.settings.integrations.publishing.atproto_publishing_enabled;
            click_id_through_view(app, SETTINGS_ATPROTO_CHECKBOX_ID)
                .expect("toggle ATProto publishing checkbox");
            assert_eq!(app.is_atproto_publish_available(), !enabled_before);
            let mut sim = build_sim(app);
            assert!(sim.find(iced_test::selector::id(SETTINGS_ATPROTO_SIGNIN_ID)).is_err());
            assert_eq!(
                sim.find(iced_test::selector::id(TITLEBAR_PUBLISH_ID)).is_ok(),
                app.is_publish_available()
            );
        }
        _ => {
            exercise_substack_settings_row_via_ui(app, step);
        }
    }
    dismiss_overlays_via_ui(app);
}

fn exercise_substack_settings_row_via_ui(app: &mut FolioApp, step: usize) {
    if !app.substack_config().publications.is_empty() {
        click_id_through_view(app, SETTINGS_SUBSTACK_DISCONNECT_ID)
            .expect("disconnect Substack before wizard check");
    }
    // Clicking Connect Substack opens the guided 3-step modal wizard on Step 1 (Overview).
    click_id_through_view(app, SETTINGS_SUBSTACK_CONNECT_ID)
        .expect("open Substack onboarding wizard");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Overview));
    {
        let mut sim = build_sim(app);
        for id in [
            SUBSTACK_WIZARD_DIALOG_ID,
            SUBSTACK_WIZARD_CLOSE_ID,
            SUBSTACK_WIZARD_STEP_OVERVIEW_ID,
            SUBSTACK_WIZARD_STEP_INSTALL_ID,
            SUBSTACK_WIZARD_STEP_CONNECT_ID,
            SUBSTACK_WIZARD_NEXT_ID,
            SUBSTACK_WIZARD_SKIP_ID,
            SUBSTACK_CONNECT_CANCEL_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "step {step}: Substack wizard Overview missing widget {id}"
            );
        }
    }
    // Step 1 -> Step 2 (Install): materializes extension files into isolated directory.
    click_id_through_view(app, SUBSTACK_WIZARD_NEXT_ID).expect("advance to Install step");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Install));
    let ext_dir = app.resolve_substack_extension_dir();
    assert!(
        ext_dir.join("folio-substack-bridge.xpi").is_file(),
        "step {step}: Step 2 Install must materialize folio-substack-bridge.xpi"
    );
    assert!(
        ext_dir.join("chrome").join("manifest.json").is_file(),
        "step {step}: Step 2 Install must materialize unpacked chrome/manifest.json"
    );
    {
        let mut sim = build_sim(app);
        for id in [
            SUBSTACK_WIZARD_BROWSER_GECKO_ID,
            SUBSTACK_WIZARD_BROWSER_CHROME_ID,
            SUBSTACK_WIZARD_OPEN_FOLDER_ID,
            SUBSTACK_WIZARD_COPY_PATH_ID,
            SUBSTACK_WIZARD_BACK_ID,
            SUBSTACK_WIZARD_NEXT_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "step {step}: Substack wizard Install missing widget {id}"
            );
        }
    }
    click_id_through_view(app, SUBSTACK_WIZARD_BROWSER_CHROME_ID)
        .expect("switch wizard browser to Chromium");
    click_id_through_view(app, SUBSTACK_WIZARD_BROWSER_GECKO_ID)
        .expect("switch wizard browser back to Gecko");
    // Step 2 -> Step 3 (Connect)
    click_id_through_view(app, SUBSTACK_WIZARD_NEXT_ID).expect("advance to Connect step");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Connect));
    {
        let mut sim = build_sim(app);
        for id in [
            SUBSTACK_URL_INPUT_ID,
            SUBSTACK_NAME_INPUT_ID,
            SUBSTACK_ADD_SUBMIT_ID,
            SUBSTACK_DETECT_BROWSER_ID,
            SUBSTACK_WIZARD_BACK_ID,
            SUBSTACK_CONNECT_CANCEL_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "step {step}: Substack wizard Connect missing widget {id}"
            );
        }
    }
    replace_text_in_input_via_ui(app, SUBSTACK_URL_INPUT_ID, "alexis.substack.com");
    replace_text_in_input_via_ui(app, SUBSTACK_NAME_INPUT_ID, "Alexis Notes");
    click_id_through_view(app, SUBSTACK_ADD_SUBMIT_ID).expect("add Substack publication");
    assert!(!app.is_substack_wizard_open());
    assert_eq!(app.substack_config().publications.len(), 1);
    assert_eq!(
        app.substack_config().publications[0].url,
        "https://alexis.substack.com"
    );
    let enabled_before = app.settings.integrations.publishing.substack_publishing_enabled;
    click_id_through_view(app, SETTINGS_SUBSTACK_CHECKBOX_ID)
        .expect("toggle Substack publishing checkbox");
    assert_eq!(app.is_substack_publish_available(), !enabled_before);
    {
        let mut sim = build_sim(app);
        assert_eq!(
            sim.find(iced_test::selector::id(TITLEBAR_PUBLISH_ID)).is_ok(),
            app.is_publish_available()
        );
    }
    click_id_through_view(app, SETTINGS_SUBSTACK_DISCONNECT_ID)
        .expect("disconnect Substack via Settings UI");
    assert!(app.substack_config().publications.is_empty());
}

fn run_publish_modal_view_interaction(
    app: &mut FolioApp,
    step: usize,
    dismiss_via_escape: bool,
) {
    let (pub_leaflet, pub_custom) = ensure_l2_atproto_publish_ready(app);
    exercise_publish_modal_via_ui(app, step, &pub_leaflet, &pub_custom, dismiss_via_escape);
}

fn install_l2_firefox_sync_session(app: &mut FolioApp) {
    app.set_firefox_sync_session_for_tests(Some(FirefoxSyncCredentials {
        email: Some("l2@example.org".to_owned()),
        refresh_token: "l2-rt".to_owned(),
        kid: "l2-kid".to_owned(),
        k_b64: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: SyncEndpoints::default(),
    }));
}

fn install_l2_atproto_session(app: &mut FolioApp) -> (String, String) {
    let pub_leaflet = "at://did:plc:l2/site.standard.publication/leaflet".to_owned();
    let pub_custom = "at://did:plc:l2/site.standard.publication/custom".to_owned();
    app.set_atproto_session_for_tests(Some(AtprotoAccountSession {
        did: "did:plc:l2".to_owned(),
        handle: "l2.bsky.social".to_owned(),
        pds_url: "https://pds.example.org".to_owned(),
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "acc".to_owned(),
            refresh_jwt: "ref".to_owned(),
        }),
        publications: vec![
            ScannedPublication {
                at_uri: pub_leaflet.clone(),
                rkey: "leaflet".to_owned(),
                name: "Leaflet Blog".to_owned(),
                url: "https://l2.leaflet.pub".to_owned(),
                description: None,
                detected_format: PublicationFormat::Leaflet,
                format_inferred_by_fallback: false,
                path_pattern: PathPattern::RkeyOnly,
                icon_bytes: None,
                format_override: None,
            },
            ScannedPublication {
                at_uri: pub_custom.clone(),
                rkey: "custom".to_owned(),
                name: "Custom Site".to_owned(),
                url: "https://custom.example.org".to_owned(),
                description: None,
                detected_format: PublicationFormat::Markpub,
                format_inferred_by_fallback: true,
                path_pattern: PathPattern::RootSlug,
                icon_bytes: None,
                format_override: None,
            },
        ],
    }));
    (pub_leaflet, pub_custom)
}

fn ensure_l2_atproto_publish_ready(app: &mut FolioApp) -> (String, String) {
    app.set_substack_config_for_tests(SubstackAccountConfig::default());
    let pair = install_l2_atproto_session(app);
    if !app.settings.integrations.publishing.atproto_publishing_enabled {
        let _ = app.update(Message::Integrations(
            folio_ui::app::IntegrationsAction::SetAtprotoPublishingEnabled(true),
        ));
    }
    pair
}

fn exercise_publish_modal_via_ui(
    app: &mut FolioApp,
    step: usize,
    pub_leaflet: &str,
    pub_custom: &str,
    dismiss_via_escape: bool,
) {
    dismiss_overlays_via_ui(app);
    click_id_through_view(app, TITLEBAR_PUBLISH_ID).expect("click titlebar Publish");
    assert!(app.is_publish_dialog_open());
    {
        let mut sim = build_sim(app);
        let bounds = sim
            .find(iced_test::selector::id(PUBLISH_DIALOG_ID))
            .expect("publish-dialog must render")
            .bounds();
        assert!(bounds.width >= 300.0 && bounds.height >= 200.0);
        for id in [
            PUBLISH_REFRESH_PUBLICATIONS_ID,
            PUBLISH_CLOSE_ID,
            PUBLISH_TITLE_INPUT_ID,
            PUBLISH_DESCRIPTION_INPUT_ID,
            "publish-pub-row-0",
            "publish-pub-row-1",
            "publish-pub-check-0",
            "publish-pub-check-1",
            "publish-pub-format-1",
            PUBLISH_CANCEL_ID,
            PUBLISH_SUBMIT_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "step {step}: publish-dialog missing widget {id}"
            );
        }
        assert!(
            sim.find(iced_test::selector::id("publish-pub-format-0"))
                .is_err(),
            "step {step}: non-fallback Leaflet row must not render format override dropdown"
        );
    }

    let snap_before = app.publish_dialog_snapshot().expect("dialog open");
    if snap_before.checked_uris.contains(pub_leaflet) {
        click_id_through_view(app, "publish-pub-check-0").expect("uncheck pub 0");
    }
    if !snap_before.checked_uris.contains(pub_custom) {
        click_id_through_view(app, "publish-pub-check-1").expect("check pub 1");
    }
    click_id_through_view(app, PUBLISH_SUBMIT_ID).expect("click Publish submit");
    assert_eq!(
        app.settings.integrations.default_publish_publications,
        vec![pub_custom.to_owned()],
        "step {step}: submitting Publish must immediately save checked publications as defaults"
    );
    app.complete_publish_for_tests(vec![PublicationPublishResult {
        publication_uri: pub_custom.to_owned(),
        publication_name: "Custom Site".to_owned(),
        outcome: Ok(folio_core::PublishedPostLink {
            publication_uri: pub_custom.to_owned(),
            document_uri: "at://did:plc:l2/site.standard.document/3l2test".to_owned(),
            rkey: "3l2test".to_owned(),
            path: "/3l2test".to_owned(),
            format: "markpub".to_owned(),
            published_at: "2026-12-13T12:00:00Z".to_owned(),
            updated_at: "2026-12-13T12:00:00Z".to_owned(),
            greengale_uri: None,
        }),
    }]);
    assert!(build_sim(app).find("Update").is_ok());

    if dismiss_via_escape {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    } else {
        let msgs: Vec<Message> = {
            let mut sim = build_sim(app);
            sim.point_at(Point::new(16.0, 400.0));
            let _ = sim.simulate(iced_test::simulator::click());
            sim.into_messages().collect()
        };
        apply_messages(app, msgs);
    }
    assert!(!app.is_publish_dialog_open());
}

#[test]
fn layer2_integrations_settings_and_publish_modal_work_through_live_view() {
    let interactions = vec![
        ViewInteraction::ExerciseIntegrationsSettings(0),
        ViewInteraction::ExerciseIntegrationsSettings(1),
        ViewInteraction::ExerciseIntegrationsSettings(2),
        ViewInteraction::ExerciseIntegrationsSettings(3),
        ViewInteraction::ExerciseIntegrationsSettings(4),
        ViewInteraction::ExercisePublishModal {
            dismiss_via_escape: true,
        },
        ViewInteraction::ExercisePublishModal {
            dismiss_via_escape: false,
        },
        ViewInteraction::ExerciseIntegrationsSettings(1),
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_substack_settings_and_unified_publish_modal_work_through_live_view() {
    ensure_cpu_simulator_backend();
    let dir = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(dir.path(), false);
    let essay_path = dir.path().join("unified-l2.md");
    std::fs::write(
        &essay_path,
        "# Unified L2 Essay\n\nInline math $E = mc^2$ in prose.\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n",
    )
    .expect("write essay");
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![essay_path],
    );
    let (pub_leaflet, pub_custom) = install_l2_atproto_session(&mut app);

    // Open Substack onboarding wizard, skip to Connect, type scratch text, cancel, and verify reset.
    open_settings_tab_via_ui(&mut app, SettingsTab::Integrations);
    click_id_through_view(&mut app, SETTINGS_SUBSTACK_CONNECT_ID).expect("open Substack wizard");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Overview));
    click_id_through_view(&mut app, SUBSTACK_WIZARD_SKIP_ID).expect("skip wizard to Connect");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Connect));
    replace_text_in_input_via_ui(&mut app, SUBSTACK_URL_INPUT_ID, "scratch.substack.com");
    click_id_through_view(&mut app, SUBSTACK_CONNECT_CANCEL_ID).expect("cancel Substack wizard");
    assert!(!app.is_substack_wizard_open());
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(SUBSTACK_WIZARD_DIALOG_ID))
            .is_err(),
        "cancelling Substack wizard must close the modal and return to Settings"
    );

    // Reopen wizard, step through Overview -> Install -> Connect, verify reset and add publication.
    click_id_through_view(&mut app, SETTINGS_SUBSTACK_CONNECT_ID).expect("reopen Substack wizard");
    click_id_through_view(&mut app, SUBSTACK_WIZARD_NEXT_ID).expect("go to Install step");
    click_id_through_view(&mut app, SUBSTACK_WIZARD_NEXT_ID).expect("go to Connect step");
    assert!(
        build_sim(&app).find("scratch.substack.com").is_err(),
        "reopened Substack wizard must not retain cancelled URL input"
    );
    replace_text_in_input_via_ui(&mut app, SUBSTACK_URL_INPUT_ID, "alexis.substack.com");
    replace_text_in_input_via_ui(&mut app, SUBSTACK_NAME_INPUT_ID, "Alexis Notes");
    click_id_through_view(&mut app, SUBSTACK_ADD_SUBMIT_ID).expect("submit Substack add");
    let sub_pub = SubstackPublication::from_url("https://alexis.substack.com", Some("Alexis Notes"))
        .expect("valid substack");
    assert_eq!(app.substack_config().publications, vec![sub_pub.clone()]);
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id("settings-substack-remove-0"))
            .is_ok(),
        "connected Substack publication must expose settings-substack-remove-0"
    );
    // Returning users can jump straight to Install (Extension button) or Connect (Add button).
    click_id_through_view(&mut app, SETTINGS_SUBSTACK_EXTENSION_ID)
        .expect("open extension setup from connected row");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Install));
    click_id_through_view(&mut app, SUBSTACK_CONNECT_CANCEL_ID).expect("close extension step");
    click_id_through_view(&mut app, SETTINGS_SUBSTACK_ADD_ID)
        .expect("open Add publication from connected row");
    assert_eq!(app.substack_wizard_step(), Some(SubstackWizardStep::Connect));
    click_id_through_view(&mut app, SUBSTACK_CONNECT_CANCEL_ID).expect("close Add step");
    assert!(app.is_substack_publish_available());
    assert!(app.is_publish_available());
    dismiss_overlays_via_ui(&mut app);

    // Open unified Publish modal via live titlebar click and verify both ATProto + Substack rows
    // and the pre-publish Substack fallback notice.
    click_id_through_view(&mut app, TITLEBAR_PUBLISH_ID).expect("click titlebar Publish");
    assert!(app.is_publish_dialog_open());
    {
        let mut sim = build_sim(&app);
        for id in [
            PUBLISH_DIALOG_ID,
            "publish-pub-row-0",
            "publish-pub-row-1",
            "publish-pub-row-2",
            "publish-pub-check-0",
            "publish-pub-check-1",
            "publish-pub-check-2",
            PUBLISH_SUBSTACK_NOTICE_ID,
            PUBLISH_SUBMIT_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "unified publish modal missing widget {id}"
            );
        }
    }

    // Unchecking Substack must hide the Substack fallback notice; re-checking must restore it.
    click_id_through_view(&mut app, "publish-pub-check-2").expect("uncheck Substack");
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(PUBLISH_SUBSTACK_NOTICE_ID))
            .is_err(),
        "unchecking Substack must hide publish-substack-notice"
    );
    click_id_through_view(&mut app, "publish-pub-check-2").expect("re-check Substack");
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(PUBLISH_SUBSTACK_NOTICE_ID))
            .is_ok(),
        "re-checking Substack must restore publish-substack-notice"
    );

    // Uncheck pub_custom so defaults remember Leaflet + Substack together.
    click_id_through_view(&mut app, "publish-pub-check-1").expect("uncheck custom pub");
    click_id_through_view(&mut app, PUBLISH_SUBMIT_ID).expect("submit unified Publish");
    assert_eq!(
        app.settings.integrations.default_publish_publications,
        vec![pub_leaflet.clone(), sub_pub.id.clone()]
    );
    let _ = pub_custom;

    app.complete_unified_publish_for_tests(
        vec![PublicationPublishResult {
            publication_uri: pub_leaflet.clone(),
            publication_name: "Leaflet Blog".to_owned(),
            outcome: Ok(folio_core::PublishedPostLink {
                publication_uri: pub_leaflet,
                document_uri: "at://did:plc:l2/site.standard.document/3uni".to_owned(),
                rkey: "3uni".to_owned(),
                path: "/3uni".to_owned(),
                format: "leaflet".to_owned(),
                published_at: "2026-12-13T12:00:00Z".to_owned(),
                updated_at: "2026-12-13T12:00:00Z".to_owned(),
                greengale_uri: None,
            }),
        }],
        vec![SubstackPublishOutcome {
            target_id: sub_pub.id.clone(),
            publication_url: sub_pub.url.clone(),
            publication_name: sub_pub.name.clone(),
            outcome: Ok(folio_core::SubstackDraftLink {
                publication_url: sub_pub.url.clone(),
                draft_id: "445566".to_owned(),
                draft_url: "https://alexis.substack.com/publish/post/445566".to_owned(),
                post_url: None,
                created_at: "2026-12-13T12:00:00Z".to_owned(),
                updated_at: "2026-12-13T12:00:00Z".to_owned(),
            }),
        }],
    );
    {
        let mut sim = build_sim(&app);
        assert!(sim.find("Published").is_ok(), "ATProto row must show Published");
        assert!(
            sim.find("Draft ready").is_ok(),
            "Substack row must show Draft ready"
        );
        assert!(
            sim.find("Update").is_ok(),
            "sidecar-backed rows must show Update badge"
        );
    }

    send_key_through_view(
        &mut app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(!app.is_publish_dialog_open());
}

fn verify_settings_integrations_and_updates_tabs(app: &mut FolioApp) {
    open_settings_tab_via_ui(app, SettingsTab::Integrations);
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(SETTINGS_AUTO_UPDATE_CHECKBOX_ID))
                .is_err(),
            "Settings > Integrations must not render App updates controls"
        );
        assert!(
            sim.find(iced_test::selector::id(SETTINGS_UPDATE_CHECK_NOW_ID))
                .is_err(),
            "Settings > Integrations must not render Check now"
        );
    }
    click_id_through_view(app, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID)
        .expect("opt into local Firefox archive in Settings > Integrations");
    assert!(app.settings.integrations.local_firefox_archive_enabled);
    click_id_through_view(app, SETTINGS_LOCAL_CHROME_CHECKBOX_ID)
        .expect("opt into local Chrome archive in Settings > Integrations");
    assert!(app.settings.integrations.local_chrome_archive_enabled);

    open_settings_tab_via_ui(app, SettingsTab::Updates);
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(SETTINGS_AUTO_UPDATE_CHECKBOX_ID))
                .is_ok(),
            "AppImage builds must show the automatic update check toggle on Settings > Updates"
        );
        assert!(
            sim.find(iced_test::selector::id(SETTINGS_UPDATE_CHECK_NOW_ID))
                .is_ok(),
            "AppImage builds must show Check now on Settings > Updates"
        );
    }
    click_id_through_view(app, SETTINGS_AUTO_UPDATE_CHECKBOX_ID)
        .expect("toggle auto_check_updates off");
    assert!(!app.settings.integrations.updates.auto_check_updates);
    click_id_through_view(app, SETTINGS_AUTO_UPDATE_CHECKBOX_ID)
        .expect("toggle auto_check_updates back on");
    assert!(app.settings.integrations.updates.auto_check_updates);
    dismiss_overlays_via_ui(app);
}

#[test]
fn layer2_chrome_archive_and_appimage_update_flow_work_through_live_view() {
    use folio_integrations::updater::{
        ReleaseUpdateInfo, SemVer, SignaturePolicy, UpdaterConfig, UpdaterOriginPolicy,
    };

    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );

    // 1. Default state: both local browser archives are opt-in (disabled), and the status-bar
    // update icon is hidden.
    assert!(!app.settings.integrations.local_firefox_archive_enabled);
    assert!(!app.settings.integrations.local_chrome_archive_enabled);
    assert!(app.settings.integrations.updates.auto_check_updates);
    assert!(!app.should_show_status_update_indicator());
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(STATUS_UPDATE_TRIGGER_ID))
            .is_err(),
        "status bar must hide the update icon when no update is available"
    );

    // 2. Configure a writable fake AppImage target. Verify Integrations hosts only browser/sync
    // services (no App updates card), while Settings > Updates hosts the updater controls.
    let fake_appimage = tmp.path().join("Folio-v0.4.0-x86_64.AppImage");
    std::fs::write(&fake_appimage, b"\x7fELF-old-appimage").expect("write fake appimage");
    app.set_appimage_updater_for_tests(Some(UpdaterConfig {
        releases_api_url: "http://127.0.0.1:9/releases/latest".into(),
        current_version: SemVer {
            major: 0,
            minor: 4,
            patch: 0,
            prerelease: None,
        },
        target_arch: "x86_64".into(),
        appimage_path: fake_appimage.clone(),
        origin_policy: UpdaterOriginPolicy::LoopbackMock { port: 9 },
        signature_policy: SignaturePolicy::UnconfiguredFailClosed,
    }));
    verify_settings_integrations_and_updates_tabs(&mut app);

    // 3. Inject an available v0.5.0 release -> quiet status-bar icon appears; clicking opens popover.
    let release = ReleaseUpdateInfo {
        tag_name: "v0.5.0".into(),
        version: SemVer {
            major: 0,
            minor: 5,
            patch: 0,
            prerelease: None,
        },
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.5.0".into(),
        body: "- Added Chromium history sync\n- Added AppImage updater".into(),
        asset_name: "Folio-v0.5.0-x86_64.AppImage".into(),
        asset_url: "http://127.0.0.1:9/Folio-v0.5.0-x86_64.AppImage".into(),
        asset_size: Some(64_000_000),
        checksums_url: Some("http://127.0.0.1:9/SHA256SUMS.txt".into()),
        signature_url: Some("http://127.0.0.1:9/SHA256SUMS.txt.sig".into()),
    };
    app.inject_available_update_for_tests(release.clone());
    ensure_status_hud_visible(&mut app);
    assert!(app.should_show_status_update_indicator());
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(STATUS_UPDATE_TRIGGER_ID))
            .is_ok(),
        "available update must render the quiet status-bar icon trigger"
    );

    click_id_through_view(&mut app, STATUS_UPDATE_TRIGGER_ID)
        .expect("open update popover from status-bar icon");
    assert!(app.is_update_popover_open());
    {
        let mut sim = build_sim(&app);
        for id in [
            UPDATE_POPOVER_ID,
            UPDATE_POPOVER_INSTALL_ID,
            UPDATE_POPOVER_SKIP_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "update popover missing control {id}"
            );
        }
    }

    // Escape dismisses the popover cleanly without skipping the release.
    send_key_through_view(
        &mut app,
        key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
    );
    assert!(!app.is_update_popover_open());
    assert!(app.should_show_status_update_indicator());

    // Clicking Skip hides the status-bar icon and persists skipped_update_version.
    click_id_through_view(&mut app, STATUS_UPDATE_TRIGGER_ID).expect("reopen update popover");
    click_id_through_view(&mut app, UPDATE_POPOVER_SKIP_ID).expect("skip v0.5.0 release");
    assert!(!app.is_update_popover_open());
    assert_eq!(
        app.settings.integrations.updates.skipped_update_version.as_deref(),
        Some("v0.5.0")
    );
    assert!(!app.should_show_status_update_indicator());
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(STATUS_UPDATE_TRIGGER_ID))
            .is_err(),
        "skipping the available release must hide the status-bar update icon"
    );

    // 4. Re-discovering a newer v0.6.0 release resurfaces the icon and reaches ReadyToRestart.
    let mut newer = release;
    newer.tag_name = "v0.6.0".into();
    newer.version.minor = 6;
    app.inject_available_update_for_tests(newer.clone());
    assert!(app.should_show_status_update_indicator());

    let _ = app.update(Message::Update(UpdateAction::InstallFinished {
        seq: 0,
        info: Box::new(newer),
        result: Ok(()),
    }));
    assert!(app.is_update_ready_to_restart());
    click_id_through_view(&mut app, STATUS_UPDATE_TRIGGER_ID)
        .expect("open ready-to-restart popover");
    assert!(
        build_sim(&app)
            .find(iced_test::selector::id(UPDATE_POPOVER_RESTART_ID))
            .is_ok(),
        "ready-to-restart update popover must expose Restart now"
    );
}

fn run_transclusion_view_interaction(
    app: &mut FolioApp,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
) {
    dismiss_overlays_via_ui(app);
    let (pane_id, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 220.0 || cb.height < 140.0 {
        return;
    }
    let before_blocks = app.inspect_ui_state().active_doc_blocks;
    let insert_at = before_blocks.len();
    let dir = TempDir::new().expect("transclusion layer2 tempdir");
    let plain_path = dir.path().join("layer2_plain.md");
    let nested_path = dir.path().join("layer2_nested.md");
    std::fs::write(&plain_path, "# Layer Two\n\nExpanded inline body.").expect("write plain");
    std::fs::write(&nested_path, "Outer\n\n![[layer2_plain.md]]").expect("write nested");

    let p1 = plain_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(p1.clone()))));
    let _ = app.update(Message::InsertBlockType(
        pane_id,
        insert_at,
        BlockType::Transclusion,
    ));
    app.set_transclusion_picker_override_for_tests(None);

    sub_driver.borrow_mut().settle_workers(app);
    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_blocks.get(insert_at..insert_at + 2),
        Some(
            [
                (BlockType::Heading1, "Layer Two".to_owned()),
                (BlockType::Text, "Expanded inline body.".to_owned()),
            ]
            .as_slice()
        ),
        "step {step}: plain target must materialize inline inside parent DocumentBuffer"
    );
    let expanded = snap
        .active_doc_transclusions
        .iter()
        .find(|(idx, _)| *idx == insert_at)
        .and_then(|(_, res)| res.as_ref())
        .expect("step: transclusion must settle via Iced WorkerEvent::WritebackReady");
    assert_eq!(
        expanded,
        &Ok(vec![
            (BlockType::Heading1, "Layer Two".to_owned()),
            (BlockType::Text, "Expanded inline body.".to_owned()),
        ]),
        "step {step}: plain target must expand inline via subscription"
    );

    // Edit directly inside the materialized transcluded paragraph!
    app.type_in_block_at(insert_at + 1, "Expanded inline body.".len(), " Edited.");
    sub_driver.borrow_mut().settle_workers(app);
    let snap_edited = app.inspect_ui_state();
    assert!(
        snap_edited.active_doc_dirty,
        "step {step}: editing inside transclusion must dirty parent"
    );
    assert_eq!(
        snap_edited.active_doc_blocks.get(insert_at + 1),
        Some(&(BlockType::Text, "Expanded inline body. Edited.".to_owned())),
        "step {step}: inline edit inside materialized transclusion must update block text"
    );

    // Drag a single transcluded block outside the transclusion span -> invalid drop, no-op!
    let invalid_gap = if insert_at > 0 { 0 } else { insert_at + 3 };
    if invalid_gap <= snap_edited.active_doc_blocks.len() {
        app.hover_block_drag_at_gap_in_active_pane(&[insert_at], invalid_gap);
        assert_eq!(
            app.active_block_drag_drop_invalid_for_tests(),
            Some(true),
            "step {step}: dragging a transcluded block outside its span must show invalid drop"
        );
        let _ = app.update(Message::BlockDragRelease);
    }

    // Drag the first transcluded block to the end of the transclusion span -> reorders in target!
    app.drag_blocks_to_gap_in_active_pane(&[insert_at], insert_at + 2);
    sub_driver.borrow_mut().settle_workers(app);
    assert_eq!(
        app.inspect_ui_state()
            .active_doc_blocks
            .get(insert_at..insert_at + 2),
        Some(
            [
                (BlockType::Text, "Expanded inline body. Edited.".to_owned()),
                (BlockType::Heading1, "Layer Two".to_owned()),
            ]
            .as_slice()
        ),
        "step {step}: dragging inside transclusion span must reorder blocks in target"
    );

    // Delete one block inside the 2-block transclusion -> deletes only that target block!
    app.select_blocks_in_active_pane(&[insert_at + 1]);
    let _ = app.update(Message::DeleteSelectedBlocks);
    sub_driver.borrow_mut().settle_workers(app);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.get(insert_at),
        Some(&(BlockType::Text, "Expanded inline body. Edited.".to_owned())),
        "step {step}: deleting a subset of blocks in transclusion must keep remaining target blocks"
    );

    // Move cursor outside transclusion (when possible) and run parent Undo -> restores deleted target block!
    if insert_at > 0 {
        app.set_active_cursor_and_mark(DocPos::ZERO, None);
    }
    let _ = app.update(Message::ContextUndo);
    sub_driver.borrow_mut().settle_workers(app);
    assert_eq!(
        app.inspect_ui_state()
            .active_doc_blocks
            .get(insert_at..insert_at + 2),
        Some(
            [
                (BlockType::Text, "Expanded inline body. Edited.".to_owned()),
                (BlockType::Heading1, "Layer Two".to_owned()),
            ]
            .as_slice()
        ),
        "step {step}: parent Undo must restore deleted transcluded block even when cursor moved outside"
    );

    collapse_selection_for_hover_chrome(app);
    let _ = app.render_pane_frame_for_tests(pane_id, cb.width, cb.height);
    let p2 = nested_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(p2.clone()))));
    let change_btn_id = transclusion_change_button_id(insert_at);
    click_id_through_view(app, &change_btn_id)
        .expect("step: clicking upper-right transclusion change button");
    app.set_transclusion_picker_override_for_tests(None);

    sub_driver.borrow_mut().settle_workers(app);
    let snap2 = app.inspect_ui_state();
    let rejected = snap2
        .active_doc_transclusions
        .iter()
        .find(|(idx, _)| *idx == insert_at)
        .and_then(|(_, res)| res.as_ref())
        .expect("step: replaced transclusion must settle via Iced WorkerEvent::WritebackReady");
    assert!(
        matches!(
            rejected,
            Err(folio_core::TransclusionStatus::NestedTransclusion { .. })
        ),
        "step {step}: target containing a transclusion must be rejected as NestedTransclusion, got {rejected:?}"
    );
}

fn run_external_disk_conflict_banner_interaction(
    app: &mut FolioApp,
    paths: &FixturePaths,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    step: usize,
    reload: bool,
) {
    dismiss_overlays_via_ui(app);
    let target_path = match app.inspect_ui_state().active_doc_path {
        Some(p) if p.exists() => p,
        _ => {
            let fallback = paths.fixtures[0].clone();
            let _ = app.open_file_in_focused_pane(fallback.clone());
            sub_driver.borrow_mut().settle_workers(app);
            fallback
        }
    };

    // Dirty the active document first so an external disk change raises the non-blocking banner.
    run_edit_active_doc_and_verify_view(app, step, 0);
    sub_driver.borrow_mut().settle_workers(app);
    assert!(
        app.inspect_ui_state().active_doc_dirty,
        "step {step}: active document must be dirty before triggering external disk conflict"
    );

    let ext_md = format!("# External Conflict {step}\n\nUpdated outside Folio at step {step}.");
    folio_core::atomic_write_bytes(&target_path, ext_md.as_bytes(), None)
        .expect("write external conflict fixture");
    app.notify_external_disk_path_changed(&target_path);
    sub_driver.borrow_mut().settle_workers(app);

    // Banner and both action buttons must be visible and unclipped inside the viewport.
    {
        let mut sim = build_sim(app);
        let banner = sim
            .find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_BANNER_ID))
            .unwrap_or_else(|e| {
                panic!("step {step}: expected external disk conflict banner in view tree: {e:?}")
            })
            .bounds();
        let reload_btn = sim
            .find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_RELOAD_ID))
            .unwrap_or_else(|e| {
                panic!("step {step}: expected Reload button in conflict banner: {e:?}")
            })
            .bounds();
        let keep_btn = sim
            .find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_KEEP_ID))
            .unwrap_or_else(|e| {
                panic!("step {step}: expected Keep button in conflict banner: {e:?}")
            })
            .bounds();
        assert!(banner.width > 120.0 && banner.height >= 24.0 && banner.height <= 64.0);
        assert!(reload_btn.width > 40.0 && keep_btn.width > 40.0);
        assert!(banner.x >= 0.0 && banner.x + banner.width <= SIM_VIEWPORT.width + 1.0);
    }

    // Banner must be strictly non-blocking: typing in the editor still succeeds while visible.
    run_edit_active_doc_and_verify_view(app, step, 0);

    let btn_id = if reload {
        EXTERNAL_DISK_CONFLICT_RELOAD_ID
    } else {
        EXTERNAL_DISK_CONFLICT_KEEP_ID
    };
    click_id_through_view(app, btn_id).expect("click conflict banner resolution button");
    sub_driver.borrow_mut().settle_workers(app);

    assert!(
        app.active_doc_external_disk_conflict().is_none(),
        "step {step}: resolving conflict banner must clear active_doc_external_disk_conflict"
    );
    let mut sim_after = build_sim(app);
    assert!(
        sim_after
            .find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_BANNER_ID))
            .is_err(),
        "step {step}: conflict banner must disappear after clicking {btn_id}"
    );
    if reload {
        let snap = app.inspect_ui_state();
        assert!(!snap.active_doc_dirty, "step {step}: Reload must clear dirty flag");
        assert_eq!(
            snap.active_doc_blocks,
            vec![
                (BlockType::Heading1, format!("External Conflict {step}")),
                (
                    BlockType::Text,
                    format!("Updated outside Folio at step {step}.")
                ),
            ]
        );
    }
}

#[test]
fn layer2_external_disk_conflict_banner_is_non_blocking_and_resolves_via_ui() {
    ensure_cpu_simulator_backend();
    let dir = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(dir.path(), false);
    let rt = IcedSubscriptionDriver::build_runtime();
    let sub_driver = RefCell::new(IcedSubscriptionDriver::new(&rt));
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );
    sub_driver.borrow_mut().settle_workers(&mut app);

    // 1. Keep my edits keeps local changes and dismisses banner for that external hash.
    run_external_disk_conflict_banner_interaction(&mut app, &paths, &sub_driver, 1, false);
    assert!(app.inspect_ui_state().active_doc_dirty);

    // 2. Writing a newer external revision re-alerts, and Reload from disk restores disk content.
    run_external_disk_conflict_banner_interaction(&mut app, &paths, &sub_driver, 2, true);
    assert!(!app.inspect_ui_state().active_doc_dirty);
}

#[test]
fn workbench_toggle_borderless_sheet_and_live_motion_lifecycle() {
    ensure_cpu_simulator_backend();
    let dir = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(dir.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );
    app.set_motion_instant_mode(false);

    // 1. Focus mode boots settled with both sidebars closed and zero active animation frames.
    assert!(!app.settings.panels.outline_open);
    assert!(!app.settings.panels.right_panel_open);
    assert!(!app.motion_clock().has_active());
    assert_eq!(app.motion_clock().workbench_sheet.value(), 0.0);

    // 2. Clicking the single titlebar Workbench button opens both sidebars and starts motion.
    click_id_through_view(&mut app, TITLEBAR_WORKBENCH_ID).expect("click titlebar Workbench");
    assert!(app.settings.panels.outline_open);
    assert!(app.settings.panels.right_panel_open);
    assert!(app.motion_clock().has_active());

    // Mid-flight step renders smoothly through intermediate clipped width & sheet progress.
    assert!(app.step_motion_ms(48.0));
    let mid_left = app.motion_clock().left_sidebar.value();
    let mid_sheet = app.motion_clock().workbench_sheet.value();
    assert!(
        mid_left > 0.05 && mid_left < 0.99,
        "expected mid-flight left sidebar, got {mid_left}"
    );
    assert!(
        mid_sheet > 0.05 && mid_sheet < 0.99,
        "expected mid-flight sheet, got {mid_sheet}"
    );
    drop(build_sim(&app));

    // Stepping past duration settles to 1.0 with zero idle CPU (`has_active() == false`).
    for _ in 0..16 {
        let _ = app.step_motion_ms(16.0);
    }
    assert_eq!(app.motion_clock().left_sidebar.value(), 1.0);
    assert_eq!(app.motion_clock().right_sidebar.value(), 1.0);
    assert_eq!(app.motion_clock().workbench_sheet.value(), 1.0);
    assert!(!app.motion_clock().has_active());

    // 3. Ctrl+Shift+B toggles back to Focus mode through GlobalShortcutLayer.
    let ctrl_shift = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;
    send_key_through_view(
        &mut app,
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("B".into()),
            modified_key: keyboard::Key::Character("B".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyB),
            location: keyboard::Location::Standard,
            modifiers: ctrl_shift,
            text: None,
            repeat: false,
        }),
    );
    assert!(!app.settings.panels.outline_open && !app.settings.panels.right_panel_open);
    assert!(app.motion_clock().has_active());
    for _ in 0..16 {
        let _ = app.step_motion_ms(16.0);
    }
    assert_eq!(app.motion_clock().workbench_sheet.value(), 0.0);
    assert!(!app.motion_clock().has_active());

    // 4. Enabling Reduce motion in Settings > Writing snaps Workbench transitions immediately.
    open_settings_tab_via_ui(&mut app, SettingsTab::Writing);
    click_id_through_view(&mut app, SETTINGS_REDUCE_MOTION_ID).expect("toggle Reduce motion");
    assert!(app.settings.writing.reduce_motion);
    dismiss_overlays_via_ui(&mut app);
    click_id_through_view(&mut app, TITLEBAR_WORKBENCH_ID)
        .expect("reopen Workbench with reduce motion");
    assert!(app.settings.panels.outline_open && app.settings.panels.right_panel_open);
    assert_eq!(app.motion_clock().workbench_sheet.value(), 1.0);
    assert!(
        !app.motion_clock().has_active(),
        "Reduce motion must snap spatial Workbench transitions without subscribing frames"
    );
}

/// Types `/` into a fresh empty paragraph and checks the unified non-fullscreen "Turn into"
/// popup: bare `/` shows the shared 2-column grid with `Heading ▾`, `Alert ▾`, and `Script ▾`
/// dropdowns; picking `Heading 1` from the Heading dropdown converts the block (keeping its
/// durable `BlockId`); Escape closes the popup while leaving `/` in the paragraph.
fn run_slash_popup(app: &mut FolioApp, step: usize, click_row: bool) {
    dismiss_overlays_via_ui(app);
    let pid = app.workspace.focused_pane;
    let target = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pid, target, BlockType::Text));
    app.set_active_cursor_and_mark(DocPos::new(target, 0), None);
    let id_before = app.inspect_ui_state().active_doc_block_ids[target];
    app.dispatch_editor_key_stroke(KeyStroke::plain('/'));

    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "step {step}: typing `/` into an empty paragraph must open the slash popup"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID))
                .is_ok(),
            "step {step}: {AUTOCOMPLETE_POPUP_ID} must render the slash popup"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-heading"))
                .is_ok(),
            "step {step}: bare `/` popup must show the unified Heading dropdown tile"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-alert"))
                .is_ok(),
            "step {step}: bare `/` popup must show the unified Alert dropdown tile"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-script"))
                .is_ok(),
            "step {step}: bare `/` popup must show the unified Script dropdown tile"
        );
    }
    if click_row {
        let msgs: Vec<Message> = {
            let mut sim = build_sim(app);
            let _ = sim
                .click(iced_test::selector::id("block-picker-group-heading"))
                .unwrap_or_else(|e| {
                    panic!("step {step}: Heading dropdown tile not clickable in slash popup: {e:?}")
                });
            let _ = sim
                .click("Heading 1")
                .unwrap_or_else(|e| panic!("step {step}: Heading 1 option not clickable: {e:?}"));
            sim.into_messages().collect()
        };
        apply_messages(app, msgs);
        let after = app.inspect_ui_state();
        assert_eq!(
            after.active_doc_blocks[target],
            (BlockType::Heading1, String::new()),
            "step {step}: picking Heading 1 from the unified slash popup must turn the paragraph into Heading 1"
        );
        assert_eq!(
            after.active_doc_block_ids[target], id_before,
            "step {step}: slash conversion must preserve the durable BlockId"
        );
        assert!(app.active_autocomplete_snapshot().is_none());
    } else {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
        assert!(
            app.active_autocomplete_snapshot().is_none(),
            "step {step}: Escape must close the slash popup"
        );
        assert!(
            build_sim(app)
                .find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID))
                .is_err(),
            "step {step}: {AUTOCOMPLETE_POPUP_ID} must disappear after Escape"
        );
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks[target],
            (BlockType::Text, "/".to_owned()),
            "step {step}: Escape leaves the typed `/` in the paragraph"
        );
    }
}

/// Sends `Ctrl+/` in CUA mode through the live view, verifying the unified non-fullscreen
/// Turn-into picker renders the 2-column grid + dropdowns and fuzzy-converts or dismisses cleanly.
fn run_convert_picker_popup(app: &mut FolioApp, step: usize, accept: bool) {
    dismiss_overlays_via_ui(app);
    if app.settings.keymap_mode != KeymapMode::Cua {
        return;
    }
    let pid = app.workspace.focused_pane;
    let target = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pid, target, BlockType::Text));
    app.set_active_cursor_and_mark(DocPos::new(target, 0), None);
    let id_before = app.inspect_ui_state().active_doc_block_ids[target];

    let ctrl_slash = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("/".into()),
        modified_key: keyboard::Key::Character("/".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Slash),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: false,
    });
    send_key_through_view(app, ctrl_slash);
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find("Turn into").is_ok(),
            "step {step}: Ctrl+/ must open the non-fullscreen Turn into picker"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-heading"))
                .is_ok(),
            "step {step}: Ctrl+/ picker must render the unified Heading dropdown tile"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-alert"))
                .is_ok(),
            "step {step}: Ctrl+/ picker must render the unified Alert dropdown tile"
        );
        assert!(
            sim.find(iced_test::selector::id("block-picker-group-script"))
                .is_ok(),
            "step {step}: Ctrl+/ picker must render the unified Script dropdown tile"
        );
    }
    if accept {
        let _ = app.update(Message::BlockPickerQueryChanged("quote".into()));
        let _ = app.update(Message::BlockPickerSubmit);
        let after = app.inspect_ui_state();
        assert_eq!(
            after.active_doc_blocks[target].0,
            BlockType::Quote,
            "step {step}: fuzzy-searching 'quote' in Ctrl+/ picker must convert block to Quote"
        );
        assert_eq!(
            after.active_doc_block_ids[target], id_before,
            "step {step}: Ctrl+/ conversion must preserve durable BlockId"
        );
    } else {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks[target].0,
            BlockType::Text,
            "step {step}: Escape must close Ctrl+/ picker without changing block type"
        );
    }
}

/// Switches keymap to WordStar via Settings -> Writing, holds Ctrl past the 180 ms dwell, verifies
/// the perimeter rails render, and clicks the Bold Action Deck button directly through the view.
fn run_wordstar_hud_and_mouse_action(app: &mut FolioApp, step: usize) {
    dismiss_overlays_via_ui(app);
    let prev_mode = app.settings.keymap_mode;
    let _ = app.update(Message::SetKeymap(KeymapMode::WordStar));
    let pid = app.workspace.focused_pane;
    let target = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pid, target, BlockType::Text));
    app.type_in_block_at(target, 0, "WordStar click test");
    app.set_active_cursor_and_mark(DocPos::new(target, 8), Some(DocPos::new(target, 0)));
    let _ = app.update(Message::WordStarCtrlChanged(false));
    let id_before = app.inspect_ui_state().active_doc_block_ids[target];

    // Stage 1: selection alone reveals the Blue selection verbs rail between blocks (no CUA bar,
    // no Teal deck yet) and clicking Bold works immediately.
    let msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(
                folio_ui::app::SELECTION_LINK_BUTTON_ID
            ))
            .is_err(),
            "step {step}: WordStar mode must not show the floating CUA selection toolbar"
        );
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_HUD_RAILS_ID))
                .is_ok(),
            "step {step}: active selection in WordStar mode must reveal the Blue selection rail"
        );
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_PASTE_ID))
                .is_err(),
            "step {step}: Teal Action Deck must wait until Ctrl dwell fills in the full HUD"
        );
        let _ = sim
            .click(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_BOLD_ID))
            .unwrap_or_else(|e| panic!("step {step}: Bold Action Deck button not clickable: {e:?}"));
        sim.into_messages().collect()
    };
    apply_messages(app, msgs);
    let after = app.inspect_ui_state();
    assert!(
        after.active_doc_blocks[target].1.contains("**WordStar**"),
        "step {step}: clicking Bold on WordStar selection rail must bold selected text"
    );
    assert_eq!(
        after.active_doc_block_ids[target], id_before,
        "step {step}: WordStar selection rail format must preserve BlockId"
    );

    // Stage 2: holding Ctrl past dwell fills in the remaining rails & Teal Action Deck, and
    // clicking [N] New… opens the Insert Block picker targeting right below `target`.
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let epoch = app.wordstar_dwell_epoch();
    let _ = app.update(Message::WordStarDwellTimeout(epoch));
    let insert_click_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(folio_ui::WORDSTAR_SLOT_PASTE_ID))
                .is_ok(),
            "step {step}: Ctrl dwell must fill in the Teal Action Deck"
        );
        let _ = sim
            .click(iced_test::selector::id(
                folio_ui::WORDSTAR_SLOT_INSERT_BELOW_ID,
            ))
            .unwrap_or_else(|e| {
                panic!("step {step}: [N] New… button on Teal Action Deck not clickable: {e:?}")
            });
        sim.into_messages().collect()
    };
    apply_messages(app, insert_click_msgs);
    assert!(
        !app.is_editor_focused(),
        "step {step}: clicking [N] New… must move focus to the Insert Block picker search input"
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find(iced_test::selector::id(
                folio_ui::block_picker::INSERT_PICKER_SEARCH_ID
            ))
            .is_ok(),
            "step {step}: clicking [N] New… must render the Insert Block picker"
        );
    }
    let _ = app.update(Message::BlockPickerQueryChanged("quote".to_owned()));
    let _ = app.update(Message::BlockPickerSubmit);
    let after_insert = app.inspect_ui_state();
    assert!(
        app.is_editor_focused(),
        "step {step}: submitting the Insert Block picker from [N] New… must refocus the editor"
    );
    assert_eq!(
        after_insert.active_doc_block_ids[target], id_before,
        "step {step}: inserting below via [N] New… must preserve the focused block's BlockId"
    );
    assert_eq!(
        after_insert.active_doc_blocks[target + 1].0,
        BlockType::Quote,
        "step {step}: submitting Quote from [N] New… must insert a Quote block right below target"
    );
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(target + 1, 0)),
        "step {step}: submitting from [N] New… must focus the newly inserted block right below target"
    );
    let _ = app.update(Message::WordStarCtrlChanged(false));
    let _ = app.update(Message::SetKeymap(prev_mode));
}

#[test]
fn layer2_wordstar_selection_unsaved_cancel_then_hover_insert_bar_stays_clickable() {
    let interactions = vec![
        ViewInteraction::ClickWritingControl(8),
        ViewInteraction::EditSelectionLinkWithShiftAndColon,
        ViewInteraction::AutosaveAndUnsavedDialog {
            cancel_via_escape: false,
        },
        ViewInteraction::InsertBlockViaEdgeBar { top_edge: false },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_touch_controls_and_canvas_works_in_three_way_stacked_split() {
    let interactions = vec![
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Top,
        },
        ViewInteraction::DragSecondTabOntoDropZone {
            target_pane_slot: 0,
            zone: SimDropZone::Bottom,
        },
        ViewInteraction::TouchControlsAndCanvas,
    ];
    replay_layer2_interactions(&interactions);
}

fn drag_select_single_visible_block_in_layer2(
    app: &mut FolioApp,
    pid: PaneId,
    vp: Size,
    block_idx: usize,
) {
    let _ = app.update(Message::JumpToBlock(block_idx));
    // First pump converges newly inserted / transcluded block heights in DocumentBuffer;
    // second render reads exact post-convergence block_rects matching hit_test_pos_in_tab.
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let _ = app.update(Message::JumpToBlock(block_idx));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let frame = app
        .render_pane_frame(pid, vp.width, vp.height)
        .expect("render pane frame for single-block drag");
    let br = frame
        .block_rects
        .iter()
        .copied()
        .find(|r| r.block_idx == block_idx)
        .unwrap_or_else(|| panic!("expected visible block {block_idx} after JumpToBlock"));
    let start_y = (br.y + 4.0).clamp(18.0, (vp.height - 18.0).max(18.0));
    let end_y = (br.y + br.height - 4.0).clamp(start_y, (vp.height - 18.0).max(start_y));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: br.x,
        local_y: start_y,
        viewport_width: vp.width,
    }));
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: br.x + br.width - 2.0,
        local_y: end_y,
        viewport_width: vp.width,
        viewport_height: vp.height,
        window_pos: Point::new(br.x + br.width - 2.0, end_y + 40.0),
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pid.0,
    }));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
}

fn assert_ids_in_viewport(app: &FolioApp, step: usize, ids: &[&'static str]) {
    let mut sim = build_sim(app);
    for &id in ids {
        let bounds = sim
            .find(iced_test::selector::id(id))
            .unwrap_or_else(|e| panic!("step {step}: missing {id:?}: {e:?}"))
            .bounds();
        assert!(
            bounds.x >= 0.0
                && bounds.y >= 0.0
                && bounds.x + bounds.width <= SIM_VIEWPORT.width + 1.0
                && bounds.y + bounds.height <= SIM_VIEWPORT.height + 1.0,
            "step {step}: control {id:?} clipped outside viewport: {bounds:?}"
        );
    }
}

fn touch_select_single_visible_block_in_layer2(
    app: &mut FolioApp,
    pid: PaneId,
    vp: Size,
    block_idx: usize,
) {
    let _ = app.update(Message::JumpToBlock(block_idx));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let br = app
        .render_pane_frame(pid, vp.width, vp.height)
        .expect("render pane frame")
        .block_rects
        .into_iter()
        .find(|r| r.block_idx == block_idx)
        .expect("target block visible for touch triple-tap");
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: br.x + 24.0,
        local_y: br.y + 10.0,
        viewport_width: vp.width,
        tap_streak: 3,
    }));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
}

fn verify_bubble_b_controls_and_menu_dedup(
    app: &mut FolioApp,
    step: usize,
    pid: PaneId,
    vp: Size,
    insert_idx: usize,
) {
    // 1. Desktop mouse drag promotes selected_blocks WITHOUT showing Bubble B.
    drag_select_single_visible_block_in_layer2(app, pid, vp, insert_idx);
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "step {step}: full text drag of 1 block must promote to whole-block selection"
    );
    assert!(
        build_sim(app)
            .find(iced_test::selector::id(MULTI_BLOCK_SELECTION_PILL_ID))
            .is_err(),
        "step {step}: wide desktop mouse drag must NOT show floating Bubble B"
    );

    // 2. Touch triple-tap activates touch mode and surfaces Bubble B with homologous slots.
    touch_select_single_visible_block_in_layer2(app, pid, vp, insert_idx);
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "step {step}: touch triple-tap must promote to whole-block selection"
    );
    assert_ids_in_viewport(
        app,
        step,
        &[
            MULTI_BLOCK_SELECTION_PILL_ID,
            MULTI_BLOCK_GRIPPER_ID,
            BLOCK_BUBBLE_COPY_ID,
            BLOCK_BUBBLE_CUT_ID,
            BLOCK_BUBBLE_DELETE_ID,
            BLOCK_INSERT_BOTTOM_BUTTON_ID,
        ],
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find("1 block").is_err(),
            "step {step}: Bubble B must not render the removed '1 block' badge"
        );
        assert!(
            sim.find(iced_test::selector::id("block-bubble-duplicate")).is_err(),
            "step {step}: Bubble B must not render the removed Duplicate button"
        );
        let grip = sim.find(iced_test::selector::id(MULTI_BLOCK_GRIPPER_ID)).expect("grip").bounds();
        let copy = sim.find(iced_test::selector::id(BLOCK_BUBBLE_COPY_ID)).expect("copy").bounds();
        let cut = sim.find(iced_test::selector::id(BLOCK_BUBBLE_CUT_ID)).expect("cut").bounds();
        let del = sim.find(iced_test::selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        let ins = sim.find(iced_test::selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).expect("insert").bounds();
        assert!(
            grip.x < copy.x && copy.x < cut.x && cut.x < del.x && del.x < ins.x,
            "step {step}: Bubble B homologous slot order grip < copy < cut < delete < insert violated"
        );
        if app.clipboard_kind().shows_inline_paste() {
            let paste = sim
                .find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID))
                .expect("Bubble B inline paste when clipboard holds Text")
                .bounds();
            assert!(
                cut.x < paste.x && paste.x < del.x,
                "step {step}: Bubble B inline paste must sit between Cut and Delete"
            );
        }
    }

    // Inline text Copy -> Bubble B surfaces inline Paste in the 3rd clipboard slot (between Cut and Delete).
    app.set_active_cursor_and_mark(DocPos::new(insert_idx, 7), Some(DocPos::new(insert_idx, 0)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    click_id_through_view(app, SELECTION_COPY_BUTTON_ID).expect("click Bubble C Copy");
    touch_select_single_visible_block_in_layer2(app, pid, vp, insert_idx);
    {
        let mut sim = build_sim(app);
        let cut = sim.find(iced_test::selector::id(BLOCK_BUBBLE_CUT_ID)).expect("cut").bounds();
        let paste = sim
            .find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID))
            .expect("Bubble B inline paste with Text clipboard")
            .bounds();
        let del = sim.find(iced_test::selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        assert!(
            cut.x < paste.x && paste.x < del.x,
            "step {step}: Bubble B inline paste must sit strictly between Cut and Delete"
        );
        assert!(
            sim.find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err(),
            "step {step}: Bubble B must not show Paste blocks below when clipboard holds Text"
        );
    }

    // Whole-block Copy -> Bubble B surfaces badged Paste blocks below in the 3rd clipboard slot
    // (between Cut and Delete), and Bubble C also surfaces Paste blocks below between Cut and Bold.
    click_id_through_view(app, BLOCK_BUBBLE_COPY_ID).expect("click Bubble B Copy");
    app.set_active_cursor_and_mark(DocPos::new(insert_idx, 7), Some(DocPos::new(insert_idx, 0)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = build_sim(app);
        let copy = sim.find(iced_test::selector::id(SELECTION_COPY_BUTTON_ID)).expect("Bubble C copy").bounds();
        let cut = sim.find(iced_test::selector::id(SELECTION_CUT_BUTTON_ID)).expect("Bubble C cut").bounds();
        let paste = sim
            .find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Bubble C Paste blocks below with Blocks clipboard")
            .bounds();
        let bold = sim.find(iced_test::selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bubble C bold").bounds();
        assert!(
            copy.x < cut.x && cut.x < paste.x && paste.x < bold.x,
            "step {step}: Bubble C homologous slot order Copy < Cut < PasteBlocks < Bold violated"
        );
        assert!(
            sim.find(iced_test::selector::id(SELECTION_PASTE_BUTTON_ID)).is_err(),
            "step {step}: Bubble C must hide inline Paste when clipboard holds Blocks"
        );
    }

    touch_select_single_visible_block_in_layer2(app, pid, vp, insert_idx);
    {
        let mut sim = build_sim(app);
        let cut = sim.find(iced_test::selector::id(BLOCK_BUBBLE_CUT_ID)).expect("cut").bounds();
        let paste = sim
            .find(iced_test::selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Bubble B Paste blocks below")
            .bounds();
        let del = sim.find(iced_test::selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        assert!(
            cut.x < paste.x && paste.x < del.x,
            "step {step}: Bubble B Paste blocks below must sit strictly between Cut and Delete"
        );
        assert!(sim.find("1").is_ok(), "step {step}: Paste blocks below must show badge '1'");
    }
    assert_bubble_b_block_menu_dedup(app, step);
}
fn assert_bubble_b_block_menu_dedup(app: &mut FolioApp, step: usize) {
    let grip_pt = build_sim(app)
        .find(iced_test::selector::id(MULTI_BLOCK_GRIPPER_ID))
        .expect("Bubble B gripper")
        .bounds()
        .center();
    let grip_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        sim.point_at(grip_pt);
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    apply_messages(app, grip_msgs);
    {
        let mut sim = build_sim(app);
        assert!(sim.find(iced_test::selector::id(BLOCK_MENU_FLAG_TODO_ID)).is_ok());
        assert!(sim.find("Turn into").is_ok());
        assert!(
            sim.find("Duplicate").is_err(),
            "step {step}: BlockMenu must never render Duplicate"
        );
        for dup in [
            BLOCK_MENU_COPY_ID,
            BLOCK_MENU_CUT_ID,
            "block-menu-duplicate",
            BLOCK_MENU_DELETE_ID,
            BLOCK_MENU_PASTE_BELOW_ID,
        ] {
            assert!(
                sim.find(iced_test::selector::id(dup)).is_err(),
                "step {step}: BlockMenu opened from Bubble B must omit duplicate button {dup:?}"
            );
        }
    }
    dismiss_overlays_via_ui(app);
}

fn exercise_delete_confirm_flow(
    app: &mut FolioApp,
    step: usize,
    count_before_delete: usize,
    confirm_delete: bool,
    dont_ask_again: bool,
) {
    let confirm_enabled = app.settings.confirmations.confirm_block_delete;
    click_id_through_view(app, BLOCK_BUBBLE_DELETE_ID).expect("click Bubble B Delete");
    if !confirm_enabled {
        assert!(!app.is_delete_blocks_confirm_open());
        assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), count_before_delete - 1);
        return;
    }
    assert!(app.is_delete_blocks_confirm_open());
    assert!(build_sim(app).find("Delete block?").is_ok());
    assert_ids_in_viewport(
        app,
        step,
        &[
            CONFIRM_DELETE_BLOCKS_MODAL_ID,
            CONFIRM_DELETE_BLOCKS_DONT_ASK_ID,
            CONFIRM_DELETE_BLOCKS_CANCEL_ID,
            CONFIRM_DELETE_BLOCKS_CONFIRM_ID,
        ],
    );
    if dont_ask_again {
        click_id_through_view(app, CONFIRM_DELETE_BLOCKS_DONT_ASK_ID)
            .expect("check Don't ask again");
    }
    if confirm_delete {
        click_id_through_view(app, CONFIRM_DELETE_BLOCKS_CONFIRM_ID)
            .expect("confirm block delete");
        assert!(!app.is_delete_blocks_confirm_open());
        assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), count_before_delete - 1);
        assert_eq!(app.settings.confirmations.confirm_block_delete, !dont_ask_again);
    } else {
        click_id_through_view(app, CONFIRM_DELETE_BLOCKS_CANCEL_ID).expect("cancel block delete");
        assert!(!app.is_delete_blocks_confirm_open());
        assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), count_before_delete);
        assert_eq!(app.active_selected_block_count(), 1);
        assert!(app.settings.confirmations.confirm_block_delete);
    }
}

fn run_unified_block_bubble_and_delete_confirm(
    app: &mut FolioApp,
    step: usize,
    confirm_delete: bool,
    dont_ask_again: bool,
) {
    dismiss_overlays_via_ui(app);
    let (pid, cb) = ensure_wide_focused_canvas_for_popup(app);
    if cb.width < 260.0 || cb.height < 120.0 {
        return;
    }
    let vp = Size::new(cb.width, cb.height);
    let prev_keymap = app.settings.keymap_mode;
    if prev_keymap == KeymapMode::WordStar {
        let _ = app.update(Message::SetKeymap(KeymapMode::Cua));
    }

    let insert_at = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pid, insert_at, BlockType::Text));
    let insert_idx = app
        .active_tab_cursor_and_mark()
        .map_or(insert_at, |(c, _)| c.block);
    app.type_in_block_at(insert_idx, 0, "Unified bubble target block");
    let count_before_delete = app.inspect_ui_state().active_doc_blocks.len();

    verify_bubble_b_controls_and_menu_dedup(app, step, pid, vp, insert_idx);
    touch_select_single_visible_block_in_layer2(app, pid, vp, insert_idx);
    exercise_delete_confirm_flow(app, step, count_before_delete, confirm_delete, dont_ask_again);
    restore_desktop_pointer_mode(app, pid, vp.width);

    if prev_keymap == KeymapMode::WordStar {
        let _ = app.update(Message::SetKeymap(KeymapMode::WordStar));
    }
}

#[test]
fn layer2_unified_block_bubble_and_delete_confirm_flows() {
    let interactions = vec![
        ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
            confirm_delete: false,
            dont_ask_again: false,
        },
        ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
            confirm_delete: true,
            dont_ask_again: true,
        },
        ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
            confirm_delete: true,
            dont_ask_again: false,
        },
        ViewInteraction::ClickWritingControl(9),
        ViewInteraction::UnifiedBlockBubbleAndDeleteConfirm {
            confirm_delete: true,
            dont_ask_again: false,
        },
    ];
    replay_layer2_interactions(&interactions);
}

#[test]
fn layer2_mobile_bottom_bar_undo_redo_and_mobile_integrations() {
    ensure_cpu_simulator_backend();
    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );
    app.set_motion_instant_mode(true);
    app.set_local_browser_archive_supported_for_tests(Some(false));

    // Desktop 1280x800: top chrome bar without mobile Undo/Redo buttons.
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), SIM_VIEWPORT, app.view());
        let ws = sim
            .find(iced_test::selector::id("workspace-root"))
            .expect("workspace-root")
            .bounds();
        let file = sim
            .find(iced_test::selector::id(TITLEBAR_FILE_MENU_ID))
            .expect("file menu button")
            .bounds();
        assert!(file.y < ws.y, "desktop bar must sit above workspace-root");
        assert!(sim.find(iced_test::selector::id(TITLEBAR_UNDO_ID)).is_err());
        assert!(sim.find(iced_test::selector::id(TITLEBAR_REDO_ID)).is_err());
    }

    // Phone 375x812: bottom chrome bar with Undo/Redo executing real undo/redo via clicks.
    let phone_vp = Size::new(375.0, 812.0);
    let _ = app.update(Message::WindowResized(phone_vp));
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);
    let orig_blocks = app.inspect_ui_state().active_doc_blocks.clone();
    app.type_in_block_at(0, 0, "Mobile ");
    let edited_blocks = app.inspect_ui_state().active_doc_blocks.clone();
    assert_ne!(edited_blocks, orig_blocks);

    let click_phone_id = |app: &mut FolioApp, id: &str| {
        let msgs = {
            let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
            let b = sim
                .find(iced_test::selector::id(id.to_owned()))
                .unwrap_or_else(|e| panic!("missing {id:?} on phone: {e:?}"))
                .bounds();
            sim.point_at(b.center());
            let _ = sim.simulate(iced_test::simulator::click());
            sim.into_messages().collect::<Vec<_>>()
        };
        apply_messages(app, msgs)
    };

    {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        let ws = sim
            .find(iced_test::selector::id("workspace-root"))
            .expect("workspace-root")
            .bounds();
        let file = sim
            .find(iced_test::selector::id(TITLEBAR_FILE_MENU_ID))
            .expect("file menu button")
            .bounds();
        assert!(file.y >= ws.y + ws.height - 1.0, "phone bar must sit at bottom");
    }

    assert!(click_phone_id(&mut app, TITLEBAR_UNDO_ID) > 0);
    assert_eq!(app.inspect_ui_state().active_doc_blocks, orig_blocks);
    assert!(click_phone_id(&mut app, TITLEBAR_REDO_ID) > 0);
    assert_eq!(app.inspect_ui_state().active_doc_blocks, edited_blocks);

    // File menu opens upward above the bottom bar.
    assert!(click_phone_id(&mut app, TITLEBAR_FILE_MENU_ID) > 0);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        let file = sim
            .find(iced_test::selector::id(TITLEBAR_FILE_MENU_ID))
            .expect("file menu button")
            .bounds();
        let meta = sim
            .find("Title Page & Metadata")
            .expect("file menu bottom row")
            .bounds();
        assert!(meta.y + meta.height <= file.y + 1.0);
    }
    let _ = app.update(Message::CloseFileMenu);

    // Settings > Integrations hides local browser checkboxes on mobile while keeping sync/publish.
    assert!(click_phone_id(&mut app, "titlebar-toggle-settings") > 0);
    assert!(click_phone_id(&mut app, SETTINGS_NAV_INTEGRATIONS_ID) > 0);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        assert!(sim.find(iced_test::selector::id(SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID)).is_err());
        assert!(sim.find(iced_test::selector::id(SETTINGS_LOCAL_CHROME_CHECKBOX_ID)).is_err());
        assert!(sim.find(iced_test::selector::id(SETTINGS_FIREFOX_SIGNIN_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(SETTINGS_ATPROTO_SIGNIN_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(SETTINGS_SUBSTACK_CONNECT_ID)).is_ok());
    }
}

#[test]
fn l2_settings_theme_dropdown_lists_all_six_options_and_follows_system_appearance() {
    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );

    open_settings_tab_via_ui(&mut app, SettingsTab::Typography);
    {
        let mut sim = build_sim(&app);
        let trigger = sim
            .click(iced_test::selector::id("settings-theme"))
            .expect("theme dropdown trigger must exist")
            .bounds();
        for label in [
            "System (Light / Dark Ink)",
            "System (Light / OLED Black)",
            "Paper Light",
            "Warm Sepia",
            "Dark Ink",
            "OLED Black",
        ] {
            let opt = sim
                .find(DropdownOptionSelector::control(label, trigger))
                .unwrap_or_else(|e| panic!("missing theme option {label:?}: {e:?}"));
            assert!(
                opt.width > 0.0 && opt.x >= 0.0 && opt.x + opt.width <= 1280.0,
                "theme option {label:?} clipped outside viewport: {opt:?}"
            );
        }
    }

    select_dropdown_option_through_view(
        &mut app,
        "settings-theme",
        "System (Light / OLED Black)",
        false,
    );
    assert_eq!(app.settings.theme, ThemePreference::SystemOled);
    assert_eq!(app.active_theme(), PaperTheme::PaperLight);

    let _ = app.update(Message::SystemAppearanceChanged(SystemAppearance::Dark));
    assert_eq!(app.settings.theme, ThemePreference::SystemOled);
    assert_eq!(app.active_theme(), PaperTheme::OledBlack);
    {
        let mut sim = build_sim(&app);
        assert!(sim.find("System (Light / OLED Black)").is_ok());
    }

    select_dropdown_option_through_view(
        &mut app,
        "settings-theme",
        "System (Light / Dark Ink)",
        false,
    );
    assert_eq!(app.settings.theme, ThemePreference::SystemDark);
    assert_eq!(app.active_theme(), PaperTheme::DarkInk);

    let _ = app.update(Message::SystemAppearanceChanged(SystemAppearance::Light));
    assert_eq!(app.settings.theme, ThemePreference::SystemDark);
    assert_eq!(app.active_theme(), PaperTheme::PaperLight);
}

#[test]
fn l2_high_dpi_phone_scales_buttons_and_bubbles_while_desktop_stays_invariant() {
    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );
    let base_font_px = app.typo.font_size_px;

    // 1. Desktop 1280x800: stays in compact Desktop density across 1.0x and 2.0x HiDPI.
    let desktop_vp = SIM_VIEWPORT;
    let _ = app.update(Message::WindowResized(desktop_vp));
    let _ = app.update(Message::WindowScaleFactorObserved(1.0));
    let _ = app.pump_focused_pane_frame(desktop_vp.width, desktop_vp.height);
    assert_eq!(
        app.responsive_metrics().touch_density,
        folio_ui::ChromeTouchDensity::Desktop
    );
    let desk_1x_settings = {
        let mut sim = Simulator::with_size(IcedSettings::default(), desktop_vp, app.view());
        sim.find(iced_test::selector::id("titlebar-toggle-settings"))
            .expect("desktop settings 1x")
            .bounds()
    };
    let _ = app.update(Message::WindowScaleFactorObserved(2.0));
    assert_eq!(
        app.responsive_metrics().touch_density,
        folio_ui::ChromeTouchDensity::Desktop
    );
    let desk_2x_settings = {
        let mut sim = Simulator::with_size(IcedSettings::default(), desktop_vp, app.view());
        sim.find(iced_test::selector::id("titlebar-toggle-settings"))
            .expect("desktop settings 2x")
            .bounds()
    };
    assert!(
        (desk_2x_settings.width - desk_1x_settings.width).abs() < 0.5
            && (desk_2x_settings.height - desk_1x_settings.height).abs() < 0.5
            && desk_2x_settings.height < 40.0,
        "desktop HiDPI must stay compact: 1x={desk_1x_settings:?}, 2x={desk_2x_settings:?}"
    );

    // 2. Pixel 8 logical viewport (411x914): document title moves to slim top strip and every
    //    bottom-bar button and floating bubble button reaches Android's 48 x 48 dp minimum.
    let pixel8_vp = Size::new(411.0, 914.0);
    let _ = app.update(Message::WindowResized(pixel8_vp));
    let _ = app.update(Message::WindowScaleFactorObserved(2.625));
    let _ = app.pump_focused_pane_frame(pixel8_vp.width, pixel8_vp.height);
    app.type_in_block_at(0, 0, "Scale ");
    let _ = app.pump_focused_pane_frame(pixel8_vp.width, pixel8_vp.height);
    assert_eq!(
        app.responsive_metrics().touch_density,
        folio_ui::ChromeTouchDensity::Touch {
            min_target_dp: folio_ui::ANDROID_MIN_TOUCH_TARGET_DP,
            dense_slot_w_dp: folio_ui::ANDROID_MIN_TOUCH_TARGET_DP,
        }
    );
    assert_eq!(
        app.typo.font_size_px, base_font_px,
        "manuscript prose font_size_px must remain unchanged in touch mode"
    );

    let bounds_at = |app: &FolioApp, id: &str| {
        let mut sim = Simulator::with_size(IcedSettings::default(), pixel8_vp, app.view());
        sim.find(iced_test::selector::id(id.to_owned()))
            .unwrap_or_else(|e| panic!("missing {id:?}: {e:?}"))
            .bounds()
    };
    let ws = bounds_at(&app, "workspace-root");
    let top_title = bounds_at(&app, "single-tab-window-title");
    assert!(
        top_title.y + top_title.height <= ws.y + 2.0,
        "single-tab title must sit in slim top strip above workspace-root: title={top_title:?}, ws={ws:?}"
    );

    let bar_ids = [
        "titlebar-toggle-outline",
        TITLEBAR_FILE_MENU_ID,
        TITLEBAR_UNDO_ID,
        TITLEBAR_REDO_ID,
        folio_ui::app::TITLEBAR_COMMAND_PALETTE_ID,
        "titlebar-toggle-settings",
        "titlebar-toggle-right-panel",
    ];
    let mut bar_rects = Vec::new();
    for id in bar_ids {
        let b = bounds_at(&app, id);
        assert!(
            b.x >= -1.0
                && b.y >= ws.y + ws.height - 1.0
                && b.x + b.width <= pixel8_vp.width + 1.0
                && b.y + b.height <= pixel8_vp.height + 1.0,
            "{id:?} must sit inside bottom bar below workspace-root: {b:?}, ws={ws:?}"
        );
        assert!(
            b.width >= 47.5 && b.height >= 47.5,
            "{id:?} must meet Android 48 x 48 dp minimum touch surface on Pixel 8: {b:?}"
        );
        bar_rects.push((id, b));
    }
    for i in 0..bar_rects.len() {
        for j in (i + 1)..bar_rects.len() {
            let (id_a, a) = bar_rects[i];
            let (id_b, b) = bar_rects[j];
            let horiz_overlap = a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5;
            assert!(
                !horiz_overlap,
                "48 dp bottom bar buttons {id_a:?} ({a:?}) and {id_b:?} ({b:?}) overlapped"
            );
        }
    }

    let delete_btn = bounds_at(&app, folio_ui::kit::BLOCK_BUBBLE_DELETE_ID);
    assert!(
        delete_btn.width >= 47.5 && delete_btn.height >= 47.5,
        "Bubble A button must meet Android 48 x 48 dp minimum: {delete_btn:?}"
    );

    // Real interaction through the 48 dp Undo button still undoes the edit.
    let edited_blocks = app.inspect_ui_state().active_doc_blocks.clone();
    let msgs = {
        let mut sim = Simulator::with_size(IcedSettings::default(), pixel8_vp, app.view());
        let b = sim
            .find(iced_test::selector::id(TITLEBAR_UNDO_ID))
            .expect("48 dp undo button")
            .bounds();
        sim.point_at(b.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    assert!(apply_messages(&mut app, msgs) > 0);
    assert_ne!(app.inspect_ui_state().active_doc_blocks, edited_blocks);
}

struct ScrollerMetrics(iced::widget::Id);
impl iced_test::Selector for ScrollerMetrics {
    type Output = (iced::Rectangle, iced::Rectangle, iced::Vector);
    fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<Self::Output> {
        match candidate {
            iced_test::selector::Candidate::Scrollable {
                id,
                bounds,
                content_bounds,
                translation,
                ..
            } if id == Some(&self.0) => Some((bounds, content_bounds, translation)),
            _ => None,
        }
    }
    fn description(&self) -> String {
        "Bubble C horizontal scroller metrics".into()
    }
}

fn simulate_horizontal_touch_swipe(
    sim: &mut Simulator<Message>,
    finger: iced::touch::Finger,
    start: iced::Point,
    dx_mid: f32,
    dx_end: f32,
) {
    let mid = iced::Point::new(start.x + dx_mid, start.y);
    let end = iced::Point::new(start.x + dx_end, start.y);
    sim.point_at(start);
    let _ = sim.simulate([Event::Touch(iced::touch::Event::FingerPressed {
        id: finger,
        position: start,
    })]);
    sim.point_at(mid);
    let _ = sim.simulate([Event::Touch(iced::touch::Event::FingerMoved {
        id: finger,
        position: mid,
    })]);
    sim.point_at(end);
    let _ = sim.simulate([
        Event::Touch(iced::touch::Event::FingerMoved {
            id: finger,
            position: end,
        }),
        Event::Touch(iced::touch::Event::FingerLifted {
            id: finger,
            position: end,
        }),
    ]);
}

fn simulate_touch_tap(sim: &mut Simulator<Message>, finger: iced::touch::Finger, pt: iced::Point) {
    sim.point_at(pt);
    let _ = sim.simulate([
        Event::Touch(iced::touch::Event::FingerPressed {
            id: finger,
            position: pt,
        }),
        Event::Touch(iced::touch::Event::FingerLifted {
            id: finger,
            position: pt,
        }),
    ]);
}

#[test]
fn l2_phone_bubble_c_scrolls_horizontally_to_underline_strikethrough_and_link() {
    use iced::touch;

    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let doc_path = tmp.path().join("bubble_scroll.md");
    std::fs::write(
        &doc_path,
        "# Heading\n\nAlpha luminous omega paragraph for horizontal bubble scroll.",
    )
    .expect("write doc");
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![doc_path],
    );
    let phone_vp = Size::new(360.0, 740.0);
    let _ = app.update(Message::WindowResized(phone_vp));
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);

    // Put inline text on clipboard so all 8 buttons (`Copy Cut Paste | B I U S | Link`) are active
    // and overflow the 360 dp viewport cleanly.
    app.set_active_cursor_and_mark(
        folio_core::DocPos::new(1, 14),
        Some(folio_core::DocPos::new(1, 6)),
    );
    let _ = app.update(Message::SelectionFormat(
        folio_ui::app::SelectionFormatAction::Copy,
    ));
    app.set_active_cursor_and_mark(
        folio_core::DocPos::new(1, 14),
        Some(folio_core::DocPos::new(1, 6)),
    );
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);

    let scroller_id = iced::widget::Id::new(folio_ui::app::SELECTION_TOOLBAR_SCROLLER_ID);
    let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
    let bar = sim
        .find(iced_test::selector::id(SELECTION_TOOLBAR_ID))
        .expect("Bubble C visible")
        .bounds();
    assert!(
        bar.x >= 0.0 && bar.x + bar.width <= phone_vp.width + 0.5,
        "Bubble C must stay clamped inside phone viewport: {bar:?}"
    );
    let (scroll_b, content_b, init_tr) = sim
        .find(ScrollerMetrics(scroller_id.clone()))
        .expect("Bubble C horizontal scroller present");
    assert!(
        content_b.width > scroll_b.width + 10.0,
        "8-button 48 dp Bubble C must overflow 360 dp viewport and scroll: content={content_b:?}, view={scroll_b:?}"
    );
    assert!(init_tr.x.abs() < 0.5);

    // Swipe finger left starting directly on Italic (left of Strikethrough), mirroring real
    // iced_winit touch dispatch (which moves cursor to each touch point), then tap Strikethrough
    // via touch so stuck button press state from an omitted FingerLost would swallow the tap.
    let italic_b = sim
        .find(iced_test::selector::id(SELECTION_ITALIC_BUTTON_ID))
        .expect("Italic button present")
        .bounds();
    simulate_horizontal_touch_swipe(&mut sim, touch::Finger(1), italic_b.center(), -32.0, -140.0);

    // Verify scroll offset advanced and Strikethrough / Link are now clickable inside the visible viewport.
    let (scroll_after, _content_after, after_tr) = sim
        .find(ScrollerMetrics(scroller_id))
        .expect("scroller after swipe");
    assert!(
        after_tr.x > 40.0,
        "swiping left must advance horizontal scroll offset, got translation={after_tr:?}"
    );
    let strike_b = sim
        .find(iced_test::selector::id(SELECTION_STRIKE_BUTTON_ID))
        .expect("Strikethrough button present")
        .bounds();
    let strike_visible_x = strike_b.x - after_tr.x;
    assert!(
        strike_visible_x >= scroll_after.x - 1.0
            && strike_visible_x + strike_b.width <= scroll_after.x + scroll_after.width + 1.0,
        "Strikethrough must be revealed inside Bubble C viewport after swipe: strike={strike_b:?}, tr={after_tr:?}, view={scroll_after:?}"
    );
    let tap_pt = iced::Point::new(strike_visible_x + strike_b.width * 0.5, strike_b.center_y());
    simulate_touch_tap(&mut sim, touch::Finger(2), tap_pt);
    let all_msgs: Vec<_> = sim.into_messages().collect();
    assert!(
        !all_msgs.iter().any(|m| matches!(
            m,
            Message::SelectionFormat(
                folio_ui::app::SelectionFormatAction::Copy
                    | folio_ui::app::SelectionFormatAction::Cut
                    | folio_ui::app::SelectionFormatAction::Paste
                    | folio_ui::app::SelectionFormatAction::Toggle(
                        folio_core::InlineFormatKind::Bold | folio_core::InlineFormatKind::Italic
                    )
            )
        )),
        "horizontal touch swipe on Bubble C must scroll without firing a button under the finger: {all_msgs:?}"
    );
    assert!(
        all_msgs.iter().any(|m| matches!(
            m,
            Message::SelectionFormat(folio_ui::app::SelectionFormatAction::Toggle(
                folio_core::InlineFormatKind::Strikethrough
            ))
        )),
        "clicking revealed Strikethrough button must emit Toggle(Strikethrough), got {all_msgs:?}"
    );
    apply_messages(&mut app, all_msgs);
    assert!(
        app.inspect_ui_state().active_doc_blocks[1]
            .1
            .contains("~~luminous~~"),
        "Strikethrough action must wrap selected text in ~~...~~"
    );

    // Also verify Underline button is reachable and applies <u>...</u> on phone.
    app.set_active_cursor_and_mark(
        folio_core::DocPos::new(1, 5),
        Some(folio_core::DocPos::new(1, 0)),
    );
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);
    let _ = app.update(Message::SelectionFormat(
        folio_ui::app::SelectionFormatAction::Toggle(folio_core::InlineFormatKind::Underline),
    ));
    assert!(
        app.inspect_ui_state().active_doc_blocks[1]
            .1
            .contains("<u>Alpha</u>"),
        "Underline action must wrap selected text in <u>...</u>"
    );
}

#[test]
fn l2_phone_file_and_block_submenus_enforce_48dp_targets_and_navigate_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone()],
    );
    app.settings.recent_files = vec![paths.fixtures[0].clone()];

    let phone_vp = Size::new(411.0, 914.0);
    let _ = app.update(Message::WindowResized(phone_vp));
    let _ = app.update(Message::WindowScaleFactorObserved(2.625));
    let _ = app.pump_focused_pane_frame(phone_vp.width, phone_vp.height);

    let click_id_at_vp = |app: &mut FolioApp, vp: Size, id: &str| {
        let (bounds, msgs) = {
            let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
            let target = sim
                .find(iced_test::selector::id(id.to_owned()))
                .unwrap_or_else(|e| panic!("missing {id:?} at {vp:?}: {e:?}"));
            let b = target.bounds();
            sim.point_at(b.center());
            let _ = sim.simulate(iced_test::simulator::click());
            (b, sim.into_messages().collect::<Vec<_>>())
        };
        assert!(
            apply_messages(app, msgs) > 0,
            "clicking {id:?} at {vp:?} emitted 0 messages"
        );
        bounds
    };

    // Open File menu through real bottom-bar click, then drill into Export As and back.
    let _ = click_id_at_vp(&mut app, phone_vp, TITLEBAR_FILE_MENU_ID);
    let export_trig = click_id_at_vp(&mut app, phone_vp, FILE_MENU_EXPORT_SUBMENU_ID);
    assert!(
        export_trig.height >= 47.5,
        "File > Export As trigger must be >= 48 dp on phone: {export_trig:?}"
    );
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::Export);

    let md_bounds = {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        sim.find(iced_test::selector::id(FILE_MENU_EXPORT_MD_ID.to_owned()))
            .expect("Export Markdown row")
            .bounds()
    };
    assert!(
        (47.5..=64.0).contains(&md_bounds.height)
            && md_bounds.x >= -1.0
            && md_bounds.x + md_bounds.width <= phone_vp.width + 1.0,
        "Export As > Markdown row must be 48..64 dp and fit viewport: {md_bounds:?}"
    );

    let back_bounds = click_id_at_vp(&mut app, phone_vp, FILE_MENU_BACK_ID);
    assert!(
        (47.5..=64.0).contains(&back_bounds.height),
        "Inline submenu Back row must be 48..64 dp on phone: {back_bounds:?}"
    );
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::None);

    // Drill into Open Recent and verify both recent-file row and Clear Recent reach >= 48 dp.
    let _ = click_id_at_vp(&mut app, phone_vp, FILE_MENU_RECENT_SUBMENU_ID);
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::Recent);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        let first_recent = sim
            .find(iced_test::selector::id(FILE_MENU_RECENT_FIRST_ID.to_owned()))
            .expect("first recent file row")
            .bounds();
        let clear_recent = sim
            .find(iced_test::selector::id(FILE_MENU_CLEAR_RECENT_ID.to_owned()))
            .expect("Clear Recent row")
            .bounds();
        assert!(
            first_recent.height >= 47.5,
            "Recent file row must be >= 48 dp on phone: {first_recent:?}"
        );
        assert!(
            clear_recent.height >= 47.5,
            "Clear Recent row must be >= 48 dp on phone: {clear_recent:?}"
        );
    }
    let _ = click_id_at_vp(&mut app, phone_vp, FILE_MENU_BACK_ID);
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::None);

    // Drill into Import and verify Fountain row reaches >= 48 dp.
    let _ = click_id_at_vp(&mut app, phone_vp, FILE_MENU_IMPORT_SUBMENU_ID);
    assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::Import);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), phone_vp, app.view());
        let fountain = sim
            .find(iced_test::selector::id(FILE_MENU_IMPORT_FOUNTAIN_ID.to_owned()))
            .expect("Import Fountain row")
            .bounds();
        assert!(
            fountain.height >= 47.5,
            "Import > Fountain row must be >= 48 dp on phone: {fountain:?}"
        );
    }
    let _ = click_id_at_vp(&mut app, phone_vp, FILE_MENU_BACK_ID);
    let _ = app.update(Message::CloseFileMenu);

    // Desktop 1280x800 keeps submenus compact (< 40 px) and exact 148 px BlockMenu submenu card.
    let _ = app.update(Message::WindowResized(SIM_VIEWPORT));
    let _ = app.update(Message::WindowScaleFactorObserved(1.0));
    let _ = app.pump_focused_pane_frame(SIM_VIEWPORT.width, SIM_VIEWPORT.height);
    let _ = click_id_at_vp(&mut app, SIM_VIEWPORT, TITLEBAR_FILE_MENU_ID);
    let _ = click_id_at_vp(&mut app, SIM_VIEWPORT, FILE_MENU_EXPORT_SUBMENU_ID);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), SIM_VIEWPORT, app.view());
        let desk_md = sim
            .find(iced_test::selector::id(FILE_MENU_EXPORT_MD_ID.to_owned()))
            .expect("desktop Export Markdown row")
            .bounds();
        assert!(
            desk_md.height < 40.0,
            "desktop Export Markdown row must stay compact (< 40 px): {desk_md:?}"
        );
    }
    let _ = app.update(Message::CloseFileMenu);

    let pid = app.workspace.focused_pane;
    let _ = app.update(Message::BlockGripperPress(pid, 0, 120.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::HoverBlockMenuSubmenu(Some(folio_core::BlockFlagKind::Todo)));
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), SIM_VIEWPORT, app.view());
        let sub_card = sim
            .find(iced_test::selector::id(BLOCK_MENU_SUBMENU_CARD_ID.to_owned()))
            .expect("desktop BlockMenu side submenu")
            .bounds();
        assert!(
            (sub_card.width - 148.0).abs() <= 1.0,
            "desktop BlockMenu side submenu must stay 148 px wide: {sub_card:?}"
        );
        let mark_row = sim
            .find(iced_test::selector::id(BLOCK_MENU_TOGGLE_TODO_ID.to_owned()))
            .expect("desktop BlockMenu Todo Mark")
            .bounds();
        assert!(
            mark_row.height < 40.0,
            "desktop BlockMenu submenu row must stay compact (< 40 px): {mark_row:?}"
        );
    }
    let _ = app.update(Message::DismissOverlay);
}
