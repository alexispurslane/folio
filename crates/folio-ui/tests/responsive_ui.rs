//! Level 2 stateless property-based tests and Level 3 Layer 2 headless `iced_test::Simulator`
//! multi-viewport specifications for Story #22: fluid desktop-to-mobile responsive UI layout.

use folio_cite::{CitationStore, RawFirefoxBookmark};
use folio_core::{BlockFlags, KeyStroke, KeymapMode};
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoCredentials, LegacySessionCredentials, PathPattern,
    PublicationFormat, ScannedPublication,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    ACTIVE_BLOCK_HANDLE_PILL_ID, BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_HEADER_ID,
    BLOCK_EXPORT_TRIGGER_ID, BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_TODO_ID,
    BLOCK_MENU_SUBMENU_CARD_ID, BLOCK_MENU_TOGGLE_TODO_ID, BlockExportAction, BlockExportKind,
    CITATION_EDITOR_MODAL_ID, CONTEXT_MENU_ADD_DICT_ID, CONTEXT_MENU_IGNORE_SESSION_ID,
    CONTEXT_MENU_SPELL_FIRST_FIX_ID, EDIT_ENTITY_CANCEL_ID,
    EDIT_ENTITY_MODAL_ID, EDIT_ENTITY_NAME_INPUT_ID, EDIT_ENTITY_SAVE_ID, EntitiesInspectorAction,
    FILE_MENU_BACK_ID, FILE_MENU_CLEAR_RECENT_ID, FILE_MENU_EXPORT_MD_ID,
    FILE_MENU_EXPORT_SUBMENU_ID, FILE_MENU_IMPORT_FOUNTAIN_ID, FILE_MENU_IMPORT_SUBMENU_ID,
    FILE_MENU_RECENT_FIRST_ID, FILE_MENU_RECENT_SUBMENU_ID, FileMenuSubmenu, FolioBootConfig,
    IntegrationsAction, KILL_RING_MODAL_ID,
    LEFT_OVERLAY_DRAWER_ID, LeftDrawer, MARGIN_COMMENT_EDITOR_ID, Message,
    OVERLAY_SIDEBAR_SCRIM_ID, PUBLISH_CANCEL_ID, PUBLISH_DIALOG_ID, PUBLISH_SUBMIT_ID,
    RIGHT_OVERLAY_DRAWER_ID, RIGHT_TAB_ENTITIES_ID, RightDrawer, SESSION_TIMER_POPOVER_ID,
    SESSION_TIMER_START_PAUSE_ID, SETTINGS_BACK_BUTTON_ID, SETTINGS_LOCAL_CHROME_CHECKBOX_ID,
    SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID, SETTINGS_MODAL_CARD_ID, SETTINGS_NAV_INTEGRATIONS_ID,
    SETTINGS_NAV_UPDATES_ID, SETTINGS_ATPROTO_SIGNIN_ID, SETTINGS_FIREFOX_SIGNIN_ID,
    SETTINGS_SUBSTACK_CONNECT_ID, SessionTimerAction, SettingsTab, TITLEBAR_COMMAND_PALETTE_ID,
    TITLEBAR_FILE_MENU_ID, TITLEBAR_REDO_ID, TITLEBAR_UNDO_ID, TITLEBAR_WORKBENCH_ID,
    UNSAVED_CHANGES_DIALOG_ID,
    UNSAVED_DIALOG_CANCEL_ID, UNSAVED_DIALOG_SAVE_ID, compute_active_block_handle_pos,
};
use folio_ui::command_palette::{
    PaletteCommandId, PaletteMessage, PaneSplitPolicy, command_unavailable_reason,
};
use folio_ui::{
    ANDROID_MIN_TOUCH_TARGET_DP, ChromeInputMode, ChromeTouchDensity, DropZone, FolioApp,
    MAX_CHROME_TOUCH_SCALE, PaneNode, ResponsiveMetrics, SidebarPlacement, SplitAxis,
    WORDSTAR_RAIL_DECK_ID, WORDSTAR_SLOT_DUPLICATE_ID, WORDSTAR_SLOT_INSERT_BELOW_ID,
    WORDSTAR_SLOT_MOVE_DOWN_ID, WORDSTAR_SLOT_MOVE_UP_ID, WORDSTAR_SLOT_PASTE_ID,
    WORDSTAR_SLOT_REDO_ID, WORDSTAR_SLOT_TURN_INTO_ID, WORDSTAR_SLOT_UNDO_ID,
    compute_chrome_touch_scale,
};
use iced::{Point, Rectangle, Settings as IcedSettings, Size};
use iced_test::{Simulator, selector};
use proptest::prelude::*;
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

const VP_DESKTOP: Size = Size::new(1280.0, 800.0);
const VP_TABLET: Size = Size::new(768.0, 1024.0);
const VP_PHONE: Size = Size::new(375.0, 812.0);
const VP_SMALL_PHONE: Size = Size::new(320.0, 568.0);
const VP_LANDSCAPE: Size = Size::new(800.0, 360.0);

fn ensure_cpu_backend() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        // SAFETY: initialized once before any Iced simulator renderer spawns.
        unsafe {
            std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
        }
    });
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

fn boot_app_with_text_and_citation(md: &str, cite_key: Option<&str>) -> (TempDir, FolioApp) {
    ensure_cpu_backend();
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("responsive-draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let db_path = cite_key.map(|key| {
        let p = dir.path().join("citations.sqlite");
        let mut store = CitationStore::open(&p).expect("open citation store");
        let _ = store.upsert_firefox_bookmarks(&[RawFirefoxBookmark {
            url: format!("https://example.org/{key}"),
            title: "Responsive Typography".to_owned(),
            folder: "Research".to_owned(),
            date_added_secs: 0,
            tags: Vec::new(),
        }]);
        if let Some(first) = store.list_all_with_usage().ok().and_then(|v| v.into_iter().next()) {
            let _ = first;
        }
        p
    });
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: db_path,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_motion_instant_mode(true);
    (dir, app)
}

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    boot_app_with_text_and_citation(md, None)
}

fn resize_app(app: &mut FolioApp, vp: Size) {
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
}

fn sim_at<'a>(app: &'a FolioApp, vp: Size) -> Simulator<'a, Message> {
    ensure_cpu_backend();
    Simulator::with_size(IcedSettings::default(), vp, app.view())
}

fn apply_msgs(app: &mut FolioApp, msgs: Vec<Message>) -> usize {
    let count = msgs.len();
    for m in msgs {
        let _ = app.update(m);
    }
    count
}

fn assert_bounds_inside_viewport(label: &str, bounds: Rectangle, vp: Size) {
    assert!(
        bounds.width > 1.0 && bounds.height > 1.0,
        "{label} collapsed to zero size {bounds:?} at {vp:?}"
    );
    assert!(
        bounds.x >= -1.0
            && bounds.y >= -1.0
            && bounds.x + bounds.width <= vp.width + 1.0
            && bounds.y + bounds.height <= vp.height + 1.0,
        "{label} overflowed viewport {vp:?}: bounds={bounds:?}"
    );
}

fn find_id_bounds(app: &FolioApp, vp: Size, id: &str) -> Rectangle {
    let mut sim = sim_at(app, vp);
    let target = sim
        .find(selector::id(id.to_owned()))
        .unwrap_or_else(|e| panic!("id {id:?} missing at {vp:?}: {e:?}"));
    target.bounds()
}

fn click_id_at(app: &mut FolioApp, vp: Size, id: &str) -> Rectangle {
    let (bounds, msgs) = {
        let mut sim = sim_at(app, vp);
        let target = sim
            .find(selector::id(id.to_owned()))
            .unwrap_or_else(|e| panic!("id {id:?} missing at {vp:?}: {e:?}"));
        let bounds = target.bounds();
        assert_bounds_inside_viewport(id, bounds, vp);
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_msgs(app, msgs);
    assert!(emitted > 0, "clicking {id:?} at {vp:?} emitted 0 messages");
    bounds
}

fn click_text_at(app: &mut FolioApp, vp: Size, label: &str) -> Rectangle {
    let (bounds, msgs) = {
        let mut sim = sim_at(app, vp);
        let target = sim
            .find(label)
            .unwrap_or_else(|e| panic!("text {label:?} missing at {vp:?}: {e:?}"));
        let bounds = target.bounds();
        assert_bounds_inside_viewport(label, bounds, vp);
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_msgs(app, msgs);
    assert!(emitted > 0, "clicking {label:?} at {vp:?} emitted 0 messages");
    bounds
}

fn click_point_at(app: &mut FolioApp, vp: Size, pt: Point) -> Vec<Message> {
    let msgs = {
        let mut sim = sim_at(app, vp);
        sim.point_at(pt);
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    for m in &msgs {
        let _ = app.update(m.clone());
    }
    msgs
}

fn sample_atproto_session() -> AtprotoAccountSession {
    AtprotoAccountSession {
        did: "did:plc:resp-test".to_owned(),
        handle: "writer.bsky.social".to_owned(),
        pds_url: "https://pds.example.org".to_owned(),
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "tok".to_owned(),
            refresh_jwt: "ref".to_owned(),
        }),
        publications: vec![ScannedPublication {
            at_uri: "at://did:plc:resp-test/site.standard.publication/notes".to_owned(),
            rkey: "notes".to_owned(),
            name: "Responsive Notes".to_owned(),
            url: "https://notes.example.org".to_owned(),
            description: Some("Test publication".to_owned()),
            detected_format: PublicationFormat::Leaflet,
            format_inferred_by_fallback: false,
            path_pattern: PathPattern::RkeyOnly,
            icon_bytes: None,
            format_override: None,
        }],
    }
}

// =========================================================================
// Level 2: Stateless Property-Based Tests on ResponsiveMetrics
// =========================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn responsive_metrics_invariants_and_monotonicity(
        width in 280.0f32..=3840.0,
        height in 240.0f32..=2160.0,
        width_hi in 280.0f32..=3840.0,
        left_open in any::<bool>(),
        right_open in any::<bool>(),
        ideal_w in 200.0f32..=900.0,
        ideal_h in 180.0f32..=800.0,
    ) {
        let m = ResponsiveMetrics::from_window(Size::new(width, height), left_open, right_open);
        prop_assert!(m.window_size.width.is_finite() && m.window_size.height.is_finite());
        prop_assert!(m.overlay_sidebar_width.is_finite() && m.overlay_sidebar_width <= width);
        prop_assert!(m.center_editor_width.is_finite() && m.center_editor_width >= 240.0);
        prop_assert!(m.center_editor_width <= width + 0.01);

        let (mw, mh) = m.clamp_modal_size(ideal_w, ideal_h);
        prop_assert!(mw.is_finite() && mh.is_finite());
        prop_assert!(mw > 0.0 && mw <= width && mw <= ideal_w);
        prop_assert!(mh > 0.0 && mh <= height && mh <= ideal_h);

        let pw = m.clamp_popover_width(ideal_w);
        prop_assert!(pw.is_finite() && pw > 0.0 && pw <= width && pw <= ideal_w);

        let preview_w = m.font_preview_width_px();
        prop_assert!((200..=505).contains(&preview_w));
        prop_assert!((preview_w as f32) <= width);

        let docked_left = if left_open && m.left_sidebar_placement == SidebarPlacement::Docked {
            folio_ui::responsive::DOCKED_LEFT_SIDEBAR_WIDTH_PX
        } else {
            0.0
        };
        let docked_right = if right_open && m.right_sidebar_placement == SidebarPlacement::Docked {
            folio_ui::responsive::DOCKED_RIGHT_SIDEBAR_WIDTH_PX
        } else {
            0.0
        };
        if width >= 360.0 {
            prop_assert!(
                width - docked_left - docked_right >= 360.0,
                "docked sidebars must never leave less than 360 px of real horizontal row space at width={width}"
            );
        }

        if width >= 1040.0 && height >= 700.0 {
            prop_assert_eq!(m.clamp_modal_size(740.0, 636.0), (740.0, 636.0));
            prop_assert_eq!(m.left_sidebar_placement, SidebarPlacement::Docked);
            prop_assert_eq!(m.right_sidebar_placement, SidebarPlacement::Docked);
            prop_assert!(!m.stack_vertical_splits());
            prop_assert!(!m.settings_compact_nav());
            prop_assert!(!m.inline_menu_submenus());
            prop_assert!(!m.is_phone_layout());
            prop_assert!(m.allows_pane_splitting());
            prop_assert!(!m.uses_bottom_bar());
            prop_assert_eq!(folio_typo::responsive_horizontal_margin_px(width), 48.0);
        }

        prop_assert_eq!(m.is_phone_layout(), m.is_phone_width() || m.is_short_height());
        prop_assert_eq!(m.allows_pane_splitting(), !m.is_phone_layout());
        prop_assert_eq!(m.uses_bottom_bar(), m.is_phone_layout());

        if m.is_phone_layout() {
            prop_assert_eq!(m.chrome_tier, folio_ui::responsive::ChromeTier::Compact);
            prop_assert_eq!(m.left_sidebar_placement, SidebarPlacement::OverlaySheet);
            prop_assert_eq!(m.right_sidebar_placement, SidebarPlacement::OverlaySheet);
            prop_assert!(m.is_compact_center_titlebar());
        } else if width >= 1040.0 {
            prop_assert_eq!(m.chrome_tier, folio_ui::responsive::ChromeTier::Full);
            prop_assert_eq!(m.left_sidebar_placement, SidebarPlacement::Docked);
            prop_assert_eq!(m.right_sidebar_placement, SidebarPlacement::Docked);
        } else if width >= 760.0 {
            prop_assert_eq!(m.left_sidebar_placement, SidebarPlacement::Docked);
            let expected_right = if left_open && right_open {
                SidebarPlacement::OverlaySheet
            } else {
                SidebarPlacement::Docked
            };
            prop_assert_eq!(m.right_sidebar_placement, expected_right);
        } else {
            prop_assert_eq!(m.left_sidebar_placement, SidebarPlacement::OverlaySheet);
            prop_assert_eq!(m.right_sidebar_placement, SidebarPlacement::OverlaySheet);
        }

        let (w_lo, w_hi) = if width <= width_hi {
            (width, width_hi)
        } else {
            (width_hi, width)
        };
        let lo = ResponsiveMetrics::from_window(Size::new(w_lo, height), left_open, right_open);
        let hi = ResponsiveMetrics::from_window(Size::new(w_hi, height), left_open, right_open);
        prop_assert!(lo.overlay_sidebar_width <= hi.overlay_sidebar_width);
        prop_assert!(lo.clamp_modal_size(740.0, 636.0).0 <= hi.clamp_modal_size(740.0, 636.0).0);
        prop_assert!(lo.clamp_popover_width(540.0) <= hi.clamp_popover_width(540.0));
    }

    #[test]
    fn pbt_chrome_touch_scale_is_bounded_monotonic_and_desktop_invariant(
        width in 280.0f32..=3840.0,
        height in 240.0f32..=2160.0,
        left_open in any::<bool>(),
        right_open in any::<bool>(),
        is_touch_input in any::<bool>(),
        s_a in prop_oneof![
            Just(f32::NAN),
            Just(f32::INFINITY),
            Just(f32::NEG_INFINITY),
            -4.0f32..=6.0,
        ],
        s_b in 0.5f32..=6.0,
    ) {
        // Desktop pointer sessions never scale chrome regardless of DPI.
        prop_assert_eq!(compute_chrome_touch_scale(false, s_a), 1.0);
        prop_assert_eq!(compute_chrome_touch_scale(false, s_b), 1.0);

        let touch_a = compute_chrome_touch_scale(true, s_a);
        let touch_b = compute_chrome_touch_scale(true, s_b);
        prop_assert!(touch_a.is_finite() && (1.0..=MAX_CHROME_TOUCH_SCALE).contains(&touch_a));
        prop_assert!(touch_b.is_finite() && (1.0..=MAX_CHROME_TOUCH_SCALE).contains(&touch_b));

        if !s_a.is_finite() || s_a <= 1.0 {
            prop_assert_eq!(touch_a, 1.0);
        } else {
            let (lo_s, hi_s) = if s_a <= s_b { (s_a, s_b) } else { (s_b, s_a) };
            prop_assert!(
                compute_chrome_touch_scale(true, lo_s) <= compute_chrome_touch_scale(true, hi_s) + 1e-6,
                "touch scale must be non-decreasing in display_scale_factor: {lo_s} -> {hi_s}"
            );
        }

        // Pixel 8 (420 dpi, 2.625x) lands right around +20%.
        let pixel8_scale = compute_chrome_touch_scale(true, 2.625);
        prop_assert!((1.18..=1.22).contains(&pixel8_scale));

        let input_mode = if is_touch_input {
            ChromeInputMode::Touch
        } else {
            ChromeInputMode::Pointer
        };
        let m = ResponsiveMetrics::from_window_with_scale(
            Size::new(width, height),
            left_open,
            right_open,
            input_mode,
            s_b,
        );
        let expected_touch_chrome = m.is_phone_layout() || is_touch_input;
        let expected_density = ChromeTouchDensity::from_chrome(expected_touch_chrome, width);
        prop_assert_eq!(m.touch_density, expected_density);
        if expected_touch_chrome {
            prop_assert_eq!(
                expected_density.min_target_dp(),
                Some(ANDROID_MIN_TOUCH_TARGET_DP)
            );
            prop_assert_eq!(
                expected_density.dense_slot_w_dp(),
                Some(if width < 360.0 { 44.0 } else { ANDROID_MIN_TOUCH_TARGET_DP })
            );
            prop_assert_eq!(m.titlebar_height(), 56.0);
        } else {
            prop_assert_eq!(expected_density, ChromeTouchDensity::Desktop);
            prop_assert!(m.titlebar_height() <= 44.0);
        }
    }

    #[test]
    fn pbt_kit_menu_geometry_scales_monotonically_on_touch_and_preserves_desktop(
        w_a in 120.0f32..=420.0,
        w_b in 120.0f32..=420.0,
        h_a in 240.0f32..=720.0,
        h_b in 240.0f32..=720.0,
        rows_a in 0usize..=12,
        rows_b in 0usize..=12,
        hairlines in 0usize..=5,
        phone_w in 320.0f32..=1024.0,
    ) {
        let (w_lo, w_hi) = if w_a <= w_b { (w_a, w_b) } else { (w_b, w_a) };
        let (h_lo, h_hi) = if h_a <= h_b { (h_a, h_b) } else { (h_b, h_a) };
        let (r_lo, r_hi) = if rows_a <= rows_b { (rows_a, rows_b) } else { (rows_b, rows_a) };

        // Desktop density is strictly invariant (exact desktop baseline metrics).
        folio_ui::kit::with_touch_density(ChromeTouchDensity::Desktop, || {
            prop_assert_eq!(folio_ui::kit::menu_card_width(w_lo), w_lo);
            prop_assert_eq!(folio_ui::kit::menu_card_max_height(h_lo), h_lo);
            prop_assert_eq!(folio_ui::kit::menu_row_pitch_px(), 28.0);
            prop_assert_eq!(
                folio_ui::kit::menu_side_submenu_offset_px(r_lo, hairlines),
                (r_lo as f32) * 28.0 + (hairlines as f32) * 9.0
            );
            Ok(())
        })?;

        // Touch density scales width, max height, row pitch, and side submenu offset monotonically.
        let touch = ChromeTouchDensity::from_chrome(true, phone_w);
        folio_ui::kit::with_touch_density(touch, || {
            let tw_lo = folio_ui::kit::menu_card_width(w_lo);
            let tw_hi = folio_ui::kit::menu_card_width(w_hi);
            prop_assert!(tw_lo.is_finite() && tw_lo > w_lo);
            prop_assert!(tw_lo <= tw_hi + 1e-6);

            let th_lo = folio_ui::kit::menu_card_max_height(h_lo);
            let th_hi = folio_ui::kit::menu_card_max_height(h_hi);
            prop_assert!(th_lo.is_finite() && th_lo > h_lo);
            prop_assert!(th_lo <= th_hi + 1e-6);

            let pitch = folio_ui::kit::menu_row_pitch_px();
            prop_assert!(pitch >= ANDROID_MIN_TOUCH_TARGET_DP);

            let off_lo = folio_ui::kit::menu_side_submenu_offset_px(r_lo, hairlines);
            let off_hi = folio_ui::kit::menu_side_submenu_offset_px(r_hi, hairlines);
            prop_assert!(off_lo <= off_hi + 1e-6);
            if r_hi > 0 {
                let desktop_off = (r_hi as f32) * 28.0 + (hairlines as f32) * 9.0;
                prop_assert!(off_hi > desktop_off);
            }
            Ok(())
        })?;
    }
}

// =========================================================================
// Level 3 Layer 2: Multi-Viewport Headless Simulator Functional Specs
// =========================================================================

#[test]
fn overlay_drawers_project_over_editor_on_narrow_viewports_and_dismiss_via_scrim() {
    let (_dir, mut app) = boot_app_with_text("# Chapter One\n\nResponsive prose body.");

    // Open both panels on desktop, resize down and back: persisted panel flags stay untouched.
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::ToggleRightPanel);
    assert!(app.settings.panels.outline_open && app.settings.panels.right_panel_open);

    resize_app(&mut app, VP_PHONE);
    assert!(
        app.settings.panels.outline_open && app.settings.panels.right_panel_open,
        "resizing to phone width must never mutate settings.panels"
    );
    resize_app(&mut app, VP_DESKTOP);
    assert!(app.settings.panels.outline_open && app.settings.panels.right_panel_open);

    // Close both, then exercise Left and Right drawers individually on phone viewports.
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::ToggleRightPanel);

    for vp in [VP_PHONE, VP_SMALL_PHONE] {
        resize_app(&mut app, vp);
        let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));

        let ws_bounds = find_id_bounds(&app, vp, "workspace-root");
        assert!(
            ws_bounds.width >= vp.width - 4.0,
            "workspace-root must keep full width behind overlay drawer at {vp:?}: {ws_bounds:?}"
        );
        let drawer_bounds = find_id_bounds(&app, vp, LEFT_OVERLAY_DRAWER_ID);
        assert_bounds_inside_viewport(LEFT_OVERLAY_DRAWER_ID, drawer_bounds, vp);
        assert!(
            drawer_bounds.width <= vp.width - 20.0,
            "left overlay sheet must leave scrim tap strip visible at {vp:?}: {drawer_bounds:?}"
        );

        let _ = click_id_at(&mut app, vp, "inspector-tab-search");
        assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Search);
        let _ = click_id_at(&mut app, vp, "inspector-tab-spelling");
        assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Spelling);

        let scrim_bounds = find_id_bounds(&app, vp, OVERLAY_SIDEBAR_SCRIM_ID);
        let tap_x = (drawer_bounds.x + drawer_bounds.width + 10.0).min(scrim_bounds.width - 4.0);
        let msgs = click_point_at(&mut app, vp, Point::new(tap_x, vp.height * 0.5));
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::DismissOverlaySidebars)),
            "tapping scrim at {vp:?} must emit Message::DismissOverlaySidebars"
        );
        assert!(!app.settings.panels.outline_open);

        let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
        let right_bounds = find_id_bounds(&app, vp, RIGHT_OVERLAY_DRAWER_ID);
        assert_bounds_inside_viewport(RIGHT_OVERLAY_DRAWER_ID, right_bounds, vp);
        let _ = click_id_at(&mut app, vp, RIGHT_TAB_ENTITIES_ID);
        assert_eq!(
            app.inspect_ui_state().right_drawer_tab,
            RightDrawer::Entities
        );
        let right_tap_x = (right_bounds.x * 0.5).max(4.0);
        let msgs = click_point_at(&mut app, vp, Point::new(right_tap_x, vp.height * 0.5));
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::DismissOverlaySidebars)),
            "tapping right overlay scrim at {vp:?} must dismiss right drawer"
        );
        assert!(!app.settings.panels.right_panel_open);
    }

    // Tablet width with only left open docks cleanly inside viewport.
    resize_app(&mut app, VP_TABLET);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let tablet_ws = find_id_bounds(&app, VP_TABLET, "workspace-root");
    assert!(
        tablet_ws.width >= 420.0 && tablet_ws.width < VP_TABLET.width - 200.0,
        "tablet single sidebar should dock beside editor: {tablet_ws:?}"
    );

    // Tablet width with both panels open keeps left sidebar docked while projecting right
    // sidebar as an overlay sheet so workspace-root keeps readable prose width (>= 420 px),
    // and tapping the scrim dismisses only the overlay right drawer.
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
    let tablet_dual_ws = find_id_bounds(&app, VP_TABLET, "workspace-root");
    assert!(
        tablet_dual_ws.width >= 420.0,
        "tablet dual-open must keep readable center editor width instead of docking both sidebars: {tablet_dual_ws:?}"
    );
    let tablet_right_overlay = find_id_bounds(&app, VP_TABLET, RIGHT_OVERLAY_DRAWER_ID);
    assert_bounds_inside_viewport(RIGHT_OVERLAY_DRAWER_ID, tablet_right_overlay, VP_TABLET);
    let tablet_scrim = find_id_bounds(&app, VP_TABLET, OVERLAY_SIDEBAR_SCRIM_ID);
    let tablet_tap_x = (tablet_right_overlay.x * 0.5).max(tablet_scrim.x + 8.0);
    let msgs = click_point_at(
        &mut app,
        VP_TABLET,
        Point::new(tablet_tap_x, VP_TABLET.height * 0.5),
    );
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::DismissOverlaySidebars)),
        "tapping tablet dual-open scrim must emit Message::DismissOverlaySidebars"
    );
    assert!(
        app.settings.panels.outline_open && !app.settings.panels.right_panel_open,
        "tapping tablet scrim must dismiss only the overlay right drawer while preserving the docked left sidebar"
    );
}

#[test]
fn settings_modal_preserves_desktop_740x636_and_adapts_across_phone_and_landscape() {
    let (_dir, mut app) = boot_app_with_text("Typography check.");
    let _ = app.update(Message::ToggleSettings);

    // Desktop 1280x800: exact 740x636 centered at y = 82..718.
    resize_app(&mut app, VP_DESKTOP);
    let desktop_card = find_id_bounds(&app, VP_DESKTOP, SETTINGS_MODAL_CARD_ID);
    assert!(
        (desktop_card.width - 740.0).abs() <= 1.0 && (desktop_card.height - 636.0).abs() <= 1.0,
        "desktop Settings modal must stay 740x636: {desktop_card:?}"
    );
    assert!(
        (desktop_card.y - 82.0).abs() <= 1.0,
        "desktop Settings modal must stay centered at y=82: {desktop_card:?}"
    );

    let nav_ids = [
        ("settings-nav-typography", SettingsTab::Typography),
        ("settings-nav-writing", SettingsTab::Writing),
        ("settings-nav-author", SettingsTab::Author),
        ("settings-nav-citations", SettingsTab::Citations),
        (SETTINGS_NAV_INTEGRATIONS_ID, SettingsTab::Integrations),
        (SETTINGS_NAV_UPDATES_ID, SettingsTab::Updates),
    ];

    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        // Re-open via ToggleSettings to verify compact master-detail root category list.
        let _ = app.update(Message::CloseSettings);
        resize_app(&mut app, vp);
        let _ = app.update(Message::ToggleSettings);

        let card = find_id_bounds(&app, vp, SETTINGS_MODAL_CARD_ID);
        assert_bounds_inside_viewport(SETTINGS_MODAL_CARD_ID, card, vp);
        assert!(
            card.width >= vp.width - 2.0 && card.height >= vp.height - 2.0,
            "compact Settings must fill the full screen at {vp:?}: {card:?}"
        );

        let close_bounds = find_id_bounds(&app, vp, "settings-close");
        assert_bounds_inside_viewport("settings-close", close_bounds, vp);

        // Root list screen: no Back button and no detail controls visible yet; all 6 categories
        // stack vertically as full-width rows (just like desktop's vertical tab rail).
        {
            let mut sim = sim_at(&app, vp);
            assert!(
                sim.find(selector::id(SETTINGS_BACK_BUTTON_ID)).is_err(),
                "compact Settings root list must not show Back button at {vp:?}"
            );
            assert!(
                sim.find(selector::id("settings-line-height-stepper"))
                    .is_err(),
                "compact Settings root list must not pile detail controls below tabs at {vp:?}"
            );
        }

        let mut prev_y = -1.0_f32;
        for (nav_id, _) in &nav_ids {
            let nav_bounds = find_id_bounds(&app, vp, nav_id);
            assert_bounds_inside_viewport(nav_id, nav_bounds, vp);
            assert!(
                nav_bounds.y > prev_y,
                "compact Settings category {nav_id:?} must stack vertically below previous row at {vp:?}: y={} prev_y={prev_y}",
                nav_bounds.y
            );
            assert!(
                nav_bounds.width >= vp.width - 48.0,
                "compact Settings category {nav_id:?} must span full row width at {vp:?}: {nav_bounds:?}"
            );
            prev_y = nav_bounds.y;
        }

        // Tapping each category drills into its full-screen detail view with Back -> list.
        for (nav_id, expected_tab) in &nav_ids {
            let _ = click_id_at(&mut app, vp, nav_id);
            assert_eq!(app.inspect_ui_state().settings_tab, *expected_tab);

            let back_bounds = find_id_bounds(&app, vp, SETTINGS_BACK_BUTTON_ID);
            assert_bounds_inside_viewport(SETTINGS_BACK_BUTTON_ID, back_bounds, vp);
            let detail_close = find_id_bounds(&app, vp, "settings-close");
            assert_bounds_inside_viewport("settings-close", detail_close, vp);

            {
                let mut sim = sim_at(&app, vp);
                assert!(
                    sim.find(selector::id("settings-nav-typography")).is_err(),
                    "compact Settings detail view must not pile category tabs at the top ({vp:?})"
                );
            }

            if *expected_tab == SettingsTab::Typography {
                let lh = find_id_bounds(&app, vp, "settings-line-height-stepper");
                assert_bounds_inside_viewport("settings-line-height-stepper", lh, vp);
            }

            let _ = click_id_at(&mut app, vp, SETTINGS_BACK_BUTTON_ID);
            assert!(
                app.inspect_ui_state().overlays.settings_open,
                "tapping Back in compact Settings detail must keep Settings open at {vp:?}"
            );
            let _ = find_id_bounds(&app, vp, "settings-nav-typography");
        }

        // Hardware Back / DismissOverlay pops detail -> category list first, then closes Settings.
        let _ = click_id_at(&mut app, vp, "settings-nav-writing");
        let _ = find_id_bounds(&app, vp, SETTINGS_BACK_BUTTON_ID);
        assert!(app.handle_platform_back_request());
        assert!(
            app.inspect_ui_state().overlays.settings_open,
            "first hardware Back from compact Settings detail must return to category list"
        );
        let _ = find_id_bounds(&app, vp, "settings-nav-writing");
        assert!(app.handle_platform_back_request());
        assert!(
            !app.inspect_ui_state().overlays.settings_open,
            "second hardware Back from compact Settings root list must close Settings"
        );

        // OpenSettingsTab (e.g. from Command Palette) opens directly into that category detail.
        let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));
        let _ = find_id_bounds(&app, vp, SETTINGS_BACK_BUTTON_ID);
        let _ = find_id_bounds(&app, vp, "settings-line-height-stepper");
    }

    let _ = click_id_at(&mut app, VP_SMALL_PHONE, "settings-close");
    assert!(!app.inspect_ui_state().overlays.settings_open);
}

#[test]
fn file_menu_submenus_render_inline_on_narrow_viewports_without_horizontal_overflow() {
    let (_dir, mut app) = boot_app_with_text("# Export test\n\nBody.");

    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);
        let _ = app.update(Message::ToggleFileMenu);
        let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Export));
        assert_eq!(
            app.inspect_ui_state().file_menu_sub,
            FileMenuSubmenu::Export
        );

        let md_bounds = {
            let mut sim = sim_at(&app, vp);
            sim.find("Markdown")
                .unwrap_or_else(|e| panic!("Export Markdown row missing at {vp:?}: {e:?}"))
                .bounds()
        };
        assert_bounds_inside_viewport("Export > Markdown", md_bounds, vp);

        let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Import));
        let fountain_bounds = {
            let mut sim = sim_at(&app, vp);
            sim.find("Fountain")
                .unwrap_or_else(|e| panic!("Import Fountain row missing at {vp:?}: {e:?}"))
                .bounds()
        };
        assert_bounds_inside_viewport("Import > Fountain", fountain_bounds, vp);

        let _ = app.update(Message::CloseFileMenu);
    }
}

#[test]
fn all_modals_and_popovers_fit_inside_mobile_portrait_and_landscape_viewports() {
    let (_dir, mut app) =
        boot_app_with_text_and_citation("A sample paragraph for modal checks.", Some("knuth1981"));
    app.set_atproto_session_for_tests(Some(sample_atproto_session()));
    let cite_key = app
        .citations_ui
        .search_index
        .load()
        .search("", 1)
        .into_iter()
        .next()
        .expect("seeded citation")
        .cite_key;
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    app.dispatch_editor_key_stroke(KeyStroke::plain('!'));

    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);

        // 1. Command Palette
        let _ = app.update(Message::Palette(PaletteMessage::Open));
        assert_bounds_inside_viewport(
            "command-palette-modal",
            find_id_bounds(&app, vp, "command-palette-modal"),
            vp,
        );
        assert_bounds_inside_viewport(
            "command-palette-input",
            find_id_bounds(&app, vp, "command-palette-input"),
            vp,
        );
        let _ = app.update(Message::Palette(PaletteMessage::Close));

        // 2. Citation Editor
        let _ = app.update(Message::OpenCitationEditor(cite_key.clone()));
        assert_bounds_inside_viewport(
            CITATION_EDITOR_MODAL_ID,
            find_id_bounds(&app, vp, CITATION_EDITOR_MODAL_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            "citation-editor-title",
            find_id_bounds(&app, vp, "citation-editor-title"),
            vp,
        );
        let _ = click_text_at(&mut app, vp, "Save changes");
        assert!(!app.is_citation_editor_open());

        // 3. Publish dialog
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
        assert_bounds_inside_viewport(
            PUBLISH_DIALOG_ID,
            find_id_bounds(&app, vp, PUBLISH_DIALOG_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            PUBLISH_SUBMIT_ID,
            find_id_bounds(&app, vp, PUBLISH_SUBMIT_ID),
            vp,
        );
        let _ = click_id_at(&mut app, vp, PUBLISH_CANCEL_ID);
        assert!(!app.is_publish_dialog_open());

        // 4. Kill-Ring picker (via real Emacs C-c y chord)
        app.dispatch_editor_key_stroke(KeyStroke::ctrl('c'));
        app.dispatch_editor_key_stroke(KeyStroke::plain('y'));
        assert!(app.is_kill_ring_picker_open());
        assert_bounds_inside_viewport(
            KILL_RING_MODAL_ID,
            find_id_bounds(&app, vp, KILL_RING_MODAL_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            "kill-ring-search",
            find_id_bounds(&app, vp, "kill-ring-search"),
            vp,
        );
        let _ = click_text_at(&mut app, vp, "Close");
        assert!(!app.is_kill_ring_picker_open());

        // 5. Edit Entity modal
        let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenAdd));
        assert_bounds_inside_viewport(
            EDIT_ENTITY_MODAL_ID,
            find_id_bounds(&app, vp, EDIT_ENTITY_MODAL_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            EDIT_ENTITY_NAME_INPUT_ID,
            find_id_bounds(&app, vp, EDIT_ENTITY_NAME_INPUT_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            EDIT_ENTITY_SAVE_ID,
            find_id_bounds(&app, vp, EDIT_ENTITY_SAVE_ID),
            vp,
        );
        let _ = click_id_at(&mut app, vp, EDIT_ENTITY_CANCEL_ID);
        assert!(!app.is_edit_entity_modal_open());

        // 6. Unsaved Changes dialog
        let _ = app.update(Message::RequestQuit);
        assert_bounds_inside_viewport(
            UNSAVED_CHANGES_DIALOG_ID,
            find_id_bounds(&app, vp, UNSAVED_CHANGES_DIALOG_ID),
            vp,
        );
        assert_bounds_inside_viewport(
            UNSAVED_DIALOG_SAVE_ID,
            find_id_bounds(&app, vp, UNSAVED_DIALOG_SAVE_ID),
            vp,
        );
        let _ = click_id_at(&mut app, vp, UNSAVED_DIALOG_CANCEL_ID);
        assert!(!app.is_unsaved_changes_dialog_open());

        // 7. Session Timer popover
        let _ = app.update(Message::SessionTimer(SessionTimerAction::TogglePopover));
        assert_bounds_inside_viewport(
            SESSION_TIMER_POPOVER_ID,
            find_id_bounds(&app, vp, SESSION_TIMER_POPOVER_ID),
            vp,
        );
        let _ = click_id_at(&mut app, vp, SESSION_TIMER_START_PAUSE_ID);
        assert!(app.session_timer_is_ticking());
        let _ = app.update(Message::SessionTimer(SessionTimerAction::ToggleStartPause));
        let _ = app.update(Message::SessionTimer(SessionTimerAction::ClosePopover));
    }
}

#[test]
fn vertical_split_panes_stack_below_640px_and_restore_side_by_side_without_mutating_layout() {
    let (_dir, mut app) = boot_app_with_text("Pane one content.");
    let p1 = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(p1));
    let _ = app.update(Message::TabDragStart(p1, 1, "Untitled".to_owned()));
    let _ = app.update(Message::TabDropOn(p1, DropZone::Right));

    let pane_ids = app.workspace.pane_ids();
    assert_eq!(pane_ids.len(), 2);
    assert!(matches!(
        app.workspace.root,
        PaneNode::Split {
            axis: SplitAxis::Vertical,
            ..
        }
    ));
    let id1 = format!("workspace-pane-{}", pane_ids[0].0);
    let id2 = format!("workspace-pane-{}", pane_ids[1].0);

    // Desktop: side-by-side.
    resize_app(&mut app, VP_DESKTOP);
    let b1_desk = find_id_bounds(&app, VP_DESKTOP, &id1);
    let b2_desk = find_id_bounds(&app, VP_DESKTOP, &id2);
    assert!(
        b1_desk.x + b1_desk.width <= b2_desk.x + 2.0,
        "desktop vertical split must place panes side-by-side: {b1_desk:?} vs {b2_desk:?}"
    );

    // Phone (< 640 px): stacked vertically, non-overlapping, WorkspaceLayout untouched!
    resize_app(&mut app, VP_PHONE);
    assert!(
        matches!(
            app.workspace.root,
            PaneNode::Split {
                axis: SplitAxis::Vertical,
                ..
            }
        ),
        "narrow resize must NOT mutate WorkspaceLayout axis"
    );
    let b1_phone = find_id_bounds(&app, VP_PHONE, &id1);
    let b2_phone = find_id_bounds(&app, VP_PHONE, &id2);
    assert_bounds_inside_viewport(&id1, b1_phone, VP_PHONE);
    assert_bounds_inside_viewport(&id2, b2_phone, VP_PHONE);
    assert!(
        b1_phone.y + b1_phone.height <= b2_phone.y + 2.0,
        "phone viewport must stack vertical split panes vertically: {b1_phone:?} vs {b2_phone:?}"
    );

    // Resize back to desktop: side-by-side restored.
    resize_app(&mut app, VP_DESKTOP);
    let b1_back = find_id_bounds(&app, VP_DESKTOP, &id1);
    let b2_back = find_id_bounds(&app, VP_DESKTOP, &id2);
    assert!(
        b1_back.x + b1_back.width <= b2_back.x + 2.0,
        "restored desktop vertical split must return side-by-side: {b1_back:?} vs {b2_back:?}"
    );
}

#[test]
fn compact_titlebar_exposes_command_palette_button_and_touch_friendly_controls() {
    let (_dir, mut app) = boot_app_with_text("Titlebar test with a very long document name.");

    for vp in [VP_PHONE, VP_SMALL_PHONE] {
        resize_app(&mut app, vp);
        let control_ids = [
            "titlebar-toggle-outline",
            TITLEBAR_FILE_MENU_ID,
            TITLEBAR_UNDO_ID,
            TITLEBAR_REDO_ID,
            TITLEBAR_COMMAND_PALETTE_ID,
            "titlebar-toggle-settings",
            "titlebar-toggle-right-panel",
        ];
        let mut rects = Vec::new();
        for id in control_ids {
            let b = find_id_bounds(&app, vp, id);
            assert_bounds_inside_viewport(id, b, vp);
            assert!(
                b.height >= 32.0,
                "compact titlebar control {id:?} must be touch-friendly (>= 32 px tall): {b:?}"
            );
            rects.push((id, b));
        }
        let title_bounds = find_id_bounds(&app, vp, "single-tab-window-title");
        assert_bounds_inside_viewport("single-tab-window-title", title_bounds, vp);
        rects.push(("single-tab-window-title", title_bounds));
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    rects[i].1.intersection(&rects[j].1).is_none(),
                    "titlebar controls {:?} and {:?} overlapped at {vp:?}",
                    rects[i].0,
                    rects[j].0
                );
            }
        }
        let _ = click_id_at(&mut app, vp, TITLEBAR_COMMAND_PALETTE_ID);
        assert!(
            app.is_command_palette_open(),
            "tapping compact Command Palette button must open Command Palette"
        );
        let _ = app.update(Message::Palette(PaletteMessage::Close));
    }
}

#[test]
fn wordstar_hud_and_margin_comment_pill_fit_and_activate_on_phone_viewports() {
    let (_dir, mut app) = boot_app_with_text("Paragraph with a margin comment and WordStar HUD.");
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Check phrasing on mobile.");

    // 1. Margin comment collapsed pill clicks open the composer inside viewport bounds.
    for vp in [VP_PHONE, VP_SMALL_PHONE] {
        resize_app(&mut app, vp);
        let _ = click_id_at(&mut app, vp, "margin-comment-pill-0");
        let editor_bounds = find_id_bounds(&app, vp, MARGIN_COMMENT_EDITOR_ID);
        assert_bounds_inside_viewport(MARGIN_COMMENT_EDITOR_ID, editor_bounds, vp);
        let _ = app.update(Message::DismissOverlay);
    }

    // 2. WordStar HUD Action Deck wraps cleanly inside 320..375 px so every slot stays clickable.
    let _ = app.update(Message::SetKeymap(KeymapMode::WordStar));
    let _ = app.update(Message::WordStarCtrlChanged(true));
    let _ = app.update(Message::WordStarDwellTimeout(1));
    let deck_slots = [
        WORDSTAR_SLOT_PASTE_ID,
        WORDSTAR_SLOT_UNDO_ID,
        WORDSTAR_SLOT_REDO_ID,
        WORDSTAR_SLOT_MOVE_UP_ID,
        WORDSTAR_SLOT_MOVE_DOWN_ID,
        WORDSTAR_SLOT_DUPLICATE_ID,
        WORDSTAR_SLOT_TURN_INTO_ID,
        WORDSTAR_SLOT_INSERT_BELOW_ID,
    ];
    for vp in [VP_PHONE, VP_SMALL_PHONE] {
        resize_app(&mut app, vp);
        let deck_bounds = find_id_bounds(&app, vp, WORDSTAR_RAIL_DECK_ID);
        assert_bounds_inside_viewport(WORDSTAR_RAIL_DECK_ID, deck_bounds, vp);
        for slot_id in deck_slots {
            let slot_bounds = find_id_bounds(&app, vp, slot_id);
            assert_bounds_inside_viewport(slot_id, slot_bounds, vp);
        }
    }
    let before_blocks = app.inspect_ui_state().active_doc_blocks.len();
    let _ = click_id_at(&mut app, VP_SMALL_PHONE, WORDSTAR_SLOT_DUPLICATE_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        before_blocks + 1,
        "clicking wrapped WordStar Duplicate slot on 320 px phone must duplicate the active block"
    );
}

#[test]
fn sway_qa_regressions_docked_tablet_titlebar_and_narrow_hud_toast_do_not_clip() {
    use folio_ui::app::STATUS_AUTOSAVE_INDICATOR_ID;

    let (_dir, mut app) = boot_app_with_text("# Responsive Craft\n\nBody paragraph.");
    app.set_motion_instant_mode(true);

    // 1. Given a 768x960 tablet viewport with Left Outline docked (center_editor_width = 444 px)
    let vp_tablet = Size::new(768.0, 960.0);
    resize_app(&mut app, vp_tablet);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));

    // Then the center titlebar switches to compact controls and keeps Settings, Right Panel,
    // and Window Close buttons completely inside [0..768, 0..960].
    for id in [
        "titlebar-toggle-settings",
        "titlebar-toggle-right-panel",
        "window-close-btn",
    ] {
        let b = find_id_bounds(&app, vp_tablet, id);
        assert_bounds_inside_viewport(id, b, vp_tablet);
    }

    // 2. Given a 320x568 phone viewport with status bar visible, Autosaved active document,
    // and a long transient toast simultaneously
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::SetShowStatusBar(true));
    let _ = app.update(Message::SetHideStatusBarInFocus(false));
    app.set_autosave_clock_ms(Some(1_000_000));
    let _ = app.apply_platform_surrounding_edits(vec![
        iced_winit::platform_ime::SurroundingEdit::Replace {
            delete_before_chars: 0,
            delete_after_chars: 0,
            text: "!".into(),
        },
    ]);
    app.advance_autosave_clock_ms(1000);
    app.flush_autosave_worker_sync();
    let missing_long = _dir
        .path()
        .join("missing-very-long-recovered-manuscript-draft-chapter-one.md");
    let _ = app.update(Message::OpenRecentFile(missing_long));
    resize_app(&mut app, VP_SMALL_PHONE);

    // Then the right-hand Autosaved indicator stays completely inside [0..320, 0..568].
    let autosave_bounds = find_id_bounds(&app, VP_SMALL_PHONE, STATUS_AUTOSAVE_INDICATOR_ID);
    assert_bounds_inside_viewport(STATUS_AUTOSAVE_INDICATOR_ID, autosave_bounds, VP_SMALL_PHONE);

    // 3. Given a single tab with a very long filename ("extremely-long-manuscript-chapter-title.md")
    // at 320x568 narrow mobile portrait
    let long_doc_path = _dir
        .path()
        .join("extremely-long-manuscript-chapter-title-draft-revision-two-final.md");
    std::fs::write(&long_doc_path, "# Long Title\n\nBody.\n").expect("write long doc");
    let (mut long_app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![long_doc_path],
        settings_path: Some(_dir.path().join("long_settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    long_app.set_motion_instant_mode(true);
    resize_app(&mut long_app, VP_SMALL_PHONE);
    let title_box_bounds = find_id_bounds(&long_app, VP_SMALL_PHONE, "single-tab-window-title");
    assert_bounds_inside_viewport("single-tab-window-title", title_box_bounds, VP_SMALL_PHONE);

    struct TitleTextSelector;
    impl iced_test::Selector for TitleTextSelector {
        type Output = (String, iced::Rectangle);
        fn select(
            &mut self,
            candidate: iced_test::selector::Candidate<'_>,
        ) -> Option<Self::Output> {
            match candidate {
                iced_test::selector::Candidate::Text {
                    content, bounds, ..
                } if content.starts_with("extremely") => Some((content.to_owned(), bounds)),
                _ => None,
            }
        }
        fn description(&self) -> String {
            "titlebar text starting with 'extremely'".into()
        }
    }

    let mut sim = Simulator::with_size(
        IcedSettings::default(),
        VP_SMALL_PHONE,
        long_app.view(),
    );
    let (rendered_title, _clamped_bounds) = sim
        .find(TitleTextSelector)
        .expect("find rendered long titlebar text at 320x568");
    assert!(
        rendered_title.ends_with('…'),
        "long filename at 320x568 must end with an ellipsis '…', got {rendered_title:?}"
    );
    // Measure the true unclamped glyph run width of `rendered_title` at 12.5 px so `.clip(true)`
    // cannot hide mid-glyph overflow behind clamped layout node bounds.
    struct UnclampedMeasureSelector;
    impl iced_test::Selector for UnclampedMeasureSelector {
        type Output = iced::Rectangle;
        fn select(
            &mut self,
            candidate: iced_test::selector::Candidate<'_>,
        ) -> Option<Self::Output> {
            match candidate {
                iced_test::selector::Candidate::Text { bounds, .. } => Some(bounds),
                _ => None,
            }
        }
        fn description(&self) -> String {
            "unclamped measured text".into()
        }
    }
    let measure_el: iced::Element<'_, ()> = iced::widget::text(rendered_title.clone())
        .size(12.5)
        .wrapping(iced::widget::text::Wrapping::None)
        .into();
    let mut measure_sim = Simulator::with_size(
        IcedSettings::default(),
        Size::new(2000.0, 60.0),
        measure_el,
    );
    let unclamped_w = measure_sim
        .find(UnclampedMeasureSelector)
        .expect("measure unclamped title width")
        .width;
    let inner_avail_w = title_box_bounds.width - 8.0;
    assert!(
        unclamped_w <= inner_avail_w + 0.5,
        "rendered title {rendered_title:?} has unclamped glyph width {unclamped_w:.1} px > inner title box width {inner_avail_w:.1} px (hard-clips mid-glyph!)"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn active_block_handle_pos_stays_inside_viewport_and_prefers_above_block(
        vp_w in 280.0f32..=1600.0,
        vp_h in 220.0f32..=1200.0,
        br_x in 8.0f32..=200.0,
        br_y in -20.0f32..=1000.0,
        br_h in 20.0f32..=900.0,
        pill_h in prop_oneof![Just(28.0f32), Just(56.0f32)],
    ) {
        let br_w = (vp_w - br_x - 12.0).max(80.0);
        let br = folio_ui::VisibleBlockRect {
            block_idx: 0,
            block_type: folio_core::BlockType::Text,
            x: br_x.min(vp_w - 90.0).max(8.0),
            y: br_y.min(vp_h - 10.0),
            width: br_w,
            height: br_h,
            grip_y: br_y.max(4.0),
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
        };
        let pill = Size::new(if pill_h > 40.0 { 268.0 } else { 68.0 }, pill_h);
        let pos = compute_active_block_handle_pos(br, Size::new(vp_w, vp_h), pill);
        prop_assert!(pos.x.is_finite() && pos.y.is_finite());
        prop_assert!(pos.x >= 0.0 && pos.x + pill.width <= vp_w + 0.5);
        prop_assert!(pos.y >= 0.0 && pos.y + pill.height <= vp_h + 0.5);
        let expected_right = (br.x + br.width - pill.width).clamp(4.0, (vp_w - pill.width - 4.0).max(4.0));
        prop_assert!(
            (pos.x - expected_right).abs() <= 0.5,
            "pill must right-align to active block (got x={}, expected {})",
            pos.x,
            expected_right
        );
        if br.y >= pill.height + 2.0 && br.y <= vp_h - 4.0 {
            prop_assert!(
                pos.y + pill.height <= br.y + 0.5,
                "when room exists above the active block (br.y={}), pill must sit above it (pos.y={})",
                br.y,
                pos.y
            );
        } else if br.y + br.height + 4.0 + pill.height <= vp_h {
            prop_assert!(
                pos.y >= br.y + br.height + 3.5,
                "top-of-document block (br.y={}, br.h={}, pill_h={}) must flip pill below block instead of covering its text (pos.y={})",
                br.y,
                br.height,
                pill.height,
                pos.y
            );
        }
    }
    #[test]
    fn pbt_horizontal_strip_edge_fades_reflect_remaining_scroll_travel(
        scroll_x in prop_oneof![
            Just(f32::NAN),
            Just(f32::INFINITY),
            Just(f32::NEG_INFINITY),
            -50.0f32..=1200.0,
        ],
        content_w in 0.0f32..=1200.0,
        viewport_w in 0.0f32..=1200.0,
    ) {
        let (left, right) =
            folio_ui::kinetic_scrollable::compute_horizontal_edge_fades(scroll_x, content_w, viewport_w);
        if content_w <= viewport_w + 1.0 || viewport_w <= 0.5 {
            prop_assert!(!left && !right, "non-overflowing strip must show no edge fades");
        } else {
            let max_scroll = (content_w - viewport_w).max(0.0);
            let clamped_x = if scroll_x.is_finite() {
                scroll_x.clamp(0.0, max_scroll)
            } else {
                0.0
            };
            prop_assert_eq!(left, clamped_x > 1.0);
            prop_assert_eq!(right, (max_scroll - clamped_x) > 1.0);
        }
    }
}

#[test]
fn active_block_floating_pill_appears_on_compact_and_touch_tablets_opens_insert_and_block_menu_and_hides_on_selection() {
    use folio_core::{BlockType, DocPos};
    use folio_ui::BLOCK_INSERT_BOTTOM_BUTTON_ID;
    use folio_ui::doc_widget::DocumentSignal;
    use iced::{Event, touch};

    let (_dir, mut app) = boot_app_with_text("Alpha block.\n\nBeta block.\n\nGamma block.");
    let pid = app.workspace.focused_pane;

    // 1. Desktop wide with no touch input: active-block floating pill stays hidden (desktop uses hover).
    resize_app(&mut app, VP_DESKTOP);
    let _ = app.pump_focused_pane_frame(VP_DESKTOP.width, VP_DESKTOP.height);
    {
        let mut sim = sim_at(&app, VP_DESKTOP);
        assert!(
            sim.find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID)).is_err(),
            "wide desktop without touch input must not render active-block floating pill"
        );
    }

    // 2. Touch tap on a tablet (768x1024) activates the hover-free active-block floating pill!
    resize_app(&mut app, VP_TABLET);
    let _ = app.pump_focused_pane_frame(VP_TABLET.width, VP_TABLET.height);
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: 120.0,
        local_y: 80.0,
        viewport_width: VP_TABLET.width,
        tap_streak: 1,
    }));
    let tablet_pill = find_id_bounds(&app, VP_TABLET, ACTIVE_BLOCK_HANDLE_PILL_ID);
    assert_bounds_inside_viewport(ACTIVE_BLOCK_HANDLE_PILL_ID, tablet_pill, VP_TABLET);

    // 3. Phone width (375x812): floating pill appears immediately with grip + insert buttons.
    resize_app(&mut app, VP_PHONE);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);
    app.set_active_cursor_and_mark(DocPos::new(1, 2), None);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);

    let phone_pill = find_id_bounds(&app, VP_PHONE, ACTIVE_BLOCK_HANDLE_PILL_ID);
    assert_bounds_inside_viewport(ACTIVE_BLOCK_HANDLE_PILL_ID, phone_pill, VP_PHONE);
    let grip_bounds = find_id_bounds(&app, VP_PHONE, "block-drag-gripper");
    let plus_bounds = find_id_bounds(&app, VP_PHONE, BLOCK_INSERT_BOTTOM_BUTTON_ID);
    assert_bounds_inside_viewport("block-drag-gripper", grip_bounds, VP_PHONE);
    assert_bounds_inside_viewport(BLOCK_INSERT_BOTTOM_BUTTON_ID, plus_bounds, VP_PHONE);

    // 4. Tapping `+` opens InsertPicker inside viewport and inserts a new block after active block.
    let _ = click_id_at(&mut app, VP_PHONE, BLOCK_INSERT_BOTTOM_BUTTON_ID);
    let picker_input = find_id_bounds(&app, VP_PHONE, "insert-picker-search");
    assert_bounds_inside_viewport("insert-picker-search", picker_input, VP_PHONE);
    let before_blocks = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::InsertBlockType(pid, 2, BlockType::Quote));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        before_blocks + 1
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].0,
        BlockType::Quote
    );

    // 5. Bubble A omits Duplicate and exposes homologous Copy/Cut/Delete/+, and touch-tapping `⋮⋮`
    //    opens BlockMenu with Flags + Turn into (without duplicating bubble actions or Duplicate).
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);
    {
        let mut sim = sim_at(&app, VP_PHONE);
        assert!(
            sim.find(selector::id("block-bubble-duplicate")).is_err(),
            "Bubble A must not expose the removed Duplicate button"
        );
        assert!(sim.find(selector::id(folio_ui::kit::BLOCK_BUBBLE_COPY_ID)).is_ok());
        assert!(sim.find(selector::id(folio_ui::kit::BLOCK_BUBBLE_CUT_ID)).is_ok());
        assert!(sim.find(selector::id(folio_ui::kit::BLOCK_BUBBLE_DELETE_ID)).is_ok());
    }

    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);
    let grip_pt = find_id_bounds(&app, VP_PHONE, "block-drag-gripper").center();
    let tap_msgs = {
        let mut sim = sim_at(&app, VP_PHONE);
        sim.point_at(grip_pt);
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(1),
                position: grip_pt,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(1),
                position: grip_pt,
            }),
        ]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, tap_msgs);
    let bm_search = find_id_bounds(&app, VP_PHONE, "block-menu-search");
    assert_bounds_inside_viewport("block-menu-search", bm_search, VP_PHONE);
    {
        let mut sim = sim_at(&app, VP_PHONE);
        assert!(sim.find("Turn into").is_ok());
        assert!(
            sim.find(selector::id("block-menu-duplicate")).is_err()
                && sim.find("Duplicate").is_err(),
            "BlockMenu opened from Bubble A must not expose Duplicate"
        );
        assert!(
            sim.find(selector::id(folio_ui::app::BLOCK_MENU_COPY_ID)).is_err(),
            "BlockMenu opened from Bubble A must not duplicate bubble actions"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    // 6. Active inline text selection hides the floating pill so SelectionToolbar stays uncluttered.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);
    {
        let mut sim = sim_at(&app, VP_PHONE);
        assert!(
            sim.find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID)).is_err(),
            "floating block handle pill must hide while text range selection is active"
        );
    }
}

#[test]
fn touch_drag_on_active_block_gripper_reorders_blocks_across_canvas_without_opening_block_menu() {
    use folio_core::DocPos;
    use iced::{Event, touch};

    let (_dir, mut app) = boot_app_with_text("Alpha block.\n\nBeta block.\n\nGamma block.");
    resize_app(&mut app, VP_PHONE);
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);

    let grip_pt = find_id_bounds(&app, VP_PHONE, "block-drag-gripper").center();

    // Step 1: Finger presses directly on the floating `⋮⋮` drag gripper.
    let press_msgs = {
        let mut sim = sim_at(&app, VP_PHONE);
        sim.point_at(grip_pt);
        let _ = sim.simulate([Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(9),
            position: grip_pt,
        })]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, press_msgs);
    assert!(
        app.active_block_drag_drop_invalid_for_tests().is_none() || app.inspect_ui_state().active_doc_blocks.len() == 3
    );

    // Step 2: Finger drags vertically down across the canvas past block 2 ("Gamma block.") and lifts.
    let drag_points = [
        Point::new(grip_pt.x, grip_pt.y + 4.0),
        Point::new(grip_pt.x, grip_pt.y + 60.0),
        Point::new(grip_pt.x, grip_pt.y + 180.0),
        Point::new(grip_pt.x, grip_pt.y + 320.0),
    ];
    for pt in drag_points {
        let move_msgs = {
            let mut sim = sim_at(&app, VP_PHONE);
            sim.point_at(pt);
            let _ = sim.simulate([Event::Touch(touch::Event::FingerMoved {
                id: touch::Finger(9),
                position: pt,
            })]);
            sim.into_messages().collect::<Vec<_>>()
        };
        let _ = apply_msgs(&mut app, move_msgs);
    }

    let lift_pt = drag_points[drag_points.len() - 1];
    let lift_msgs = {
        let mut sim = sim_at(&app, VP_PHONE);
        sim.point_at(lift_pt);
        let _ = sim.simulate([Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(9),
            position: lift_pt,
        })]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, lift_msgs);

    let texts: Vec<String> = app
        .inspect_ui_state()
        .active_doc_blocks
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(
        texts,
        vec![
            "Beta block.".to_owned(),
            "Gamma block.".to_owned(),
            "Alpha block.".to_owned(),
        ],
        "touch dragging block 0 down past block 2 must reorder Alpha to the end"
    );
    app.check_internal_invariants();
}

#[test]
fn regression_touch_drag_pickup_from_above_block_pill_stays_in_home_slot_and_block0_never_bounces_across_midpoint() {
    use folio_core::DocPos;
    use iced::{Event, touch};

    // Given a phone viewport where Block 0 is short (1 line) so Block 1's floating pill sits
    // above Block 0's midpoint, and Block 0 itself sits near the top edge.
    let (_dir, mut app) = boot_app_with_text("One.\n\nSecond block.\n\nThird block.");
    resize_app(&mut app, VP_PHONE);
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);

    // 1. Touch-press Block 1's above-block floating pill and nudge slightly upward (10 px, > 8 px
    // drag threshold) without intending to cross into Block 0.
    let grip1 = find_id_bounds(&app, VP_PHONE, "block-drag-gripper").center();
    let press1 = {
        let mut sim = sim_at(&app, VP_PHONE);
        sim.point_at(grip1);
        let _ = sim.simulate([Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(11),
            position: grip1,
        })]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, press1);
    let _ = app.update(Message::TouchBlockDragMove(grip1.y));
    let _ = app.update(Message::TouchBlockDragMove(grip1.y - 10.0));
    assert_eq!(
        app.active_block_drag_drop_idx_for_tests(),
        Some(1),
        "picking up Block 1 from its above-block pill with a small upward nudge must stay in Block 1's home slot (gap 1), not jump prematurely to gap 0"
    );
    let _ = app.update(Message::BlockDragRelease);

    // 2. Now grab Block 0 from its tucked top pill and drag slightly past Block 0's midpoint
    // (within Block 0's lower half, before Block 1's midpoint): drop_idx must stay canonical 0
    // rather than bouncing between gap 0 and gap 1.
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(VP_PHONE.width, VP_PHONE.height);
    let grip0 = find_id_bounds(&app, VP_PHONE, "block-drag-gripper").center();
    let press0 = {
        let mut sim = sim_at(&app, VP_PHONE);
        sim.point_at(grip0);
        let _ = sim.simulate([Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(12),
            position: grip0,
        })]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, press0);
    let _ = app.update(Message::TouchBlockDragMove(grip0.y));
    let _ = app.update(Message::TouchBlockDragMove(grip0.y + 12.0));
    assert_eq!(
        app.active_block_drag_drop_idx_for_tests(),
        Some(0),
        "initial Block 0 pickup must target home gap 0"
    );
    let _ = app.update(Message::TouchBlockDragMove(grip0.y + 24.0));
    assert_eq!(
        app.active_block_drag_drop_idx_for_tests(),
        Some(0),
        "dragging across Block 0's own midpoint must stay canonical home gap 0 without bouncing to gap 1"
    );
    let _ = app.update(Message::BlockDragRelease);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "One.",
        "releasing Block 0 in its home slot must leave document order unchanged"
    );
}

#[test]
fn phone_viewports_block_pane_splitting_and_drop_zones() {
    use folio_core::EditorCommand;
    use folio_ui::doc_widget::DocumentSignal;

    let (_dir, mut app) = boot_app_with_text("Phone split guard content.");
    let p1 = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(p1));

    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);
        let _ = app.update(Message::TabDragStart(p1, 1, "Untitled".to_owned()));
        assert!(
            !app.inspect_ui_state().overlays.is_dragging_tab,
            "TabDragStart must not enter drag state on phone viewport {vp:?}"
        );
        assert_eq!(
            app.workspace.active_tab_index_of(p1),
            Some(1),
            "TabDragStart must still select the tapped tab on phone viewport {vp:?}"
        );

        let _ = app.update(Message::TabHoverDrop(Some((p1, DropZone::Right))));
        let _ = app.update(Message::TabDropOn(p1, DropZone::Right));
        assert_eq!(
            app.workspace.pane_count(),
            1,
            "TabDropOn(Right) must not split pane on phone viewport {vp:?}"
        );
        let _ = app.update(Message::TabDropOn(p1, DropZone::Bottom));
        assert_eq!(
            app.workspace.pane_count(),
            1,
            "TabDropOn(Bottom) must not split pane on phone viewport {vp:?}"
        );

        {
            let mut sim = sim_at(&app, vp);
            assert!(
                sim.find("Split right").is_err() && sim.find("Split below").is_err(),
                "zero split drop-zone overlays may render on phone viewport {vp:?}"
            );
        }

        let _ = app.update(Message::Document(DocumentSignal::AppCommand {
            pane_id: p1.0,
            command: EditorCommand::SplitPaneRight,
        }));
        let _ = app.update(Message::Document(DocumentSignal::AppCommand {
            pane_id: p1.0,
            command: EditorCommand::SplitPaneBelow,
        }));
        assert_eq!(
            app.workspace.pane_count(),
            1,
            "SplitPaneRight/SplitPaneBelow commands must not split panes on phone viewport {vp:?}"
        );

        let pctx = app.command_palette_context_snapshot();
        assert_eq!(
            pctx.pane_split_policy,
            PaneSplitPolicy::DisabledOnPhone,
            "PaletteContext must report DisabledOnPhone at {vp:?}"
        );
        for cmd in [PaletteCommandId::SplitPaneRight, PaletteCommandId::SplitPaneBelow] {
            assert_eq!(
                command_unavailable_reason(cmd, &pctx),
                Some("Pane splitting is disabled on phone-sized screens"),
                "{cmd:?} must be unavailable on phone viewport {vp:?}"
            );
        }
        let _ = app.update(Message::Palette(PaletteMessage::Execute(
            PaletteCommandId::SplitPaneRight,
        )));
        assert_eq!(app.workspace.pane_count(), 1);
    }
}

#[test]
fn phone_bottom_bar_undo_redo_and_upward_file_menu_while_desktop_keeps_top_bar() {
    let (_dir, mut app) = boot_app_with_text("Initial draft.");

    // Desktop 1280x800: chrome bar stays at top, Undo/Redo buttons absent.
    resize_app(&mut app, VP_DESKTOP);
    let desk_ws = find_id_bounds(&app, VP_DESKTOP, "workspace-root");
    let desk_file = find_id_bounds(&app, VP_DESKTOP, TITLEBAR_FILE_MENU_ID);
    assert!(
        desk_file.y < desk_ws.y,
        "desktop File menu button must sit above workspace-root: file={desk_file:?} ws={desk_ws:?}"
    );
    {
        let mut sim = sim_at(&app, VP_DESKTOP);
        assert!(
            sim.find(selector::id(TITLEBAR_UNDO_ID)).is_err(),
            "desktop top bar must not show mobile Undo button"
        );
        assert!(
            sim.find(selector::id(TITLEBAR_REDO_ID)).is_err(),
            "desktop top bar must not show mobile Redo button"
        );
    }

    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);
        let ws = find_id_bounds(&app, vp, "workspace-root");
        let file_b = find_id_bounds(&app, vp, TITLEBAR_FILE_MENU_ID);

        let mut required_ids = vec![
            "titlebar-toggle-outline",
            TITLEBAR_FILE_MENU_ID,
            TITLEBAR_UNDO_ID,
            TITLEBAR_REDO_ID,
            "titlebar-toggle-settings",
            "titlebar-toggle-right-panel",
        ];
        if app.responsive_metrics().is_compact_center_titlebar() {
            required_ids.push(TITLEBAR_COMMAND_PALETTE_ID);
        }
        let mut rects = Vec::new();
        for id in required_ids {
            let b = find_id_bounds(&app, vp, id);
            assert_bounds_inside_viewport(id, b, vp);
            assert!(
                b.height >= 32.0,
                "bottom bar control {id:?} must be >= 32 px tall at {vp:?}: {b:?}"
            );
            assert!(
                b.y >= ws.y + ws.height - 1.0 && b.y > ws.y,
                "bottom bar control {id:?} must sit below workspace-root at {vp:?}: b={b:?} ws={ws:?}"
            );
            rects.push((id, b));
        }
        let title_b = find_id_bounds(&app, vp, "single-tab-window-title");
        assert_bounds_inside_viewport("single-tab-window-title", title_b, vp);
        rects.push(("single-tab-window-title", title_b));
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    rects[i].1.intersection(&rects[j].1).is_none(),
                    "bottom bar controls {:?} and {:?} overlapped at {vp:?}: {:?} vs {:?}",
                    rects[i].0,
                    rects[j].0,
                    rects[i].1,
                    rects[j].1
                );
            }
        }

        if app.settings.show_status_bar && !app.settings.focus_chrome.hide_status_bar_in_focus {
            let hud_b = find_id_bounds(&app, vp, "status-hud");
            assert!(
                hud_b.y >= ws.y + ws.height - 1.0 && hud_b.y + hud_b.height <= file_b.y + 2.0,
                "status-hud must sit directly above the bottom chrome bar at {vp:?}: hud={hud_b:?} bar={file_b:?} ws={ws:?}"
            );
        }
    }

    // Exercise disabled -> enabled Undo -> Redo transitions on phone bottom bar.
    resize_app(&mut app, VP_PHONE);
    let _ = app.update(Message::SetShowStatusBar(true));
    let _ = app.update(Message::SetHideStatusBarInFocus(false));
    let ws = find_id_bounds(&app, VP_PHONE, "workspace-root");
    let file_b = find_id_bounds(&app, VP_PHONE, TITLEBAR_FILE_MENU_ID);
    let hud_b = find_id_bounds(&app, VP_PHONE, "status-hud");
    assert!(
        hud_b.y >= ws.y + ws.height - 1.0 && hud_b.y + hud_b.height <= file_b.y + 2.0,
        "visible status-hud must sit directly above the bottom bar on phone: hud={hud_b:?} bar={file_b:?}"
    );

    // Initially no undo/redo history: clicking emits no Undo/Redo messages (DocumentWidget may emit Blurred).
    for id in [TITLEBAR_UNDO_ID, TITLEBAR_REDO_ID] {
        let msgs = {
            let mut sim = sim_at(&app, VP_PHONE);
            let b = sim.find(selector::id(id)).expect("button present").bounds();
            sim.point_at(b.center());
            let _ = sim.simulate(iced_test::simulator::click());
            sim.into_messages().collect::<Vec<_>>()
        };
        assert!(
            !msgs
                .iter()
                .any(|m| matches!(m, Message::ContextUndo | Message::ContextRedo)),
            "disabled {id:?} must emit no ContextUndo/ContextRedo messages when history is empty, got {msgs:?}"
        );
    }

    let original = app.inspect_ui_state().active_doc_blocks.clone();
    app.type_in_block_at(0, 0, "Added ");
    let edited = app.inspect_ui_state().active_doc_blocks.clone();
    assert_ne!(edited, original);

    let undo_msgs = {
        let mut sim = sim_at(&app, VP_PHONE);
        let b = sim.find(selector::id(TITLEBAR_UNDO_ID)).expect("undo button").bounds();
        sim.point_at(b.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    assert!(
        undo_msgs.iter().any(|m| matches!(m, Message::ContextUndo)),
        "clicking enabled Undo must emit Message::ContextUndo, got {undo_msgs:?}"
    );
    apply_msgs(&mut app, undo_msgs);
    assert_eq!(app.inspect_ui_state().active_doc_blocks, original);

    let redo_msgs = {
        let mut sim = sim_at(&app, VP_PHONE);
        let b = sim.find(selector::id(TITLEBAR_REDO_ID)).expect("redo button").bounds();
        sim.point_at(b.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    assert!(
        redo_msgs.iter().any(|m| matches!(m, Message::ContextRedo)),
        "clicking enabled Redo must emit Message::ContextRedo, got {redo_msgs:?}"
    );
    apply_msgs(&mut app, redo_msgs);
    assert_eq!(app.inspect_ui_state().active_doc_blocks, edited);

    assert_upward_file_menu_on_phones(&mut app);
}

fn assert_upward_file_menu_on_phones(app: &mut FolioApp) {
    // Upward File menu anchoring on VP_PHONE and VP_SMALL_PHONE.
    for vp in [VP_PHONE, VP_SMALL_PHONE] {
        resize_app(app, vp);
        let bar_file_b = find_id_bounds(app, vp, TITLEBAR_FILE_MENU_ID);
        let _ = click_id_at(app, vp, TITLEBAR_FILE_MENU_ID);
        let new_tab_b = {
            let mut sim = sim_at(app, vp);
            sim.find("New Tab").expect("New Tab row").bounds()
        };
        let meta_b = {
            let mut sim = sim_at(app, vp);
            sim.find("Title Page & Metadata")
                .expect("Title Page & Metadata row")
                .bounds()
        };
        assert_bounds_inside_viewport("File > New Tab", new_tab_b, vp);
        assert_bounds_inside_viewport("File > Title Page & Metadata", meta_b, vp);
        assert!(
            new_tab_b.y + new_tab_b.height <= bar_file_b.y + 1.0,
            "File menu must anchor above the bottom bar at {vp:?}: new_tab={new_tab_b:?} bar={bar_file_b:?}"
        );
        assert!(
            meta_b.y + meta_b.height <= bar_file_b.y + 1.0
                && bar_file_b.y - (meta_b.y + meta_b.height) <= 60.0,
            "File menu bottom item must sit right above the bottom bar at {vp:?}: meta={meta_b:?} bar={bar_file_b:?}"
        );
        let _ = app.update(Message::CloseFileMenu);
    }
}

#[test]
fn mobile_settings_integrations_hides_local_browser_archives_and_ignores_mutations() {
    let (_dir, mut app) = boot_app_with_text("Integrations capability check.");
    app.set_local_browser_archive_supported_for_tests(Some(false));

    let orig_ff = app.settings.integrations.local_firefox_archive_enabled;
    let orig_chrome = app.settings.integrations.local_chrome_archive_enabled;

    for vp in [VP_PHONE, VP_DESKTOP] {
        resize_app(&mut app, vp);
        let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
        {
            let mut sim = sim_at(&app, vp);
            assert!(
                sim.find(selector::id(SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID)).is_err(),
                "mobile must hide local Firefox SQLite checkbox at {vp:?}"
            );
            assert!(
                sim.find(selector::id(SETTINGS_LOCAL_CHROME_CHECKBOX_ID)).is_err(),
                "mobile must hide local Chrome SQLite checkbox at {vp:?}"
            );
            for kept in [
                SETTINGS_FIREFOX_SIGNIN_ID,
                SETTINGS_ATPROTO_SIGNIN_ID,
                SETTINGS_SUBSTACK_CONNECT_ID,
            ] {
                let b = sim
                    .find(selector::id(kept))
                    .unwrap_or_else(|e| panic!("mobile Integrations must keep {kept:?} at {vp:?}: {e:?}"))
                    .bounds();
                assert_bounds_inside_viewport(kept, b, vp);
            }
        }
        let _ = app.update(Message::CloseSettings);
    }

    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetLocalFirefoxArchiveEnabled(!orig_ff),
    ));
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetLocalChromeArchiveEnabled(!orig_chrome),
    ));
    assert_eq!(app.settings.integrations.local_firefox_archive_enabled, orig_ff);
    assert_eq!(app.settings.integrations.local_chrome_archive_enabled, orig_chrome);
    assert!(!app.has_firefox_watcher_running());

    // When supported (desktop), both local browser archive checkboxes render.
    app.set_local_browser_archive_supported_for_tests(Some(true));
    resize_app(&mut app, VP_DESKTOP);
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Integrations));
    let mut sim = sim_at(&app, VP_DESKTOP);
    assert!(sim.find(selector::id(SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID)).is_ok());
    assert!(sim.find(selector::id(SETTINGS_LOCAL_CHROME_CHECKBOX_ID)).is_ok());
}

// =========================================================================
// Android QA Fix Wave P1B specs (RED-first)
// =========================================================================

#[test]
fn quote_short_badge_uses_inter_supported_left_double_quote() {
    assert_eq!(
        folio_core::BlockType::Quote.short_badge(),
        "\u{201C}",
        "Quote block badge must use Inter-supported U+201C instead of U+275D"
    );
}

#[test]
fn landscape_phone_workbench_uses_overlay_sheets_without_colliding_and_keeps_command_palette() {
    let vp_land = Size::new(808.0, 360.0);
    let (_dir, mut app) = boot_app_with_text("# Landscape Check\n\nReadable body prose.");
    resize_app(&mut app, vp_land);

    {
        let mut sim = sim_at(&app, vp_land);
        assert!(
            sim.find(selector::id(TITLEBAR_WORKBENCH_ID)).is_err(),
            "landscape phone bottom bar must hide the dual-sidebar Workbench button"
        );
    }

    let _ = app.update(Message::ToggleWorkbench);
    assert!(app.settings.panels.outline_open && app.settings.panels.right_panel_open);

    let ws_bounds = find_id_bounds(&app, vp_land, "workspace-root");
    assert!(
        ws_bounds.width >= vp_land.width - 4.0,
        "landscape phone Workbench must not dock a sidebar beside editor: {ws_bounds:?}"
    );
    let left_present = {
        let mut sim = sim_at(&app, vp_land);
        sim.find(selector::id(LEFT_OVERLAY_DRAWER_ID)).is_ok()
    };
    let right_present = {
        let mut sim = sim_at(&app, vp_land);
        sim.find(selector::id(RIGHT_OVERLAY_DRAWER_ID)).is_ok()
    };
    assert!(
        left_present ^ right_present,
        "landscape phone Workbench must render exactly one overlay drawer at a time (left={left_present}, right={right_present})"
    );

    let drawer_id = if left_present {
        LEFT_OVERLAY_DRAWER_ID
    } else {
        RIGHT_OVERLAY_DRAWER_ID
    };
    let drawer_b = find_id_bounds(&app, vp_land, drawer_id);
    let scrim_b = find_id_bounds(&app, vp_land, OVERLAY_SIDEBAR_SCRIM_ID);
    let tap_x = if left_present {
        (drawer_b.x + drawer_b.width + 20.0).min(scrim_b.width - 8.0)
    } else {
        (drawer_b.x * 0.5).max(8.0)
    };
    let msgs = click_point_at(&mut app, vp_land, Point::new(tap_x, vp_land.height * 0.5));
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::DismissOverlaySidebars)),
        "tapping scrim on landscape phone must dismiss overlay sidebars"
    );
    assert!(
        !app.settings.panels.outline_open && !app.settings.panels.right_panel_open,
        "tapping scrim on landscape phone must close both overlay-projected panels"
    );

    let cmd_b = find_id_bounds(&app, vp_land, TITLEBAR_COMMAND_PALETTE_ID);
    assert_bounds_inside_viewport(TITLEBAR_COMMAND_PALETTE_ID, cmd_b, vp_land);
    let _ = click_id_at(&mut app, vp_land, TITLEBAR_COMMAND_PALETTE_ID);
    assert!(app.is_command_palette_open());
}

#[test]
fn phone_bottom_bar_multi_tab_reveals_active_tab_and_close_button_without_clipping() {
    struct ScrollMetricsById(iced::widget::Id);
    impl iced_test::Selector for ScrollMetricsById {
        type Output = (Rectangle, Rectangle, iced::Vector);
        fn select(
            &mut self,
            candidate: iced_test::selector::Candidate<'_>,
        ) -> Option<Self::Output> {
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
            "tab scroller metrics".into()
        }
    }

    let dir = TempDir::new().expect("temp dir");
    let long_doc = dir.path().join("extremely-long-manuscript-chapter-title.md");
    std::fs::write(&long_doc, "# Long First Tab\n\nBody.").expect("write long doc");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![long_doc],
        settings_path: Some(dir.path().join("tabs_settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_motion_instant_mode(true);
    let pane_id = app.workspace.focused_pane;
    let scroller_id = iced::widget::Id::from(format!("pane-tab-scroller-{}", pane_id.0));

    for vp in [
        VP_PHONE,
        VP_SMALL_PHONE,
        Size::new(412.0, 915.0),
        Size::new(808.0, 360.0),
    ] {
        resize_app(&mut app, vp);
        while app.workspace.tabs_of(pane_id).map_or(0, |t| t.len()) > 1 {
            let _ = app.update(Message::CloseTab(pane_id, 1));
        }
        let _ = app.update(Message::NewTabInPane(pane_id));
        let _ = app.update(Message::NewTabInPane(pane_id));

        for active_idx in [0usize, 2, 1, 0, 2] {
            let _ = app.update(Message::SelectTab(pane_id, active_idx));
            let pill_id = format!("tab-pill-{}-{active_idx}", pane_id.0);
            let close_id = format!("tab-close-{}-{active_idx}", pane_id.0);
            let (scroller_b, _content_b, translation, pill_b, close_b) = {
                let mut sim = sim_at(&app, vp);
                let (sb, cb, tr) = sim
                    .find(ScrollMetricsById(scroller_id.clone()))
                    .unwrap_or_else(|e| {
                        panic!("tab scroller {scroller_id:?} missing at {vp:?}: {e:?}")
                    });
                let pb = sim
                    .find(selector::id(pill_id.clone()))
                    .unwrap_or_else(|e| panic!("tab pill {pill_id:?} missing at {vp:?}: {e:?}"))
                    .bounds();
                let x_b = sim
                    .find(selector::id(close_id.clone()))
                    .unwrap_or_else(|e| panic!("tab close {close_id:?} missing at {vp:?}: {e:?}"))
                    .bounds();
                (sb, cb, tr, pb, x_b)
            };
            let proj_pill = Rectangle::new(
                Point::new(pill_b.x - translation.x, pill_b.y - translation.y),
                pill_b.size(),
            );
            let proj_close = Rectangle::new(
                Point::new(close_b.x - translation.x, close_b.y - translation.y),
                close_b.size(),
            );
            assert_bounds_inside_viewport(&pill_id, proj_pill, vp);
            assert_bounds_inside_viewport(&close_id, proj_close, vp);
            assert!(
                proj_pill.x >= scroller_b.x - 1.0
                    && proj_pill.x + proj_pill.width <= scroller_b.x + scroller_b.width + 1.0,
                "active tab pill {active_idx} clipped in scroller at {vp:?}: pill={proj_pill:?} scroller={scroller_b:?} tr={translation:?}"
            );
            assert!(
                proj_close.x >= scroller_b.x - 1.0
                    && proj_close.x + proj_close.width <= scroller_b.x + scroller_b.width + 1.0,
                "active tab close button {active_idx} clipped in scroller at {vp:?}: close={proj_close:?} scroller={scroller_b:?} tr={translation:?}"
            );
        }

        // Click projected close button on active tab 2 and verify tab closes.
        let close_2_id = format!("tab-close-{}-2", pane_id.0);
        let close_pt = {
            let mut sim = sim_at(&app, vp);
            let (_, _, tr) = sim
                .find(ScrollMetricsById(scroller_id.clone()))
                .expect("tab scroller");
            let cb = sim
                .find(selector::id(close_2_id))
                .expect("tab close 2")
                .bounds();
            Point::new(cb.center_x() - tr.x, cb.center_y() - tr.y)
        };
        let msgs = click_point_at(&mut app, vp, close_pt);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::CloseTab(pid, 2) if *pid == pane_id)),
            "clicking projected close button on active tab 2 at {vp:?} must emit CloseTab, got {msgs:?}"
        );
        assert_eq!(app.workspace.tabs_of(pane_id).map(|t| t.len()), Some(2));
    }
}

#[test]
fn safe_area_background_composites_dim_scrim_for_overlay_drawers_and_modals() {
    use folio_ui::app::ThemeChoice;
    use folio_ui::platform::SafeInsets;
    use folio_ui::theme::{PaperTheme, ThemePreference, composite_over};

    let assert_rgba_eq = |label: &str, got: [f32; 4], exp: [f32; 4]| {
        for i in 0..4 {
            assert!(
                (got[i] - exp[i]).abs() <= 0.005,
                "{label} channel {i}: got {got:?}, expected {exp:?}"
            );
        }
    };

    let (_dir, mut app) =
        boot_app_with_text_and_citation("Safe-area scrim check.", Some("knuth1981"));
    app.set_atproto_session_for_tests(Some(sample_atproto_session()));
    let cite_key = app
        .citations_ui
        .search_index
        .load()
        .search("", 1)
        .into_iter()
        .next()
        .expect("seeded citation")
        .cite_key;
    let _ = app.update(Message::PlatformSafeInsetsChanged(SafeInsets {
        top: 24.0,
        right: 16.0,
        bottom: 12.0,
        left: 16.0,
        ime_bottom: 0.0,
    }));

    // Light & Dark overlay sidebar scrim checks on phone.
    for (pref, theme, expected_alpha) in [
        (ThemePreference::PaperLight, PaperTheme::PaperLight, 0.24_f32),
        (ThemePreference::DarkInk, PaperTheme::DarkInk, 0.42_f32),
    ] {
        let _ = app.update(Message::SelectTheme(ThemeChoice(pref)));
        resize_app(&mut app, VP_PHONE);
        let base_bg = theme.palette().paper;
        assert_rgba_eq("no overlay", app.safe_area_background_rgba(), base_bg);

        let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
        let drawer_desk_bg = theme.palette().paper_recessed;
        let expected_drawer = composite_over([0.0, 0.0, 0.0, expected_alpha], drawer_desk_bg);
        assert_rgba_eq("overlay drawer", app.safe_area_background_rgba(), expected_drawer);

        // Stacked overlay drawer + CitationEditor composites both scrims sequentially.
        let _ = app.update(Message::OpenCitationEditor(cite_key.clone()));
        let expected_stacked = composite_over([0.0, 0.0, 0.0, 0.24], expected_drawer);
        assert_rgba_eq(
            "stacked drawer + citation editor",
            app.safe_area_background_rgba(),
            expected_stacked,
        );
        let _ = app.update(Message::CloseCitationEditor);

        // Compact fullscreen Settings fills with opaque paper (no dark band).
        let _ = app.update(Message::ToggleSettings);
        assert_rgba_eq(
            "compact fullscreen settings",
            app.safe_area_background_rgba(),
            theme.palette().paper,
        );
        let _ = app.update(Message::CloseSettings);
        let _ = app.update(Message::ToggleOutline);
    }

    // Desktop modals over PaperLight.
    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::PaperLight)));
    resize_app(&mut app, VP_DESKTOP);
    let desk_bg = PaperTheme::PaperLight.palette().paper;
    let _ = app.update(Message::SetConfirmBlockDelete(true));

    let _ = app.update(Message::ToggleSettings);
    assert_rgba_eq(
        "desktop settings",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.22], desk_bg),
    );
    let _ = app.update(Message::CloseSettings);

    let _ = app.update(Message::Palette(PaletteMessage::Open));
    assert_rgba_eq(
        "command palette light",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.14], desk_bg),
    );
    let _ = app.update(Message::Palette(PaletteMessage::Close));

    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::OledBlack)));
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    assert_rgba_eq(
        "command palette dark",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.32], PaperTheme::OledBlack.palette().paper),
    );
    let _ = app.update(Message::Palette(PaletteMessage::Close));
    let _ = app.update(Message::SelectTheme(ThemeChoice(ThemePreference::PaperLight)));

    let _ = app.update(Message::OpenCitationEditor(cite_key));
    assert_rgba_eq(
        "citation editor",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.24], desk_bg),
    );
    let _ = app.update(Message::CloseCitationEditor);

    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenAdd));
    assert_rgba_eq(
        "edit entity",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.24], desk_bg),
    );
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::CancelEdit));

    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('c'));
    app.dispatch_editor_key_stroke(KeyStroke::plain('y'));
    assert_rgba_eq(
        "kill ring picker",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.28], desk_bg),
    );
    let _ = app.update(Message::CloseKillRingPicker);

    let pid = app.workspace.focused_pane;
    let _ = app.update(Message::RequestDeleteBlocks(pid, 0));
    assert_rgba_eq(
        "delete confirm",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.28], desk_bg),
    );
    let _ = app.update(Message::CancelDeleteBlocks);

    app.dispatch_editor_key_stroke(KeyStroke::plain('!'));
    let _ = app.update(Message::RequestQuit);
    assert_rgba_eq(
        "unsaved confirm",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.28], desk_bg),
    );
    let _ = app.update(Message::DismissOverlay);

    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    assert_rgba_eq(
        "publish dialog",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.28], desk_bg),
    );
    let _ = app.update(Message::Integrations(IntegrationsAction::ClosePublishDialog));

    let _ = app.update(Message::Integrations(IntegrationsAction::OpenSubstackConnectForm));
    assert_rgba_eq(
        "substack wizard",
        app.safe_area_background_rgba(),
        composite_over([0.0, 0.0, 0.0, 0.28], desk_bg),
    );
    let _ = app.update(Message::Integrations(
        IntegrationsAction::CancelSubstackConnectForm,
    ));
}

#[test]
fn settings_compact_detail_header_titles_are_horizontally_centered() {
    struct HeaderTitleSelector(String);
    impl iced_test::Selector for HeaderTitleSelector {
        type Output = Rectangle;
        fn select(
            &mut self,
            candidate: iced_test::selector::Candidate<'_>,
        ) -> Option<Self::Output> {
            match candidate {
                iced_test::selector::Candidate::Text {
                    content, bounds, ..
                } if content == self.0 && bounds.y < 48.0 => Some(bounds),
                _ => None,
            }
        }
        fn description(&self) -> String {
            format!("header title {:?}", self.0)
        }
    }

    let tabs = [
        (SettingsTab::Typography, "Typography"),
        (SettingsTab::Writing, "Writing"),
        (SettingsTab::Author, "Author"),
        (SettingsTab::Citations, "Citations"),
        (SettingsTab::Integrations, "Integrations"),
        (SettingsTab::Updates, "Updates"),
    ];
    let (_dir, mut app) = boot_app_with_text("Settings header alignment.");
    for vp in [VP_PHONE, VP_SMALL_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);
        for (tab, title) in tabs {
            let _ = app.update(Message::OpenSettingsTab(tab));
            let (title_b, back_b, close_b) = {
                let mut sim = sim_at(&app, vp);
                let tb = sim
                    .find(HeaderTitleSelector(title.to_owned()))
                    .unwrap_or_else(|e| {
                        panic!("header title {title:?} missing at {vp:?}: {e:?}")
                    });
                let bb = sim
                    .find(selector::id(SETTINGS_BACK_BUTTON_ID))
                    .expect("back button")
                    .bounds();
                let cb = sim
                    .find(selector::id("settings-close"))
                    .expect("close button")
                    .bounds();
                (tb, bb, cb)
            };
            assert!(
                (title_b.center_x() - vp.width * 0.5).abs() <= 2.5,
                "Settings header {title:?} not centered at {vp:?}: center_x={} expected={}",
                title_b.center_x(),
                vp.width * 0.5
            );
            assert!(
                title_b.intersection(&back_b).is_none(),
                "Settings header {title:?} overlapped Back at {vp:?}: {title_b:?} vs {back_b:?}"
            );
            assert!(
                title_b.intersection(&close_b).is_none(),
                "Settings header {title:?} overlapped Close at {vp:?}: {title_b:?} vs {close_b:?}"
            );
        }
    }
}

#[test]
fn phone_bottom_bar_ignores_focus_veil_and_oled_disabled_undo_redo_is_legible() {
    use folio_ui::theme::{PaperTheme, contrast_ratio, relative_luminance};

    let (_dir, mut app) = boot_app_with_text("Veil and OLED contrast.");
    app.set_motion_instant_mode(false);
    resize_app(&mut app, VP_DESKTOP);
    let _ = app.update(Message::FocusVeilTimeout);
    let _ = app.step_motion_ms(2_000.0);
    assert!(
        app.chrome_veil() < 0.5,
        "desktop top chrome should dim when FocusVeil times out, got {}",
        app.chrome_veil()
    );

    for vp in [VP_PHONE, VP_LANDSCAPE] {
        resize_app(&mut app, vp);
        let _ = app.update(Message::FocusVeilTimeout);
        let _ = app.step_motion_ms(2_000.0);
        assert!(
            (app.chrome_veil() - 1.0).abs() < 1e-4,
            "phone bottom bar at {vp:?} must stay at full opacity 1.0 under FocusVeil, got {}",
            app.chrome_veil()
        );
    }

    let oled_pal = PaperTheme::OledBlack.palette();
    let disabled = FolioApp::disabled_toolbar_icon_color(PaperTheme::OledBlack, 1.0);
    let disabled_rgba = [disabled.r, disabled.g, disabled.b, disabled.a];
    let ratio = contrast_ratio(disabled_rgba, oled_pal.paper);
    assert!(
        ratio >= 2.8,
        "OLED disabled Undo/Redo icon contrast {ratio:.2} must be >= 2.8 against pure black"
    );
    assert!(
        relative_luminance(disabled_rgba) < relative_luminance(oled_pal.ink),
        "OLED disabled icon must stay dimmer than enabled ink"
    );
}

#[test]
fn kinetic_scrollable_uses_thin_3px_scrollbar_with_transparent_rail() {
    use folio_ui::kinetic_scrollable::{KINETIC_SCROLLBAR_WIDTH_PX, kinetic_scrollbar_style};
    use folio_ui::theme::PaperTheme;
    use iced::widget::scrollable::Status;

    assert!(
        (KINETIC_SCROLLBAR_WIDTH_PX - 3.0).abs() < 1e-4,
        "expected thin 3 px mobile scrollbar, got {KINETIC_SCROLLBAR_WIDTH_PX}"
    );
    let status = Status::Active {
        is_horizontal_scrollbar_disabled: false,
        is_vertical_scrollbar_disabled: false,
    };
    for paper in [PaperTheme::PaperLight, PaperTheme::OledBlack] {
        let style = kinetic_scrollbar_style(&paper.to_iced_theme(), status);
        assert!(
            style.vertical_rail.background.is_none(),
            "mobile scrollbar vertical rail must be transparent for {paper:?}"
        );
    }
}

#[test]
fn desktop_keyboard_shortcut_hints_hide_on_phone_and_touch_and_stay_on_desktop() {
    use folio_ui::doc_widget::DocumentSignal;

    struct ContainsText(String);
    impl iced_test::Selector for ContainsText {
        type Output = Rectangle;
        fn select(
            &mut self,
            candidate: iced_test::selector::Candidate<'_>,
        ) -> Option<Self::Output> {
            match candidate {
                iced_test::selector::Candidate::Text {
                    content, bounds, ..
                } if content.contains(&self.0) => Some(bounds),
                _ => None,
            }
        }
        fn description(&self) -> String {
            format!("text containing {:?}", self.0)
        }
    }

    let (_dir, mut app) = boot_app_with_text("Shortcut hint visibility check.");
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Note.");
    let pid = app.workspace.focused_pane;
    let comment_hint = if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl+↵"
    };

    let check_surface_hints = |app: &mut FolioApp, vp: Size, expect_visible: bool, label: &str| {
        resize_app(app, vp);

        // File menu
        let _ = app.update(Message::ToggleFileMenu);
        {
            let mut sim = sim_at(app, vp);
            for s in ["Ctrl+T", "Ctrl+S"] {
                assert_eq!(
                    sim.find(s).is_ok(),
                    expect_visible,
                    "{label}: File menu hint {s:?} visibility mismatch"
                );
            }
        }
        let _ = app.update(Message::CloseFileMenu);

        // Search drawer
        let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
        {
            let mut sim = sim_at(app, vp);
            assert_eq!(
                sim.find(ContainsText("F3 / Shift+F3".to_owned())).is_ok(),
                expect_visible,
                "{label}: Search F3 hint visibility mismatch"
            );
        }
        let _ = app.update(Message::ToggleOutline);

        // Settings > Writing
        let _ = app.update(Message::OpenSettingsTab(SettingsTab::Writing));
        {
            let mut sim = sim_at(app, vp);
            assert_eq!(
                sim.find(ContainsText("F7 / Shift+F7".to_owned())).is_ok(),
                expect_visible,
                "{label}: Settings spellcheck F7 hint visibility mismatch"
            );
        }
        let _ = app.update(Message::CloseSettings);

        // Margin comment editor
        let _ = app.update(Message::BlockFlag(folio_ui::app::BlockFlagAction::OpenCommentEditor {
            pane_id: pid,
            block_idx: 0,
            comment_idx: None,
            default_flags: BlockFlags::TODO,
        }));
        {
            let mut sim = sim_at(app, vp);
            assert_eq!(
                sim.find(comment_hint).is_ok(),
                expect_visible,
                "{label}: Margin comment hint {comment_hint:?} visibility mismatch"
            );
        }
        let _ = app.update(Message::DismissOverlay);

        // Context menu
        let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
            pane_id: pid.0,
            window_x: 100.0,
            window_y: 120.0,
            has_selection: true,
            click_pos: folio_core::DocPos::new(0, 0),
        }));
        {
            let mut sim = sim_at(app, vp);
            for s in ["Ctrl+X", "Ctrl+C", "Ctrl+V", "Ctrl+A", "Ctrl+Z", "Ctrl+Y"] {
                assert_eq!(
                    sim.find(s).is_ok(),
                    expect_visible,
                    "{label}: Context menu hint {s:?} visibility mismatch"
                );
            }
        }
        let _ = app.update(Message::DismissOverlay);
    };

    check_surface_hints(&mut app, VP_DESKTOP, true, "desktop");
    check_surface_hints(&mut app, VP_PHONE, false, "phone portrait");
    check_surface_hints(&mut app, VP_LANDSCAPE, false, "phone landscape");

    // Touch tablet (non-phone size, last_input_was_touch = true)
    resize_app(&mut app, VP_TABLET);
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: 100.0,
        local_y: 80.0,
        viewport_width: VP_TABLET.width,
        tap_streak: 1,
    }));
    check_surface_hints(&mut app, VP_TABLET, false, "touch tablet");
}

#[test]
fn bdd_with_touch_scale_restores_on_return_unwind_and_isolates_threads() {
    assert_eq!(folio_ui::kit::active_touch_density(), ChromeTouchDensity::Desktop);

    let touch_48 = ChromeTouchDensity::from_chrome(true, 411.0);
    let touch_compact = ChromeTouchDensity::from_chrome(true, 320.0);
    assert_eq!(touch_48.min_target_dp(), Some(ANDROID_MIN_TOUCH_TARGET_DP));
    assert_eq!(touch_48.dense_slot_w_dp(), Some(ANDROID_MIN_TOUCH_TARGET_DP));
    assert_eq!(touch_compact.dense_slot_w_dp(), Some(44.0));

    let inner_seen = folio_ui::kit::with_touch_density(touch_48, || {
        assert_eq!(folio_ui::kit::active_touch_density(), touch_48);
        let nested = folio_ui::kit::with_touch_density(touch_compact, || {
            let d = folio_ui::kit::active_touch_density();
            assert_eq!(d, touch_compact);
            d
        });
        assert_eq!(folio_ui::kit::active_touch_density(), touch_48);
        nested
    });
    assert_eq!(inner_seen, touch_compact);
    assert_eq!(folio_ui::kit::active_touch_density(), ChromeTouchDensity::Desktop);

    let res = std::panic::catch_unwind(|| {
        folio_ui::kit::with_touch_density(touch_48, || {
            assert_eq!(folio_ui::kit::active_touch_density(), touch_48);
            panic!("simulated view panic");
        });
    });
    assert!(res.is_err());
    assert_eq!(folio_ui::kit::active_touch_density(), ChromeTouchDensity::Desktop);

    folio_ui::kit::with_touch_density(touch_48, || {
        let other = std::thread::spawn(folio_ui::kit::active_touch_density)
            .join()
            .expect("worker thread");
        assert_eq!(other, ChromeTouchDensity::Desktop);
        assert_eq!(folio_ui::kit::active_touch_density(), touch_48);
    });
    assert_eq!(folio_ui::kit::active_touch_density(), ChromeTouchDensity::Desktop);
}

fn assert_phone_chrome_non_overlapping_at(app: &mut FolioApp, vp: Size, scale: f32) {
    resize_app(app, vp);
    let _ = app.update(Message::WindowScaleFactorObserved(scale));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    let ws = find_id_bounds(app, vp, "workspace-root");
    let title = find_id_bounds(app, vp, "single-tab-window-title");
    assert_bounds_inside_viewport("single-tab-window-title", title, vp);
    assert!(
        title.y + title.height <= ws.y + 2.0,
        "phone single-tab title must sit in slim top strip above workspace-root at {vp:?}: title={title:?}, ws={ws:?}"
    );

    let min_slot_w = if vp.width < 360.0 { 43.5 } else { 47.5 };
    let bar_ids = [
        "titlebar-toggle-outline",
        TITLEBAR_FILE_MENU_ID,
        TITLEBAR_UNDO_ID,
        TITLEBAR_REDO_ID,
        TITLEBAR_COMMAND_PALETTE_ID,
        "titlebar-toggle-settings",
        "titlebar-toggle-right-panel",
    ];
    let mut rects = Vec::new();
    for id in bar_ids {
        let b = find_id_bounds(app, vp, id);
        assert_bounds_inside_viewport(id, b, vp);
        assert!(
            b.height >= 47.5 && b.width >= min_slot_w,
            "{id:?} below Android touch minimum at {vp:?}: {b:?} (min_w={min_slot_w})"
        );
        rects.push((id, b));
    }
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let (a_id, a) = rects[i];
            let (b_id, b) = rects[j];
            assert!(
                !(a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5),
                "bottom bar overlap at {vp:?} @{scale}x between {a_id} ({a:?}) and {b_id} ({b:?})"
            );
        }
    }
    assert_bounds_inside_viewport(
        "Bubble A",
        find_id_bounds(app, vp, ACTIVE_BLOCK_HANDLE_PILL_ID),
        vp,
    );
}

#[test]
fn bdd_high_dpi_phone_scales_kit_controls_bubbles_and_menus_without_clipping_across_viewports() {
    let (_dir, mut app) = boot_app_with_text(
        "# Heading\n\nFirst paragraph with selectable words for touch toolbar checks.\n\nSecond paragraph.",
    );
    let pid = app.workspace.focused_pane;
    let base_font_px = app.typo.font_size_px;

    let pixel8 = Size::new(411.0, 914.0);
    resize_app(&mut app, pixel8);
    let _ = app.update(Message::WindowScaleFactorObserved(2.625));
    let _ = app.pump_focused_pane_frame(pixel8.width, pixel8.height);
    assert_eq!(app.typo.font_size_px, base_font_px);

    let assert_48dp = |label: &str, b: Rectangle, check_w: bool| {
        assert_bounds_inside_viewport(label, b, pixel8);
        assert!(
            b.height >= 47.5,
            "{label}: height must meet Android 48 dp minimum, got {b:?}"
        );
        if check_w {
            assert!(
                b.width >= 47.5,
                "{label}: width must meet Android 48 dp minimum, got {b:?}"
            );
        }
    };

    // Bubble A (48x48 dp buttons)
    assert_48dp("Bubble A", find_id_bounds(&app, pixel8, ACTIVE_BLOCK_HANDLE_PILL_ID), true);
    assert_48dp(
        "Bubble A Delete",
        find_id_bounds(&app, pixel8, folio_ui::kit::BLOCK_BUBBLE_DELETE_ID),
        true,
    );

    // Bubble C on phone: full `[Copy] [Cut] [Paste?] | [B] [I] [U] [S] | [Link]` at 48x48 dp,
    // scrolling horizontally inside the clamped bubble whenever wider than the phone viewport.
    app.set_active_cursor_and_mark(
        folio_core::DocPos::new(1, 15),
        Some(folio_core::DocPos::new(1, 0)),
    );
    let _ = app.pump_focused_pane_frame(pixel8.width, pixel8.height);
    assert_48dp("Bubble C", find_id_bounds(&app, pixel8, folio_ui::app::SELECTION_TOOLBAR_ID), true);
    for (label, id) in [
        ("Bubble C Bold", folio_ui::app::SELECTION_BOLD_BUTTON_ID),
        ("Bubble C Italic", folio_ui::app::SELECTION_ITALIC_BUTTON_ID),
        ("Bubble C Underline", folio_ui::app::SELECTION_UNDERLINE_BUTTON_ID),
        ("Bubble C Strikethrough", folio_ui::app::SELECTION_STRIKE_BUTTON_ID),
        ("Bubble C Link", folio_ui::app::SELECTION_LINK_BUTTON_ID),
    ] {
        assert_48dp(label, find_id_bounds(&app, pixel8, id), true);
    }
    app.set_active_cursor_and_mark(folio_core::DocPos::new(1, 0), None);

    // Settings controls: dropdown, back, close, checkbox
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));
    assert_48dp("Settings Theme dropdown", find_id_bounds(&app, pixel8, "settings-theme"), false);
    assert_48dp("Settings Back button", find_id_bounds(&app, pixel8, SETTINGS_BACK_BUTTON_ID), true);
    assert_48dp("Settings Close button", find_id_bounds(&app, pixel8, "settings-close"), true);
    let _ = app.update(Message::CloseSettings);

    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Writing));
    assert_48dp(
        "Settings Confirm delete checkbox",
        find_id_bounds(&app, pixel8, folio_ui::app::SETTINGS_CONFIRM_BLOCK_DELETE_ID),
        false,
    );
    let _ = app.update(Message::CloseSettings);

    // BlockMenu flag row
    let _ = app.update(Message::BlockGripperPress(pid, 1, 120.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    assert_48dp(
        "BlockMenu Todo flag row",
        find_id_bounds(&app, pixel8, folio_ui::app::BLOCK_MENU_FLAG_TODO_ID),
        false,
    );
    let _ = app.update(Message::DismissOverlay);

    // Zero clipping / zero overlap across Pixel 8, 360x740, 320x568, and landscape phone
    for (vp, scale) in [
        (pixel8, 2.625_f32),
        (Size::new(360.0, 740.0), 3.0_f32),
        (VP_SMALL_PHONE, 2.0_f32),
        (VP_LANDSCAPE, 2.625_f32),
    ] {
        assert_phone_chrome_non_overlapping_at(&mut app, vp, scale);
    }
}

#[test]
fn regression_high_dpi_phone_block_menu_clears_bottom_bar_and_keeps_uniform_single_line_tiles() {
    let (_dir, mut app) = boot_app_with_text(
        "# Welcome\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph near bottom.",
    );
    let pid = app.workspace.focused_pane;
    let pixel8 = Size::new(411.0, 914.0);
    resize_app(&mut app, pixel8);
    let _ = app.update(Message::WindowScaleFactorObserved(2.625));
    let _ = app.pump_focused_pane_frame(pixel8.width, pixel8.height);

    // Measure bottom bar top edge via File menu button (sits inside the bottom bar).
    let bottom_bar_top = pixel8.height - app.responsive_metrics().titlebar_height();

    // Open BlockMenu anchored low on the screen (simulating tapping a lower paragraph's Bubble A).
    let _ = app.update(Message::BlockGripperPress(pid, 2, 180.0, 520.0));
    let _ = app.update(Message::BlockDragRelease);

    let mut sim = sim_at(&app, pixel8);
    let bullet = sim.find("Bullet List").expect("Bullet List tile").bounds();
    let numbered = sim.find("Numbered List").expect("Numbered List tile").bounds();
    let latex = sim.find("LaTeX Math").expect("LaTeX Math tile").bounds();
    let divider = sim.find("Divider").expect("Divider tile").bounds();
    let metadata = sim.find("Metadata").expect("Metadata tile").bounds();

    assert!(
        (numbered.height - bullet.height).abs() < 2.0,
        "Numbered List wrapped unevenly vs Bullet List at 2.625x: numbered={numbered:?}, bullet={bullet:?}"
    );
    assert!(
        (latex.height - divider.height).abs() < 2.0,
        "LaTeX Math wrapped unevenly vs Divider at 2.625x: latex={latex:?}, divider={divider:?}"
    );
    assert!(
        metadata.y + metadata.height <= bottom_bar_top + 1.0,
        "BlockMenu overlapped phone bottom bar (bottom_bar_top={bottom_bar_top}): lowest tile={metadata:?}"
    );
}

fn assert_48dp_menu_row(label: &str, app: &FolioApp, vp: Size, id: &str) {
    let b = find_id_bounds(app, vp, id);
    assert_bounds_inside_viewport(label, b, vp);
    assert!(
        (47.5..=64.0).contains(&b.height),
        "{label} ({id}) must stay within Android 48..64 dp touch row height without collapsing or runaway Fill expansion, got {b:?}"
    );
}

fn assert_desktop_submenus_stay_compact(
    app: &mut FolioApp,
    pid: folio_ui::PaneId,
    table_rect: folio_ui::render_list::VisibleBlockRect,
) {
    resize_app(app, VP_DESKTOP);
    let _ = app.update(Message::WindowScaleFactorObserved(1.0));
    let _ = app.pump_focused_pane_frame(VP_DESKTOP.width, VP_DESKTOP.height);
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::HoverChanged {
            pane_id: pid.0,
            hovered: Some(folio_ui::render_list::HoveredBlock::new(
                table_rect,
                folio_ui::render_list::BlockInsertEdge::Bottom,
            )),
            pointer_window_y: 160.0,
        },
    ));
    let _ = app.update(Message::ToggleFileMenu);
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Export));
    let desk_md = find_id_bounds(app, VP_DESKTOP, FILE_MENU_EXPORT_MD_ID);
    assert!(
        desk_md.height < 40.0,
        "desktop File > Export As > Markdown must stay compact (< 40 px), got {desk_md:?}"
    );
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Recent));
    let desk_clear = find_id_bounds(app, VP_DESKTOP, FILE_MENU_CLEAR_RECENT_ID);
    assert!(
        desk_clear.height < 40.0,
        "desktop File > Clear Recent must stay compact (< 40 px), got {desk_clear:?}"
    );
    let _ = app.update(Message::CloseFileMenu);

    let _ = app.update(Message::BlockExport(BlockExportAction::Open {
        pane_id: pid,
        block_idx: 2,
        kind: BlockExportKind::Table,
        right_x: 500.0,
        top_y: 160.0,
    }));
    let desk_csv = find_id_bounds(app, VP_DESKTOP, "block-export-csv");
    assert!(
        desk_csv.height < 40.0,
        "desktop BlockExport CSV row must stay compact (< 40 px), got {desk_csv:?}"
    );
    let _ = app.update(Message::BlockExport(BlockExportAction::Close));
}

#[test]
fn regression_phone_submenus_and_block_export_enforce_48dp_touch_targets_without_clipping() {
    ensure_cpu_backend();
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("submenu-sizing.md");
    std::fs::write(
        &path,
        "# Notes\n\nteh quick brown fox.\n\n| Col A | Col B |\n| --- | --- |\n| 1 | 2 |",
    )
    .expect("write fixture");
    let spell_dict = Arc::new(SpellDictionary::from_entries([
        ("the", 1),
        ("quick", 1),
        ("brown", 1),
        ("fox", 1),
        ("notes", 1),
    ]));
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_motion_instant_mode(true);
    let pid = app.workspace.focused_pane;
    app.settings.recent_files = vec![
        std::path::PathBuf::from("/tmp/manuscript-draft.md"),
        std::path::PathBuf::from("/tmp/chapter-two.md"),
    ];

    let pixel8 = Size::new(411.0, 914.0);
    resize_app(&mut app, pixel8);
    let _ = app.update(Message::WindowScaleFactorObserved(2.625));
    let _ = app.pump_focused_pane_frame(pixel8.width, pixel8.height);

    // 1. File menu top-level submenu triggers and all three inline submenus (Export, Import, Recent).
    let _ = app.update(Message::ToggleFileMenu);
    for (label, id) in [
        ("File > Open Recent trigger", FILE_MENU_RECENT_SUBMENU_ID),
        ("File > Import trigger", FILE_MENU_IMPORT_SUBMENU_ID),
        ("File > Export As trigger", FILE_MENU_EXPORT_SUBMENU_ID),
    ] {
        assert_48dp_menu_row(label, &app, pixel8, id);
    }

    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Export));
    assert_48dp_menu_row("File > Export As Back", &app, pixel8, FILE_MENU_BACK_ID);
    assert_48dp_menu_row("File > Export As > Markdown", &app, pixel8, FILE_MENU_EXPORT_MD_ID);

    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Import));
    assert_48dp_menu_row("File > Import Back", &app, pixel8, FILE_MENU_BACK_ID);
    assert_48dp_menu_row("File > Import > Fountain", &app, pixel8, FILE_MENU_IMPORT_FOUNTAIN_ID);

    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Recent));
    assert_48dp_menu_row("File > Recent Back", &app, pixel8, FILE_MENU_BACK_ID);
    assert_48dp_menu_row("File > Recent first item", &app, pixel8, FILE_MENU_RECENT_FIRST_ID);
    assert_48dp_menu_row("File > Clear Recent", &app, pixel8, FILE_MENU_CLEAR_RECENT_ID);
    let _ = app.update(Message::CloseFileMenu);

    // 2. Block Menu inline flag submenu on phone.
    let _ = app.update(Message::BlockGripperPress(pid, 1, 120.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::HoverBlockMenuSubmenu(Some(folio_core::BlockFlagKind::Todo)));
    assert_48dp_menu_row("BlockMenu Todo trigger", &app, pixel8, BLOCK_MENU_FLAG_TODO_ID);
    assert_48dp_menu_row("BlockMenu Todo > Mark", &app, pixel8, BLOCK_MENU_TOGGLE_TODO_ID);
    assert_48dp_menu_row("BlockMenu Todo > Comment", &app, pixel8, BLOCK_MENU_EDIT_TODO_NOTE_ID);
    let _ = app.update(Message::DismissOverlay);

    // 3. Block Export trigger and dropdown on phone (Table block).
    let table_rect = folio_ui::render_list::VisibleBlockRect {
        block_idx: 2,
        block_type: folio_core::BlockType::Table,
        x: 24.0,
        y: 140.0,
        width: 360.0,
        height: 110.0,
        grip_y: 146.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
    };
    app.set_visible_blocks_for_tests(vec![table_rect], pixel8.width, pixel8.height);
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::HoverChanged {
            pane_id: pid.0,
            hovered: Some(folio_ui::render_list::HoveredBlock::new(
                table_rect,
                folio_ui::render_list::BlockInsertEdge::Bottom,
            )),
            pointer_window_y: 160.0,
        },
    ));
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::TouchTapped {
            pane_id: pid.0,
            local_x: 100.0,
            local_y: 160.0,
            viewport_width: pixel8.width,
            tap_streak: 1,
        },
    ));
    assert_48dp_menu_row("BlockExport trigger", &app, pixel8, BLOCK_EXPORT_TRIGGER_ID);
    let _ = app.update(Message::BlockExport(BlockExportAction::Open {
        pane_id: pid,
        block_idx: 2,
        kind: BlockExportKind::Table,
        right_x: 340.0,
        top_y: 160.0,
    }));
    assert_bounds_inside_viewport(
        "BlockExport dropdown",
        find_id_bounds(&app, pixel8, BLOCK_EXPORT_DROPDOWN_ID),
        pixel8,
    );
    assert_48dp_menu_row("BlockExport header", &app, pixel8, BLOCK_EXPORT_HEADER_ID);
    assert_48dp_menu_row("BlockExport CSV", &app, pixel8, "block-export-csv");
    assert_48dp_menu_row("BlockExport XLSX", &app, pixel8, "block-export-xlsx");
    let _ = app.update(Message::BlockExport(BlockExportAction::Close));

    // 4. Context menu spell suggestions + Add/Ignore rows on phone.
    app.flush_background_workers_sync();
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::ContextMenuRequested {
            pane_id: pid.0,
            window_x: 120.0,
            window_y: 180.0,
            has_selection: false,
            click_pos: folio_core::DocPos::new(1, 1),
        },
    ));
    assert_48dp_menu_row("ContextMenu first spell fix", &app, pixel8, CONTEXT_MENU_SPELL_FIRST_FIX_ID);
    assert_48dp_menu_row("ContextMenu Add to dict", &app, pixel8, CONTEXT_MENU_ADD_DICT_ID);
    assert_48dp_menu_row("ContextMenu Ignore in session", &app, pixel8, CONTEXT_MENU_IGNORE_SESSION_ID);
    let _ = app.update(Message::DismissOverlay);

    // 5. Touch tablet side-by-side BlockMenu submenu scales wider than desktop 148 px baseline.
    resize_app(&mut app, VP_TABLET);
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::TouchTapped {
            pane_id: pid.0,
            local_x: 100.0,
            local_y: 80.0,
            viewport_width: VP_TABLET.width,
            tap_streak: 1,
        },
    ));
    let _ = app.update(Message::BlockGripperPress(pid, 1, 120.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::HoverBlockMenuSubmenu(Some(folio_core::BlockFlagKind::Todo)));
    let tablet_sub_card = find_id_bounds(&app, VP_TABLET, BLOCK_MENU_SUBMENU_CARD_ID);
    assert_bounds_inside_viewport("Tablet BlockMenu side submenu", tablet_sub_card, VP_TABLET);
    assert!(
        tablet_sub_card.width > 160.0,
        "touch tablet side submenu must scale wider than desktop 148 px, got {tablet_sub_card:?}"
    );
    assert_48dp_menu_row("Tablet BlockMenu Todo > Mark", &app, VP_TABLET, BLOCK_MENU_TOGGLE_TODO_ID);
    let _ = app.update(Message::DismissOverlay);

    // 6. Desktop (1280x800 pointer) stays compact and invariant across all submenus.
    assert_desktop_submenus_stay_compact(&mut app, pid, table_rect);
}
